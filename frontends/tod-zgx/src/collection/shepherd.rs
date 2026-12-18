//! The Shepherd panel (`doc/redesign/supervision.md`, REQ-SHEPHERD-01): the
//! stalled tasks `tod-agentd`'s Shepherd holds, by group, and what it is doing
//! with each. The panel only shows and steers; the work is the daemon's
//! (`tod_core::shepherd`), and its state is in the data root
//! (`tod_store::shepherd`), reached through [`ShepherdOps`] off the UI thread.

use super::{Slot, control, draft::{self, Pending}, SavedCollection};
use std::{rc::Rc, sync::Arc};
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

/// What the Shepherd is: off, running or paused, and what it holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Board {
    pub enabled: bool,
    pub paused: bool,
    pub tasks: Vec<Held>,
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
    Leave(String),
    GiveBack(String),
}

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
    watch: Rc<std::cell::RefCell<Option<zgx::reactive::Effect>>>,
}

impl Shared {
    pub fn new(saved: Rc<SavedCollection>) -> Self {
        let runtime = saved.runtime.clone();
        Self {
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

    /// Ask it; a refusal is shown, then the board is read again.
    pub fn act(&self, act: Act) -> bool {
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

    /// Settings › Shepherding: the switch that turns it on and off.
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
                        .w(200.)
                        .gap(2.)
                        .child(text("Shepherd").text_size(crate::theme::TEXT_MD))
                        .child(
                            text("Gets stalled tasks moving again, in tod-agentd")
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY),
                        ),
                );
                out = match board {
                    None => out.child(text("Reading…").text_size(crate::theme::TEXT_SM)),
                    Some(Err(error)) => out.child(text(error).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER)),
                    Some(Ok(board)) => {
                        let on = board.enabled;
                        out.child(text(board.status()).id("shepherd-setting-status").text_size(crate::theme::TEXT_SM)).child(
                            control(if on { "Turn off" } else { "Turn on" })
                                .id("shepherd-setting-toggle")
                                .on_click(move || {
                                    shared.act(Act::Enable(!on));
                                }),
                        )
                    }
                };
                if !error.is_empty() {
                    out = out.child(text(error).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER));
                }
                out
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
}

impl Shepherd {
    pub(super) fn new(slot: Slot, shared: Shared) -> Self {
        let cursor = shared.saved.runtime.signal((None, 0));
        Self { slot, shared, cursor }
    }

    fn all(&self) -> Vec<Held> {
        self.shared.board_now().map(|b| b.ordered()).unwrap_or_default()
    }

    pub(super) fn current(&self) -> Option<Held> {
        let all = self.all();
        let (id, index) = self.cursor.get();
        id.and_then(|id| all.iter().find(|t| t.id == id).cloned())
            .or_else(|| all.get(index.min(all.len().saturating_sub(1))).cloned())
    }

    fn step(&self, by: isize) {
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

    /// F: do this one next.
    fn next(&self) -> bool {
        match self.current() {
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
                move || (read.shared.board.get(), read.shared.error.get(), read.shared.busy.get(), read.current().map(|t| t.id)),
                move |(board, error, busy, current), _| {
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
                    if busy {
                        out = out.child(text("Working…").text_size(crate::theme::TEXT_XS));
                    }
                    if !error.is_empty() {
                        out = out.child(
                            text(error).id(slot.id("shepherd-message")).text_size(crate::theme::TEXT_SM).text_color(tok::DANGER),
                        );
                    }
                    let tasks = board.ordered();
                    if tasks.is_empty() {
                        let empty = if board.enabled {
                            "Nothing is stalled."
                        } else {
                            "The Shepherd is off. Turn it on to get stalled tasks moving again."
                        };
                        return out.child(text(empty).id(slot.id("shepherd-empty")).text_size(crate::theme::TEXT_SM).py(6.));
                    }
                    let names = list.shared.saved.items.get();
                    let mut group = String::new();
                    for task in &tasks {
                        if task.group != group {
                            group = task.group.clone();
                            let count = tasks.iter().filter(|t| t.group == task.group).count();
                            out = out.child(
                                text(format!("{} · {count}", label(&task.group)))
                                    .text_size(crate::theme::TEXT_XS)
                                    .text_color(tok::TEXT_TERTIARY)
                                    .mt(6.),
                            );
                        }
                        let name = names
                            .iter()
                            .find(|item| item.id == task.id)
                            .map_or_else(|| task.id.to_string(), |item| item.name.to_string());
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
                    out.child(
                        text("↑/↓ move · P on, pause, resume · F do next · L leave to you or give back")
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
            paused: false,
            tasks: vec![held("a", "finished"), held("b", UP_NEXT), held("c", "shepherding")],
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
