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

use crate::outline::repos::{NodeRepo, generator::GeneratorRepo};
use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use uuid::Uuid;

pub const TABLE: &str = "node_blocks";

/// Who clears a block that the blocker's release satisfied.
pub const CLEARED_BY_AUTOPILOT: &str = "autopilot";
pub const LINEAR_SYNC: &str = "linear-sync";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinearPrerequisite {
    pub id: Uuid,
    pub identifier: String,
}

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
        for_review         INTEGER NOT NULL DEFAULT 0,
        linear_issue       TEXT
    );
    CREATE INDEX IF NOT EXISTS idx_node_blocks_node ON node_blocks(node_id, cleared_at);
    CREATE INDEX IF NOT EXISTS idx_node_blocks_blocker ON node_blocks(blocked_on_node_id, cleared_at);
";

const COLUMNS: &str = "id, node_id, blocked_on_node_id, reason, created_by, created_at, cleared_at, cleared_by, for_review, linear_issue";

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
    #[serde(default)]
    pub linear_issue: Option<String>,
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
        linear_issue: row.get(9)?,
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
    if let Some(existing) = active.iter().find(|b| b.blocked_on_node_id == on && b.for_review == for_review && b.linear_issue.is_none()) {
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
        &format!("INSERT INTO node_blocks ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, ?7, NULL)"),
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
        linear_issue: None,
    })
}

/// A blocker in one of these states has shipped.
pub fn shipped(state: &str) -> bool {
    matches!(state, "released" | "learn" | "done")
}

/// Reconcile a complete Linear snapshot. The writer runs this in a transaction.
pub fn sync_linear(
    conn: &Connection, node: Uuid, ticket: &str, issue: &str, prerequisites: &[LinearPrerequisite],
) -> Result<Vec<String>> {
    if crate::sync::slice::slice_info(conn)?.is_some() {
        bail!("Linear blocker sync runs on the machine that holds all TOD tasks");
    }
    let nodes = NodeRepo::new(conn);
    if nodes.get_ticket_id(node)?.as_deref() != Some(ticket) {
        bail!("the node's linked ticket changed while reading Linear");
    }
    let mut existing = active_blocks(conn, node)?;
    // The old import wrote a fixed reason and the local counterpart. Adopt
    // those rows, including when their Linear relation has since disappeared.
    for row in existing.iter_mut().filter(|row| row.for_review && row.linear_issue.is_none()) {
        if let Some(identifier) = nodes.get_ticket_id(row.blocked_on_node_id)?
            && row.reason == format!("{issue} is blocked by {identifier} in Linear")
        {
            row.linear_issue = Some(identifier);
        }
    }
    let mut pending = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let now = now_ms();
    for prerequisite in prerequisites {
        let identifier = &prerequisite.identifier;
        if !seen.insert(identifier) {
            continue;
        }
        let mut work = Vec::new();
        for holder in GeneratorRepo::new(conn).holders_of(identifier)? {
            if holder.node_id != node && let Some(state) = nodes.get_lifecycle(holder.node_id)? {
                work.push((holder.node_id, state));
            }
        }
        let reason = format!("{issue} is blocked by {identifier} in Linear");
        let prior = existing.iter().position(|row| row.linear_issue.as_deref() == Some(identifier))
            .map(|index| existing.remove(index));
        let mut selected = work.iter().filter(|(id, _)| existing.iter().any(|row| {
            row.linear_issue.is_none() && row.blocked_on_node_id == *id
        }));
        let target = match work.as_slice() {
            [target] => Some(target),
            _ => selected.next().filter(|_| selected.next().is_none()),
        };
        let released = target.is_some_and(|(_, state)| shipped(state));
        // An unresolved relation still holds review. Its Linear UUID stands in
        // for the missing work node until a later refresh can map the ticket.
        let on = target.map_or(prerequisite.id, |(id, _)| *id);
        let manually_held = existing.iter().any(|row| {
            row.linear_issue.is_none() && row.blocked_on_node_id == on
        });
        if !released {
            pending.push(identifier.clone());
        }

        if let Some(row) = prior {
            if row.blocked_on_node_id != on || row.created_by != LINEAR_SYNC || row.reason != reason
            {
                conn.execute(
                    "UPDATE node_blocks SET blocked_on_node_id = ?2, linear_issue = ?3, reason = ?4, created_by = ?5 WHERE id = ?1",
                    params![uuid_to_blob(row.id), uuid_to_blob(on), identifier, reason, LINEAR_SYNC],
                )?;
            }
        } else if !released && !manually_held {
            conn.execute(
                &format!("INSERT INTO node_blocks ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, NULL, 1, ?7)"),
                params![uuid_to_blob(Uuid::new_v4()), uuid_to_blob(node), uuid_to_blob(on), reason, LINEAR_SYNC, now, identifier],
            )?;
        }
    }
    for row in existing.iter().filter(|row| row.linear_issue.is_some()) {
        conn.execute(
            "UPDATE node_blocks SET cleared_at = ?2, cleared_by = ?3 WHERE id = ?1",
            params![uuid_to_blob(row.id), now, LINEAR_SYNC],
        )?;
    }
    Ok(pending)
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
    if block.linear_issue.is_some() && by != CLEARED_BY_AUTOPILOT {
        bail!("this blocker is synced from Linear; change its Blocked by link there");
    }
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
