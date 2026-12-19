//! Notices in the app (`doc/redesign/settings.md`, REQ-NOTIFY-01): what
//! `tod-agentd` told the user about (`tod_core::notifications`), listed from
//! the status bar with an unread count, each opening its task, and a task's
//! mute. Only shows and marks: the notices are the daemon's, kept in the data
//! root (`tod_store::machine_settings`) and reached through [`Ops`] off the UI
//! thread. They are read again on every change notice, as the Shepherd is.

use super::{SavedCollection, draft::{self, Pending}, inspect_more};
use crate::shell::view::NoticeLine;
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};
use tod_store::machine_settings::Notice;
use zgx::{compose::prelude::*, reactive::Signal, theme::tok};

/// How many notices the list keeps (open ones first, then recently settled).
const SHOWN: usize = 60;

/// The notices and the muted tasks, as read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Board {
    /// Newest first.
    pub notices: Vec<Notice>,
    /// Task ids.
    pub muted: BTreeSet<String>,
}

impl Board {
    pub fn new(notices: Vec<Notice>, muted: BTreeSet<String>) -> Self {
        Self { notices, muted }
    }

    /// Notices not read and not settled: the count in the status bar.
    pub fn unread(&self) -> usize {
        self.notices.iter().filter(|n| n.read_at.is_none() && n.settled_at.is_none()).count()
    }

    /// What the list shows: the open notices, newest first, then settled ones.
    pub fn lines(&self, now: i64) -> Vec<NoticeLine> {
        let (open, settled): (Vec<&Notice>, Vec<&Notice>) = self.notices.iter().partition(|n| n.settled_at.is_none());
        open.into_iter()
            .chain(settled)
            .take(SHOWN)
            .map(|n| NoticeLine {
                key: n.key.clone(),
                subject: n.subject.clone(),
                wanted: n.wanted.clone(),
                node: n.node.map(|node| node.to_string()),
                unread: n.read_at.is_none() && n.settled_at.is_none(),
                settled: n.settled_at.is_some(),
                when: inspect_more::ago(n.created_at, now),
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Read(String),
    ReadAll,
    /// A task, and whether it is muted.
    Mute(String, bool),
}

/// How the app reaches the data root.
#[derive(Clone)]
pub(crate) struct Ops {
    pub load: Rc<dyn Fn() -> Pending<Board>>,
    pub act: Rc<dyn Fn(Act) -> Pending<()>>,
}

/// The notices, shared by the status bar, its list and every inspector.
#[derive(Clone)]
pub(crate) struct Shared {
    pub board: Signal<Option<Result<Board, String>>>,
    pub error: Signal<String>,
    ops: Rc<RefCell<Option<Ops>>>,
    saved: Rc<SavedCollection>,
    watch: Rc<RefCell<Option<zgx::reactive::Effect>>>,
}

impl Shared {
    pub fn new(saved: Rc<SavedCollection>) -> Self {
        let runtime = saved.runtime.clone();
        Self { board: runtime.signal(None), error: runtime.signal(String::new()), ops: Default::default(), saved, watch: Default::default() }
    }

    /// Reach the data root through `ops`, and read it again whenever the data
    /// changes (the collection's items reload on every change notice).
    pub fn set_ops(&self, ops: Ops) {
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

    /// Unread count, reactive. A failed read counts none and is shown in the list.
    pub fn unread(&self) -> usize {
        self.board.with(|board| board.as_ref().and_then(|b| b.as_ref().ok()).map_or(0, Board::unread))
    }

    pub fn lines(&self) -> Vec<NoticeLine> {
        let now = chrono::Utc::now().timestamp_millis();
        self.board.with(|board| board.as_ref().and_then(|b| b.as_ref().ok()).map(|b| b.lines(now)).unwrap_or_default())
    }

    /// Why the list is not showing the data root's notices, or the last refusal.
    pub fn problem(&self) -> String {
        let failed = self.board.with(|board| board.as_ref().and_then(|b| b.as_ref().err().cloned()));
        failed.unwrap_or_else(|| self.error.get())
    }

    pub fn is_muted(&self, node: &str) -> bool {
        self.board.with(|board| board.as_ref().and_then(|b| b.as_ref().ok()).is_some_and(|b| b.muted.contains(node)))
    }

    pub fn act(&self, act: Act) {
        let Some(ops) = self.ops.borrow().clone() else { return };
        self.error.set(String::new());
        match draft::now((ops.act)(act)) {
            Ok(result) => self.done(result),
            Err(pending) => {
                let shared = self.clone();
                self.saved.tasks.spawn(async move {
                    let result = pending.await;
                    shared.done(result);
                });
            }
        }
    }

    fn done(&self, result: Result<(), String>) {
        if let Err(error) = result {
            self.error.set(error);
        }
        self.reload();
    }

    /// The inspector's row: mute a task's notices, or turn them back on.
    pub fn mute_row(&self, slot: super::Slot, node: &str) -> View {
        let shared = self.clone();
        let state = self.clone();
        let node = node.to_string();
        let watched = node.clone();
        switch(
            move || (state.is_muted(&watched), state.error.get()),
            move |(muted, error), _| {
                let act = shared.clone();
                let target = node.clone();
                let mut line = row().gap(8.).items_center().child(
                    button()
                        .id(slot.id("notices-mute"))
                        .accessible_label(if muted { "Turn this task's notifications back on" } else { "Stop notifications for this task" })
                        .p(0.)
                        .min_h(0.)
                        .h(18.)
                        .justify_start()
                        .bg(rgba(0))
                        .hover(|style| style.bg(rgba(0)))
                        .child(text(if muted { "Unmute" } else { "Mute" }).text_size(crate::theme::TEXT_SM).text_color(tok::ACCENT))
                        .on_click(move || act.act(Act::Mute(target.clone(), !muted))),
                );
                line = line.child(
                    text(if muted { "No notices for this task, of any kind" } else { "Notices for this task are on" })
                        .text_size(crate::theme::TEXT_XS)
                        .text_color(tok::TEXT_TERTIARY),
                );
                if !error.is_empty() {
                    line = line.child(
                        text(error).id(slot.id("notices-mute-error")).selectable(true).text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_SECONDARY),
                    );
                }
                inspect_more::pair("Notifications", line)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn notice(key: &str, at: i64, read: bool, settled: bool) -> Notice {
        Notice {
            key: key.into(),
            kind: "decision".into(),
            node: Some(Uuid::new_v4()),
            subject: format!("task {key}"),
            wanted: "A decision needs you".into(),
            matter: String::new(),
            created_at: at,
            read_at: read.then_some(at + 1),
            settled_at: settled.then_some(at + 2),
            desktop_group: None,
            desktop_at: None,
        }
    }

    #[test]
    fn unread_counts_open_unread_notices_and_the_list_puts_open_ones_first() {
        let board = Board::new(
            vec![notice("new-settled", 50, false, true), notice("read", 40, true, false), notice("new", 30, false, false), notice("newer", 60, false, false)],
            BTreeSet::new(),
        );
        assert_eq!(board.unread(), 2, "a settled notice is not waiting for a look");
        let lines = board.lines(60_000 + 60);
        assert_eq!(lines.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(), ["read", "new", "newer", "new-settled"].map(String::from));
        assert!(lines[3].settled && !lines[3].unread);
        assert!(lines[1].unread && !lines[0].unread);
        assert!(lines[0].node.is_some());
    }
}
