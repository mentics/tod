//! Linear in-memory command log for undo / history, and the redo stack.
//!
//! An undo moves its entry to the redo stack with the inverses of what it
//! applied (captured as the undo ran), and a redo moves it back the same way,
//! so an entry keeps its id and label however often it is undone and redone.
//! A new change of the user's ends the redo chain.

use crate::fleet::writer::FleetMutation;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

const MAX_ENTRIES: usize = 50;

#[derive(Debug, Clone)]
pub struct CommandEntry {
    pub id: Uuid,
    pub label: String,
    pub created_at: i64,
    pub inverses: Vec<FleetMutation>,
    /// The action row the undone mutation recorded, so undoing it is
    /// recorded as that action's reversal.
    pub action_id: Option<i64>,
}

/// What a client of the daemon shows of an entry: the daemon keeps the
/// inverses, and undoes by id.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EntrySummary {
    pub id: Uuid,
    pub label: String,
    pub created_at: i64,
    /// When it was undone, for an entry on the redo stack; `None` for one
    /// that can be undone.
    #[serde(default)]
    pub undone_at: Option<i64>,
}

/// An undone entry: what redoing it applies, and when it was undone.
#[derive(Debug, Clone)]
pub struct UndoneEntry {
    pub entry: CommandEntry,
    pub undone_at: i64,
}

#[derive(Debug)]
pub struct CommandLog {
    entries: Vec<CommandEntry>,
    /// The redo stack, oldest undo first: the last is redone first.
    undone: Vec<UndoneEntry>,
    recording_suppressed: bool,
    tx: broadcast::Sender<()>,
}

impl CommandLog {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(16);
        Self {
            entries: Vec::new(),
            undone: Vec::new(),
            recording_suppressed: false,
            tx,
        }
    }

    pub fn shared() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self::new()))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.tx.subscribe()
    }

    pub fn is_suppressed(&self) -> bool {
        self.recording_suppressed
    }

    pub fn set_suppressed(&mut self, suppressed: bool) {
        self.recording_suppressed = suppressed;
    }

    /// The entries as summaries, oldest first, then the redo stack's
    /// (`undone_at` set), oldest undo first.
    pub fn summaries(&self) -> Vec<EntrySummary> {
        let done = self.entries.iter().map(|e| EntrySummary {
            id: e.id,
            label: e.label.clone(),
            created_at: e.created_at,
            undone_at: None,
        });
        let undone = self.undone.iter().map(|u| EntrySummary {
            id: u.entry.id,
            label: u.entry.label.clone(),
            created_at: u.entry.created_at,
            undone_at: Some(u.undone_at),
        });
        done.chain(undone).collect()
    }

    /// Replace the entries with the daemon's (a client mirrors, it does not
    /// record), telling subscribers when they changed.
    pub fn replace_with_summaries(&mut self, summaries: Vec<EntrySummary>) {
        if summaries == self.summaries() {
            return;
        }
        let entry = |s: &EntrySummary| CommandEntry {
            id: s.id,
            label: s.label.clone(),
            created_at: s.created_at,
            inverses: Vec::new(),
            action_id: None,
        };
        self.entries = summaries.iter().filter(|s| s.undone_at.is_none()).map(entry).collect();
        self.undone = summaries
            .iter()
            .filter_map(|s| s.undone_at.map(|at| UndoneEntry { entry: entry(s), undone_at: at }))
            .collect();
        let _ = self.tx.send(());
    }

    /// The redo stack, oldest undo first.
    pub fn undone(&self) -> &[UndoneEntry] {
        &self.undone
    }

    /// Put an entry that was just undone on the redo stack, with what redoing
    /// it applies. An undo whose inverses could not be captured is not
    /// redoable: pass `None`, and the redo chain ends there.
    pub fn push_undone(&mut self, entry: CommandEntry, redo: Option<Vec<FleetMutation>>, undone_at: i64) {
        match redo {
            Some(inverses) if !inverses.is_empty() => {
                self.undone.push(UndoneEntry { entry: CommandEntry { inverses, ..entry }, undone_at });
            }
            _ => self.undone.clear(),
        }
        let _ = self.tx.send(());
    }

    /// Put an entry that was just redone back on the undo stack, with what
    /// undoing it applies now. The redo stack is kept: redoing is not a new
    /// change. One whose inverses could not be captured cannot be undone
    /// again, and is dropped.
    pub fn push_redone(&mut self, entry: CommandEntry, undo: Option<Vec<FleetMutation>>, action_id: Option<i64>) {
        if let Some(inverses) = undo.filter(|inverses| !inverses.is_empty()) {
            self.entries.push(CommandEntry { inverses, action_id, ..entry });
            if self.entries.len() > MAX_ENTRIES {
                let excess = self.entries.len() - MAX_ENTRIES;
                self.entries.drain(0..excess);
            }
        }
        let _ = self.tx.send(());
    }

    /// Pop the newest entry when it is `id`. Otherwise the newest entry's
    /// label: what was done since, which has to be undone first.
    pub fn pop_if_last(&mut self, id: Uuid) -> Result<CommandEntry, Option<String>> {
        match self.entries.last() {
            Some(last) if last.id == id => Ok(self.pop_last().expect("the last entry")),
            Some(last) => Err(Some(last.label.clone())),
            None => Err(None),
        }
    }

    /// Put back an entry whose undo failed (nothing was changed).
    pub fn restore(&mut self, entry: CommandEntry) {
        self.entries.push(entry);
        let _ = self.tx.send(());
    }

    /// Put back an undone entry whose redo failed (nothing was changed).
    pub fn restore_undone(&mut self, undone: UndoneEntry) {
        self.undone.push(undone);
        let _ = self.tx.send(());
    }

    /// Pop the most recently undone entry: the next to redo.
    pub fn pop_undone(&mut self) -> Option<UndoneEntry> {
        let entry = self.undone.pop();
        if entry.is_some() {
            let _ = self.tx.send(());
        }
        entry
    }

    /// Pop the most recently undone entry when it is `id`. Otherwise the
    /// label of the one that is (to redo first), or `None` when there is none.
    pub fn pop_undone_if_last(&mut self, id: Uuid) -> Result<UndoneEntry, Option<String>> {
        match self.undone.last() {
            Some(last) if last.entry.id == id => Ok(self.pop_undone().expect("the last undone entry")),
            Some(last) => Err(Some(last.entry.label.clone())),
            None => Err(None),
        }
    }

    pub fn entries(&self) -> &[CommandEntry] {
        &self.entries
    }

    pub fn push(&mut self, label: String, inverses: Vec<FleetMutation>) {
        self.push_for_action(label, inverses, None);
    }

    /// [`Self::push`] for a mutation that recorded action `action_id`.
    pub fn push_for_action(
        &mut self,
        label: String,
        inverses: Vec<FleetMutation>,
        action_id: Option<i64>,
    ) {
        if inverses.is_empty() {
            return;
        }
        let entry = CommandEntry {
            id: Uuid::new_v4(),
            label,
            created_at: crate::outline::uuid_blob::now_ms(),
            inverses,
            action_id,
        };
        self.entries.push(entry);
        // A new change of the user's ends the redo chain.
        self.undone.clear();
        if self.entries.len() > MAX_ENTRIES {
            let excess = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(0..excess);
        }
        let _ = self.tx.send(());
    }

    /// Pop and return the most recent entry.
    pub fn pop_last(&mut self) -> Option<CommandEntry> {
        let entry = self.entries.pop();
        if entry.is_some() {
            let _ = self.tx.send(());
        }
        entry
    }

    /// Pop entries from the tail through `entry_id` (inclusive), returning them newest-first.
    pub fn pop_through(&mut self, entry_id: Uuid) -> Vec<CommandEntry> {
        let Some(pos) = self.entries.iter().position(|e| e.id == entry_id) else {
            return Vec::new();
        };
        let drained: Vec<CommandEntry> = self.entries.drain(pos..).collect();
        if !drained.is_empty() {
            let _ = self.tx.send(());
        }
        drained.into_iter().rev().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outline::{OutlineMutation, ReorderDirection};

    fn outline(m: OutlineMutation) -> FleetMutation {
        FleetMutation::Outline(m)
    }

    #[test]
    fn undo_through_pops_tail_inclusive() {
        let mut log = CommandLog::new();
        log.push(
            "a".into(),
            vec![outline(OutlineMutation::UpdateNodeTitle {
                node_id: Uuid::new_v4(),
                title: "a".into(),
            })],
        );
        log.push(
            "b".into(),
            vec![outline(OutlineMutation::UpdateNodeTitle {
                node_id: Uuid::new_v4(),
                title: "b".into(),
            })],
        );
        let middle_id = log.entries()[1].id;
        log.push(
            "c".into(),
            vec![outline(OutlineMutation::UpdateNodeTitle {
                node_id: Uuid::new_v4(),
                title: "c".into(),
            })],
        );
        let popped = log.pop_through(middle_id);
        assert_eq!(popped.len(), 2);
        assert_eq!(popped[0].label, "c");
        assert_eq!(popped[1].label, "b");
        assert_eq!(log.entries().len(), 1);
        assert_eq!(log.entries()[0].label, "a");
    }

    #[test]
    fn pop_last_returns_newest() {
        let mut log = CommandLog::new();
        log.push(
            "first".into(),
            vec![outline(OutlineMutation::ReorderSibling {
                node_id: Uuid::new_v4(),
                direction: ReorderDirection::Up,
            })],
        );
        log.push(
            "second".into(),
            vec![outline(OutlineMutation::ReorderSibling {
                node_id: Uuid::new_v4(),
                direction: ReorderDirection::Down,
            })],
        );
        let entry = log.pop_last().unwrap();
        assert_eq!(entry.label, "second");
        assert_eq!(log.entries().len(), 1);
    }
}
