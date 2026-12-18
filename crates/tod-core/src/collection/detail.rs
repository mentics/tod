//! What an inspector shows about one item beyond its fields: its own
//! changes over time and its agent cost. History comes from what the store
//! already records: the journal (`journey_changes`: every change to the item's
//! rows), the node timeline (`tod_store::node_timeline`: phase changes and
//! gate checks) and its agent sessions. Nothing is invented: an item with no
//! recorded turns has no cost.

use std::collections::BTreeSet;

use anyhow::Result;
use rusqlite::{Connection, params};
use tod_store::{
    conversation_usage,
    node_timeline::TimelineRepo,
    outline::uuid_blob::uuid_to_blob,
};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Line {
    pub at_ms: i64,
    pub text: String,
    pub failed: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Detail {
    /// What the item's agent sessions cost at list prices (`$1.23`, `$1.23 + 3 unpriced`
    /// when some turns could not be priced, `3 unpriced turns` when none could); `None` when no session of it
    /// recorded a turn.
    pub cost: Option<String>,
    /// Per model, the turns with no known price and their tokens (`37 turns
    /// on gpt-6.2-sol (1.2M tokens) with no known price`); empty when every
    /// turn was priced.
    pub unpriced: Vec<String>,
    /// Newest first.
    pub activity: Vec<Line>,
}

/// The most lines shown.
pub const LIMIT: usize = 12;

pub fn load(conn: &Connection, node: Uuid) -> Result<Detail> {
    let mut lines = Vec::new();
    for entry in TimelineRepo::new(conn).list(node)? {
        lines.push(Line { at_ms: entry.at, text: entry.title, failed: entry.failed });
    }
    lines.extend(journal(conn, node)?);
    let mut stmt = conn.prepare(
        "SELECT session_name, created_at FROM conversations WHERE COALESCE(focus_node_id, focus_id) = ?1",
    )?;
    let sessions = stmt.query_map(params![uuid_to_blob(node)], |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?))
    })?;
    for session in sessions {
        let (name, at_ms) = session?;
        let text = match name.filter(|name| !name.trim().is_empty()) {
            Some(name) => format!("Agent session started: {name}"),
            None => "Agent session started".to_string(),
        };
        lines.push(Line { at_ms, text, failed: false });
    }
    lines.sort_by(|a, b| b.at_ms.cmp(&a.at_ms));
    lines.dedup_by(|a, b| a.text == b.text && (b.at_ms - a.at_ms).abs() < 60_000);
    lines.truncate(LIMIT);
    let spent = conversation_usage::node_cost(conn, node)?;
    Ok(Detail { cost: spent.label(), unpriced: spent.unpriced_lines(), activity: lines })
}

/// The item's own changes, from the journal.
fn journal(conn: &Connection, node: Uuid) -> Result<Vec<Line>> {
    let mut stmt = conn.prepare(
        "SELECT tbl, row_id, op, old_state, new_state, at FROM journey_changes
         WHERE node_id = ?1 AND tbl IN
           ('nodes','node_lifecycle','node_tags','node_obligations','node_fields','outline_entries','item_links','node_plan_steps')
         ORDER BY id DESC LIMIT 300",
    )?;
    let rows = stmt.query_map(params![uuid_to_blob(node)], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for row in rows {
        let (table, row_id, op, old, new, at) = row?;
        let Ok(at_ms) = at.parse::<i64>() else { continue };
        let text = match (table.as_str(), op.as_str()) {
            ("nodes", "insert") => "Created".to_string(),
            ("nodes", "update") => "Edited".to_string(),
            ("node_lifecycle", "update") => match (old, new) {
                (Some(old), Some(new)) if old != new => format!("Moved from {old} to {new}"),
                _ => continue,
            },
            ("node_lifecycle", "insert") => match new {
                Some(new) => format!("Entered the lifecycle at {new}"),
                None => continue,
            },
            ("node_tags", "update" | "insert") => "Tags changed".to_string(),
            ("node_fields", "update" | "insert") => "Fields changed".to_string(),
            ("outline_entries", "update") => "Moved in the outline".to_string(),
            ("node_obligations", "insert") => "Obligation added".to_string(),
            ("node_obligations", "update") => "Obligation changed".to_string(),
            ("node_obligations", "delete") => "Obligation removed".to_string(),
            ("node_plan_steps", "insert" | "update" | "delete") => "Plan changed".to_string(),
            ("item_links", "insert") => link_text(conn, node, &row_id, true)?,
            ("item_links", "delete") => "Link removed".to_string(),
            _ => continue,
        };
        // A burst of the same change (a plan edited step by step) is one line.
        if !seen.insert((text.clone(), at_ms / 60_000)) {
            continue;
        }
        out.push(Line { at_ms, text, failed: false });
    }
    Ok(out)
}

/// `Linked: Exercised by Query bar`, read from the link while it exists.
fn link_text(conn: &Connection, node: Uuid, row_id: &str, _added: bool) -> Result<String> {
    let found: Option<(String, String, Vec<u8>, Vec<u8>)> = conn
        .query_row(
            "SELECT t.name, t.reverse_name, l.from_node, l.to_node FROM item_links l
             JOIN relationship_types t ON t.id = l.type_id WHERE hex(l.id) = ?1",
            params![row_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })?;
    let Some((name, reverse, from, to)) = found else { return Ok("Linked".to_string()) };
    let mine = uuid_to_blob(node);
    let (label, other) = if from == mine { (name, to) } else { (reverse, from) };
    let title: Option<String> = conn
        .query_row("SELECT title FROM nodes WHERE id = ?1", params![other], |r| r.get(0))
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })?;
    Ok(match title {
        Some(title) => format!("Linked: {label} {title}"),
        None => format!("Linked: {label}"),
    })
}
