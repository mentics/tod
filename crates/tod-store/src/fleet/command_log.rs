//! The user's data undo and redo stacks, served by `tod-agentd`.
//!
//! An undo moves its entry to the redo stack with the inverses of what it
//! applied (captured as the undo ran), and a redo moves it back the same way,
//! so an entry keeps its id and label however often it is undone and redone.
//! A new change of the user's ends the redo chain.
//!
//! The stack keeps the last [`MAX_ENTRIES`] changes and survives the daemon
//! restarting: the daemon keeps it in `undo_stack` in `tod.db`
//! ([`persist`]; machine-local, no schema version). An undo or redo that
//! meets a change made since is a [`Conflict`], decided by the caller.

use crate::fleet::writer::FleetMutation;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use uuid::Uuid;

/// How many actions the data stack keeps (REQ-UNDO-01, "depth and scopes").
pub const MAX_ENTRIES: usize = 512;

/// Who a recorded change is the user's.
pub const ACTOR_USER: &str = "user";

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS undo_stack (
        seq        INTEGER PRIMARY KEY NOT NULL,
        id         TEXT NOT NULL,
        undone_at  INTEGER,
        entry      TEXT NOT NULL
    );
";

/// Where a change happened, so undoing it can go there: the kind of place
/// (`node`, `links`, `setting`, `notices`, `location`, `workflow_run`) and its
/// id (a node's, a settings page's, a place's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub kind: String,
    pub id: String,
    /// The other end, for a link (`links`): `id` is the item it is from and
    /// this the item (or items, comma-separated) it is to, so undoing a link
    /// change opens the source item at its links and can say where it went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub also: Option<String>,
}

impl Target {
    pub fn new(kind: &str, id: &str) -> Self {
        Self { kind: kind.to_string(), id: id.to_string(), also: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandEntry {
    pub id: Uuid,
    pub label: String,
    pub created_at: i64,
    pub inverses: Vec<FleetMutation>,
    /// The action row the undone mutation recorded, so undoing it is
    /// recorded as that action's reversal.
    pub action_id: Option<i64>,
    /// Who made the change.
    #[serde(default = "default_actor")]
    pub actor: String,
    /// Where it happened. When not given, the first item an inverse names.
    #[serde(default)]
    pub target: Option<Target>,
}

fn default_actor() -> String {
    ACTOR_USER.to_string()
}

impl CommandEntry {
    pub fn new(label: &str, inverses: Vec<FleetMutation>, target: Option<Target>) -> Self {
        Self {
            id: Uuid::new_v4(),
            label: label.to_string(),
            created_at: crate::outline::uuid_blob::now_ms(),
            inverses,
            action_id: None,
            actor: default_actor(),
            target,
        }
    }

    /// Where this change happened: the recorded target, else the first item
    /// one of its inverses names.
    pub fn place(&self) -> Option<Target> {
        self.target.clone().or_else(|| node_of(&self.inverses).map(|id| Target::new("node", &id)))
    }
}

/// The first item (a `node_id`, `task_id` or `id` field) an inverse names.
fn node_of(inverses: &[FleetMutation]) -> Option<String> {
    fn find(value: &serde_json::Value) -> Option<String> {
        match value {
            serde_json::Value::Object(map) => {
                for key in ["node_id", "task_id", "root_node_id", "id"] {
                    if let Some(serde_json::Value::String(text)) = map.get(key) {
                        return Some(text.clone());
                    }
                }
                map.values().find_map(find)
            }
            _ => None,
        }
    }
    inverses.iter().find_map(|m| serde_json::to_value(m).ok().and_then(|v| find(&v)))
}

/// A short text of what a set of inverses puts back, for a conflict.
pub fn describe(inverses: &[FleetMutation]) -> String {
    let parts: Vec<String> = inverses
        .iter()
        .map(|m| match m {
            FleetMutation::RestoreRows { table, put, remove } => {
                format!("{} row(s) of {table} put back, {} removed", put.len(), remove.len())
            }
            FleetMutation::RestoreFile { path, content } => match content {
                Some(text) => format!("{path} put back ({} bytes)", text.len()),
                None => format!("{path} removed"),
            },
            other => {
                let text = format!("{other:?}");
                if text.chars().count() > 160 { format!("{}…", text.chars().take(160).collect::<String>()) } else { text }
            }
        })
        .collect();
    parts.join("; ")
}

/// What was done since, in a [`Conflict`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub who: String,
    pub at: i64,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// Other changes were made after it, and are still on the stack.
    Newer,
    /// Its inverse no longer applies to what is there now.
    CannotApply,
    /// A workflow run it restores already did something outside the database
    /// that undo cannot reverse (`reason` says what).
    External,
}

/// How a caller settles a conflict (REQ-UNDO-01, "Ask per conflict").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    /// Skip this undo or redo; the change since stays, and this one leaves
    /// the stack.
    KeepTheirs,
    /// Do it anyway, overwriting the change since.
    TakeMine,
    /// Do the changes since as well (undo them, or redo them), then this one.
    Both,
}

/// What an undo or redo met: who changed what since, when, and what each
/// choice would do. Nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub entry_id: Uuid,
    pub label: String,
    /// `true` for an undo.
    pub back: bool,
    pub kind: ConflictKind,
    /// The changes since, oldest first (for `CannotApply`, none; the reason is
    /// in `reason`).
    pub since: Vec<Change>,
    pub reason: String,
    /// What this step would put back.
    pub before: String,
    /// What is there now.
    pub after: String,
    /// The choices that can be made.
    pub choices: Vec<Resolution>,
}

/// The answer to an undo or redo of one entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepOutcome {
    /// Done: the label of what was undone or redone.
    Done(String),
    Conflict(Conflict),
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
    #[serde(default)]
    pub actor: String,
    /// Where it happened, for undo to go there.
    #[serde(default)]
    pub target: Option<Target>,
}

/// An undone entry: what redoing it applies, and when it was undone.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
            actor: e.actor.clone(),
            target: e.place(),
        });
        let undone = self.undone.iter().map(|u| EntrySummary {
            id: u.entry.id,
            label: u.entry.label.clone(),
            created_at: u.entry.created_at,
            undone_at: Some(u.undone_at),
            actor: u.entry.actor.clone(),
            target: u.entry.place(),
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
            actor: s.actor.clone(),
            target: s.target.clone(),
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

    /// The changes made after `id` on the undo stack, oldest first; `None`
    /// when `id` is not on it.
    pub fn done_since(&self, id: Uuid) -> Option<Vec<Change>> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries[pos + 1..].iter().map(|e| Change { who: e.actor.clone(), at: e.created_at, label: e.label.clone() }).collect())
    }

    /// The changes undone after `id` on the redo stack (redone first), oldest undo first.
    pub fn undone_since(&self, id: Uuid) -> Option<Vec<Change>> {
        let pos = self.undone.iter().position(|u| u.entry.id == id)?;
        Some(self.undone[pos + 1..].iter().map(|u| Change { who: u.entry.actor.clone(), at: u.undone_at, label: u.entry.label.clone() }).collect())
    }

    pub fn entry(&self, id: Uuid) -> Option<&CommandEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn undone_entry(&self, id: Uuid) -> Option<&UndoneEntry> {
        self.undone.iter().find(|u| u.entry.id == id)
    }

    /// Take `id` off the undo stack wherever it is, and where it was.
    pub fn take(&mut self, id: Uuid) -> Option<(usize, CommandEntry)> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        let entry = self.entries.remove(pos);
        let _ = self.tx.send(());
        Some((pos, entry))
    }

    /// Put back an entry whose undo failed, where it was.
    pub fn restore_at(&mut self, pos: usize, entry: CommandEntry) {
        let pos = pos.min(self.entries.len());
        self.entries.insert(pos, entry);
        let _ = self.tx.send(());
    }

    /// Take `id` off the redo stack wherever it is, and where it was.
    pub fn take_undone(&mut self, id: Uuid) -> Option<(usize, UndoneEntry)> {
        let pos = self.undone.iter().position(|u| u.entry.id == id)?;
        let entry = self.undone.remove(pos);
        let _ = self.tx.send(());
        Some((pos, entry))
    }

    /// Put back an undone entry whose redo failed, where it was.
    pub fn restore_undone_at(&mut self, pos: usize, undone: UndoneEntry) {
        let pos = pos.min(self.undone.len());
        self.undone.insert(pos, undone);
        let _ = self.tx.send(());
    }

    /// Both stacks, for saving: the undo stack oldest first, then the redo stack.
    pub fn saved(&self) -> Vec<(Option<i64>, CommandEntry)> {
        self.entries
            .iter()
            .map(|e| (None, e.clone()))
            .chain(self.undone.iter().map(|u| (Some(u.undone_at), u.entry.clone())))
            .collect()
    }

    /// Replace both stacks with saved ones (the daemon starting). Not told to
    /// subscribers: it is the state they will first read.
    pub fn load_saved(&mut self, saved: Vec<(Option<i64>, CommandEntry)>) {
        self.entries.clear();
        self.undone.clear();
        for (undone_at, entry) in saved {
            match undone_at {
                None => self.entries.push(entry),
                Some(at) => self.undone.push(UndoneEntry { entry, undone_at: at }),
            }
        }
        if self.entries.len() > MAX_ENTRIES {
            let excess = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(0..excess);
        }
    }

    /// Make the conflict an undo (`back`) or redo of `id` meets, when it does:
    /// the entry is not the next one. `None` when it is the next.
    pub fn order_conflict(&self, id: Uuid, back: bool) -> Option<Conflict> {
        let (entry, since) = if back {
            (self.entry(id)?, self.done_since(id)?)
        } else {
            (&self.undone_entry(id)?.entry, self.undone_since(id)?)
        };
        if since.is_empty() {
            return None;
        }
        let verb = if back { "undone" } else { "redone" };
        let newest = since.last().expect("nonempty");
        Some(Conflict {
            entry_id: id,
            label: entry.label.clone(),
            back,
            kind: ConflictKind::Newer,
            reason: format!("\"{}\" came after it and has to be {verb} first.", newest.label),
            before: if back { describe(&entry.inverses) } else { entry.label.clone() },
            after: format!("{} (then: {})", entry.label, since.iter().map(|c| c.label.as_str()).collect::<Vec<_>>().join("; ")),
            since,
            choices: vec![Resolution::KeepTheirs, Resolution::TakeMine, Resolution::Both],
        })
    }

    /// The conflict of an entry whose inverse could not be applied: `error`
    /// says why. Only keeping what is there can be chosen.
    pub fn apply_conflict(&self, entry: &CommandEntry, back: bool, error: String) -> Conflict {
        Conflict {
            entry_id: entry.id,
            label: entry.label.clone(),
            back,
            kind: ConflictKind::CannotApply,
            since: Vec::new(),
            reason: error,
            before: describe(&entry.inverses),
            after: "Something else changed it since.".into(),
            choices: vec![Resolution::KeepTheirs],
        }
    }

    /// The question an undo of a workflow run meets when the run already did
    /// something outside the database: what stays done, and the two choices,
    /// to leave the run as it is or to restore its rows anyway.
    pub fn external_conflict(&self, entry: &CommandEntry, effects: &[String]) -> Conflict {
        Conflict {
            entry_id: entry.id,
            label: entry.label.clone(),
            back: true,
            kind: ConflictKind::External,
            since: Vec::new(),
            reason: format!("it cannot reverse what the run already did outside tod. {}", effects.join(". ")),
            before: describe(&entry.inverses),
            after: "The run stays as the database has it now; nothing outside tod changes either way.".into(),
            choices: vec![Resolution::KeepTheirs, Resolution::TakeMine],
        }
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
        let mut entry = CommandEntry::new(&label, inverses, None);
        entry.action_id = action_id;
        self.push_entry(entry);
    }

    /// Put a new change of the user's on the stack (ending the redo chain).
    pub fn push_entry(&mut self, entry: CommandEntry) {
        if entry.inverses.is_empty() {
            return;
        }
        self.entries.push(entry);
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

/// Keeping the stacks in `tod.db` (machine-local, `undo_stack`). The daemon
/// loads them when it starts and writes them after each change, from a thread
/// of its own, so no writer waits on it.
pub mod persist {
    use super::*;
    use anyhow::{Context, Result};
    use rusqlite::{Connection, params};
    use std::path::Path;
    use std::time::Duration;

    /// Read the saved stacks.
    pub fn load(conn: &Connection) -> Result<Vec<(Option<i64>, CommandEntry)>> {
        let mut stmt = conn.prepare("SELECT undone_at, entry FROM undo_stack ORDER BY seq")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (undone_at, text) = row?;
            let entry: CommandEntry = serde_json::from_str(&text).context("a saved undo step could not be read")?;
            out.push((undone_at, entry));
        }
        Ok(out)
    }

    /// Replace the saved stacks with `saved`, in one transaction.
    pub fn save(conn: &mut Connection, saved: &[(Option<i64>, CommandEntry)]) -> Result<()> {
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM undo_stack", [])?;
        for (seq, (undone_at, entry)) in saved.iter().enumerate() {
            tx.execute(
                "INSERT INTO undo_stack (seq, id, undone_at, entry) VALUES (?1, ?2, ?3, ?4)",
                params![seq as i64, entry.id.to_string(), undone_at, serde_json::to_string(entry)?],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Write the log's stacks to the database at `db` now.
    pub fn save_now(log: &Arc<Mutex<CommandLog>>, db: &Path) -> Result<()> {
        let saved = log.lock().expect("command log mutex").saved();
        let mut conn = Connection::open(db)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        save(&mut conn, &saved)
    }

    /// Load the saved stacks into `log` and keep them saved from now on. The
    /// thread ends with the process (or when the log is dropped).
    pub fn start(log: &Arc<Mutex<CommandLog>>, db: &Path) -> Result<()> {
        let conn = Connection::open(db)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        let saved = load(&conn)?;
        let mut receiver = {
            let mut guard = log.lock().expect("command log mutex");
            guard.load_saved(saved);
            guard.subscribe()
        };
        let (log, db) = (Arc::downgrade(log), db.to_path_buf());
        std::thread::Builder::new().name("undo-stack-saver".into()).spawn(move || {
            loop {
                match receiver.blocking_recv() {
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
                // A burst of changes is one write.
                std::thread::sleep(Duration::from_millis(40));
                while receiver.try_recv().is_ok() {}
                let Some(log) = log.upgrade() else { return };
                if let Err(error) = save_now(&log, &db) {
                    eprintln!("tod: could not save the undo stack: {error:#}");
                }
            }
        })?;
        Ok(())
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
