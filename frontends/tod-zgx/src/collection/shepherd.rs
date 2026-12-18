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
}

impl Fix {
    /// Where the fix stands, in words.
    pub fn stage(&self) -> String {
        match self.status.as_str() {
            "new" => "Recorded".into(),
            "grouped" => "Being fixed".into(),
            "applied" if self.applied_ref.is_empty() => "Fixed".into(),
            "applied" => format!("Fixed in {}", self.applied_ref),
            "declined" => "Declined".into(),
            other => other.into(),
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
        Self {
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
        }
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
        use zgx::theme::tok;
        let read = self.clone();
        let shared = self.clone();
        switch(
            move || (read.board.get(), read.error.get(), read.busy.get()),
            move |(board, error, _), _| {
                let shared = shared.clone();
                let mut out = row().gap(16.).items_center().child(
                    column()
                        .w(280.)
                        .shrink_0()
                        .gap(2.)
                        .child(text("Shepherd").text_size(crate::theme::TEXT_MD))
                        .child(
                            text("Gets stalled tasks moving again, in tod-agentd")
                                .w_full()
                                .text_wrap(true)
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY),
                        ),
                );
                out = match board {
                    None => out.child(text("Reading…").text_size(crate::theme::TEXT_SM)),
                    Some(Err(error)) => out.child(text(error).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER)),
                    Some(Ok(board)) => {
                        let on = board.enabled;
                        let toggle = shared.clone();
                        let out = out
                            .child(text(board.status()).id("shepherd-setting-status").text_size(crate::theme::TEXT_SM))
                            .child(control(if on { "Turn off" } else { "Turn on" }).id("shepherd-setting-toggle").on_click(
                                move || {
                                    toggle.act(Act::Enable(!on));
                                },
                            ));
                        if shared.slots_text.with_untracked(String::is_empty) {
                            shared.slots_text.set(board.slots.to_string());
                            shared.limit_text.set(board.day_limit_usd.to_string());
                        }
                        let field = |label: &str, hint: &str, id: &str, value: Signal<String>| {
                            row()
                                .gap(16.)
                                .items_center()
                                .child(
                                    column()
                                        .w(280.)
                        .shrink_0()
                                        .gap(2.)
                                        .child(text(label.to_string()).text_size(crate::theme::TEXT_MD))
                                        .child(
                                            text(hint.to_string())
                                                .w_full()
                                                .text_wrap(true)
                                                .text_size(crate::theme::TEXT_XS)
                                                .text_color(tok::TEXT_TERTIARY),
                                        ),
                                )
                                .child(
                                    zgx::compose::prelude::text_input(label.to_string(), value)
                                        .id(id.to_string())
                                        .w(80.)
                                        .h(30.)
                                        .px(8.)
                                        .border(1.)
                                        .border_color(tok::BORDER)
                                        .rounded(5.),
                                )
                        };
                        let apply = shared.clone();
                        let current = board.clone();
                        return column()
                            .w_full()
                            .gap(12.)
                            .child(out)
                            .child(field(
                                "Tasks at once",
                                "Most tasks shepherded at the same time, 1–12",
                                "shepherd-setting-slots",
                                shared.slots_text.clone(),
                            ))
                            .child(field(
                                "Set aside a task over",
                                "Dollars it spent in the last day, 1–1000; then it comes to you",
                                "shepherd-setting-limit",
                                shared.limit_text.clone(),
                            ))
                            .child(control("Apply limits").id("shepherd-setting-apply").on_click(move || {
                                apply.apply_limits(&current);
                            }))
                            .child({
                                let triage = board.triage;
                                let set = shared.clone();
                                row()
                                    .gap(16.)
                                    .items_center()
                                    .child(
                                        column()
                                            .w(280.)
                        .shrink_0()
                                            .gap(2.)
                                            .child(text("Let an agent try first").text_size(crate::theme::TEXT_MD))
                                            .child(
                                                text("A blocker reaches you only if an agent can't clear it")
                                                    .w_full()
                                .text_wrap(true)
                                .text_size(crate::theme::TEXT_XS)
                                                    .text_color(tok::TEXT_TERTIARY),
                                            ),
                                    )
                                    .child(text(if triage { "✓ On" } else { "Off" }).id("shepherd-setting-triage").text_size(crate::theme::TEXT_SM))
                                    .child(control(if triage { "Turn off" } else { "Turn on" }).id("shepherd-setting-triage-toggle").on_click(
                                        move || {
                                            set.act(Act::Triage(!triage));
                                        },
                                    ))
                            })
                            .children((!error.is_empty()).then(|| {
                                text(error.clone())
                                    .id("shepherd-setting-error")
                                    .text_size(crate::theme::TEXT_SM)
                                    .text_color(tok::DANGER)
                            }));
                    }
                };
                if !error.is_empty() {
                    out = out.child(text(error).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER));
                }
                column().w_full().child(out)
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
        }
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

    /// ←: close the cursor's group, leaving the cursor on its header.
    fn fold(&self) -> bool {
        let Some(task) = self.current().filter(|_| self.header.get().is_none()) else { return false };
        self.folded.update(|folded| {
            folded.insert(task.group.clone());
        });
        self.header.set(Some(task.group));
        true
    }

    /// →: open the closed group the cursor is on.
    fn unfold(&self) -> bool {
        let Some(group) = self.header.get() else { return false };
        self.folded.update(|folded| {
            folded.remove(&group);
        });
        self.header.set(None);
        if let Some(at) = self.all().iter().position(|task| task.group == group) {
            let id = self.all()[at].id.clone();
            self.cursor.set((Some(id.clone()), at));
            self.shared.saved.select(self.slot, &id);
        }
        true
    }

    /// Off a closed group's header to the task before or after it.
    fn leave_header(&self, group: &str, by: isize) {
        let rank = |g: &str| GROUPS.iter().position(|(key, _)| *key == g).unwrap_or(GROUPS.len());
        let here = rank(group);
        let all = self.all();
        let to = if by > 0 {
            all.iter().position(|task| rank(&task.group) > here)
        } else {
            all.iter().rposition(|task| rank(&task.group) < here)
        };
        if let Some(to) = to {
            self.header.set(None);
            self.cursor.set((Some(all[to].id.clone()), to));
            self.shared.saved.select(self.slot, &all[to].id);
        }
    }

    pub(super) fn current(&self) -> Option<Held> {
        let all = self.all();
        let (id, index) = self.cursor.get();
        id.and_then(|id| all.iter().find(|t| t.id == id).cloned())
            .or_else(|| all.get(index.min(all.len().saturating_sub(1))).cloned())
    }

    fn step(&self, by: isize) {
        if let Some(group) = self.header.get() {
            return self.leave_header(&group, by);
        }
        let all = self.all();
        if all.is_empty() {
            return;
        }
        let at = self.current().and_then(|c| all.iter().position(|t| t.id == c.id)).unwrap_or(0);
        let to = (at as isize + by).clamp(0, all.len() as isize - 1) as usize;
        self.cursor.set((Some(all[to].id.clone()), to));
        // The task under the cursor is the selected one (REQ-FOLLOW-01).
        self.shared.saved.select(self.slot, &all[to].id);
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
            Key::ArrowLeft => return self.fold(),
            Key::ArrowRight => return self.unfold(),
            Key::Enter => {
                let Some(inspect) = self.shared.inspect.borrow().clone() else { return false };
                inspect(self.slot.0);
            }
            Key::Character(c) if c.eq_ignore_ascii_case("p") => return self.shared.toggle(),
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
            .p(8.)
            .gap(6.)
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
            .child(switch(
                move || {
                    (
                        read.shared.board.get(),
                        read.shared.error.get(),
                        read.shared.busy.get(),
                        read.current().map(|t| t.id).filter(|_| read.header.get().is_none()),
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
                        (false, _) => "Turn on  P",
                        (true, true) => "Resume  P",
                        (true, false) => "Pause  P",
                    };
                    let mut out = column().w_full().gap(4.).child(
                        row()
                            .gap(8.)
                            .items_center()
                            .child(text(format!("Shepherd · {}", board.status())).id(slot.id("shepherd-status")).font_bold())
                            .child(div().grow())
                            .child(control(action).id(slot.id("shepherd-toggle")).on_click(move || {
                                toggle.toggle();
                            })),
                    );
                    if board.enabled {
                        out = out.child(
                            text(format!(
                                "{} at once · ${} a day per task · {} got moving · ${:.2} spent",
                                board.slots,
                                board.day_limit_usd,
                                board.moved,
                                board.micros as f64 / 1e6
                            ))
                            .id(slot.id("shepherd-totals"))
                            .text_size(crate::theme::TEXT_XS)
                            .text_color(tok::TEXT_SECONDARY),
                        );
                    }
                    if busy {
                        out = out.child(text("Working…").text_size(crate::theme::TEXT_XS));
                    }
                    if !error.is_empty() {
                        out = out.child(
                            text(error).id(slot.id("shepherd-message")).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER),
                        );
                    }
                    let every = board.ordered();
                    let tasks: Vec<Held> = every.iter().filter(|t| !folded.contains(&t.group)).cloned().collect();
                    let names = list.shared.saved.items.get();
                    let name_of = |id: &Arc<str>| {
                        names.iter().find(|item| item.id == *id).map_or_else(|| id.to_string(), |item| item.name.to_string())
                    };
                    if tasks.is_empty() {
                        let empty = if board.enabled {
                            "Nothing is stalled."
                        } else {
                            "The Shepherd is off. Turn it on to get stalled tasks moving again."
                        };
                        out = out.child(text(empty).id(slot.id("shepherd-empty")).text_size(crate::theme::TEXT_SM).py(6.));
                    }
                    let mut group = String::new();
                    for task in &every {
                        if task.group != group {
                            group = task.group.clone();
                            let count = every.iter().filter(|t| t.group == task.group).count();
                            let closed = folded.contains(&task.group);
                            let mut head = text(format!("{} {} · {count}", if closed { "▸" } else { "▾" }, label(&task.group)))
                                .id(slot.id(&format!("shepherd-group-{}", task.group)))
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY)
                                .px(6.)
                                .mt(6.);
                            if header.as_deref() == Some(task.group.as_str()) {
                                head = head.bg(tok::SELECTION);
                            }
                            out = out.child(head);
                        }
                        if folded.contains(&task.group) {
                            continue;
                        }
                        let name = name_of(&task.id);
                        let mut detail = task.step.clone();
                        if !task.why.is_empty() && task.why != task.step {
                            detail = format!("{} · {detail}", task.why);
                        }
                        let mut line = column()
                            .id(slot.id(&format!("shepherd-{}", task.id)))
                            .w_full()
                            .px(6.)
                            .py(4.)
                            .rounded(crate::theme::RADIUS_SM)
                            .child(text(if task.first { format!("{name}  (next)") } else { name }).text_size(crate::theme::TEXT_SM).text_wrap(true))
                            .child(text(detail).text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_SECONDARY).text_wrap(true));
                        if current.as_ref() == Some(&task.id) {
                            line = line.bg(tok::SELECTION);
                        }
                        out = out.child(line);
                    }
                    if !board.fixes.is_empty() {
                        out = out.child(
                            text(format!("Fixes to tod · {}", board.fixes.len()))
                                .id(slot.id("shepherd-fixes"))
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY)
                                .mt(8.),
                        );
                        for fix in &board.fixes {
                            let held: Vec<String> = fix.tasks.iter().map(&name_of).collect();
                            out = out.child(
                                column()
                                    .w_full()
                                    .px(6.)
                                    .py(4.)
                                    .child(text(fix.summary.clone()).text_size(crate::theme::TEXT_SM).text_wrap(true))
                                    .child(
                                        text(format!("{} · holds up {}", fix.stage(), held.join(", ")))
                                            .text_size(crate::theme::TEXT_XS)
                                            .text_color(tok::TEXT_SECONDARY)
                                            .text_wrap(true),
                                    ),
                            );
                        }
                    }
                    out.child(
                        text("↑/↓ move · ←/→ close or open a group · Enter inspect · P on, pause, resume · F do next · L leave to you or give back · ⌘Z undoes")
                            .w_full()
                                .text_wrap(true)
                                .text_size(crate::theme::TEXT_XS)
                            .text_color(tok::TEXT_TERTIARY)
                            .mt(8.),
                    )
                },
            ))
    }
}

/// Ops for the smoke test: a board in memory; every act is applied to it and
/// written to `log`.
pub(crate) fn fixture(board: Rc<std::cell::RefCell<Board>>, log: Rc<std::cell::RefCell<Vec<String>>>) -> ShepherdOps {
    let read = board.clone();
    ShepherdOps {
        load: Rc::new(move || {
            let board = read.borrow().clone();
            Box::pin(async move { Ok(board) })
        }),
        act: Rc::new(move |act| {
            log.borrow_mut().push(format!("{act:?}"));
            let result = apply(&mut board.borrow_mut(), &act);
            Box::pin(async move { result })
        }),
    }
}

/// The store's rules, for the fixture (`tod_store::shepherd::apply`).
fn apply(board: &mut Board, act: &Act) -> Result<(), String> {
    let find = |board: &mut Board, id: &str| -> Result<usize, String> {
        board.tasks.iter().position(|t| t.id.as_ref() == id).ok_or_else(|| "The Shepherd does not hold that task.".into())
    };
    match act {
        Act::Enable(on) => {
            board.enabled = *on;
            board.paused = false;
        }
        Act::Pause(_) if !board.enabled => return Err("The Shepherd is off: turn it on first.".into()),
        Act::Pause(paused) => board.paused = *paused,
        Act::Next(id) => {
            let at = find(board, id)?;
            for task in &mut board.tasks {
                task.first = false;
            }
            board.tasks[at].first = true;
        }
        Act::NotNext(id) => {
            let at = find(board, id)?;
            board.tasks[at].first = false;
        }
        Act::Limits(slots, limit) => {
            board.slots = *slots;
            board.day_limit_usd = *limit;
        }
        Act::Triage(on) => board.triage = *on,
        Act::Leave(id) => {
            let at = find(board, id)?;
            board.tasks[at].group = LEFT.into();
        }
        Act::GiveBack(id) => {
            let at = find(board, id)?;
            board.tasks[at].group = UP_NEXT.into();
        }
    }
    Ok(())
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

    #[test]
    fn the_fixture_keeps_the_stores_rules() {
        let mut board = Board::default();
        assert!(apply(&mut board, &Act::Pause(true)).is_err(), "off: no pause");
        apply(&mut board, &Act::Enable(true)).unwrap();
        apply(&mut board, &Act::Pause(true)).unwrap();
        assert_eq!(board.status(), "Paused");
    }
}
