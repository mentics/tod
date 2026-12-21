//! The Shepherd panel (`doc/redesign/supervision.md`, REQ-SHEPHERD-01): the
//! stalled tasks `tod-agentd`'s Shepherd holds, by group, and what it is doing
//! with each. The panel only shows and steers; the work is the daemon's
//! (`tod_core::shepherd`), and its state is in the data root
//! (`tod_store::shepherd`), reached through [`ShepherdOps`] off the UI thread.

use super::{Slot, control, draft::{self, Pending}, SavedCollection};
use std::{cell::RefCell, rc::Rc, sync::Arc};
use zgx::{
    compose::prelude::*,
    input::{EventPhase, InputEvent, Key},
    reactive::Signal,
};

/// The groups, in the order shown, as the store names them
/// (`tod_store::shepherd::GROUPS`) and as the panel says them.
pub(crate) const GROUPS: [(&str, &str); 7] = [
    ("shepherding", "Shepherding"),
    ("up_next", "Up next"),
    ("moving", "Moving again"),
    ("waiting_fix", "Waiting on a tod fix"),
    ("handed", "Handed to you"),
    ("left", "Left to you"),
    ("finished", "Finished"),
];
pub(crate) const UP_NEXT: &str = "up_next";
pub(crate) const LEFT: &str = "left";
pub(crate) const SHEPHERDING: &str = "shepherding";

fn label(group: &str) -> &str {
    GROUPS.iter().find(|(key, _)| *key == group).map_or(group, |(_, label)| label)
}

/// One task the Shepherd holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Held {
    pub id: Arc<str>,
    pub group: String,
    pub why: String,
    pub step: String,
    pub attempts: i64,
    pub first: bool,
}

/// A cause in tod the Shepherd recorded, and the tasks it holds up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fix {
    pub summary: String,
    pub status: String,
    pub applied_ref: String,
    pub tasks: Vec<Arc<str>>,
    /// The lessons behind it.
    pub lessons: Vec<String>,
}

/// The problems' group, after the task groups.
const FIXES: &str = "fixes";
/// What the user marking a problem fixed records as what fixed it.
pub(crate) const BY_USER: &str = "marked fixed by the user";

/// The problem `item` (a lesson item) belongs to, and the board it is on.
fn problem_of(board: Option<&Board>, item: &str) -> Option<(Fix, Board)> {
    let lesson = item.strip_prefix("lesson:")?;
    let board = board?;
    let fix = board.fixes.iter().find(|fix| fix.lessons.iter().any(|l| l == lesson))?;
    Some((fix.clone(), board.clone()))
}

impl Fix {
    /// Where the fix stands, in words.
    pub fn stage(&self) -> String {
        match self.status.as_str() {
            "new" => "Not fixed".into(),
            "grouped" => "Being fixed".into(),
            "applied" if self.applied_ref.is_empty() => "Fixed".into(),
            "applied" if self.applied_ref == BY_USER => "Marked fixed".into(),
            "applied" => format!("Fixed in {}", self.applied_ref),
            "declined" => "Dismissed".into(),
            other => other.into(),
        }
    }

    /// Still to be fixed or dismissed.
    pub fn open(&self) -> bool {
        matches!(self.status.as_str(), "new" | "grouped")
    }

    /// Its row's key in the panel.
    fn key(&self) -> Arc<str> {
        format!("fix:{}", self.lessons.first().map_or(self.summary.as_str(), String::as_str)).into()
    }

    /// Its icon, saying where the fix stands.
    fn icon(&self) -> &'static str {
        match self.status.as_str() {
            "applied" => "check",
            "declined" => "close-circle",
            "grouped" => "clock-circle",
            _ => "danger-triangle",
        }
    }
}

/// What the Shepherd is: off, running or paused, its limits, the run so far,
/// what it holds, and the causes in tod it recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Board {
    pub enabled: bool,
    pub paused: bool,
    pub slots: i64,
    pub day_limit_usd: i64,
    /// Tasks it got moving in this run, and what its tasks spent (millionths of a dollar).
    pub moved: i64,
    pub micros: u64,
    pub tasks: Vec<Held>,
    pub fixes: Vec<Fix>,
    /// Settings › Shepherding › Let an agent try first: tod's triage
    /// (`lifecycle.triage`, `doc/lifecycle/triage.md`).
    pub triage: bool,
    /// The saved collection it takes tasks from; none is every stalled task.
    pub source: Option<String>,
}

impl Default for Board {
    fn default() -> Self {
        Board {
            enabled: false,
            paused: false,
            slots: 3,
            day_limit_usd: 40,
            moved: 0,
            micros: 0,
            tasks: Vec::new(),
            fixes: Vec::new(),
            triage: true,
            source: None,
        }
    }
}

impl Board {
    pub fn status(&self) -> &'static str {
        match (self.enabled, self.paused) {
            (false, _) => "Off",
            (true, true) => "Paused",
            (true, false) => "Running",
        }
    }

    /// Every task in the order shown: by group, then as the store keeps them.
    pub fn ordered(&self) -> Vec<Held> {
        let rank = |group: &str| GROUPS.iter().position(|(key, _)| *key == group).unwrap_or(GROUPS.len());
        let mut out = self.tasks.clone();
        out.sort_by_key(|task| rank(&task.group));
        out
    }
}

/// What the user asks of the Shepherd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Enable(bool),
    Pause(bool),
    Next(String),
    NotNext(String),
    Leave(String),
    GiveBack(String),
    /// Tasks at once, and the day's limit per task in dollars.
    Limits(i64, i64),
    /// Let an agent try first (tod's triage).
    Triage(bool),
    /// Take tasks only from this saved collection, or every stalled task.
    Source(Option<String>),
    /// A problem in tod is fixed (its lessons), and taking that back.
    Fixed(Vec<String>),
    Unfixed(Vec<String>),
    /// Do not fix a problem, and taking that back.
    Dismiss(Vec<String>),
    Reopen(Vec<String>),
}

impl Act {
    /// What undoes it, given the board before, and what to call it.
    fn inverse(&self, before: &Board) -> (Act, String) {
        match self {
            Act::Enable(on) => (Act::Enable(!on), if *on { "Turned the Shepherd on" } else { "Turned the Shepherd off" }.into()),
            Act::Pause(paused) => (Act::Pause(!paused), if *paused { "Paused the Shepherd" } else { "Resumed the Shepherd" }.into()),
            Act::Next(id) => (Act::NotNext(id.clone()), "Did a task next".into()),
            Act::NotNext(id) => (Act::Next(id.clone()), "No longer next".into()),
            Act::Leave(id) => (Act::GiveBack(id.clone()), "Left a task to you".into()),
            Act::GiveBack(id) => (Act::Leave(id.clone()), "Gave a task back to the Shepherd".into()),
            Act::Limits(..) => (Act::Limits(before.slots, before.day_limit_usd), "Changed the Shepherd's limits".into()),
            Act::Source(_) => (Act::Source(before.source.clone()), "Changed where the Shepherd takes tasks from".into()),
            Act::Fixed(ids) => (Act::Unfixed(ids.clone()), "Marked a problem in tod fixed".into()),
            Act::Unfixed(ids) => (Act::Fixed(ids.clone()), "Took back marking a problem fixed".into()),
            Act::Dismiss(ids) => (Act::Reopen(ids.clone()), "Dismissed a problem in tod".into()),
            Act::Reopen(ids) => (Act::Dismiss(ids.clone()), "Reopened a problem in tod".into()),
            Act::Triage(on) => (Act::Triage(!on), if *on { "Let an agent try first" } else { "Stopped letting an agent try first" }.into()),
        }
    }
}

/// Where the user's own actions go so ⌘Z undoes them (REQ-UNDO-01).
pub(crate) type Recorder = Rc<std::cell::RefCell<Option<Rc<dyn Fn(crate::shell::layout::Action)>>>>;

/// How the panel reaches the data root.
#[derive(Clone)]
pub(crate) struct ShepherdOps {
    pub load: Rc<dyn Fn() -> Pending<Board>>,
    pub act: Rc<dyn Fn(Act) -> Pending<()>>,
}

/// The Shepherd's state, shared by every Shepherd panel and Settings.
#[derive(Clone)]
pub(crate) struct Shared {
    pub board: Signal<Option<Result<Board, String>>>,
    pub error: Signal<String>,
    pub busy: Signal<bool>,
    ops: Rc<std::cell::RefCell<Option<ShepherdOps>>>,
    saved: Rc<SavedCollection>,
    recorder: Recorder,
    /// Brings the inspector that follows a slot into focus (Enter).
    pub(crate) inspect: Rc<RefCell<Option<Rc<dyn Fn(crate::shell::layout::SlotId)>>>>,
    /// Settings' fields: tasks at once and the day's limit, as typed.
    slots_text: Signal<String>,
    limit_text: Signal<String>,
    watch: Rc<std::cell::RefCell<Option<zgx::reactive::Effect>>>,
}

impl Shared {
    pub fn new(saved: Rc<SavedCollection>, recorder: Recorder) -> Self {
        let runtime = saved.runtime.clone();
        let made = Self {
            recorder,
            inspect: Default::default(),
            slots_text: runtime.signal(String::new()),
            limit_text: runtime.signal(String::new()),
            board: runtime.signal(None),
            error: runtime.signal(String::new()),
            busy: runtime.signal(false),
            ops: Default::default(),
            saved,
            watch: Default::default(),
        };
        *made.saved.problem.borrow_mut() = Some(made.clone());
        made
    }

    /// Reach the data root through `ops`, and read it again whenever the
    /// data changes (the collection's items reload on every change notice).
    pub fn set_ops(&self, ops: ShepherdOps) {
        *self.ops.borrow_mut() = Some(ops);
        let shared = self.clone();
        let effect = self.saved.runtime.effect(move || {
            shared.saved.items.with(|_| ());
            shared.reload();
        });
        *self.watch.borrow_mut() = Some(effect);
    }

    pub fn reload(&self) {
        let Some(ops) = self.ops.borrow().clone() else { return };
        match draft::now((ops.load)()) {
            Ok(read) => {
                self.board.set(Some(read));
            }
            Err(pending) => {
                let shared = self.clone();
                self.saved.tasks.spawn(async move {
                    let read = pending.await;
                    shared.board.set(Some(read));
                });
            }
        }
    }

    /// The inspector's part for a lesson that is one of the problems the
    /// Shepherd recorded: where the fix stands, the tasks it stopped, and what
    /// can be done. Empty for any other item.
    pub fn problem_section(&self, slot: Slot, item: String) -> View {
        let shared = self.clone();
        let board = self.board.clone();
        switch(
            move || problem_of(board.get().and_then(Result::ok).as_ref(), &item),
            move |found, _| {
                use zgx::theme::tok;
                let Some((fix, board)) = found else { return column() };
                let names = shared.saved.items.get();
                let mut out = column()
                    .w_full()
                    .gap(2.)
                    .child(crate::collection::inspect_more::label("Problem in tod"))
                    .child(text(fix.stage()).id(slot.id("shepherd-stage")).text_size(crate::theme::TEXT_SM));
                for id in &fix.tasks {
                    let name = names.iter().find(|item| item.id == *id).map_or_else(|| id.to_string(), |item| item.name.to_string());
                    let line = match board.tasks.iter().find(|t| t.id == *id) {
                        Some(task) => format!("Stopped {name} · {}", label(&task.group)),
                        None => format!("Stopped {name}"),
                    };
                    out = out.child(text(line).w_full().text_wrap(true).text_size(12.).text_color(tok::TEXT_SECONDARY));
                }
                let button = |name: &str, words: &str, act: Act| {
                    let shared = shared.clone();
                    control(words).id(slot.id(name)).on_click(move || {
                        shared.act(act.clone());
                    })
                };
                let mut actions = row().flex_wrap().gap(8.).pt(4.);
                if fix.open() {
                    actions = actions
                        .child(button("shepherd-fixed", "Mark fixed · M", Act::Fixed(fix.lessons.clone())))
                        .child(button("shepherd-dismiss", "Dismiss · X", Act::Dismiss(fix.lessons.clone())));
                    out = out.child(actions).child(
                        text("Mark it fixed once tod no longer does this: tasks waiting for it go back Up next.")
                            .w_full()
                            .text_wrap(true)
                            .text_size(12.)
                            .text_color(tok::TEXT_TERTIARY),
                    );
                } else if fix.status == "declined" {
                    out = out.child(actions.child(button("shepherd-reopen", "Reopen · R", Act::Reopen(fix.lessons.clone()))));
                }
                out
            },
        )
    }

    /// Whether `item` is the lesson of a problem, which `problem_section` then
    /// gives its own actions.
    pub fn is_problem(&self, item: &str) -> bool {
        problem_of(self.board_now().as_ref(), item).is_some()
    }

    pub fn board_now(&self) -> Option<Board> {
        self.board.with(|board| board.as_ref().and_then(|b| b.as_ref().ok().cloned()))
    }

    /// Ask it as the user: ⌘Z undoes it. A refusal is shown, then the board
    /// is read again.
    pub fn act(&self, act: Act) -> bool {
        let Some(before) = self.board_now() else { return false };
        let (undo, label) = act.inverse(&before);
        let done = self.send(act.clone());
        if done && let Some(record) = self.recorder.borrow().clone() {
            let (back, again) = (self.clone(), self.clone());
            record(crate::shell::layout::Action {
                label,
                undo: Rc::new(move || {
                    back.send(undo.clone());
                }),
                redo: Rc::new(move || {
                    again.send(act.clone());
                }),
            });
        }
        done
    }

    /// Send `act` to the data root, not recorded for undo.
    fn send(&self, act: Act) -> bool {
        let Some(ops) = self.ops.borrow().clone() else { return false };
        if self.busy.get() {
            return true;
        }
        self.error.set(String::new());
        match draft::now((ops.act)(act)) {
            Ok(result) => self.done(result),
            Err(pending) => {
                self.busy.set(true);
                let shared = self.clone();
                self.saved.tasks.spawn(async move {
                    let result = pending.await;
                    shared.busy.set(false);
                    shared.done(result);
                });
            }
        }
        true
    }

    fn done(&self, result: Result<(), String>) {
        if let Err(error) = result {
            self.error.set(error);
        }
        self.reload();
    }

    /// P: turn it on when off, else pause or resume it.
    pub fn toggle(&self) -> bool {
        match self.board_now() {
            Some(board) if !board.enabled => self.act(Act::Enable(true)),
            Some(board) => self.act(Act::Pause(!board.paused)),
            None => false,
        }
    }

    /// Settings: the typed limits, checked and sent.
    fn apply_limits(&self, board: &Board) {
        let parse = |text: String, range: std::ops::RangeInclusive<i64>, what: &str| -> Result<i64, String> {
            let text = text.trim().to_string();
            match text.parse::<i64>() {
                Ok(n) if range.contains(&n) => Ok(n),
                _ => Err(format!("{what} must be a whole number from {} to {}.", range.start(), range.end())),
            }
        };
        let slots = parse(self.slots_text.get(), 1..=12, "Tasks at once");
        let limit = parse(self.limit_text.get(), 1..=1000, "The day's limit");
        match (slots, limit) {
            (Ok(slots), Ok(limit)) if (slots, limit) != (board.slots, board.day_limit_usd) => {
                self.act(Act::Limits(slots, limit));
            }
            (Ok(_), Ok(_)) => {}
            (Err(error), _) | (_, Err(error)) => {
                self.error.set(error);
            }
        }
    }

    /// The smoke test's typing into Settings.
    pub fn set_limits_text(&self, slots: &str, limit: &str) {
        self.slots_text.set(slots.into());
        self.limit_text.set(limit.into());
    }

    /// Settings › Shepherding: the switch that turns it on and off, and its limits.
    pub fn settings_view(&self) -> View {
        use crate::shell::settings::{card, number_field, section_block, setting_row, toggle};
        use zgx::theme::tok;
        let read = self.clone();
        let shared = self.clone();
        switch(
            move || (read.board.get(), read.error.get(), read.busy.get()),
            move |(board, error, _), _| {
                let shared = shared.clone();
                let board = match board {
                    None => return text("Reading…").text_size(crate::theme::TEXT_SM),
                    Some(Err(error)) => {
                        return text(error).id("shepherd-setting-error").text_size(crate::theme::TEXT_SM).text_color(tok::DANGER);
                    }
                    Some(Ok(board)) => board,
                };
                if shared.slots_text.with_untracked(String::is_empty) {
                    shared.slots_text.set(board.slots.to_string());
                    shared.limit_text.set(board.day_limit_usd.to_string());
                }
                let (on, triage) = (board.enabled, board.triage);
                let (enable, set_triage) = (shared.clone(), shared.clone());
                let (slots, limit) = ((shared.clone(), board.clone()), (shared.clone(), board.clone()));
                column()
                    .w_full()
                    .gap(10.)
                    .child(section_block("Shepherd", vec![card(vec![
                        setting_row(
                            "Shepherd",
                            &format!("Gets stalled tasks moving again, with no model. Now: {}.", board.status()),
                            toggle("shepherd-setting-toggle", on, move |next| {
                                enable.act(Act::Enable(next));
                            }),
                        ),
                        setting_row(
                            "Tasks at once",
                            "Most tasks shepherded at the same time, 1–12. Enter applies it.",
                            number_field("shepherd-setting-slots", "Tasks at once", shared.slots_text.clone(), "", move || {
                                slots.0.apply_limits(&slots.1);
                            }),
                        ),
                        setting_row(
                            "Set aside a task over",
                            "What it spent in the last day, 1–1000. It comes to you instead of running on.",
                            number_field("shepherd-setting-limit", "Set aside a task over", shared.limit_text.clone(), "dollars", move || {
                                limit.0.apply_limits(&limit.1);
                            }),
                        ),
                    ]).into()]))
                    .child(section_block("Blockers", vec![card(vec![setting_row(
                        "Let an agent try first",
                        "A blocker reaches you only if an agent can't clear it.",
                        toggle("shepherd-setting-triage", triage, move |next| {
                            set_triage.act(Act::Triage(next));
                        }),
                    )]).into()]))
                    .children((!error.is_empty()).then(|| {
                        text(error.clone()).id("shepherd-setting-error").text_size(crate::theme::TEXT_SM).text_color(tok::DANGER)
                    }))
            },
        )
    }
}

/// One Shepherd panel: the shared board and this panel's cursor.
#[derive(Clone)]
pub(super) struct Shepherd {
    slot: Slot,
    shared: Shared,
    cursor: Signal<(Option<Arc<str>>, usize)>,
    /// Groups closed with ←.
    folded: Signal<std::collections::BTreeSet<String>>,
    /// The closed group the cursor is on, if it is on one.
    header: Signal<Option<String>>,
    offset: Signal<f32>,
    reveal: crate::list::Reveal,
}

impl Shepherd {
    pub(super) fn new(slot: Slot, shared: Shared) -> Self {
        let runtime = shared.saved.runtime.clone();
        Self {
            slot,
            shared,
            cursor: runtime.signal((None, 0)),
            folded: runtime.signal(Default::default()),
            header: runtime.signal(None),
            offset: runtime.signal(0.),
            reveal: Default::default(),
        }
    }

    /// Put the cursor on `id`, select it (the inspector follows) and keep it in view.
    fn point_at(&self, id: &Arc<str>, index: usize) {
        self.header.set(None);
        self.cursor.set((Some(id.clone()), index));
        self.reveal.ask(id);
        // A problem is its lesson: the inspector shows that item.
        match id.strip_prefix("fix:") {
            Some(lesson) => self.shared.saved.select(self.slot, &format!("lesson:{lesson}")),
            None => self.shared.saved.select(self.slot, id),
        }
    }

    /// A click on a task's or a problem's row.
    fn click(&self, id: &Arc<str>) {
        let index = self.stops().iter().position(|(key, _)| key == id).unwrap_or(0);
        self.point_at(id, index);
    }

    /// A click on a group's heading: close it or open it.
    fn toggle_group(&self, group: &str) {
        let closed = self.folded.with(|folded| folded.contains(group));
        self.folded.update(|folded| {
            if closed {
                folded.remove(group);
            } else {
                folded.insert(group.to_string());
            }
        });
        self.header.set((!closed).then(|| group.to_string()));
    }

    /// The tasks in open groups, in order.
    fn all(&self) -> Vec<Held> {
        let folded = self.folded.get();
        self.shared
            .board_now()
            .map(|b| b.ordered())
            .unwrap_or_default()
            .into_iter()
            .filter(|task| !folded.contains(&task.group))
            .collect()
    }

    /// Every row the cursor stops on, with its group: the tasks, then the
    /// problems in tod.
    fn stops(&self) -> Vec<(Arc<str>, String)> {
        let mut out: Vec<_> = self.all().into_iter().map(|task| (task.id, task.group)).collect();
        if !self.folded.with(|folded| folded.contains(FIXES)) {
            let fixes = self.shared.board_now().map(|b| b.fixes).unwrap_or_default();
            out.extend(fixes.iter().map(|fix| (fix.key(), FIXES.to_string())));
        }
        out
    }

    /// The row the cursor is on.
    fn at(&self) -> Option<(Arc<str>, String)> {
        let stops = self.stops();
        let (id, index) = self.cursor.get();
        id.and_then(|id| stops.iter().find(|(key, _)| *key == id).cloned())
            .or_else(|| stops.get(index.min(stops.len().saturating_sub(1))).cloned())
    }

    /// ←: close the cursor's group, leaving the cursor on its header.
    fn fold(&self) -> bool {
        let Some((_, group)) = self.at().filter(|_| self.header.get().is_none()) else { return false };
        self.folded.update(|folded| {
            folded.insert(group.clone());
        });
        self.header.set(Some(group));
        true
    }

    /// →: open the closed group the cursor is on.
    fn unfold(&self) -> bool {
        let Some(group) = self.header.get() else { return false };
        self.folded.update(|folded| {
            folded.remove(&group);
        });
        self.header.set(None);
        let stops = self.stops();
        if let Some(at) = stops.iter().position(|(_, g)| *g == group) {
            self.point_at(&stops[at].0, at);
        }
        true
    }

    /// Off a closed group's header to the row before or after it.
    fn leave_header(&self, group: &str, by: isize) {
        let rank = |g: &str| GROUPS.iter().position(|(key, _)| *key == g).unwrap_or(GROUPS.len());
        let here = rank(group);
        let stops = self.stops();
        let to = if by > 0 {
            stops.iter().position(|(_, g)| rank(g) > here)
        } else {
            stops.iter().rposition(|(_, g)| rank(g) < here)
        };
        if let Some(to) = to {
            self.point_at(&stops[to].0, to);
        }
    }

    /// The task under the cursor, if it is on one.
    pub(super) fn current(&self) -> Option<Held> {
        let (id, _) = self.at()?;
        self.all().into_iter().find(|task| task.id == id)
    }

    /// The problem under the cursor, if it is on one.
    fn current_fix(&self) -> Option<Fix> {
        let (id, _) = self.at()?;
        self.shared.board_now()?.fixes.into_iter().find(|fix| fix.key() == id)
    }

    fn step(&self, by: isize) {
        if let Some(group) = self.header.get() {
            return self.leave_header(&group, by);
        }
        let stops = self.stops();
        if stops.is_empty() {
            return;
        }
        let at = self.at().and_then(|(id, _)| stops.iter().position(|(key, _)| *key == id)).unwrap_or(0);
        let to = (at as isize + by).clamp(0, stops.len() as isize - 1) as usize;
        // The task under the cursor is the selected one (REQ-FOLLOW-01).
        self.point_at(&stops[to].0, to);
    }

    /// M, X, R: mark the cursor's problem fixed, dismiss it, or reopen it.
    fn settle(&self, make: fn(Vec<String>) -> Act, from: fn(&Fix) -> bool) -> bool {
        match self.current_fix() {
            Some(fix) if from(&fix) => self.shared.act(make(fix.lessons)),
            _ => false,
        }
    }

    /// F: do this one next, or no longer next.
    fn next(&self) -> bool {
        match self.current() {
            Some(task) if task.group == UP_NEXT && task.first => self.shared.act(Act::NotNext(task.id.to_string())),
            Some(task) if task.group == UP_NEXT => self.shared.act(Act::Next(task.id.to_string())),
            Some(_) => {
                self.shared.error.set("Only a task Up next can go first.".into());
                true
            }
            None => false,
        }
    }

    /// L: leave it to the user, or give a left one back.
    fn leave(&self) -> bool {
        match self.current() {
            Some(task) if task.group == LEFT => self.shared.act(Act::GiveBack(task.id.to_string())),
            Some(task) => self.shared.act(Act::Leave(task.id.to_string())),
            None => false,
        }
    }

    pub(super) fn key(&self, key: &Key) -> bool {
        match key {
            Key::ArrowDown => self.step(1),
            Key::ArrowUp => self.step(-1),
            Key::PageDown => self.step(8),
            Key::PageUp => self.step(-8),
            Key::Home => self.step(isize::MIN / 2),
            Key::End => self.step(isize::MAX / 2),
            Key::ArrowLeft => return self.fold(),
            Key::ArrowRight => return self.unfold(),
            Key::Enter => {
                let Some(inspect) = self.shared.inspect.borrow().clone() else { return false };
                inspect(self.slot.0);
            }
            Key::Character(c) if c.eq_ignore_ascii_case("p") => return self.shared.toggle(),
            Key::Character(c) if c.eq_ignore_ascii_case("m") => return self.settle(Act::Fixed, Fix::open),
            Key::Character(c) if c.eq_ignore_ascii_case("x") => return self.settle(Act::Dismiss, Fix::open),
            Key::Character(c) if c.eq_ignore_ascii_case("r") => {
                return self.settle(Act::Reopen, |fix| fix.status == "declined");
            }
            Key::Character(c) if c.eq_ignore_ascii_case("f") => return self.next(),
            Key::Character(c) if c.eq_ignore_ascii_case("l") => return self.leave(),
            _ => return false,
        }
        true
    }

    pub(super) fn view(&self) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let keys = self.clone();
        let list = self.clone();
        let read = self.clone();
        column()
            .id(slot.id("shepherd"))
            .w_full()
            .h_full()
            .p(4.)
            .focusable(true)
            .accessible_label("Shepherd")
            .on_event(move |event| {
                if event.phase == EventPhase::Bubble {
                    return;
                }
                let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
                if modifiers.meta || modifiers.control || modifiers.alt {
                    return;
                }
                if keys.key(key) {
                    event.prevent_default();
                    event.stop_propagation();
                }
            })
            // The rows and the viewport take no focus: a click on one puts the
            // keyboard in the panel, whose keys move the cursor.
            .child(crate::list::scrolled(self.offset.clone()).focusable(false).w_full().grow().min_h(0.).child(switch(
                move || {
                    (
                        read.shared.board.get(),
                        read.shared.error.get(),
                        read.shared.busy.get(),
                        read.at().map(|(id, _)| id).filter(|_| read.header.get().is_none()),
                        read.folded.get(),
                        read.header.get(),
                    )
                },
                move |(board, error, busy, current, folded, header), _| {
                    let toggle = list.shared.clone();
                    let board = match board {
                        None => return text("Reading the Shepherd…").text_size(crate::theme::TEXT_SM),
                        Some(Err(error)) => {
                            return text(error).id(slot.id("shepherd-error")).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER);
                        }
                        Some(Ok(board)) => board,
                    };
                    let action = match (board.enabled, board.paused) {
                        (false, _) => "Turn on",
                        (true, true) => "Resume",
                        (true, false) => "Pause",
                    };
                    let every = board.ordered();
                    let names = list.shared.saved.items.get();
                    let item_of = |id: &Arc<str>| names.iter().find(|item| item.id == *id).cloned();
                    let name_of = |id: &Arc<str>| item_of(id).map_or_else(|| id.to_string(), |item| item.name.to_string());
                    let active = every.iter().filter(|t| t.group == SHEPHERDING || t.group == UP_NEXT).count();
                    // The run at a glance (`Shepherd`): what it is doing, and its totals.
                    let headline = match (board.enabled, board.paused, active) {
                        (false, ..) => "The Shepherd is off. Turn it on to get stalled tasks moving again.".to_string(),
                        (true, true, _) => "Paused. Nothing new is taken until you resume.".to_string(),
                        (true, false, 0) => "Nothing is stalled. Watching for more".to_string(),
                        (true, false, n) => format!("Shepherding {n} {}", if n == 1 { "task" } else { "tasks" }),
                    };
                    let mut summary = column()
                        .grow()
                        .min_w(0.)
                        .gap(2.)
                        .child(text(headline).id(slot.id("shepherd-status")).w_full().text_wrap(true).text_size(crate::theme::TEXT_SM).font_weight(500));
                    if board.enabled {
                        summary = summary.child(
                            text(format!(
                                "{} got moving · ${:.2} spent by these tasks · {} at once, ${} a day per task",
                                board.moved,
                                board.micros as f64 / 1e6,
                                board.slots,
                                board.day_limit_usd,
                            ))
                            .id(slot.id("shepherd-totals"))
                            .w_full()
                            .text_wrap(true)
                            .text_size(12.)
                            .text_color(tok::TEXT_SECONDARY),
                        );
                    }
                    let mut head = row()
                        .w_full()
                        .gap(10.)
                        .px(8.)
                        .py(8.)
                        .items_start()
                        .child(div().pt(1.).text_color(tok::TEXT_SECONDARY).child(crate::icons::icon("clock-circle", 14.)))
                        .child(summary);
                    if !board.enabled {
                        head = head.child(control(action).id(slot.id("shepherd-toggle")).on_click(move || {
                            toggle.toggle();
                        }));
                    }
                    let mut out = column().w_full().gap(1.).child(head);
                    if busy {
                        out = out.child(text("Working…").px(8.).text_size(12.).text_color(tok::TEXT_TERTIARY));
                    }
                    if !error.is_empty() {
                        out = out.child(
                            text(error).id(slot.id("shepherd-message")).px(8.).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER),
                        );
                    }
                    let group_head = |id: String, name: &str, count: usize, closed: bool, chosen: bool, on_click: Option<Rc<dyn Fn()>>| {
                        let mut line = row()
                            .id(slot.id(&id))
                            .w_full()
                            .h(26.)
                            .px(8.)
                            .mt(6.)
                            .gap(6.)
                            .items_center()
                            .rounded(crate::theme::RADIUS_SM)
                            .child(
                                div()
                                    .text_color(tok::TEXT_TERTIARY)
                                    .child(crate::icons::icon(if closed { "alt-arrow-right" } else { "alt-arrow-down" }, 12.)),
                            )
                            .child(text(name.to_string()).text_size(12.).text_color(tok::TEXT_SECONDARY))
                            .child(text(count.to_string()).text_size(12.).text_color(tok::TEXT_TERTIARY));
                        if chosen {
                            line = line.bg(tok::SELECTION_ITEM);
                        }
                        if let Some(on_click) = on_click {
                            line = line.hover(|style| style.bg(tok::HOVER)).focusable(false).on_click(move || on_click());
                        }
                        line
                    };
                    let mut group = String::new();
                    for task in &every {
                        if task.group != group {
                            group = task.group.clone();
                            let count = every.iter().filter(|t| t.group == task.group).count();
                            out = out.child(group_head(
                                format!("shepherd-group-{}", task.group),
                                label(&task.group),
                                count,
                                folded.contains(&task.group),
                                header.as_deref() == Some(task.group.as_str()),
                                Some({
                                    let (panel, name) = (list.clone(), task.group.clone());
                                    Rc::new(move || panel.toggle_group(&name)) as Rc<dyn Fn()>
                                }),
                            ));
                        }
                        if folded.contains(&task.group) {
                            continue;
                        }
                        let item = item_of(&task.id);
                        let name = name_of(&task.id);
                        let mut detail = task.step.clone();
                        if !task.why.is_empty() && task.why != task.step {
                            detail = format!("{} · {detail}", task.why);
                        }
                        let status = item.as_ref().map_or("", |item| item.status);
                        let phase = item.as_ref().map(|item| item.phase.to_string()).unwrap_or_default();
                        let on = current.as_ref() == Some(&task.id);
                        let (clicked, revealed) = (list.clone(), list.clone());
                        let (click_id, mount_id) = (task.id.clone(), task.id.clone());
                        out = out.child(
                            row()
                                .id(slot.id(&format!("shepherd-{}", task.id)))
                                .hover(|style| style.bg(tok::HOVER))
                                .on_mount(move |node| revealed.reveal.mounted(&mount_id, node))
                                .focusable(false)
                                .on_click(move || clicked.click(&click_id))
                                .w_full()
                                .px(8.)
                                .py(5.)
                                .gap(10.)
                                .items_start()
                                .rounded(crate::theme::RADIUS_SM)
                                .reactive_style(move || if on { Styles::new().bg(tok::SELECTION_ITEM) } else { Styles::new() })
                                .child(div().pt(1.).child(status_mark(status)))
                                .child(
                                    column()
                                        .grow()
                                        .min_w(0.)
                                        .gap(1.)
                                        .child(
                                            text(if task.first { format!("{name}  · next") } else { name })
                                                .w_full()
                                                .text_size(crate::theme::TEXT_SM)
                                                .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                                        )
                                        .child(
                                            text(detail)
                                                .w_full()
                                                .text_size(12.)
                                                .text_color(tok::TEXT_SECONDARY)
                                                .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                                        ),
                                )
                                .child(text(phase).shrink_0().text_size(12.).text_color(tok::TEXT_TERTIARY)),
                        );
                    }
                    if !board.fixes.is_empty() {
                        let closed = folded.contains(FIXES);
                        let panel = list.clone();
                        out = out.child(group_head(
                            "shepherd-fixes".into(),
                            "Problems in tod",
                            board.fixes.len(),
                            closed,
                            header.as_deref() == Some(FIXES),
                            Some(Rc::new(move || panel.toggle_group(FIXES)) as Rc<dyn Fn()>),
                        ));
                        if !closed {
                            out = out.child(
                                text("Why the Shepherd could not keep tasks moving. It does not change tod itself.")
                                    .w_full()
                                    .px(8.)
                                    .py(2.)
                                    .text_wrap(true)
                                    .text_size(12.)
                                    .text_color(tok::TEXT_TERTIARY),
                            );
                        }
                        for fix in board.fixes.iter().filter(|_| !closed) {
                            let key = fix.key();
                            let on = current.as_ref() == Some(&key);
                            let held = fix.tasks.len();
                            let stalled = match fix.tasks.as_slice() {
                                [one] => format!("Stopped {}", name_of(one)),
                                _ => format!("Stopped {held} tasks"),
                            };
                            let color = match fix.status.as_str() {
                                "applied" => tok::SUCCESS,
                                "new" => tok::DANGER,
                                _ => tok::TEXT_SECONDARY,
                            };
                            let icon = fix.icon();
                            let mut body = column().grow().min_w(0.).gap(2.);
                            let title = fix.summary.lines().next().unwrap_or_default().to_string();
                            body = body
                                .child(
                                    text(title)
                                        .w_full()
                                        .text_size(crate::theme::TEXT_SM)
                                        .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                                )
                                .child(
                                    text(stalled)
                                        .w_full()
                                        .text_size(12.)
                                        .text_color(tok::TEXT_SECONDARY)
                                        .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                                );
                            let (clicked, revealed) = (list.clone(), list.clone());
                            let (click_key, mount_key) = (key.clone(), key.clone());
                            out = out.child(
                                row()
                                    .id(slot.id(&format!("shepherd-{key}")))
                                    .hover(|style| style.bg(tok::HOVER))
                                    .on_mount(move |node| revealed.reveal.mounted(&mount_key, node))
                                    .focusable(false)
                                    .on_click(move || clicked.click(&click_key))
                                    .w_full()
                                    .px(8.)
                                    .py(5.)
                                    .gap(10.)
                                    .items_start()
                                    .rounded(crate::theme::RADIUS_SM)
                                    .reactive_style(move || if on { Styles::new().bg(tok::SELECTION_ITEM) } else { Styles::new() })
                                    .child(div().pt(1.).text_color(color).child(crate::icons::icon(icon, 14.)))
                                    .child(body)
                                    .child(text(fix.stage()).shrink_0().text_size(12.).text_color(tok::TEXT_TERTIARY)),
                            );
                        }
                    }
                    out
                },
            )))
    }

    /// The slot's title bar (`Shepherd`): its name, its state, and Pause or
    /// Resume while it is on.
    pub(super) fn title_view(&self) -> View {
        use zgx::theme::tok;
        let read = self.shared.clone();
        let act = self.shared.clone();
        row()
            .w_full()
            .min_w(0.)
            .gap(10.)
            .items_center()
            .child(text("Shepherd").text_size(13.).font_weight(500))
            .child({
                // Where it takes tasks from, chosen here (REQ-SHEPHERD-01).
                let named = self.shared.clone();
                let pick = self.shared.clone();
                let slot = self.slot;
                button()
                    .id(slot.id("shepherd-source"))
                    .focusable(false)
                    .h(22.)
                    .px(6.)
                    .gap(4.)
                    .rounded(crate::theme::RADIUS_SM)
                    .items_center()
                    .text_color(tok::TEXT_SECONDARY)
                    .hover(|style| style.bg(tok::SELECTION_ITEM))
                    .child(crate::icons::icon("list", 13.))
                    .child(switch(
                        move || {
                            let source = named.board.get().and_then(Result::ok).and_then(|board| board.source);
                            match source {
                                None => "Every stalled task".to_string(),
                                Some(id) => named.saved.config_of(&id).map_or(id, |config| config.name),
                            }
                        },
                        |name, _| text(name).text_size(12.).text_color(tok::TEXT_SECONDARY),
                    ))
                    .child(crate::icons::icon("alt-arrow-down", 11.))
                    .on_click(move || {
                        if let Some(open) = pick.saved.pick_source.borrow().clone() {
                            open(slot.0);
                        }
                    })
            })
            .child(switch(
                move || read.board.get().and_then(Result::ok).map(|board| (board.enabled, board.paused)),
                move |state, _| {
                    let act = act.clone();
                    let (word, button_label) = match state {
                        None | Some((false, _)) => ("Off", None),
                        Some((true, true)) => ("Paused", Some("Resume")),
                        Some((true, false)) => ("Running", Some("Pause")),
                    };
                    row()
                        .grow()
                        .gap(10.)
                        .items_center()
                        .child(text(word).text_size(12.).text_color(tok::TEXT_TERTIARY))
                        .child(div().grow())
                        .children(button_label.map(|label| {
                            control(label).id("shepherd-title-toggle").on_click(move || {
                                act.toggle();
                            })
                        }))
                },
            ))
    }
}

/// A task's status as its icon, coloured as in the collection's rows.
fn status_mark(status: &'static str) -> View {
    match super::model::status_glyph(status) {
        Some((glyph, color)) => crate::list::tip(
            crate::icons::icon(glyph, 14.)
                .accessible_label(status)
                .reactive_style(move || Styles::new().text_color(rgba(color(crate::theme::theme())))),
            status,
        ),
        None => div().w(14.).h(14.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(id: &str, group: &str) -> Held {
        Held { id: id.into(), group: group.into(), why: String::new(), step: String::new(), attempts: 0, first: false }
    }

    #[test]
    fn the_board_is_shown_by_group() {
        let board = Board {
            enabled: true,
            tasks: vec![held("a", "finished"), held("b", UP_NEXT), held("c", "shepherding")],
            ..Board::default()
        };
        let order: Vec<_> = board.ordered().into_iter().map(|t| t.id.to_string()).collect();
        assert_eq!(order, ["c", "b", "a"]);
        assert_eq!(board.status(), "Running");
    }
}
