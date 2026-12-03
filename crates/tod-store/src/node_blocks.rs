//! A node blocked on another node (schema v125; gap 172).
//!
//! "This task cannot go on until that one has shipped" is a fact about two
//! nodes, not a pause of a runner: a block names the node it waits on, and
//! while that node is not `released` or `done` the blocked node takes no
//! agent step (`tod_core::node_block`, the autopilot's guard) and reads as
//! waiting on someone else (`tod_core::next_actor`). When the blocker ships
//! the block clears itself and the run goes on.
//!
//! Synced and journaled like the node's other rows. `blocked_on_node_id` is
//! deliberately **not** a foreign key: deleting the blocker must not make the
//! block vanish silently; the autopilot finds the dangling block and stops
//! with an error for the user. A cleared block stays as history
//! (`cleared_at`, `cleared_by`); a node has at most one active block.

use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

pub const TABLE: &str = "node_blocks";

/// Who clears a block that the blocker's release satisfied.
pub const CLEARED_BY_AUTOPILOT: &str = "autopilot";

pub const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS node_blocks (
        id                 BLOB PRIMARY KEY NOT NULL,
        node_id            BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        blocked_on_node_id BLOB NOT NULL,
        reason             TEXT NOT NULL,
        created_by         TEXT NOT NULL,
        created_at         INTEGER NOT NULL,
        cleared_at         INTEGER,
        cleared_by         TEXT
    );
    CREATE INDEX IF NOT EXISTS idx_node_blocks_node ON node_blocks(node_id, cleared_at);
    CREATE INDEX IF NOT EXISTS idx_node_blocks_blocker ON node_blocks(blocked_on_node_id, cleared_at);
";

const COLUMNS: &str = "id, node_id, blocked_on_node_id, reason, created_by, created_at, cleared_at, cleared_by";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeBlock {
    pub id: Uuid,
    pub node_id: Uuid,
    pub blocked_on_node_id: Uuid,
    pub reason: String,
    pub created_by: String,
    pub created_at: i64,
    pub cleared_at: Option<i64>,
    pub cleared_by: Option<String>,
}

impl NodeBlock {
    pub fn is_active(&self) -> bool {
        self.cleared_at.is_none()
    }
}

fn map_row(row: &Row) -> rusqlite::Result<NodeBlock> {
    Ok(NodeBlock {
        id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
        node_id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
        blocked_on_node_id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(2)?)?,
        reason: row.get(3)?,
        created_by: row.get(4)?,
        created_at: row.get(5)?,
        cleared_at: row.get(6)?,
        cleared_by: row.get(7)?,
    })
}

/// The node's active block, if any.
pub fn active_for_node(conn: &Connection, node: Uuid) -> Result<Option<NodeBlock>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM node_blocks WHERE node_id = ?1 AND cleared_at IS NULL"),
            params![uuid_to_blob(node)],
            map_row,
        )
        .optional()?)
}

/// Every active block, by blocked node.
pub fn list_active(conn: &Connection) -> Result<HashMap<Uuid, NodeBlock>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM node_blocks WHERE cleared_at IS NULL"))?;
    let rows = stmt.query_map([], map_row)?;
    let mut out = HashMap::new();
    for row in rows {
        let block = row?;
        out.insert(block.node_id, block);
    }
    Ok(out)
}

/// Every block the node has had, oldest first.
pub fn history_for_node(conn: &Connection, node: Uuid) -> Result<Vec<NodeBlock>> {
    let mut stmt =
        conn.prepare(&format!("SELECT {COLUMNS} FROM node_blocks WHERE node_id = ?1 ORDER BY created_at, rowid"))?;
    let rows = stmt.query_map(params![uuid_to_blob(node)], map_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn node_exists(conn: &Connection, node: Uuid) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM nodes WHERE id = ?1", params![uuid_to_blob(node)], |_| Ok(()))
        .optional()?
        .is_some())
}

/// Records that `node` is blocked on `on`. The same block again returns the
/// existing one; a different blocker while one is active, a block on itself,
/// a node that does not exist and a cycle (the blocker, directly or through
/// its own blocks, waits on `node`) are errors that say so.
pub fn block(conn: &Connection, actor: &str, node: Uuid, on: Uuid, reason: &str) -> Result<NodeBlock> {
    if reason.trim().is_empty() {
        bail!("a block needs a reason: why the node cannot go on until the other is released");
    }
    if node == on {
        bail!("a node cannot be blocked on itself");
    }
    if !node_exists(conn, node)? {
        bail!("no node {node}");
    }
    if !node_exists(conn, on)? {
        bail!("no node {on} to be blocked on");
    }
    if let Some(existing) = active_for_node(conn, node)? {
        if existing.blocked_on_node_id == on {
            return Ok(existing);
        }
        bail!(
            "the node is already blocked on {}; unblock it first (`tod-cli lifecycle unblock`)",
            existing.blocked_on_node_id
        );
    }
    // The chain of blockers from `on`: it must not lead back here.
    let mut at = on;
    let mut seen = std::collections::HashSet::new();
    while seen.insert(at) {
        let Some(next) = active_for_node(conn, at)? else { break };
        if next.blocked_on_node_id == node {
            bail!("that would be a cycle: {on} (directly or through others) is blocked on this node");
        }
        at = next.blocked_on_node_id;
    }
    let id = Uuid::new_v4();
    let now = now_ms();
    conn.execute(
        &format!("INSERT INTO node_blocks ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL)"),
        params![uuid_to_blob(id), uuid_to_blob(node), uuid_to_blob(on), reason.trim(), actor, now],
    )?;
    Ok(NodeBlock {
        id,
        node_id: node,
        blocked_on_node_id: on,
        reason: reason.trim().to_string(),
        created_by: actor.to_string(),
        created_at: now,
        cleared_at: None,
        cleared_by: None,
    })
}

/// Clears the node's active block. Nothing to clear is an error, never a
/// silent no-op.
pub fn clear(conn: &Connection, node: Uuid, by: &str) -> Result<NodeBlock> {
    let Some(mut block) = active_for_node(conn, node)? else {
        bail!("the node is not blocked");
    };
    let now = now_ms();
    conn.execute(
        "UPDATE node_blocks SET cleared_at = ?2, cleared_by = ?3 WHERE id = ?1",
        params![uuid_to_blob(block.id), now, by],
    )?;
    block.cleared_at = Some(now);
    block.cleared_by = Some(by.to_string());
    Ok(block)
}

#[cfg(test)]
mod tests;
