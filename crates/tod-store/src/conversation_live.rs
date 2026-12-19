//! The agent turn a cloud supervisor has in flight, for the app to show.
//!
//! A conversation's agent turn is stored only when it ends
//! (`conversation_turns`), and the reply streaming in meanwhile exists only in
//! the memory of whoever runs the agent. For a node that runs in the cloud
//! that is the supervisor, so the app watching it saw the user's message and
//! nothing else until the turn (often many minutes) was over.
//!
//! This table is the synced counterpart of that memory: one row per node,
//! written only by that node's supervisor while a turn is in flight
//! ([`set`], throttled by the caller), and deleted ([`clear`]) when the turn
//! has ended or the run stops, by which time the finished turn is in
//! `conversation_turns`. Not in `journey_changes`: it is high-frequency
//! bookkeeping, not a change to the node (the same reason as
//! `crate::cloud_activity`).
//!
//! The row is also what lets this machine list the node's running agent
//! session (`tod_core::collection::sessions`: the supervisor's leases are in
//! its sandbox): `started_at` is when the turn began and the three `cost_*`
//! columns what the conversation's finished turns had spent when the row was
//! written (the supervisor reads them from its own `conversation_usage`, which
//! is not synced). Added in schema v166.
//!
//! The reply's parts are kept whole, as `tod_agent::ReplyPart` JSON, so the
//! app renders them exactly as it renders a turn it is streaming itself.

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use crate::conversation_usage::Spent;
use tod_agent::ReplyPart;
use uuid::Uuid;

pub const TABLE: &str = "conversation_live";

pub const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS conversation_live (
        node_id         BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        conversation_id BLOB NOT NULL,
        parts           TEXT NOT NULL,
        updated_at      INTEGER NOT NULL
    );
";

/// The v166 migration: when the turn began and what the conversation had
/// spent (idempotent; not in [`CREATE_TABLE`], which an older store runs first).
pub fn add_session_columns(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_TABLE)?;
    for (name, definition) in [
        ("started_at", "INTEGER"),
        ("cost_turns", "INTEGER NOT NULL DEFAULT 0"),
        ("cost_unpriced_turns", "INTEGER NOT NULL DEFAULT 0"),
        ("cost_micros", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let has = conn
            .prepare("SELECT 1 FROM pragma_table_info('conversation_live') WHERE name = ?1")?
            .exists([name])?;
        if !has {
            conn.execute_batch(&format!("ALTER TABLE conversation_live ADD COLUMN {name} {definition}"))?;
        }
    }
    Ok(())
}

/// A turn in flight, as last recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTurn {
    pub node_id: Uuid,
    pub conversation_id: Uuid,
    pub parts: Vec<ReplyPart>,
    /// When it was recorded (ms), by the supervisor's clock.
    pub updated_at: i64,
    /// When the turn began (ms, the supervisor's clock); `updated_at` for a
    /// row written before the column existed.
    pub started_at: i64,
    /// What the conversation's finished turns had spent (only the turn
    /// counts and the dollars are kept, not the unpriced models).
    pub spent: Spent,
}

/// Records `parts` as the reply in flight in `conversation`, replacing the
/// node's earlier row. The turn is taken to have begun now.
pub fn set(conn: &Connection, node: Uuid, conversation: Uuid, parts: &[ReplyPart], now_ms: i64) -> Result<()> {
    set_turn(conn, node, conversation, parts, now_ms, &Spent::default(), now_ms)
}

/// [`set`], saying when the turn began and what the conversation had spent.
/// A row for the same conversation keeps the start it had.
pub fn set_turn(
    conn: &Connection,
    node: Uuid,
    conversation: Uuid,
    parts: &[ReplyPart],
    started_at: i64,
    spent: &Spent,
    now_ms: i64,
) -> Result<()> {
    let json = serde_json::to_string(parts).context("encode the reply in flight")?;
    let count = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    conn.execute(
        "INSERT INTO conversation_live
             (node_id, conversation_id, parts, updated_at, started_at, cost_turns, cost_unpriced_turns, cost_micros)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(node_id) DO UPDATE SET
             started_at = CASE WHEN conversation_live.conversation_id = excluded.conversation_id
                               THEN COALESCE(conversation_live.started_at, excluded.started_at)
                               ELSE excluded.started_at END,
             conversation_id = excluded.conversation_id,
             parts = excluded.parts, updated_at = excluded.updated_at,
             cost_turns = excluded.cost_turns, cost_unpriced_turns = excluded.cost_unpriced_turns,
             cost_micros = excluded.cost_micros",
        params![
            uuid_to_blob(node),
            uuid_to_blob(conversation),
            json,
            now_ms,
            started_at,
            count(spent.turns),
            count(spent.unpriced_turns),
            count(spent.micros)
        ],
    )?;
    Ok(())
}

/// Every turn in flight, for the node the supervisor is running: one row per
/// node. Rows that cannot be read are an error.
pub fn list(conn: &Connection) -> Result<Vec<LiveTurn>> {
    let has_table = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'conversation_live'")?
        .exists([])?;
    if !has_table {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM conversation_live ORDER BY updated_at, rowid"))?;
    let rows = stmt.query_map([], read)?.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(finish).collect()
}

/// The turn ended (or the run did): drops the node's row.
pub fn clear(conn: &Connection, node: Uuid) -> Result<()> {
    conn.execute("DELETE FROM conversation_live WHERE node_id = ?1", params![uuid_to_blob(node)])?;
    Ok(())
}

const COLUMNS: &str =
    "node_id, conversation_id, parts, updated_at, started_at, cost_turns, cost_unpriced_turns, cost_micros";

type Raw = (Uuid, Uuid, String, i64, Option<i64>, i64, i64, i64);

fn read(r: &rusqlite::Row<'_>) -> rusqlite::Result<Raw> {
    let node: Vec<u8> = r.get(0)?;
    let conversation: Vec<u8> = r.get(1)?;
    Ok((
        blob_to_uuid_sql(&node)?,
        blob_to_uuid_sql(&conversation)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
    ))
}

fn finish((node_id, conversation_id, parts, updated_at, started_at, turns, unpriced, micros): Raw) -> Result<LiveTurn> {
    let count = |n: i64| u64::try_from(n).unwrap_or(0);
    Ok(LiveTurn {
        node_id,
        conversation_id,
        parts: serde_json::from_str(&parts).context("decode the reply in flight")?,
        updated_at,
        started_at: started_at.unwrap_or(updated_at),
        spent: Spent { turns: count(turns), unpriced_turns: count(unpriced), micros: count(micros), ..Spent::default() },
    })
}

/// The reply in flight for `node`. A row that cannot be read is an error, not
/// an absence.
pub fn get(conn: &Connection, node: Uuid) -> Result<Option<LiveTurn>> {
    let has_table = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'conversation_live'")?
        .exists([])?;
    if !has_table {
        return Ok(None);
    }
    conn.query_row(&format!("SELECT {COLUMNS} FROM conversation_live WHERE node_id = ?1"), params![uuid_to_blob(node)], read)
        .optional()?
        .map(finish)
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> (Connection, Uuid) {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON; CREATE TABLE nodes (id BLOB PRIMARY KEY);").unwrap();
        add_session_columns(&conn).unwrap();
        let node = Uuid::new_v4();
        conn.execute("INSERT INTO nodes (id) VALUES (?1)", params![uuid_to_blob(node)]).unwrap();
        (conn, node)
    }

    #[test]
    fn set_replaces_and_clear_drops() {
        let (conn, node) = conn();
        let conversation = Uuid::new_v4();
        assert_eq!(get(&conn, node).unwrap(), None);
        let first = vec![ReplyPart::Text { text: "a".into() }];
        set(&conn, node, conversation, &first, 1).unwrap();
        let second = vec![
            ReplyPart::Text { text: "a".into() },
            ReplyPart::Tool { id: "t".into(), title: "Read x".into(), status: "completed".into() },
        ];
        set(&conn, node, conversation, &second, 2).unwrap();
        let live = get(&conn, node).unwrap().unwrap();
        assert_eq!((live.conversation_id, live.parts, live.updated_at), (conversation, second, 2));
        clear(&conn, node).unwrap();
        assert_eq!(get(&conn, node).unwrap(), None);
    }

    #[test]
    fn a_turn_keeps_its_start_and_records_what_was_spent() {
        let (conn, node) = conn();
        let conversation = Uuid::new_v4();
        let spent = Spent { turns: 3, unpriced_turns: 1, micros: 1_500_000, ..Spent::default() };
        set_turn(&conn, node, conversation, &[], 100, &spent, 100).unwrap();
        set_turn(&conn, node, conversation, &[], 900, &spent, 200).unwrap();
        let live = get(&conn, node).unwrap().unwrap();
        assert_eq!((live.started_at, live.updated_at), (100, 200), "the same turn keeps its start");
        assert_eq!((live.spent.turns, live.spent.unpriced_turns, live.spent.micros), (3, 1, 1_500_000));
        // Another conversation is another turn.
        set_turn(&conn, node, Uuid::new_v4(), &[], 300, &Spent::default(), 300).unwrap();
        assert_eq!(get(&conn, node).unwrap().unwrap().started_at, 300);
        assert_eq!(list(&conn).unwrap().len(), 1);
    }

    #[test]
    fn a_row_from_before_the_columns_reads_as_started_when_it_was_written() {
        let (conn, node) = conn();
        conn.execute(
            "INSERT INTO conversation_live (node_id, conversation_id, parts, updated_at) VALUES (?1, ?2, '[]', 7)",
            params![uuid_to_blob(node), uuid_to_blob(Uuid::new_v4())],
        )
        .unwrap();
        assert_eq!(get(&conn, node).unwrap().unwrap().started_at, 7);
    }
}
