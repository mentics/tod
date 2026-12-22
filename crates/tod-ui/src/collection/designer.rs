//! Designing an obligation's mockup from the inspector
//! (`doc/ui/visual-design-browser.md`): a Design button under each of a task's
//! own obligations, and under the one being designed what the agent is doing,
//! a message to it, and the draft's Accept. Only shows and asks: the design
//! window, the conversation and the agent are the app's one worker's
//! (`live::designer`), reached through [`Ops`] and shared by every window.

use super::{SavedCollection, Slot, draft::{self, Pending}};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tod_core::visual_design::session::{DesignState, Designable};
use tod_visual_design::{launcher::Dock, placement::Rect};
use uuid::Uuid;
use zgx::{compose::prelude::*, input::{EventPhase, InputEvent, Key}, reactive::Signal, theme::tok};
use zgx_desktop::{DisplayInfo, WindowBounds, WindowInfo};

#[derive(Clone, Debug)]
pub(crate) enum Command {
    /// Design this obligation (its text, for messages), the window beside `dock`.
    Begin { obligation: Uuid, title: String, dock: Dock },
    Say(String),
    /// Send the message that failed again.
    Retry,
    Stop,
    /// Answer the permission the agent waits on with this option.
    Permit(String),
    /// Open the design window, or put it back beside this one.
    Window(Dock),
    Accept,
    End,
}

/// The design in progress, as every window shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Snapshot {
    /// The obligation being designed.
    pub active: Option<Uuid>,
    pub title: String,
    pub state: DesignState,
    /// A message is on its way to the agent.
    pub sending: bool,
    pub window_open: bool,
    /// What went wrong with the design window.
    pub window_note: String,
    /// Why the last command was refused.
    pub error: String,
}

impl Snapshot {
    /// What the agent is doing, or where the draft stands.
    pub fn progress(&self) -> String {
        let state = &self.state;
        let doing = if self.sending {
            "Starting the agent\u{2026}".to_string()
        } else if state.permission.is_some() {
            "The agent is waiting for your permission.".to_string()
        } else if state.running {
            state.activity.clone().unwrap_or_else(|| "The agent is working\u{2026}".into())
        } else {
            return self.draft_line().to_string();
        };
        match state.queued {
            0 => doing,
            1 => format!("{doing} 1 message is waiting."),
            n => format!("{doing} {n} messages are waiting."),
        }
    }

    fn draft_line(&self) -> &'static str {
        match (&self.state.accepted, self.state.draft, self.state.differs) {
            (_, false, _) => "No draft yet. Say what to design; the page opens beside this window when there is a draft.",
            (Some(_), true, false) => "The draft is the accepted mockup.",
            (Some(_), true, true) => "The draft differs from the accepted mockup.",
            (None, true, _) => "The draft is not accepted yet.",
        }
    }
}

/// How the app reaches the designer.
#[derive(Clone)]
pub(crate) struct Ops {
    pub send: Rc<dyn Fn(Command)>,
    pub follow: tokio::sync::watch::Receiver<Snapshot>,
    /// A node's own obligations.
    pub list: Rc<dyn Fn(Uuid) -> Pending<Vec<Designable>>>,
    /// Where this window is now.
    pub dock: Rc<dyn Fn() -> Dock>,
}

/// Where a window is, in logical pixels, from what the platform reports in
/// physical ones: each display's own scale puts it on the logical desktop.
pub(crate) fn dock_of(bounds: &WindowBounds, displays: &[DisplayInfo], current: Option<usize>) -> Dock {
    let rect = |position: (i32, i32), size: (u32, u32), scale: f64| {
        Rect::new(f64::from(position.0) / scale, f64::from(position.1) / scale, f64::from(size.0) / scale, f64::from(size.1) / scale)
    };
    let scale = current.and_then(|index| displays.get(index)).or_else(|| displays.iter().find(|d| d.primary)).map_or(1., |d| d.scale_factor);
    Dock {
        tod: rect(bounds.position.unwrap_or_default(), bounds.size, scale),
        work_areas: displays.iter().map(|d| rect(d.position, d.size, d.scale_factor)).collect(),
        scale_factor: scale,
    }
}

/// Reads where a window is, when asked.
pub(crate) fn dock_reader(info: WindowInfo) -> Rc<dyn Fn() -> Dock> {
    Rc::new(move || dock_of(&info.bounds.get(), &info.displays.get(), info.current_display.get()))
}

/// The designer as one window's inspectors show it.
#[derive(Clone)]
pub(crate) struct Shared {
    pub shown: Signal<Snapshot>,
    /// The message being written.
    pub words: Signal<String>,
    /// Each inspected node's own obligations, as last read.
    lists: Signal<BTreeMap<Uuid, Vec<Designable>>>,
    ops: Ops,
    saved: std::rc::Weak<SavedCollection>,
    watch: Rc<RefCell<Option<zgx::reactive::Effect>>>,
}

impl Shared {
    pub(super) fn new(saved: &Rc<SavedCollection>, ops: Ops) -> Self {
        let runtime = &saved.runtime;
        let first = ops.follow.borrow().clone();
        let shared = Self {
            shown: runtime.signal(first),
            words: runtime.signal(String::new()),
            lists: runtime.signal(BTreeMap::new()),
            ops,
            saved: Rc::downgrade(saved),
            watch: Default::default(),
        };
        let (mut follow, shown) = (shared.ops.follow.clone(), shared.shown.clone());
        saved.tasks.spawn(async move {
            while follow.changed().await.is_ok() {
                let next = follow.borrow_and_update().clone();
                shown.set(next);
            }
        });
        // What was read is read again when the data changes.
        let (again, items) = (shared.clone(), saved.items.clone());
        let effect = runtime.effect(move || {
            items.with(|_| ());
            for node in again.lists.with_untracked(|lists| lists.keys().copied().collect::<Vec<_>>()) {
                again.load(node);
            }
        });
        *shared.watch.borrow_mut() = Some(effect);
        shared
    }

    /// Read a node's obligations.
    pub fn load(&self, node: Uuid) {
        let Some(saved) = self.saved.upgrade() else { return };
        let (lists, error) = (self.lists.clone(), saved.extras.error.clone());
        let done = move |read: Result<Vec<Designable>, String>| match read {
            Ok(list) => {
                if lists.with_untracked(|lists| lists.get(&node) != Some(&list)) {
                    lists.update(|lists| drop(lists.insert(node, list)));
                }
            }
            Err(why) => {
                error.set(format!("Could not read the task's obligations. {why}"));
            }
        };
        match draft::now((self.ops.list)(node)) {
            Ok(read) => done(read),
            Err(pending) => saved.tasks.spawn(async move { done(pending.await) }),
        }
    }

    /// One of the node's own obligations.
    fn find(&self, node: Uuid, obligation: Uuid) -> Option<Designable> {
        self.lists.with(|lists| lists.get(&node)?.iter().find(|o| o.id == obligation).cloned())
    }

    pub fn send(&self, command: Command) {
        (self.ops.send)(command);
        // An answer that is already there is shown at once.
        let now = self.ops.follow.borrow().clone();
        self.shown.set(now);
    }

    pub fn begin(&self, obligation: &Designable) {
        self.send(Command::Begin { obligation: obligation.id, title: obligation.text.clone(), dock: (self.ops.dock)() });
    }

    /// Send the words written, if any.
    pub fn say(&self) {
        let words = self.words.with_untracked(|words| words.trim().to_string());
        if !words.is_empty() {
            self.words.set(String::new());
            self.send(Command::Say(words));
        }
    }

    /// What goes under one of the inspected node's own obligations: the design
    /// under way, else Design while the inspector's cursor is on it (`here`).
    pub fn row(&self, slot: Slot, node: Uuid, obligation: Uuid, here: impl Fn() -> bool + 'static) -> View {
        let (find, shown) = (self.clone(), self.shown.clone());
        let me = self.clone();
        switch_or_none(
            move || {
                let own = find.find(node, obligation)?;
                let active = shown.with(|s| s.active == Some(own.id));
                (active || here()).then_some((own, active))
            },
            move |found: Option<(Designable, bool)>, _| {
                found.map(|(own, active)| if active { me.panel(slot) } else { me.offer(slot, own) })
            },
        )
    }

    fn offer(&self, slot: Slot, own: Designable) -> View {
        let me = self.clone();
        let accepted = own.accepted.is_some();
        let id = slot.id(&format!("design-{}", own.id));
        let shown = self.shown.clone();
        column()
            .gap(2.)
            .items_start()
            .child(
                row()
                    .gap(8.)
                    .items_center()
                    .child(push(id, "Design", "Design a mockup for this obligation with an agent", move || me.begin(&own)))
                    .child(if accepted { small("It has an accepted mockup.") } else { row() }),
            )
            // A design that could not start says so where it was asked for.
            .child(switch_or_none(
                move || shown.with(|s| (s.active.is_none() && !s.error.is_empty()).then(|| s.error.clone())),
                move |error: Option<String>, _| error.map(|error| wrong(slot.id("design-refused"), error)),
            ))
    }

    /// Whether the message box has the focus, where a key is typed text.
    fn typing(&self, typing: bool) {
        if let Some(saved) = self.saved.upgrade() {
            saved.in_design.set(typing);
        }
    }

    fn panel(&self, slot: Slot) -> View {
        // A box built anew has no focus yet.
        self.typing(false);
        let focus = self.clone();
        let (progress, problems, permission, actions) = (self.shown.clone(), self.shown.clone(), self.shown.clone(), self.shown.clone());
        let (retry, permit, act) = (self.clone(), self.clone(), self.clone());
        let (enter, send, escape) = (self.clone(), self.clone(), self.words.clone());
        column()
            .id(slot.id("design-panel"))
            .w_full()
            .gap(6.)
            .p(8.)
            .rounded(crate::theme::RADIUS_MD)
            .bg(tok::HOVER)
            .child(switch(
                move || progress.with(|s| (s.progress(), s.state.reply.clone())),
                move |(line, reply): (String, String), _| {
                    let mut out = column().w_full().gap(4.).child(small(line).id(slot.id("design-progress")));
                    if !reply.trim().is_empty() {
                        out = out.child(crate::markdown::view(&reply, &slot.id("design-reply"), crate::theme::TEXT_SM, 400));
                    }
                    out
                },
            ))
            .child(switch(
                move || problems.with(|s| (s.state.error.clone(), s.state.can_retry, s.window_note.clone(), s.error.clone())),
                move |(failed, can_retry, window, refused): (Option<String>, bool, String, String), _| {
                    let mut out = column().w_full().gap(4.).items_start();
                    if let Some(failed) = failed {
                        out = out.child(wrong(slot.id("design-failed"), failed));
                    }
                    if can_retry {
                        let retry = retry.clone();
                        out = out.child(push(slot.id("design-retry"), "Send again", "Send the message that failed again", move || retry.send(Command::Retry)));
                    }
                    if !window.is_empty() {
                        out = out.child(wrong(slot.id("design-window-note"), window));
                    }
                    if !refused.is_empty() {
                        out = out.child(wrong(slot.id("design-refused"), refused));
                    }
                    out
                },
            ))
            .child(switch_or_none(
                move || permission.with(|s| s.state.permission.clone()),
                move |asked: Option<tod_agent::PermissionRequest>, _| {
                    asked.map(|asked| {
                        let mut options = row().flex_wrap().gap(6.);
                        for option in asked.options {
                            let permit = permit.clone();
                            options = options.child(push(
                                slot.id(&format!("design-permit-{}", option.id)),
                                &option.label,
                                &format!("{}: {}", option.label, asked.title),
                                move || permit.send(Command::Permit(option.id.clone())),
                            ));
                        }
                        column().w_full().gap(4.).child(small(asked.title.clone())).child(options)
                    })
                },
            ))
            .child(
                row()
                    .w_full()
                    .gap(6.)
                    .items_center()
                    .child(
                        zgx::compose::prelude::text_input("What to design or change", self.words.clone())
                            .placeholder("What to design or change")
                            .id(slot.id("design-words"))
                            .grow()
                            .min_w(0.)
                            .h(30.)
                            .px(8.)
                            .border(1.)
                            .border_color(tok::BORDER)
                            .rounded(5.)
                            .on_event(move |event| match event.event {
                                InputEvent::Focus => focus.typing(true),
                                InputEvent::Blur => focus.typing(false),
                                _ => {}
                            }),
                    )
                    .child(push(slot.id("design-send"), "Send", "Send this to the design agent", move || send.say()))
                    .on_event(move |event| {
                        if event.phase == EventPhase::Bubble {
                            return;
                        }
                        let InputEvent::KeyDown { key, .. } = &event.event else { return };
                        match key {
                            Key::Enter => enter.say(),
                            Key::Escape => {
                                escape.set(String::new());
                            }
                            _ => return,
                        }
                        event.prevent_default();
                    }),
            )
            .child(switch(
                move || actions.with(|s| (s.window_open, s.state.draft, s.state.can_accept() && !s.sending, s.sending || s.state.running || s.state.queued > 0)),
                move |(open, draft, can_accept, busy): (bool, bool, bool, bool), _| {
                    let mut out = row().flex_wrap().gap(6.);
                    let mut add = |id: &str, label: &str, says: &str, run: Rc<dyn Fn(&Shared)>| {
                        let me = act.clone();
                        let button = push(slot.id(id), label, says, move || run(&me));
                        out = std::mem::replace(&mut out, row()).child(button);
                    };
                    if draft {
                        let (label, says) = if open { ("Re-dock", "Put the design window back beside this one") } else { ("Open window", "Open the draft in the design window") };
                        add("design-window", label, says, Rc::new(|me| me.send(Command::Window((me.ops.dock)()))));
                    }
                    if can_accept {
                        add("design-accept", "Accept", "Save the draft as this obligation's mockup", Rc::new(|me| me.send(Command::Accept)));
                    }
                    if busy {
                        add("design-stop", "Stop", "Stop the agent and drop the messages waiting", Rc::new(|me| me.send(Command::Stop)));
                    }
                    add("design-end", "End design", "Close the design window and end the design; the draft is kept", Rc::new(|me| me.send(Command::End)));
                    out
                },
            ))
    }
}

fn small(text_: impl Into<String>) -> View {
    text(text_.into()).text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).text_wrap(true).selectable(true)
}

fn wrong(id: String, text_: String) -> View {
    text(text_).id(id).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER).text_wrap(true).selectable(true)
}

fn push(id: String, label: &str, says: &str, on: impl Fn() + 'static) -> View {
    button()
        .id(id)
        .accessible_label(says.to_string())
        .h(crate::theme::CONTROL_HEIGHT_SM + 2.)
        .px(8.)
        .rounded(crate::theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(label.to_string()).text_size(crate::theme::TEXT_SM))
        .on_click(on)
}

impl super::Panels {
    /// The design flow in the inspector in `slot`, on the smoke test's
    /// designer: Design, a message, Accept, End.
    pub fn smoke_design(&self, ui: &mut zgx::widgets::Ui, view: &zgx::compose::ViewHandle, slot: crate::shell::layout::SlotId, task: &str) {
        let slot = Slot(slot);
        let designer = self.saved.designer.borrow().clone().expect("a designer");
        self.open_item(task);
        self.saved.extras.smoke_load_work(task);
        ui.prepare_frame();
        let own = designer.lists.get().values().flatten().next().cloned().expect("the task's obligations were read");
        let offer = slot.id(&format!("design-{}", own.id));
        let has = |id: &str| view.find(id).is_some();
        assert!(has(&offer), "an obligation of the task offers Design");
        designer.begin(&own);
        ui.prepare_frame();
        assert!(has(&slot.id("design-panel")) && !has(&offer), "the obligation being designed shows the designer");
        assert!(!has(&slot.id("design-accept")), "nothing to accept before a draft");
        designer.say();
        assert_eq!(designer.shown.get().state, DesignState::default(), "an empty message is not sent");
        designer.words.set("A two-column layout".into());
        designer.say();
        ui.prepare_frame();
        assert_eq!(designer.words.get(), "", "the message was sent");
        assert!(has(&slot.id("design-accept")), "a draft can be accepted");
        designer.send(Command::Accept);
        ui.prepare_frame();
        assert!(!has(&slot.id("design-accept")), "an accepted draft has nothing to accept");
        designer.send(Command::End);
        ui.prepare_frame();
        assert!(has(&offer) && !has(&slot.id("design-panel")), "ending offers Design again");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_says_what_the_agent_does_and_then_where_the_draft_stands() {
        let mut shown = Snapshot { sending: true, ..Default::default() };
        assert!(shown.progress().starts_with("Starting the agent"));
        shown.sending = false;
        assert!(shown.progress().starts_with("No draft yet"));
        shown.state.running = true;
        shown.state.queued = 2;
        assert_eq!(shown.progress(), "The agent is working\u{2026} 2 messages are waiting.");
        shown.state = DesignState { draft: true, differs: true, ..Default::default() };
        assert_eq!(shown.progress(), "The draft is not accepted yet.");
        shown.state.accepted = Some("m.html".into());
        assert_eq!(shown.progress(), "The draft differs from the accepted mockup.");
        shown.state.differs = false;
        assert_eq!(shown.progress(), "The draft is the accepted mockup.");
    }

    #[test]
    fn a_window_docks_in_logical_pixels() {
        let display = |index, position, size, scale_factor, primary| DisplayInfo { index, name: None, position, size, scale_factor, refresh_rate_hz: None, primary };
        let displays = [display(0, (0, 0), (3024, 1964), 2., true), display(1, (1512, 0), (1920, 1080), 1., false)];
        let mut bounds = WindowBounds::new(2000, 1400);
        bounds.position = Some((100, 60));
        let dock = dock_of(&bounds, &displays, Some(0));
        assert_eq!(dock.tod, Rect::new(50., 30., 1000., 700.));
        assert_eq!(dock.work_areas, [Rect::new(0., 0., 1512., 982.), Rect::new(1512., 0., 1920., 1080.)]);
        assert_eq!(dock.scale_factor, 2.);
    }
}
