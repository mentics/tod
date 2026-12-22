//! An agent stuck on the user for something other than a choice
//! (`doc/redesign/supervision.md`, REQ-BLOCKERS-01): a credential it asked for,
//! or a plan step it handed back. Both are [`decision::Decision`]s, so they show
//! wherever a task's requests do; what differs is how they are answered. The
//! rules are `tod_core::stuck_request`'s, reached through [`Ops`] off the UI
//! thread.
//!
//! A credential's value is held only while it is typed: it is cleared as it is
//! sent, and the field never shows it.

use super::{
    SavedCollection, Slot, control,
    decision::{self, Decision, Kind},
    draft::{self, Pending},
};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use zgx::{
    compose::prelude::*,
    input::{EventContext, EventPhase, InputEvent, Key},
    reactive::{Runtime, Signal},
    theme::tok,
};

pub(crate) use tod_core::stuck_request::{Credential, Outcome};

/// A credential's number keys: enter the value, decline, retry.
pub(super) const CREDENTIAL_KEYS: usize = 3;

/// What the user does about a requested credential. No `Debug`: it can hold
/// the value.
pub(crate) enum Act {
    Save(String),
    /// Look again whether it is set, and go on when it is.
    Retry,
    /// Delete the sandbox and make it again with the credential.
    Recreate,
    /// Leave the sandbox without it.
    Keep,
    Decline,
}

impl Act {
    fn doing(&self) -> &'static str {
        match self {
            Act::Save(_) => "Saving, and giving it to the task…",
            Act::Retry => "Checking the credential…",
            Act::Recreate => "Recreating the cloud sandbox…",
            Act::Keep | Act::Decline => "Telling the agent…",
        }
    }

    /// The request's own option this answers with (0-based).
    fn option(&self) -> usize {
        usize::from(matches!(self, Act::Decline))
    }
}

/// How the cards reach the data root.
#[derive(Clone)]
pub(crate) struct Ops {
    /// What a credential request asks for, by the request's id.
    pub credential: Rc<dyn Fn(String) -> Pending<Credential>>,
    /// Try a value without storing it: whether it worked, and what to say.
    pub test: Rc<dyn Fn(String, String) -> Pending<(bool, String)>>,
    pub act: Rc<dyn Fn(String, Act) -> Pending<Outcome>>,
    /// Answer a plan step (its id) with the choice of this label.
    pub step: Rc<dyn Fn(String, String) -> Pending<()>>,
    /// Wake a task's agent in the cloud after an answer. Can take minutes.
    pub wake: Rc<dyn Fn(String) -> Pending<()>>,
}

/// Where answering one request has got to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Attempt {
    busy: Option<&'static str>,
    /// The sandbox must be deleted to get the credential: why that needs a yes.
    confirm: Option<String>,
    /// How the last try went, and whether it went well.
    said: Option<(bool, String)>,
}

/// What every card shares: an answer started in one panel shows in all.
pub(super) struct Stuck {
    ops: RefCell<Option<Ops>>,
    /// The panel and request whose value is being typed.
    entering: Signal<Option<(Slot, String)>>,
    value: Signal<String>,
    credentials: Signal<BTreeMap<String, Result<Credential, String>>>,
    attempts: Signal<BTreeMap<String, Attempt>>,
    /// What went wrong after an answer was recorded, once its card is gone:
    /// the task's id and why.
    warning: Signal<Option<(String, String)>>,
    /// The panels showing requests: the keyboard goes back to one when its
    /// value field closes, so its keys go on working.
    panels: RefCell<Vec<(Slot, zgx::compose::NodeHandle)>>,
}

impl Stuck {
    pub fn new(runtime: &Runtime) -> Self {
        Self {
            ops: RefCell::new(None),
            entering: runtime.signal(None),
            value: runtime.signal(String::new()),
            credentials: runtime.signal(BTreeMap::new()),
            attempts: runtime.signal(BTreeMap::new()),
            warning: runtime.signal(None),
            panels: RefCell::default(),
        }
    }

    pub fn set_ops(&self, ops: Ops) {
        *self.ops.borrow_mut() = Some(ops);
    }

    /// `slot`'s panel is now `node`.
    pub(super) fn panel(&self, slot: Slot, node: zgx::compose::NodeHandle) {
        let mut panels = self.panels.borrow_mut();
        panels.retain(|(at, _)| *at != slot);
        panels.push((slot, node));
    }

    fn ops(&self) -> Option<Ops> {
        self.ops.borrow().clone()
    }

    fn attempt(&self, id: &str) -> Attempt {
        self.attempts.with(|all| all.get(id).cloned().unwrap_or_default())
    }

    fn set_attempt(&self, id: &str, attempt: Attempt) {
        self.attempts.update(|all| {
            all.insert(id.to_string(), attempt);
        });
    }

    fn fail(&self, id: &str, error: String) {
        self.set_attempt(id, Attempt { said: Some((false, error)), ..Attempt::default() });
    }
}

fn found(saved: &SavedCollection, id: &str) -> Option<Decision> {
    saved.decisions.with_untracked(|all| all.iter().find(|d| d.id.as_ref() == id).cloned())
}

/// `done` with `pending`'s result: at once when it needs no worker.
fn then<T: 'static>(saved: &Rc<SavedCollection>, pending: Pending<T>, done: impl FnOnce(Result<T, String>) + 'static) {
    match draft::now(pending) {
        Ok(result) => done(result),
        Err(pending) => {
            saved.tasks.spawn(async move { done(pending.await) });
        }
    }
}

/// Take key `index` (0-based) on the request `id`, when it is one of these;
/// false leaves it to the ordinary answer.
pub(super) fn answer(saved: &Rc<SavedCollection>, slot: Slot, id: &str, index: usize) -> bool {
    let Some(decision) = found(saved, id) else { return false };
    match decision.kind {
        Kind::Choice => return false,
        Kind::Credential => match index {
            0 => enter(saved, slot, id),
            1 => act(saved, id, Act::Decline),
            _ => act(saved, id, Act::Retry),
        },
        Kind::Step => answer_step(saved, &decision, index),
    }
    true
}

/// Start typing the value in `slot`.
fn enter(saved: &Rc<SavedCollection>, slot: Slot, id: &str) {
    let attempt = saved.stuck.attempt(id);
    if attempt.busy.is_some() || attempt.confirm.is_some() {
        return;
    }
    saved.stuck.value.set(String::new());
    saved.stuck.entering.set(Some((slot, id.to_string())));
}

/// Stop typing in `slot`, forgetting what was typed.
pub(super) fn stop(saved: &SavedCollection, slot: Slot) {
    if saved.stuck.entering.with_untracked(|on| on.as_ref().is_some_and(|(at, _)| *at == slot)) {
        let panel = saved.stuck.panels.borrow().iter().find(|(at, _)| *at == slot).map(|(_, node)| node.clone());
        if let Some(panel) = panel {
            panel.focus_with(false);
        }
        saved.stuck.entering.set(None);
        saved.stuck.value.set(String::new());
    }
}

/// Whether a value for one of `item`'s requests is being typed in `slot`: the
/// panel's own keys are off.
pub(super) fn typing(saved: &SavedCollection, slot: Slot, item: &str) -> bool {
    let Some((at, id)) = saved.stuck.entering.get() else { return false };
    at == slot && found(saved, &id).is_some_and(|d| d.item.as_ref() == item && d.is_open())
}

fn save(saved: &Rc<SavedCollection>, slot: Slot, id: &str) {
    let value = saved.stuck.value.get();
    if value.trim().is_empty() {
        saved.stuck.fail(id, "Enter the value first, or press Escape.".into());
        return;
    }
    stop(saved, slot);
    act(saved, id, Act::Save(value));
}

fn test(saved: &Rc<SavedCollection>, id: &str) {
    let Some(ops) = saved.stuck.ops() else { return };
    let value = saved.stuck.value.get();
    if value.trim().is_empty() {
        saved.stuck.fail(id, "Enter the value to test it.".into());
        return;
    }
    saved.stuck.set_attempt(id, Attempt { busy: Some("Testing…"), ..Attempt::default() });
    let (panel, key) = (saved.clone(), id.to_string());
    then(saved, (ops.test)(id.to_string(), value), move |result| match result {
        Ok(said) => panel.stuck.set_attempt(&key, Attempt { said: Some(said), ..Attempt::default() }),
        Err(error) => panel.stuck.fail(&key, error),
    });
}

fn act(saved: &Rc<SavedCollection>, id: &str, what: Act) {
    let (Some(ops), Some(request)) = (saved.stuck.ops(), found(saved, id)) else { return };
    if saved.stuck.attempt(id).busy.is_some() {
        return;
    }
    let task = request.item.to_string();
    saved.stuck.warning.set(None);
    saved.stuck.set_attempt(id, Attempt { busy: Some(what.doing()), ..Attempt::default() });
    let (panel, key, option) = (saved.clone(), id.to_string(), what.option());
    then(saved, (ops.act)(id.to_string(), what), move |result| match result {
        Ok(Outcome::Answered { warning }) => {
            if let Some(warning) = warning {
                panel.stuck.warning.set(Some((task.clone(), warning)));
            }
            answered(&panel, &key, task, option);
        }
        Ok(Outcome::NeedsConfirmation(why)) => {
            panel.stuck.set_attempt(&key, Attempt { confirm: Some(why), ..Attempt::default() });
        }
        Ok(Outcome::StillUnset(why)) | Err(why) => panel.stuck.fail(&key, why),
    });
}

fn answer_step(saved: &Rc<SavedCollection>, step: &Decision, index: usize) {
    let (Some(ops), Some(label)) = (saved.stuck.ops(), step.options.get(index)) else { return };
    let id = step.id.to_string();
    if saved.stuck.attempt(&id).busy.is_some() {
        return;
    }
    saved.stuck.warning.set(None);
    saved.decision_error.set(String::new());
    saved.stuck.set_attempt(&id, Attempt { busy: Some("Telling the agent…"), ..Attempt::default() });
    let (panel, task) = (saved.clone(), step.item.to_string());
    then(saved, (ops.step)(id.clone(), label.to_string()), move |result| match result {
        Ok(()) => answered(&panel, &id, task, index),
        Err(error) => {
            panel.stuck.set_attempt(&id, Attempt::default());
            panel.decision_error.set(error);
        }
    });
}

/// The answer is recorded: show it, and wake `task`'s agent if it runs in the
/// cloud. A reload may have taken the request away already.
fn answered(saved: &Rc<SavedCollection>, id: &str, task: String, option: usize) {
    saved.stuck.attempts.update(|all| {
        all.remove(id);
    });
    if found(saved, id).is_some() {
        saved.decisions.update(|all| {
            decision::set_answer(all, id, Some(option)).expect("an option the request offers");
        });
    }
    let Some(ops) = saved.stuck.ops() else { return };
    let panel = saved.clone();
    then(saved, (ops.wake)(task.clone()), move |result| {
        if let Err(error) = result {
            panel.stuck.warning.set(Some((task, error)));
        }
    });
}

fn line(words: impl Into<String>) -> View {
    text(words.into()).w_full().text_wrap(true).text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_SECONDARY)
}

/// What went wrong after an answer, until the next one or a Dismiss: about
/// `item` only, or about any task, named.
pub(super) fn warning(slot: Slot, saved: &Rc<SavedCollection>, item: Option<&str>) -> View {
    let (read, clear, item) = (saved.clone(), saved.stuck.warning.clone(), item.map(str::to_string));
    switch_or_none(
        move || {
            let (task, why) = read.stuck.warning.get()?;
            match &item {
                Some(item) => (*item == task).then_some(why),
                None => {
                    let name = read.items.with(|all| all.iter().find(|i| i.id.as_ref() == task).map(|i| i.name.to_string()));
                    Some(name.map_or(why.clone(), |name| format!("{name}: {why}")))
                }
            }
        },
        move |warning, _| {
            warning.map(|warning| {
                let clear = clear.clone();
                row()
                    .w_full()
                    .gap(6.)
                    .items_start()
                    .child(line(format!("⚠ {warning}")).id(slot.id("stuck-warning")).grow().min_w(0.).text_color(tok::WARNING))
                    .child(control("Dismiss").id(slot.id("stuck-warning-dismiss")).on_click(move || {
                        clear.set(None);
                    }))
            })
        },
    )
}

/// An open credential request: what is asked and why, where the value goes,
/// and the ways to answer.
pub(super) fn credential_card(slot: Slot, saved: &Rc<SavedCollection>, request: &Decision, compact: bool) -> View {
    let id = request.id.to_string();
    if let Some(ops) = saved.stuck.ops() {
        let (panel, key) = (saved.clone(), id.clone());
        then(saved, (ops.credential)(id.clone()), move |read| {
            panel.stuck.credentials.update(|all| {
                all.insert(key, read);
            });
        });
    }
    let (name, why) = tod_core::environment_request::parse_question(&request.question)
        .map_or_else(|| (request.question.to_string(), String::new()), |(name, why)| (format!("The agent needs `{name}`"), why));
    let mut card = column().w_full().gap(8.);
    if compact {
        card = card.child(
            row()
                .gap(6.)
                .items_center()
                .text_color(tok::ACCENT)
                .child(crate::icons::icon("status-input", 14.))
                .child(text(request.heading(true)).text_size(11.).font_weight(500)),
        );
    }
    card = card.child(crate::markdown::linked(
        &name,
        &slot.id(&format!("decision-{id}-question")),
        if compact { crate::theme::TEXT_MD } else { 15. },
        500,
        saved.opener(&request.item),
    ));
    if !why.is_empty() {
        card = card.child(line(format!("The agent says: {why}")).id(slot.id(&format!("credential-{id}-why"))));
    }
    let (read, key) = (saved.stuck.credentials.clone(), id.clone());
    let about = switch_or_none(
        move || read.with(|all| all.get(&key).cloned()),
        {
            let id = id.clone();
            move |read, _| {
                Some(match read? {
                    Ok(credential) => {
                        let mut about = column().w_full().gap(4.).id(slot.id(&format!("credential-{id}-about")));
                        for words in about_lines(&credential) {
                            about = about.child(line(words));
                        }
                        about
                    }
                    Err(error) => line(error).text_color(tok::DANGER),
                })
            }
        },
    );
    let (read, draw, key) = (saved.clone(), saved.clone(), id.clone());
    let answer = switch(
        move || {
            let attempt = read.stuck.attempt(&key);
            let typing = read.stuck.entering.with(|on| on.as_ref().is_some_and(|(at, on)| *at == slot && *on == key));
            let testable = read.stuck.credentials.with(|all| matches!(all.get(&key), Some(Ok(c)) if c.can_test));
            // How a try went is drawn apart, so it leaves the field alone.
            (attempt.busy.filter(|_| !typing), attempt.confirm, typing, testable)
        },
        move |(busy, confirm, typing, testable), _| match (busy, confirm) {
            (Some(busy), _) => line(busy).id(slot.id(&format!("credential-{id}-busy"))),
            (None, Some(why)) => confirm_view(slot, &draw, &id, why),
            (None, None) if typing => value_row(slot, &draw, &id, testable),
            (None, None) => buttons(slot, &draw, &id),
        },
    );
    let (read, key) = (saved.clone(), request.id.to_string());
    let said_id = slot.id(&format!("credential-{key}-said"));
    let said = switch_or_none(
        move || {
            let attempt = read.stuck.attempt(&key);
            attempt.said.or_else(|| attempt.busy.filter(|_| read.stuck.entering.with(Option::is_some)).map(|b| (true, b.into())))
        },
        move |said, _| {
            said.map(|(well, words)| {
                line(words).id(said_id.clone()).text_color(if well { tok::TEXT_SECONDARY } else { tok::DANGER })
            })
        },
    );
    card.child(about).child(answer).child(said)
}

fn about_lines(credential: &Credential) -> Vec<String> {
    let mut lines: Vec<String> = credential.description.iter().cloned().collect();
    if !credential.hosts.is_empty() {
        lines.push(format!("Sent only to: {}. The agent never sees the value.", credential.hosts.join(", ")));
    }
    if credential.already_set {
        lines.push("A value is already stored; saving replaces it.".into());
    }
    lines
}

fn buttons(slot: Slot, saved: &Rc<SavedCollection>, id: &str) -> View {
    let mut all = row().w_full().flex_wrap().gap(6.);
    for (index, (name, label, tip)) in [
        ("enter", "Enter the value", "Enter the value"),
        ("decline", "I can't provide it", "Tell the agent you can't provide it"),
        ("retry", "Retry", "Retry: you set it in the task's environment; check again"),
    ]
    .into_iter()
    .enumerate()
    {
        let (saved, key) = (saved.clone(), id.to_string());
        all = all.child(
            control(format!("{}  {label}", index + 1))
                .id(slot.id(&format!("credential-{id}-{name}")))
                .accessible_label(format!("{} {tip}", index + 1))
                .on_click(move || {
                    answer(&saved, slot, &key, index);
                }),
        );
    }
    all
}

fn value_row(slot: Slot, saved: &Rc<SavedCollection>, id: &str, testable: bool) -> View {
    let (keys, key_id) = (saved.clone(), id.to_string());
    let (send, send_id) = (saved.clone(), id.to_string());
    let (try_it, try_id) = (saved.clone(), id.to_string());
    let cancel = saved.clone();
    let mut buttons = row().gap(6.).child(
        control("Save").id(slot.id(&format!("credential-{id}-save"))).on_click(move || save(&send, slot, &send_id)),
    );
    if testable {
        buttons = buttons.child(
            control("Test").id(slot.id(&format!("credential-{id}-test"))).on_click(move || test(&try_it, &try_id)),
        );
    }
    buttons = buttons.child(
        control("Cancel").id(slot.id(&format!("credential-{id}-cancel"))).on_click(move || stop(&cancel, slot)),
    );
    column()
        .w_full()
        .gap(6.)
        .child(
            text_input("The credential's value", saved.stuck.value.clone())
                .id(slot.id(&format!("credential-{id}-value")))
                .secure(true)
                .placeholder("Value (never shown again)")
                .w_full()
                .h(30.)
                .px(8.)
                .border(1.)
                .border_color(tok::ACCENT)
                .rounded(crate::theme::RADIUS_SM)
                .on_mount(|node| {
                    node.focus();
                })
                .on_event(move |event: &mut EventContext| {
                    if event.phase == EventPhase::Bubble {
                        return;
                    }
                    let InputEvent::KeyDown { key, .. } = &event.event else { return };
                    match key {
                        Key::Enter => save(&keys, slot, &key_id),
                        Key::Escape => stop(&keys, slot),
                        _ => return,
                    }
                    event.prevent_default();
                    event.stop_propagation();
                }),
        )
        .child(buttons)
}

/// Giving the credential to the sandbox deletes it: a yes or no with no number
/// key, so it is never confirmed by habit.
fn confirm_view(slot: Slot, saved: &Rc<SavedCollection>, id: &str, why: String) -> View {
    let (yes, yes_id) = (saved.clone(), id.to_string());
    let (no, no_id) = (saved.clone(), id.to_string());
    column()
        .w_full()
        .gap(6.)
        .child(line(format!("The credential is saved. {why}")).id(slot.id(&format!("credential-{id}-confirm"))).text_color(tok::WARNING))
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(6.)
                .child(
                    control("Keep the sandbox as it is")
                        .id(slot.id(&format!("credential-{id}-keep")))
                        .on_click(move || act(&no, &no_id, Act::Keep)),
                )
                .child(
                    control("Recreate the sandbox anyway")
                        .id(slot.id(&format!("credential-{id}-recreate")))
                        .text_color(tok::DANGER)
                        .on_click(move || act(&yes, &yes_id, Act::Recreate)),
                ),
        )
}

impl super::Panels {
    /// Smoke check, with Resolve blockers in `slot` on screen: a credential
    /// request takes a value and never an answer without one, and its three
    /// answers and a plan step's reach the ops. Puts the decisions back after.
    pub fn smoke_stuck(&self, ui: &mut zgx::widgets::Ui, view: &zgx::compose::ViewHandle, slot: crate::shell::layout::SlotId) {
        use tod_core::environment_request as request;
        const VALUE: &str = "smoke-secret";
        let (slot, saved) = (Slot(slot), &self.saved);
        let log = crate::smoke_support::doubles().stuck_log;
        let press = |ui: &mut zgx::widgets::Ui, key: Key| {
            ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers: Default::default(), repeat: false });
            ui.dispatch(InputEvent::KeyUp { key, modifiers: Default::default() });
            ui.prepare_frame();
        };
        let digit = |n: &str| Key::Character(n.into());
        let before = saved.decisions.get();
        let show = |ui: &mut zgx::widgets::Ui, kind: Kind, question: String, options: Vec<String>| {
            let id = format!("stuck-{kind:?}");
            saved.stuck.attempts.set(BTreeMap::new());
            saved.decisions.set(vec![Decision {
                kind,
                id: id.as_str().into(),
                question: question.into(),
                options: options.into_iter().map(Into::into).collect(),
                answer: None,
                text: None,
                brief: decision::Brief::default(),
                ..before[0].clone()
            }]);
            self.blockers(slot).focus_first();
            ui.prepare_frame();
            id
        };
        let answered = || saved.decisions.get()[0].answer;

        let id = show(ui, Kind::Credential, request::question("growthbook", "to read the flags"), request::options());
        let part = |name: &str| view.find(&slot.id(&format!("credential-{id}-{name}")));
        assert!(part("why").is_some() && part("about").is_some(), "the card says why and where the value goes");
        assert!(view.find(&slot.id("blocker-own-start")).is_none(), "a credential is not answered in words");
        press(ui, digit("1"));
        assert!(part("value").is_some(), "1 opens the value field");
        assert_eq!(answered(), None, "1 alone answers nothing");
        press(ui, digit("2"));
        assert_eq!(answered(), None, "a digit typed in the field is not a panel key");
        saved.stuck.value.set(String::new());
        press(ui, Key::Enter);
        assert!(part("said").is_some() && answered().is_none(), "an empty value is refused");
        saved.stuck.value.set(VALUE.into());
        press(ui, Key::Escape);
        assert!(part("value").is_none() && saved.stuck.value.get().is_empty(), "Escape forgets what was typed");
        press(ui, digit("1"));
        saved.stuck.value.set(VALUE.into());
        press(ui, Key::Enter);
        assert_eq!(answered(), Some(0), "a saved value answers it");
        assert!(saved.stuck.value.get().is_empty(), "the value is not kept");
        show(ui, Kind::Credential, request::question("growthbook", "to read the flags"), request::options());
        assert_eq!(ui.input.focused(), view.find(&slot.id("blockers")), "the keyboard is back in the panel");
        press(ui, digit("3"));
        assert!(part("said").is_some() && answered().is_none(), "Retry waits while nothing is stored");
        press(ui, digit("2"));
        assert_eq!(answered(), Some(1), "2 declines it");

        show(ui, Kind::Step, "Apply the plan\n\nIt needs: access".into(), vec!["Retry".into()]);
        press(ui, digit("1"));
        assert_eq!(answered(), Some(0), "1 answers the plan step");
        let task = before[0].item.as_ref();
        let wake = format!("wake {task}");
        assert_eq!(
            *log.borrow(),
            [
                "save stuck-Credential".to_string(), wake.clone(),
                "retry stuck-Credential".into(), "decline stuck-Credential".into(), wake.clone(),
                "step stuck-Step Retry".into(), wake,
            ]
        );
        saved.stuck.attempts.set(BTreeMap::new());
        saved.decisions.set(before);
        ui.prepare_frame();
    }
}
