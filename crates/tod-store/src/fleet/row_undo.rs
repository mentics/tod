//! Undo for writes that are rows in tables (relationships, notification and
//! shortcut settings, notices, Files locations, workflow runs) and for
//! settings kept in a file: the writer reads the tables a write touches before
//! and after it, and the difference is the inverse (`FleetMutation::RestoreRows`),
//! so no write path needs an inverse written by hand. A row is kept whole as
//! typed cells, so a restore is exact.
//!
//! Only rows that changed are in the inverse: a later change to another row of
//! the same table (the daemon adding a notice, an agent's tag) is never
//! overwritten by it.

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, types::Value};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::fleet::command_log::{CommandEntry, Target};
use crate::fleet::writer::FleetMutation;
use crate::interview::InterviewCommand;

/// One value of a row, with its SQLite type kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Cell {
    fn read(value: Value) -> Self {
        match value {
            Value::Null => Cell::Null,
            Value::Integer(i) => Cell::Int(i),
            Value::Real(r) => Cell::Real(r),
            Value::Text(t) => Cell::Text(t),
            Value::Blob(b) => Cell::Blob(b),
        }
    }

    fn value(&self) -> Value {
        match self {
            Cell::Null => Value::Null,
            Cell::Int(i) => Value::Integer(*i),
            Cell::Real(r) => Value::Real(*r),
            Cell::Text(t) => Value::Text(t.clone()),
            Cell::Blob(b) => Value::Blob(b.clone()),
        }
    }
}

/// A row: column name to value.
pub type Row = BTreeMap<String, Cell>;

/// The primary-key columns of `table`, in key order. An error when it has none
/// (a table without a key cannot be diffed row by row).
fn key_columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name, pk FROM pragma_table_info(?1) WHERE pk > 0 ORDER BY pk")?;
    let keys: Vec<String> = stmt.query_map([table], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?;
    if keys.is_empty() {
        bail!("the table {table} has no primary key to undo by");
    }
    Ok(keys)
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
    Ok(stmt.query_map([table], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?)
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn read_rows(conn: &Connection, table: &str) -> Result<Vec<Row>> {
    let cols = columns(conn, table)?;
    let sql = format!("SELECT {} FROM {}", cols.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", "), quote(table));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        let mut row = Row::new();
        for (i, name) in cols.iter().enumerate() {
            row.insert(name.clone(), Cell::read(r.get::<_, Value>(i)?));
        }
        Ok(row)
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn key_of(row: &Row, keys: &[String]) -> Vec<Cell> {
    keys.iter().map(|k| row.get(k).cloned().unwrap_or(Cell::Null)).collect()
}

fn key_row(row: &Row, keys: &[String]) -> Row {
    keys.iter().map(|k| (k.clone(), row.get(k).cloned().unwrap_or(Cell::Null))).collect()
}

/// The rows of some tables, by primary key.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    tables: BTreeMap<String, (Vec<String>, Vec<(Vec<Cell>, Row)>)>,
}

/// Read every row of `tables`.
pub fn snapshot(conn: &Connection, tables: &[&str]) -> Result<Snapshot> {
    let mut out = Snapshot::default();
    for table in tables {
        let keys = key_columns(conn, table)?;
        let rows = read_rows(conn, table)?.into_iter().map(|row| (key_of(&row, &keys), row)).collect();
        out.tables.insert((*table).to_string(), (keys, rows));
    }
    Ok(out)
}

/// What puts `before` back from `after`: one `RestoreRows` per table that
/// changed (rows that were changed or deleted are put back, rows that were
/// added are removed).
pub fn inverse(before: &Snapshot, after: &Snapshot) -> Vec<FleetMutation> {
    let mut out = Vec::new();
    for (table, (keys, old_rows)) in &before.tables {
        let Some((_, new_rows)) = after.tables.get(table) else { continue };
        let mut put = Vec::new();
        let mut remove = Vec::new();
        for (key, row) in old_rows {
            match new_rows.iter().find(|(k, _)| k == key) {
                Some((_, now)) if now == row => {}
                _ => put.push(row.clone()),
            }
        }
        for (key, row) in new_rows {
            if !old_rows.iter().any(|(k, _)| k == key) {
                remove.push(key_row(row, keys));
            }
        }
        if !put.is_empty() || !remove.is_empty() {
            out.push(FleetMutation::RestoreRows { table: table.clone(), put, remove });
        }
    }
    out
}

/// The `RestoreRows` that would undo applying `put` and `remove`, read from the
/// rows as they are now. Writes nothing.
pub fn restore_inverse(conn: &Connection, table: &str, put: &[Row], remove: &[Row]) -> Result<FleetMutation> {
    let keys = key_columns(conn, table)?;
    let current = read_rows(conn, table)?;
    let find = |key: &[Cell]| current.iter().find(|row| key_of(row, &keys) == key).cloned();
    let mut back_put = Vec::new();
    let mut back_remove = Vec::new();
    for row in put {
        match find(&key_of(row, &keys)) {
            Some(now) => back_put.push(now),
            None => back_remove.push(key_row(row, &keys)),
        }
    }
    for key in remove {
        if let Some(now) = find(&key_of(key, &keys)) {
            back_put.push(now);
        }
    }
    Ok(FleetMutation::RestoreRows { table: table.to_string(), put: back_put, remove: back_remove })
}

/// Apply a `RestoreRows`, returning the `RestoreRows` that undoes it (read from
/// the rows as they are now).
pub fn restore(conn: &Connection, table: &str, put: &[Row], remove: &[Row]) -> Result<FleetMutation> {
    let back = restore_inverse(conn, table, put, remove)?;
    let keys = key_columns(conn, table)?;
    let cols = columns(conn, table)?;
    let where_clause = keys.iter().enumerate().map(|(i, k)| format!("{} = ?{}", quote(k), i + 1)).collect::<Vec<_>>().join(" AND ");
    for key in remove {
        let params: Vec<Value> = key_of(key, &keys).iter().map(Cell::value).collect();
        conn.execute(&format!("DELETE FROM {} WHERE {where_clause}", quote(table)), rusqlite::params_from_iter(params))
            .with_context(|| format!("could not remove a row of {table}"))?;
    }
    let names = cols.iter().map(|c| quote(c)).collect::<Vec<_>>().join(", ");
    let marks = (1..=cols.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    for row in put {
        let params: Vec<Value> = cols.iter().map(|c| row.get(c).map(Cell::value).unwrap_or(Value::Null)).collect();
        conn.execute(&format!("INSERT OR REPLACE INTO {} ({names}) VALUES ({marks})", quote(table)), rusqlite::params_from_iter(params))
            .with_context(|| format!("could not put back a row of {table}"))?;
    }
    Ok(back)
}

/// Apply a `RestoreFile`, returning the one that undoes it.
pub fn restore_file(path: &str, content: &Option<String>) -> Result<FleetMutation> {
    let now = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("could not read {path}")),
    };
    match content {
        Some(text) => std::fs::write(path, text).with_context(|| format!("could not write {path}"))?,
        None => match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("could not remove {path}")),
        },
    }
    Ok(FleetMutation::RestoreFile { path: path.to_string(), content: now })
}

/// The undo entry for a file change: `before` and `after` are the file's text
/// (`None` when absent). `None` when nothing changed.
pub fn file_entry(label: &str, target: Option<Target>, path: &str, before: Option<String>, after: &Option<String>) -> Option<CommandEntry> {
    if &before == after {
        return None;
    }
    Some(CommandEntry::new(label, vec![FleetMutation::RestoreFile { path: path.to_string(), content: before }], target))
}

/// The rows that are deleted with an obligation (`ON DELETE CASCADE`): the
/// table, and the columns that name it. `node_references` is left out: it is
/// derived again from the text.
pub const OBLIGATION_ROWS: &[(&str, &[&str])] = &[
    ("obligation_revisions", &["obligation_id"]),
    ("node_chosen_obligations", &["obligation_id"]),
    ("node_plan_step_obligations", &["obligation_id"]),
    ("obligation_verdicts", &["obligation_id"]),
];

/// The rows that are deleted with a plan step.
pub const PLAN_STEP_ROWS: &[(&str, &[&str])] = &[
    ("node_plan_step_notes", &["step_id"]),
    ("node_plan_step_deps", &["step_id", "depends_on_step_id"]),
    ("node_plan_step_obligations", &["step_id"]),
];

/// The `RestoreRows` that put back every row of `tables` naming item `id`, for
/// undoing its deletion after the item itself is back.
pub fn rows_of(conn: &Connection, tables: &[(&str, &[&str])], id: uuid::Uuid) -> Result<Vec<FleetMutation>> {
    let wanted = Cell::Blob(crate::outline::uuid_blob::uuid_to_blob(id));
    let mut out = Vec::new();
    for (table, names) in tables {
        let put: Vec<Row> = read_rows(conn, table)?
            .into_iter()
            .filter(|row| names.iter().any(|name| row.get(*name) == Some(&wanted)))
            .collect();
        if !put.is_empty() {
            out.push(FleetMutation::RestoreRows { table: (*table).to_string(), put, remove: Vec::new() });
        }
    }
    Ok(out)
}

/// The tables a user's write touches, its label, and where it happened, for a
/// write that is rows in tables. `None` for one that is not undoable this way.
pub struct Tracked {
    pub tables: &'static [&'static str],
    pub label: String,
    pub target: Option<Target>,
}

const RELATIONSHIP_TABLES: &[&str] = &["relationship_types", "item_links", "tag_effects", "tags"];
const SETTINGS_TABLES: &[&str] = &["notification_kinds", "notification_settings", "command_keys"];
const NOTICE_TABLES: &[&str] = &["notices"];
const MUTE_TABLES: &[&str] = &["notification_muted"];
const PLACE_TABLES: &[&str] = &["files_places", "node_files"];
const GIT_IDENTITY_TABLES: &[&str] = &["git_identity"];
const FINDING_TABLES: &[&str] = &["review_findings", "review_rejections"];
const WORKFLOW_TABLES: &[&str] = &["workflow_runs", "workflow_visits", "workflow_traces"];

/// Where a relationship change happened. A link goes to the item it is from,
/// at its links (`links`), with the other end recorded. A removal knows only
/// the link's id here: [`entry`] reads its endpoints from the row it removed.
fn relationship_target(op: &crate::relationships::Op) -> Option<Target> {
    use crate::relationships::Op;
    match op {
        Op::Link { from, to, .. } => Some(Target {
            also: Some(to.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(",")),
            ..Target::new("links", &from.to_string())
        }),
        other => Some(Target::new("link", &crate::relationships::op_subject(other))),
    }
}

/// The endpoints of the link `id`, as `before` had it.
fn link_ends(before: &Snapshot, id: &str) -> Option<(String, String)> {
    use crate::outline::uuid_blob::blob_to_uuid;
    let (_, rows) = before.tables.get("item_links")?;
    let wanted = id.parse::<uuid::Uuid>().ok()?;
    rows.iter().find_map(|(_, row)| {
        let blob = |name: &str| match row.get(name) {
            Some(Cell::Blob(bytes)) => blob_to_uuid(bytes).ok(),
            _ => None,
        };
        (blob("id")? == wanted).then(|| Some((blob("from_node")?.to_string(), blob("to_node")?.to_string()))).flatten()
    })
}

/// The node of the finding `id`, as `before` had it.
fn finding_node(before: &Snapshot, id: &str) -> Option<String> {
    use crate::outline::uuid_blob::{blob_to_uuid, uuid_to_blob};
    let wanted = Cell::Blob(uuid_to_blob(id.parse::<uuid::Uuid>().ok()?));
    let (_, rows) = before.tables.get("review_findings")?;
    let (_, row) = rows.iter().find(|(_, row)| row.get("id") == Some(&wanted))?;
    match row.get("node_id") {
        Some(Cell::Blob(bytes)) => blob_to_uuid(bytes).ok().map(|node| node.to_string()),
        _ => None,
    }
}

/// The user's writes through the interview path that are undone by rows.
pub fn tracked_command(command: &InterviewCommand) -> Option<Tracked> {
    use crate::machine_settings::Op as Settings;
    let target = |kind: &str, id: &str| Some(Target::new(kind, id));
    match command {
        InterviewCommand::Relationships(op) => Some(Tracked {
            tables: RELATIONSHIP_TABLES,
            label: crate::relationships::describe_op(op),
            target: relationship_target(op),
        }),
        InterviewCommand::MachineSettings(op) => match op {
            Settings::PutNotifications { .. } => Some(Tracked { tables: SETTINGS_TABLES, label: "Changed notification settings".into(), target: target("setting", "Notifications") }),
            Settings::PutCommandKeys { .. } => Some(Tracked { tables: SETTINGS_TABLES, label: "Changed keyboard shortcuts".into(), target: target("setting", "Keyboard shortcuts") }),
            Settings::ReadNotices { all: true, .. } => Some(Tracked { tables: NOTICE_TABLES, label: "Marked all notices read".into(), target: target("notices", "") }),
            Settings::ReadNotices { keys, .. } => Some(Tracked { tables: NOTICE_TABLES, label: format!("Marked {} read", if keys.len() == 1 { "a notice".to_string() } else { format!("{} notices", keys.len()) }), target: target("notices", keys.first().map(String::as_str).unwrap_or("")) }),
            Settings::Mute { node, muted, .. } => Some(Tracked { tables: MUTE_TABLES, label: if *muted { "Muted a task".into() } else { "Unmuted a task".into() }, target: target("node", &node.to_string()) }),
            _ => None,
        },
        // The finding's node is read from its row ([`entry`]).
        InterviewCommand::RespondReviewFinding { finding_id, status, .. } => Some(Tracked {
            tables: FINDING_TABLES,
            label: format!("Marked a finding {}", status.trim().replace('_', " ")),
            target: target("finding", &finding_id.to_string()),
        }),
        InterviewCommand::RescoreReviewFinding { finding_id, .. } => Some(Tracked {
            tables: FINDING_TABLES,
            label: "Scored a finding".into(),
            target: target("finding", &finding_id.to_string()),
        }),
        InterviewCommand::WorkflowRun { mutation } => {
            let (label, run) = crate::workflow_run::user_mutation(mutation)?;
            Some(Tracked { tables: WORKFLOW_TABLES, label: label.into(), target: Some(Target::new("workflow_run", &run)) })
        }
        _ => None,
    }
}

/// The user's queued writes that are undone by rows.
pub fn tracked_mutation(mutation: &FleetMutation) -> Option<Tracked> {
    match mutation {
        FleetMutation::SaveFilesPlace { place } => Some(Tracked {
            tables: PLACE_TABLES,
            label: format!("Saved the location {}", place.name),
            target: Some(Target::new("location", &place.id)),
        }),
        FleetMutation::SetGitIdentity { .. } => Some(Tracked {
            tables: GIT_IDENTITY_TABLES,
            label: "Changed Commit as".into(),
            // Settings → Cloud sandboxes, at the section holding the two fields.
            target: Some(Target::new("setting", "Cloud sandboxes#Commit author")),
        }),
        FleetMutation::DeleteFilesPlace { id } => Some(Tracked {
            tables: PLACE_TABLES,
            label: "Deleted a location".into(),
            target: Some(Target::new("location", id)),
        }),
        _ => None,
    }
}

/// The undo entry for a tracked write, from the tables before and after it.
/// `None` when the write changed no row.
pub fn entry(tracked: Tracked, before: &Snapshot, after: &Snapshot) -> Option<CommandEntry> {
    let inverses = inverse(before, after);
    if inverses.is_empty() {
        return None;
    }
    let mut target = tracked.target;
    // A link removal: undo goes to the item the link was from, at its links.
    if let Some(t) = target.as_mut().filter(|t| t.kind == "link")
        && let Some((from, to)) = link_ends(before, &t.id)
    {
        *t = Target { also: Some(to), ..Target::new("links", &from) };
    }
    // A finding is shown in its task's inspector.
    if let Some(t) = target.as_mut().filter(|t| t.kind == "finding")
        && let Some(node) = finding_node(before, &t.id)
    {
        *t = Target::new("node", &node);
    }
    Some(CommandEntry::new(&tracked.label, inverses, target))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (a TEXT PRIMARY KEY NOT NULL, b INTEGER, c BLOB); INSERT INTO t VALUES ('x', 1, X'0102'), ('y', 2, NULL);").unwrap();
        conn
    }

    fn dump(conn: &Connection) -> Vec<(String, Option<i64>)> {
        let mut s = conn.prepare("SELECT a, b FROM t ORDER BY a").unwrap();
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect()
    }

    #[test]
    fn a_diff_puts_back_changed_and_deleted_rows_and_removes_added_ones_and_redoes() {
        let conn = db();
        let before = snapshot(&conn, &["t"]).unwrap();
        conn.execute_batch("UPDATE t SET b = 9 WHERE a = 'x'; DELETE FROM t WHERE a = 'y'; INSERT INTO t VALUES ('z', 3, NULL);").unwrap();
        let after = snapshot(&conn, &["t"]).unwrap();
        let inverses = inverse(&before, &after);
        assert_eq!(inverses.len(), 1);
        let FleetMutation::RestoreRows { table, put, remove } = &inverses[0] else { panic!() };
        let redo = restore(&conn, table, put, remove).unwrap();
        assert_eq!(dump(&conn), vec![("x".into(), Some(1)), ("y".into(), Some(2))]);
        let FleetMutation::RestoreRows { table, put, remove } = &redo else { panic!() };
        restore(&conn, table, put, remove).unwrap();
        assert_eq!(dump(&conn), vec![("x".into(), Some(9)), ("z".into(), Some(3))]);
    }

    #[test]
    fn a_row_changed_by_someone_else_is_left_alone() {
        let conn = db();
        let before = snapshot(&conn, &["t"]).unwrap();
        conn.execute_batch("UPDATE t SET b = 9 WHERE a = 'x';").unwrap();
        let after = snapshot(&conn, &["t"]).unwrap();
        conn.execute_batch("UPDATE t SET b = 5 WHERE a = 'y';").unwrap();
        let FleetMutation::RestoreRows { table, put, remove } = inverse(&before, &after).remove(0) else { panic!() };
        restore(&conn, &table, &put, &remove).unwrap();
        assert_eq!(dump(&conn), vec![("x".into(), Some(1)), ("y".into(), Some(5))]);
    }

    #[test]
    fn a_changed_commit_author_is_undone_and_goes_to_its_section() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::git_identity::CREATE_TABLE).unwrap();
        let who = |name: &str| crate::git_identity::GitIdentity { name: name.into(), email: format!("{name}@example.com") };
        crate::git_identity::set(&conn, &who("ada")).unwrap();
        let mutation = FleetMutation::SetGitIdentity { name: "grace".into(), email: "grace@example.com".into() };
        let tracked = tracked_mutation(&mutation).expect("the commit author is undoable");
        let before = snapshot(&conn, tracked.tables).unwrap();
        crate::git_identity::set(&conn, &who("grace")).unwrap();
        let after = snapshot(&conn, tracked.tables).unwrap();
        let entry = entry(tracked, &before, &after).expect("a changed row is an entry");
        let target = entry.target.clone().expect("it says where it was");
        assert_eq!((target.kind.as_str(), target.id.as_str()), ("setting", "Cloud sandboxes#Commit author"));
        let FleetMutation::RestoreRows { table, put, remove } = inverse(&before, &after).remove(0) else { panic!() };
        restore(&conn, &table, &put, &remove).unwrap();
        assert_eq!(crate::git_identity::get(&conn).unwrap(), Some(who("ada")));
    }

    #[test]
    fn nothing_changed_is_no_entry() {
        let conn = db();
        let s = snapshot(&conn, &["t"]).unwrap();
        assert!(inverse(&s, &snapshot(&conn, &["t"]).unwrap()).is_empty());
    }

    #[test]
    fn a_file_is_put_back_and_redone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.toml").to_string_lossy().to_string();
        std::fs::write(&path, "new").unwrap();
        let redo = restore_file(&path, &Some("old".into())).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        let FleetMutation::RestoreFile { path, content } = redo else { panic!() };
        let again = restore_file(&path, &content).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let FleetMutation::RestoreFile { content, .. } = again else { panic!() };
        assert_eq!(content.as_deref(), Some("old"));
    }
}
