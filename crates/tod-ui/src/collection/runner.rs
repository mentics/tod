//! A task's runner actions (`doc/redesign/panel-types.md`, "Runner actions"):
//! one popup, opened from the inspector's split button, a row's menu and the
//! palette, that lists what is offered, asks before anything is removed, and
//! shows the work and what came of it. Only shows and asks: what is offered,
//! what a choice would do and doing it are `tod_core::runner_actions`',
//! reached through [`Ops`] off the UI thread.

use super::{
    SavedCollection, Slot,
    draft::{self, Pending},
    inspect_more,
};
use std::{
    cell::Cell,
    collections::BTreeMap,
    rc::Rc,
};
use tod_core::defer::DeferFor;
use tod_core::runner_actions::{Act, Board, Confirm, Deferring, defer_choices};
use tod_core::runner_operator::Verb;
use uuid::Uuid;
use zgx::{
    compose::prelude::*,
    input::{EventPhase, InputEvent, Key, PointerButton},
    reactive::Signal,
    theme::tok,
};

/// Says what the work is doing now.
pub(crate) type Progress = tokio::sync::mpsc::UnboundedSender<String>;

/// How the popup reaches the data root.
#[derive(Clone)]
pub(crate) struct Ops {
    pub load: Rc<dyn Fn(Uuid) -> Pending<Board>>,
    pub confirm: Rc<dyn Fn(Uuid, Verb, Option<String>) -> Pending<Confirm>>,
    /// Does it, and says what was done.
    pub act: Rc<dyn Fn(Uuid, Act, Progress) -> Pending<String>>,
    /// The window's files dialog: removes what a migration leaves, then goes on.
    pub remove: Rc<dyn Fn(Confirm, Box<dyn FnOnce()>)>,
}

/// How the popup reaches the window.
#[derive(Clone)]
pub(crate) struct Host {
    pub show: Rc<dyn Fn()>,
    pub hide: Rc<dyn Fn()>,
    pub shown: Rc<dyn Fn() -> bool>,
    pub toast: Rc<dyn Fn(String)>,
}

/// The palette's runner commands: id, label, other words, and what it does.
/// Each says why when the task's state does not offer it.
pub(crate) const PALETTE: &[(&str, &str, &str, Asked)] = &[
    ("runner-menu", "Runner actions…", "run agent menu", Asked::Menu),
    ("runner-start", "Start runner", "run begin agent", Asked::Do(Verb::Start)),
    ("resume", "Resume runner", "continue", Asked::Do(Verb::Resume)),
    ("runner-resume-fresh-budget", "Resume runner with a fresh budget", "continue renew limit", Asked::Do(Verb::ResumeFreshBudget)),
    ("runner-run-fresh", "Run with a new session", "fresh restart agent", Asked::Do(Verb::RunFresh)),
    ("runner-stop", "Stop runner now", "halt cancel kill", Asked::Do(Verb::StopNow)),
    ("runner-check-now", "Check gate now", "criteria advance", Asked::Do(Verb::CheckNow)),
    ("runner-rerun-phase", "Rerun this phase", "again repeat", Asked::Do(Verb::RerunPhase)),
    ("runner-migrate", "Migrate to another location…", "move files worktree sandbox", Asked::Do(Verb::Migrate)),
    ("runner-reset-environment", "Reset environment…", "repair files worktree sandbox", Asked::Do(Verb::ResetEnvironment)),
    ("runner-update-workspace", "Update workspace to main", "fast forward pull", Asked::Do(Verb::UpdateWorkspace)),
    ("runner-delete-sandbox", "Delete sandbox…", "remove cloud", Asked::Do(Verb::DeleteSandbox)),
    ("runner-delete-sandbox-anyway", "Delete sandbox without a checkpoint…", "remove cloud discard", Asked::Do(Verb::DeleteSandboxAnyway)),
    ("runner-sync-now", "Sync sandbox now", "cloud refresh", Asked::Do(Verb::SyncNow)),
    ("runner-adopt-sandbox", "Adopt existing sandbox", "cloud attach", Asked::Do(Verb::AdoptSandbox)),
    ("defer", "Defer task…", "snooze later postpone pause", Asked::Defer),
    ("bring-back", "Bring back deferred task", "undefer wake", Asked::BringBack),
];

/// What a palette command asks of the popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asked {
    Menu,
    Do(Verb),
    Defer,
    BringBack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Page {
    Menu,
    Locations,
    Defer,
    /// What the choice would do is being read.
    Asking,
    Confirm { verb: Verb, location: Option<String>, asked: Confirm },
    /// It cannot be done, and why.
    Refused(String),
    /// It is being done; [`Status`] says how it goes.
    Working,
}

#[derive(Clone, Debug, PartialEq)]
struct Popup {
    node: Uuid,
    title: String,
    /// Where it was opened, in the window; none for the middle.
    at: Option<(f32, f32)>,
    page: Page,
    index: usize,
    /// A row's menu also offers what is not the runner's.
    row: bool,
    /// The item is a task, so it has runner actions.
    task: bool,
}

/// How a task's last action went, kept until the next one.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Status {
    working: bool,
    text: String,
    failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Do(Verb),
    Locations,
    Migrate(String),
    DeferPage,
    Defer(DeferFor),
    BringBack,
    /// What was asked, confirmed.
    Apply,
    Back,
    Close,
    Chat,
    Navigate,
}

/// One line of the popup the highlight can be on.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Line {
    id: String,
    label: String,
    detail: String,
    checked: bool,
    divided: bool,
    step: Step,
}

impl Line {
    fn new(id: impl Into<String>, label: impl Into<String>, step: Step) -> Self {
        Self { id: format!("runner-{}", id.into()), label: label.into(), detail: String::new(), checked: false, divided: false, step }
    }

    fn divided(mut self) -> Self {
        self.divided = true;
        self
    }
}

/// The choices of `popup`'s page.
fn lines(popup: &Popup, board: Option<&Result<Board, String>>) -> Vec<Line> {
    let board = board.and_then(|b| b.as_ref().ok());
    let close = |label: &str| Line::new("close", label, Step::Close);
    match &popup.page {
        Page::Menu => {
            let mut out = Vec::new();
            if let Some(board) = board.filter(|_| popup.task) {
                out.extend(board.offers().map(|offer| {
                    let label = if offer.confirms && !offer.label.ends_with('…') { format!("{}…", offer.label) } else { offer.label.to_string() };
                    let step = if offer.verb == Verb::Migrate { Step::Locations } else { Step::Do(offer.verb) };
                    Line::new(offer.verb.name(), label, step)
                }));
                match board.deferring {
                    Deferring::No => {}
                    Deferring::Offered => out.push(Line::new("defer", "Defer…", Step::DeferPage).divided()),
                    Deferring::Until(_) => out.push(Line::new("bring-back", "Bring back", Step::BringBack).divided()),
                }
            }
            if popup.row {
                out.push(Line::new("chat", "Chat with an agent about this", Step::Chat).divided());
                out.push(Line::new("navigate", "Navigate to…", Step::Navigate));
            }
            if out.first().is_some_and(|line| line.divided) {
                out[0].divided = false;
            }
            out
        }
        Page::Locations => {
            let mut out: Vec<Line> = board
                .into_iter()
                .flat_map(|board| &board.locations)
                .enumerate()
                .map(|(i, place)| {
                    let mut line = Line::new(format!("location-{i}"), place.name.clone(), Step::Migrate(place.id.clone()));
                    line.detail = if place.current { format!("{} · where it is now", place.about) } else { place.about.clone() };
                    line.checked = place.current;
                    line
                })
                .collect();
            out.push(Line::new("back", "Back", Step::Back).divided());
            out
        }
        Page::Defer => {
            let mut out: Vec<Line> = defer_choices()
                .into_iter()
                .enumerate()
                .map(|(i, how)| Line::new(format!("defer-{i}"), how.label(), Step::Defer(how)))
                .collect();
            out.push(Line::new("back", "Back", Step::Back).divided());
            out
        }
        Page::Asking => vec![close("Cancel")],
        Page::Confirm { asked, .. } => vec![Line::new("apply", asked.apply, Step::Apply), close("Cancel")],
        Page::Refused(_) => vec![close("Close")],
        Page::Working => vec![close("Close")],
    }
}

/// Where the highlight starts: on Cancel when something is confirmed, so
/// Enter pressed twice removes nothing.
fn first_index(page: &Page) -> usize {
    usize::from(matches!(page, Page::Confirm { .. }))
}

/// "until 09:00 on Tue 22 Dec".
fn until(at: Option<i64>) -> String {
    match at.and_then(chrono::DateTime::from_timestamp_millis) {
        Some(at) => format!("until {}", at.with_timezone(&chrono::Local).format("%H:%M on %a %-d %b")),
        None => "with no end".into(),
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The popup and every task's runner state, shared by the window.
#[derive(Clone)]
pub(crate) struct Shared {
    popup: Signal<Option<Popup>>,
    boards: Signal<BTreeMap<Uuid, Result<Board, String>>>,
    status: Signal<BTreeMap<Uuid, Status>>,
    ops: Ops,
    host: Host,
    navigate: Rc<dyn Fn(String)>,
    /// Told apart from an answer to an earlier question.
    asked: Rc<Cell<u64>>,
    saved: Rc<SavedCollection>,
}

impl Shared {
    pub fn new(saved: Rc<SavedCollection>, ops: Ops, host: Host, navigate: Rc<dyn Fn(String)>) -> Self {
        let runtime = saved.runtime.clone();
        Self {
            popup: runtime.signal(None),
            boards: runtime.signal(BTreeMap::new()),
            status: runtime.signal(BTreeMap::new()),
            ops,
            host,
            navigate,
            asked: Default::default(),
            saved,
        }
    }

    /// Runs `then` with what `pending` gives: at once when it is already done.
    fn when<T: 'static>(&self, pending: Pending<T>, then: impl FnOnce(&Self, Result<T, String>) + 'static) {
        match draft::now(pending) {
            Ok(result) => then(self, result),
            Err(pending) => {
                let shared = self.clone();
                self.saved.tasks.spawn(async move {
                    let result = pending.await;
                    then(&shared, result);
                });
            }
        }
    }

    fn load(&self, node: Uuid) {
        self.when((self.ops.load)(node), move |shared, read| {
            if shared.boards.with_untracked(|boards| boards.get(&node) != Some(&read)) {
                shared.boards.update(|boards| {
                    boards.insert(node, read);
                });
            }
        });
    }

    fn title_of(&self, node: Uuid) -> (String, bool) {
        let id = node.to_string();
        self.saved.items.with_untracked(|items| {
            items
                .iter()
                .find(|item| item.id.as_ref() == id)
                .map_or_else(|| ("This task".to_string(), true), |item| (item.name.to_string(), is_task(item)))
        })
    }

    fn open(&self, node: Uuid, page: Page, at: Option<(f32, f32)>, row: bool) {
        let (title, task) = self.title_of(node);
        let index = first_index(&page);
        self.asked.set(self.asked.get() + 1);
        self.popup.set(Some(Popup { node, title, at, page, index, row, task }));
        if task {
            self.load(node);
        }
        (self.host.show)();
    }

    /// The menu of a list row, at the pointer (or in the middle, from a key).
    pub fn open_row(&self, item: &str, at: Option<(f32, f32)>) {
        if let Ok(node) = item.parse() {
            self.open(node, Page::Menu, at, true);
        }
    }

    /// A palette command on `item`. False when it is not one of these.
    pub fn command(&self, command: &str, item: &str) -> Result<bool, String> {
        let Some((.., asked)) = PALETTE.iter().find(|(id, ..)| *id == command) else { return Ok(false) };
        let node: Uuid = item.parse().map_err(|_| "Only a task has runner actions.".to_string())?;
        match asked {
            Asked::Menu => self.open(node, Page::Menu, None, false),
            Asked::Defer => self.open(node, Page::Defer, None, false),
            Asked::Do(Verb::Migrate) => self.open(node, Page::Locations, None, false),
            Asked::Do(verb) => self.choose(node, *verb, None),
            Asked::BringBack => self.act(node, Act::BringBack),
        }
        Ok(true)
    }

    fn turn(&self, page: Page) {
        self.asked.set(self.asked.get() + 1);
        self.popup.update(|popup| {
            if let Some(popup) = popup {
                popup.index = first_index(&page);
                popup.page = page;
            }
        });
    }

    /// `verb` on `node`: asked about first when it removes something.
    fn choose(&self, node: Uuid, verb: Verb, location: Option<String>) {
        if !tod_core::runner_actions::confirms(verb) {
            return self.act(node, Act::Run { verb, stop: false });
        }
        let open = self.popup.with_untracked(|p| p.as_ref().is_some_and(|p| p.node == node)) && (self.host.shown)();
        if open {
            self.turn(Page::Asking);
        } else {
            self.open(node, Page::Asking, None, false);
        }
        let turn = self.asked.get();
        self.when((self.ops.confirm)(node, verb, location.clone()), move |shared, asked| {
            if shared.asked.get() != turn {
                return;
            }
            let asked = match asked {
                // Files to remove have their own dialog, with what to do about
                // uncommitted work in them.
                Ok(asked) if !asked.affected.is_empty() => {
                    let Some(location) = location else { return shared.turn(Page::Refused("Choose the location to migrate to.".into())) };
                    let left_sandbox = asked.affected.iter().any(|a| a.location.sandbox().is_some());
                    let then = shared.clone();
                    shared.close();
                    return (shared.ops.remove)(asked, Box::new(move || then.act(node, Act::Migrate { location, left_sandbox })));
                }
                asked => asked,
            };
            shared.turn(match asked {
                Ok(asked) => Page::Confirm { verb, location, asked },
                Err(why) => Page::Refused(why),
            });
        });
    }

    fn say(&self, node: Uuid, status: Status) {
        self.status.update(|all| {
            all.insert(node, status);
        });
    }

    /// Do `act`. The popup, when it is open on the task, follows it; so does
    /// the task's inspector.
    fn act(&self, node: Uuid, act: Act) {
        self.act_then(node, act, |_| ());
    }

    /// [`Self::act`], and `next` once it has succeeded.
    fn act_then(&self, node: Uuid, act: Act, next: impl FnOnce(&Self) + 'static) {
        if self.status.with_untracked(|all| all.get(&node).is_some_and(|s| s.working)) {
            (self.host.toast)("This task's last action is still being done.".into());
            return;
        }
        self.say(node, Status { working: true, text: working_text(&act).into(), failed: false });
        if (self.host.shown)() {
            self.turn(Page::Working);
        }
        let (progress, mut said) = tokio::sync::mpsc::unbounded_channel();
        let pending = (self.ops.act)(node, act, progress);
        let follow = self.clone();
        self.when(pending, move |shared, result| {
            let went = result.is_ok();
            shared.finished(node, result);
            if went {
                next(shared);
            }
        });
        self.saved.tasks.spawn(async move {
            while let Some(text) = said.recv().await {
                if follow.status.with_untracked(|all| all.get(&node).is_some_and(|s| s.working)) {
                    follow.say(node, Status { working: true, text, failed: false });
                }
            }
        });
    }

    fn finished(&self, node: Uuid, result: Result<String, String>) {
        let failed = result.is_err();
        let text = result.unwrap_or_else(|error| error);
        self.say(node, Status { working: false, text: text.clone(), failed });
        self.load(node);
        let following = (self.host.shown)()
            && self.popup.with_untracked(|p| p.as_ref().is_some_and(|p| p.node == node && p.page == Page::Working));
        match (following, failed) {
            (true, true) => return self.turn(Page::Refused(text)),
            (true, false) => (self.host.hide)(),
            (false, _) => {}
        }
        let (title, _) = self.title_of(node);
        (self.host.toast)(format!("{title}: {text}"));
    }

    fn step(&self, step: Step) {
        let Some(popup) = self.popup.with_untracked(Clone::clone) else { return };
        let node = popup.node;
        match step {
            Step::Do(verb) => self.choose(node, verb, None),
            Step::Locations => self.turn(Page::Locations),
            Step::Migrate(location) => self.choose(node, Verb::Migrate, Some(location)),
            Step::DeferPage => self.turn(Page::Defer),
            Step::Defer(how) => self.act(node, Act::Defer(how)),
            Step::BringBack => self.act(node, Act::BringBack),
            Step::Apply => {
                if let Page::Confirm { verb, location, asked } = popup.page {
                    match (verb, location) {
                        (Verb::Migrate, Some(location)) if asked.stop => {
                            self.act_then(node, Act::Stop, move |shared| shared.choose(node, Verb::Migrate, Some(location)));
                        }
                        (Verb::Migrate, Some(location)) => self.act(node, Act::Migrate { location, left_sandbox: false }),
                        _ => self.act(node, Act::Run { verb, stop: asked.stop }),
                    }
                }
            }
            Step::Back => self.turn(Page::Menu),
            Step::Close => self.close(),
            Step::Chat => {
                self.close();
                if let Some(discuss) = self.saved.discuss_hook() {
                    discuss(&node.to_string());
                }
            }
            Step::Navigate => {
                self.close();
                (self.navigate)(node.to_string());
            }
        }
    }

    fn close(&self) {
        self.asked.set(self.asked.get() + 1);
        (self.host.hide)();
    }

    fn lines(&self) -> Vec<Line> {
        self.popup.with(|popup| {
            popup.as_ref().map(|popup| self.boards.with(|boards| lines(popup, boards.get(&popup.node)))).unwrap_or_default()
        })
    }

    /// A key while the popup is open: it has the keyboard to itself.
    pub fn key(&self, key: &Key) {
        let lines = self.lines();
        let index = self.popup.with_untracked(|p| p.as_ref().map_or(0, |p| p.index)).min(lines.len().saturating_sub(1));
        let highlight = |index: usize| {
            self.popup.update(|popup| {
                if let Some(popup) = popup {
                    popup.index = index;
                }
            });
        };
        match key {
            Key::ArrowDown if !lines.is_empty() => highlight((index + 1) % lines.len()),
            Key::ArrowUp if !lines.is_empty() => highlight((index + lines.len() - 1) % lines.len()),
            Key::Enter => {
                if let Some(line) = lines.get(index) {
                    self.step(line.step.clone());
                }
            }
            Key::Escape => self.close(),
            _ => {}
        }
    }

    /// The popup, over the window's slots (`area`, in the window).
    pub fn view(&self, area: Option<zgx::scene::Rect>) -> View {
        let (outside, shared, read) = (self.clone(), self.clone(), self.popup.clone());
        overlay()
            // A press here leaves focus where it is: a row that had it and went
            // would hand it to the inspector's last control, scrolling there.
            .focus_on_press(false)
            .absolute()
            .top(0.)
            .left(0.)
            .right(0.)
            .bottom(0.)
            .child(div().id("runner-outside").absolute().top(0.).left(0.).right(0.).bottom(0.).on_event(move |event| {
                if event.phase != EventPhase::Capture && matches!(event.event, InputEvent::PointerDown { .. }) {
                    outside.close();
                    event.prevent_default();
                }
            }))
            .child(switch_or_none(
                move || read.with(|popup| popup.as_ref().map(|p| (p.node, p.page.clone(), p.at))),
                move |shown, _| {
                    let (node, page, at) = shown?;
                    Some(shared.panel(node, &page, at, area))
                },
            ))
    }

    fn panel(&self, node: Uuid, page: &Page, at: Option<(f32, f32)>, area: Option<zgx::scene::Rect>) -> View {
        let t = crate::theme::theme();
        let menu = matches!(page, Page::Menu | Page::Locations | Page::Defer);
        let width = if menu { 300. } else { 440. };
        let title = self.popup.with_untracked(|p| p.as_ref().map(|p| p.title.clone()).unwrap_or_default());
        let small = |line: String, id: &str| {
            text(line).id(id.to_string()).selectable(true).px(8.).text_size(crate::theme::TEXT_SM).text_wrap(true).text_color(tok::TEXT_SECONDARY)
        };
        let mut list = column().id("runner-popup").w(width).p(if menu { 6. } else { 12. }).gap(if menu { 2. } else { 6. });
        let heading = match page {
            Page::Locations => format!("Migrate {title} to"),
            Page::Defer => format!("Defer {title} for"),
            Page::Confirm { asked, .. } => asked.question.clone(),
            Page::Refused(_) => "Nothing more was done".into(),
            _ => title.clone(),
        };
        list = list.child(
            text(heading).id("runner-title").px(8.).py(4.).text_size(crate::theme::TEXT_SM).font_weight(600).text_wrap(!menu).text_overflow(TextOverflow::Ellipsis),
        );
        match page {
            Page::Menu => list = list.child(self.state_line(node)),
            Page::Confirm { asked, .. } => {
                list = list.child(small(title, "runner-subject"));
                for (i, line) in asked.impact.iter().enumerate() {
                    list = list.child(small(line.clone(), &format!("runner-impact-{i}")));
                }
            }
            Page::Refused(why) => list = list.child(small(why.clone(), "runner-refused").text_color(tok::DANGER)),
            Page::Asking => list = list.child(small("Checking what this would do…".into(), "runner-asking")),
            Page::Working => list = list.child(self.status_line(node, "runner-working")),
            Page::Locations | Page::Defer => {}
        }
        let (read, step) = (self.clone(), self.clone());
        let runtime = self.saved.runtime.clone();
        list = list.child(
            crate::list::rows(
                &runtime,
                move || read.lines().into_iter().enumerate().map(|(i, line)| (line.id.clone(), (i, line))).collect(),
                move |id: String, (i, line): (usize, Line)| {
                    let (shared, chosen) = (step.clone(), step.popup.clone());
                    let run = line.step.clone();
                    let label = if line.checked { format!("✓ {}", line.label) } else { line.label.clone() };
                    let mut item = crate::shell::view::menu_item(label).id(id).accessible_label(line.label.clone()).on_click(move || shared.step(run.clone()));
                    if !line.detail.is_empty() {
                        item = item.child(
                            text(line.detail)
                                .min_w(0.)
                                .max_w(170.)
                                .text_overflow(TextOverflow::Ellipsis)
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY),
                        );
                    }
                    let item = item.reactive_style(move || {
                        let on = chosen.with(|p| p.as_ref().is_some_and(|p| p.index == i));
                        if on { Styles::new().bg(rgba(crate::theme::theme().hover)) } else { Styles::new() }
                    });
                    if !line.divided {
                        return item;
                    }
                    column().w_full().child(div().w_full().h(1.).my(4.).bg(rgba(crate::theme::theme().border))).child(item)
                },
            )
            .flex_col()
            .w_full()
            .gap(2.),
        );
        let panel = column()
            .rounded(crate::theme::RADIUS_LG)
            .border(1.)
            .border_color(rgba(t.border_strong))
            .bg(rgba(t.menu))
            .child(list);
        // A menu opens where it was asked for, moved in to fit the window; a
        // question, and what a key or the palette opened, is in the middle.
        match (at, area) {
            (Some((x, y)), Some(area)) if menu => {
                let tall = 80. + 34. * self.lines().len() as f32;
                let left = (x - area.x).min(area.width - width - 8.).max(4.);
                let top = (y - area.y).min(area.height - tall).max(4.);
                panel.absolute().left(left).top(top)
            }
            _ => column()
                .absolute()
                .top(0.)
                .left(0.)
                .right(0.)
                .bottom(0.)
                .items_center()
                .justify_center()
                .pointer_events(false)
                .child(panel.relative().pointer_events(true)),
        }
    }

    /// "Stopped · this machine", or why it cannot be said; then how the last
    /// action went, if it failed.
    fn state_line(&self, node: Uuid) -> View {
        let (popup, boards) = (self.popup.clone(), self.boards.clone());
        column()
            .w_full()
            .child(switch_or_none(
                move || popup.with(|p| p.as_ref().is_some_and(|p| p.task)).then(|| boards.with(|all| all.get(&node).cloned())),
                move |read, _| {
                    let (line, failed) = match read? {
                        None => ("Reading its runner…".into(), false),
                        Some(Ok(board)) => (format!("{} · {}", capitalized(&board.run), board.runs_on), false),
                        Some(Err(why)) => (why, true),
                    };
                    Some(
                        text(line)
                            .id("runner-state")
                            .selectable(true)
                            .px(8.)
                            .pb(4.)
                            .text_size(crate::theme::TEXT_XS)
                            .text_wrap(true)
                            .text_color(if failed { tok::DANGER } else { tok::TEXT_TERTIARY }),
                    )
                },
            ))
            .child(self.status_line(node, "runner-last"))
    }

    fn status_line(&self, node: Uuid, id: &str) -> View {
        let (status, id) = (self.status.clone(), id.to_string());
        switch_or_none(
            move || status.with(|all| all.get(&node).cloned()),
            move |status, _| {
                status.map(|status| {
                    text(status.text)
                        .id(id.clone())
                        .selectable(true)
                        .px(8.)
                        .text_size(crate::theme::TEXT_XS)
                        .text_wrap(true)
                        .text_color(if status.failed { tok::DANGER } else { tok::TEXT_SECONDARY })
                })
            },
        )
    }

    /// The inspector's Runner section: how the run stands, the action its
    /// state calls for, and the rest behind the arrow.
    pub fn section(&self, slot: Slot, node: Uuid) -> View {
        let (watch, items) = (self.clone(), self.saved.items.clone());
        let effect = self.saved.runtime.effect(move || {
            items.with(|_| ());
            watch.load(node);
        });
        let (shared, boards, status) = (self.clone(), self.boards.clone(), self.status.clone());
        column().w_full().on_mount(move |mounted| mounted.retain(effect)).child(switch_or_none(
            move || {
                let working = status.with(|all| all.get(&node).is_some_and(|s| s.working));
                boards.with(|all| all.get(&node).cloned()).map(|board| (board, working))
            },
            move |read, _| {
                let (read, working) = read?;
                let body = column().w_full().gap(4.);
                let body = match read {
                    Err(why) => body.child(
                        text(why)
                            .id(slot.id("runner-error"))
                            .selectable(true)
                            .text_size(crate::theme::TEXT_XS)
                            .text_wrap(true)
                            .text_color(tok::DANGER),
                    ),
                    Ok(board) if board.offers().next().is_none() && board.deferring == Deferring::No => return None,
                    Ok(board) => body
                        .child(
                            text(format!("{} · {}", capitalized(&board.run), board.runs_on))
                                .id(slot.id("runner-run"))
                                .selectable(true)
                                .text_size(crate::theme::TEXT_SM),
                        )
                        .child(shared.buttons(slot, node, &board, working)),
                };
                Some(column().w_full().gap(2.).child(inspect_more::label("Runner")).child(body.child(shared.status_line(node, &slot.id("runner-status")))))
            },
        ))
    }

    fn buttons(&self, slot: Slot, node: Uuid, board: &Board, working: bool) -> View {
        let control = |label: String, id: &str| {
            button()
                .id(slot.id(id))
                .accessible_label(label.clone())
                .h(crate::theme::CONTROL_HEIGHT_SM + 6.)
                .px(10.)
                .rounded(crate::theme::RADIUS_MD)
                .items_center()
                .bg(tok::BUTTON_BG)
                .hover(|style| style.bg(tok::BUTTON_HOVER))
                .child(text(label).text_size(crate::theme::TEXT_SM))
        };
        let mut line = row().w_full().gap(6.).items_center().flex_wrap();
        if let Some(offer) = board.default.as_ref().filter(|_| !working) {
            let (shared, verb) = (self.clone(), offer.verb);
            line = line.child(control(offer.label.into(), "runner-default").on_click(move || shared.choose(node, verb, None)));
        }
        if !board.entries.is_empty() {
            let at = Rc::new(Cell::new(None));
            let (press, shared) = (at.clone(), self.clone());
            line = line.child(
                button()
                    .id(slot.id("runner-more"))
                    .accessible_label("More runner actions")
                    .h(crate::theme::CONTROL_HEIGHT_SM + 6.)
                    .px(6.)
                    .rounded(crate::theme::RADIUS_MD)
                    .items_center()
                    .bg(tok::BUTTON_BG)
                    .hover(|style| style.bg(tok::BUTTON_HOVER))
                    .child(crate::icons::icon("alt-arrow-down", 14.))
                    .on_event(move |event| {
                        if let InputEvent::PointerDown { x, y, button: PointerButton::Primary } = event.event {
                            press.set(Some((x, y)));
                        }
                    })
                    .on_click(move || shared.open(node, Page::Menu, at.take(), false))
                    .tooltip(zgx::compose::Tooltip::from("More runner actions")),
            );
        }
        match board.deferring {
            Deferring::No => line,
            Deferring::Offered => {
                let shared = self.clone();
                line.child(control("Defer…".into(), "runner-defer").on_click(move || shared.open(node, Page::Defer, None, false)))
            }
            Deferring::Until(at) => {
                let shared = self.clone();
                line.child(control("Bring back".into(), "runner-bring-back").on_click(move || shared.act(node, Act::BringBack))).child(
                    text(format!("Deferred {}", until(at)))
                        .id(slot.id("runner-deferred"))
                        .selectable(true)
                        .text_size(crate::theme::TEXT_XS)
                        .text_color(tok::TEXT_TERTIARY),
                )
            }
        }
    }
}

/// Whether `item` is a task, which has runner actions.
pub(super) fn is_task(item: &super::Item) -> bool {
    item.kind == "Task" && item.id.parse::<Uuid>().is_ok()
}

/// What is said until the work says more.
fn working_text(act: &Act) -> &'static str {
    match act {
        Act::Defer(_) => "Deferring…",
        Act::BringBack => "Bringing it back…",
        Act::Stop => "Stopping…",
        Act::Migrate { .. } => "Migrating…",
        Act::Run { verb, stop } => match (verb, stop) {
            (Verb::StopNow, _) => "Stopping…",
            (Verb::CheckNow, _) => "Checking the gate…",
            (Verb::ResetEnvironment, _) => "Setting the environment up again…",
            (Verb::UpdateWorkspace, _) => "Updating the workspace to the latest main…",
            (Verb::DeleteSandbox | Verb::DeleteSandboxAnyway, true) => "Stopping, then deleting the sandbox…",
            (Verb::DeleteSandbox | Verb::DeleteSandboxAnyway, _) => "Deleting the sandbox…",
            (Verb::SyncNow, _) => "Syncing…",
            (Verb::AdoptSandbox, _) => "Adopting the existing sandbox…",
            _ => "Starting the run…",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_core::runner_actions::{Offer, Target};

    fn offer(verb: Verb, label: &'static str) -> Offer {
        Offer { verb, label, confirms: tod_core::runner_actions::confirms(verb) }
    }

    fn board() -> Board {
        Board {
            run: "stopped".into(),
            active: false,
            runs_on: "this machine".into(),
            default: Some(offer(Verb::Resume, "Resume")),
            entries: vec![offer(Verb::Migrate, "Migrate to…"), offer(Verb::ResetEnvironment, "Reset environment")],
            locations: vec![
                Target { id: "a".into(), name: "A".into(), about: "a worktree".into(), current: true },
                Target { id: "b".into(), name: "B".into(), about: "a sandbox".into(), current: false },
            ],
            deferring: Deferring::Offered,
        }
    }

    fn popup(page: Page, row: bool) -> Popup {
        Popup { node: Uuid::nil(), title: "T".into(), at: None, page, index: 0, row, task: true }
    }

    fn labels(popup: &Popup, board: Option<&Result<Board, String>>) -> Vec<String> {
        lines(popup, board).into_iter().map(|l| l.label).collect()
    }

    #[test]
    fn the_menu_lists_what_is_offered_and_marks_what_asks_first() {
        let read = Ok(board());
        assert_eq!(labels(&popup(Page::Menu, false), Some(&read)), ["Resume", "Migrate to…", "Reset environment…", "Defer…"]);
        let row = labels(&popup(Page::Menu, true), Some(&read));
        assert_eq!(row[4..], ["Chat with an agent about this", "Navigate to…"]);
    }

    #[test]
    fn an_unread_or_unreadable_runner_leaves_only_the_rows_own_choices() {
        let failed = Err("no daemon".to_string());
        assert!(labels(&popup(Page::Menu, false), Some(&failed)).is_empty());
        let rows = lines(&popup(Page::Menu, true), None);
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].divided, "nothing above it to divide from");
    }

    #[test]
    fn a_confirmation_starts_on_cancel() {
        let asked = Confirm { question: "?".into(), impact: vec![], apply: "Reset environment", stop: false, affected: vec![] };
        let page = Page::Confirm { verb: Verb::ResetEnvironment, location: None, asked };
        let choices = lines(&popup(page.clone(), false), None);
        assert_eq!(choices[first_index(&page)].step, Step::Close);
        assert_eq!(choices[0].label, "Reset environment");
    }

    #[test]
    fn locations_mark_the_current_one_and_deferring_always_has_an_end() {
        let read = Ok(board());
        let places = lines(&popup(Page::Locations, false), Some(&read));
        assert!(places[0].checked && places[0].detail.ends_with("where it is now"));
        assert!(!places[1].checked);
        let lengths = lines(&popup(Page::Defer, false), Some(&read));
        assert!(lengths.iter().all(|l| l.step != Step::Defer(DeferFor::UntilReturned)));
        assert!(lengths.len() > 2);
    }

    #[test]
    fn no_palette_command_pauses() {
        assert!(PALETTE.iter().all(|(.., asked)| *asked != Asked::Do(Verb::Pause)));
        let every = Verb::ALL.iter().filter(|v| **v != Verb::Pause);
        for verb in every {
            assert!(PALETTE.iter().any(|(.., asked)| *asked == Asked::Do(*verb)), "{} has no command", verb.name());
        }
    }
}
