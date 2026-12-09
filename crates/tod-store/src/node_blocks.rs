//! A node blocked on another node (schema v125; gap 172).
//!
//! Immediate blocks hold all work. Release prerequisites hold verification
//! and review and can be recorded during planning or implementation.
//!
//! The runner clears each block when its prerequisite ships and the blocked
//! node can continue when every applicable prerequisite has shipped.
//!
//! Synced and journaled like the node's other rows. `blocked_on_node_id` is
//! deliberately **not** a foreign key: deleting the blocker must not make the
//! block vanish silently; the autopilot finds the dangling block and stops
//! with an error for the user. A cleared block stays as history
//! (`cleared_at`, `cleared_by`); a node can have multiple release prerequisites.

use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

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
        cleared_by         TEXT,
        for_review         INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS idx_node_blocks_node ON node_blocks(node_id, cleared_at);
    CREATE INDEX IF NOT EXISTS idx_node_blocks_blocker ON node_blocks(blocked_on_node_id, cleared_at);
";

const COLUMNS: &str = "id, node_id, blocked_on_node_id, reason, created_by, created_at, cleared_at, cleared_by, for_review";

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
    #[serde(default)]
    pub for_review: bool,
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
        for_review: row.get(8)?,
    })
}

/// The oldest active block, if any.
pub fn active_for_node(conn: &Connection, node: Uuid) -> Result<Option<NodeBlock>> {
    Ok(active_blocks(conn, node)?.into_iter().next())
}

pub fn active_blocks(conn: &Connection, node: Uuid) -> Result<Vec<NodeBlock>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM node_blocks WHERE node_id = ?1 AND cleared_at IS NULL ORDER BY created_at, rowid"
    ))?;
    let rows = stmt.query_map(params![uuid_to_blob(node)], map_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn list_active(conn: &Connection) -> Result<Vec<NodeBlock>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM node_blocks WHERE cleared_at IS NULL ORDER BY created_at, rowid"
    ))?;
    let rows = stmt.query_map([], map_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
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

/// Record a block that applies immediately.
pub fn block(conn: &Connection, actor: &str, node: Uuid, on: Uuid, reason: &str) -> Result<NodeBlock> {
    record(conn, actor, node, on, reason, false)
}

/// Record a prerequisite for verification and review.
pub fn require_release(conn: &Connection, actor: &str, node: Uuid, on: Uuid, reason: &str) -> Result<NodeBlock> {
    record(conn, actor, node, on, reason, true)
}

fn record(conn: &Connection, actor: &str, node: Uuid, on: Uuid, reason: &str, for_review: bool) -> Result<NodeBlock> {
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
    let active = active_blocks(conn, node)?;
    if let Some(existing) = active.iter().find(|b| b.blocked_on_node_id == on && b.for_review == for_review) {
        return Ok(existing.clone());
    }
    if !for_review && let Some(existing) = active.iter().find(|b| !b.for_review) {
        bail!("the node is already blocked on {}; unblock it first", existing.blocked_on_node_id);
    }
    let cycle: bool = conn.query_row(
        "WITH RECURSIVE prerequisites(id) AS (
             SELECT ?1
             UNION
             SELECT b.blocked_on_node_id FROM node_blocks b
             JOIN prerequisites p ON p.id = b.node_id WHERE b.cleared_at IS NULL
         ) SELECT EXISTS(SELECT 1 FROM prerequisites WHERE id = ?2)",
        params![uuid_to_blob(on), uuid_to_blob(node)],
        |row| row.get(0),
    )?;
    if cycle {
        bail!("that would be a cycle: {on} (directly or through others) is blocked on this node");
    }
    let id = Uuid::new_v4();
    let now = now_ms();
    conn.execute(
        &format!("INSERT INTO node_blocks ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7)"),
        params![uuid_to_blob(id), uuid_to_blob(node), uuid_to_blob(on), reason.trim(), actor, now, for_review],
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
        for_review,
    })
}

/// Clear an individual block. With no target, keep the single-block command
/// available for nodes that have exactly one block.
pub fn clear(conn: &Connection, node: Uuid, by: &str) -> Result<NodeBlock> {
    let blocks = active_blocks(conn, node)?;
    match blocks.as_slice() {
        [] => bail!("the node is not blocked"),
        [block] => clear_block(conn, node, block.id, by),
        _ => bail!("the node has multiple blocks; choose a block to remove"),
    }
}

pub fn clear_block(conn: &Connection, node: Uuid, id: Uuid, by: &str) -> Result<NodeBlock> {
    let Some(mut block) = active_blocks(conn, node)?.into_iter().find(|b| b.id == id) else {
        bail!("the block is no longer active on this node");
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
