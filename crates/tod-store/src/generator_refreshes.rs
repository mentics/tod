//! The refreshes of generated lists that this machine started and has not
//! finished. `node_generator_config` syncs, so an `in_progress` there may be
//! another computer's; only a row here says it is ours, which is what lets
//! `tod-agentd` close the ones its last run left behind and no others
//! (`tod_core::generator::clear_interrupted_refreshes`).
//!
//! Kept by [`GeneratorRepo::set_refresh_status`](crate::outline::repos::GeneratorRepo::set_refresh_status),
//! in the same write as the status itself.
//!
//! Machine-local: not synced, no schema version, and not in `journey_changes`
//! (the status it goes with is journaled on the generator's own row).

use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use anyhow::Result;
use rusqlite::{Connection, params};
use uuid::Uuid;

pub const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS generator_refreshes_here (
        node_id    BLOB PRIMARY KEY NOT NULL,
        started_at INTEGER NOT NULL
    );";

pub fn started(conn: &Connection, node: Uuid) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO generator_refreshes_here (node_id, started_at) VALUES (?1, ?2)",
        params![uuid_to_blob(node), now_ms()],
    )?;
    Ok(())
}

pub fn ended(conn: &Connection, node: Uuid) -> Result<()> {
    conn.execute("DELETE FROM generator_refreshes_here WHERE node_id = ?1", params![uuid_to_blob(node)])?;
    Ok(())
}

/// The refreshes this machine started and has not finished.
pub fn unfinished(conn: &Connection) -> Result<Vec<Uuid>> {
    let mut stmt = conn.prepare("SELECT node_id FROM generator_refreshes_here ORDER BY started_at")?;
    let rows = stmt.query_map([], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
