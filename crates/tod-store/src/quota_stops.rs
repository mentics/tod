//! The provider-quota-stop statistic (shepherd gap 88): runs that stay
//! stopped after the provider's usage limit has reset.
//!
//! tod waits out a usage limit by itself (`Outcome::acp_quota_wait`), but a
//! run can still end *stopped* on one (retries exhausted, an older record, a
//! reset nobody scheduled a wake for) and then sit there long after the
//! window reopened. Nothing said so. Every write of a node's run state
//! ([`crate::run_state::set`], the one place the local runner, the app and
//! the daemon write through) and the daemon's pass ([`sweep`], for rows that
//! arrived by sync from a sandbox's supervisor) call [`note`], which keeps
//! one `quota_stops` row per stop: normalised fields only (provider, window,
//! reset time, node), never the error text. [`stats`] reports the stops still
//! open after their reset and how long closed ones stayed stopped past it.
//!
//! The table is machine-local and holds no node content, so like
//! `incident_sighting_log` it has no `journey_changes` trigger: it is a
//! derived log of `run_state`, whose own writes are journaled.

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Created with the incident tables on every writer open (`schema.rs`), never
/// lazily: readers (`tod-cli lessons stats`) are read-only connections.
pub const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS quota_stops (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        node_id    BLOB NOT NULL,
        provider   TEXT NOT NULL,
        window     TEXT NOT NULL,
        reset_at   INTEGER NOT NULL,
        estimated  INTEGER NOT NULL DEFAULT 0,
        stopped_at INTEGER NOT NULL,
        cleared_at INTEGER
    );
    CREATE INDEX IF NOT EXISTS idx_quota_stops_node ON quota_stops(node_id, cleared_at);
";

/// How long closed stops are kept.
pub const KEEP_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// The window [`stats`] reads when none is given.
pub const DEFAULT_WINDOW_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const HOUR_MS: i64 = 60 * 60 * 1000;

/// A usage-limit stop, in normalised fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    /// `claude`, `openai` or `unknown`.
    pub provider: &'static str,
    /// `5h`, `weekly` or `unknown`.
    pub window: &'static str,
    pub reset_at_ms: i64,
    /// The reset was not reported: it is the window's length from the stop.
    pub estimated: bool,
}

/// Whether a stopped run's reason is a provider usage limit.
pub fn classify(text: &str, stopped_at: i64) -> Option<Stop> {
    use crate::incident_class::{AcpUsageWindow, acp_rate_limit_reset_ms, acp_usage_window_without_reset};
    let lower = text.to_ascii_lowercase();
    let acp_reset = acp_rate_limit_reset_ms(text);
    let acp_window = acp_usage_window_without_reset(text);
    let is_limit = acp_reset.is_some()
        || acp_window.is_some()
        || ["usage limit", "usage_limit", "weekly limit", "hour limit", "hit your limit", "5-hour limit"]
            .iter()
            .any(|p| lower.contains(p));
    if !is_limit {
        return None;
    }
    let provider = if lower.contains("openai") || lower.contains("codex") || lower.contains("gpt") {
        "openai"
    } else if lower.contains("claude") || lower.contains("anthropic") {
        "claude"
    } else {
        "unknown"
    };
    let window = match acp_window {
        Some(AcpUsageWindow::FiveHour) => "5h",
        Some(AcpUsageWindow::Weekly) => "weekly",
        None if lower.contains("weekly") || lower.contains("seven_day") || lower.contains("7-day") => "weekly",
        None if lower.contains("5-hour") || lower.contains("five_hour") || lower.contains("hour limit") => "5h",
        None => "unknown",
    };
    let suffix = text
        .rsplit_once('|')
        .and_then(|(_, t)| t.trim().parse::<i64>().ok())
        .filter(|ms| *ms > 1_000_000_000_000);
    let (reset_at_ms, estimated) = match acp_reset.or(suffix) {
        Some(at) => (at, false),
        None => {
            let hours = match window {
                "5h" => 5,
                "weekly" => 7 * 24,
                _ => 1,
            };
            (stopped_at.saturating_add(hours * HOUR_MS), true)
        }
    };
    Some(Stop { provider, window, reset_at_ms, estimated })
}

/// Record what a node's run state now says: a quota stop opens a row (once
/// per stop), anything else closes the node's open one.
pub fn note(conn: &Connection, node: Uuid, stopped: bool, text: &str, at: i64) -> Result<()> {
    let stop = if stopped { classify(text, at) } else { None };
    let open: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT id, provider, window FROM quota_stops WHERE node_id = ?1 AND cleared_at IS NULL",
            params![uuid_to_blob(node)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match (&open, &stop) {
        (Some((_, p, w)), Some(s)) if p == s.provider && w == s.window => return Ok(()),
        (Some((id, ..)), _) => {
            conn.execute("UPDATE quota_stops SET cleared_at = ?2 WHERE id = ?1", params![id, at])?;
        }
        _ => {}
    }
    if let Some(s) = stop {
        conn.execute(
            "INSERT INTO quota_stops (node_id, provider, window, reset_at, estimated, stopped_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![uuid_to_blob(node), s.provider, s.window, s.reset_at_ms, s.estimated, at],
        )?;
    }
    conn.execute("DELETE FROM quota_stops WHERE cleared_at IS NOT NULL AND cleared_at < ?1", params![at - KEEP_MS])?;
    Ok(())
}

/// Bring the log in line with every node's current run state (rows that came
/// by sync never pass through [`crate::run_state::set`] here).
pub fn sweep(conn: &Connection, now: i64) -> Result<()> {
    let mut stmt = conn.prepare("SELECT node_id, phase, reason_text, since FROM run_state")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((blob_to_uuid_sql(&r.get::<_, Vec<u8>>(0)?)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (node, phase, text, since) in rows {
        let stopped = phase == "stopped";
        let open: bool = conn
            .query_row(
                "SELECT 1 FROM quota_stops WHERE node_id = ?1 AND cleared_at IS NULL",
                params![uuid_to_blob(node)],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        // A stop not yet logged starts when the row did; a logged one is
        // compared by provider and window, never re-timed.
        if stopped || open {
            note(conn, node, stopped, &text, if stopped && !open { since } else { now })?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct QuotaStopStats {
    pub since_ms: i64,
    /// Stops in the window, by `provider/window`.
    pub by_window: BTreeMap<String, u64>,
    /// Stops still open whose reset has passed.
    pub open_past_reset: Vec<OpenStop>,
    /// Stops still open whose reset has not come.
    pub open_before_reset: u64,
    /// Closed stops that outlasted their reset, and how long (ms) each stayed.
    pub closed_past_reset: u64,
    pub closed_past_reset_total_ms: i64,
    pub closed_past_reset_max_ms: i64,
    /// Closed stops that ended before the reset (the user resumed early).
    pub closed_before_reset: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenStop {
    pub node: Uuid,
    pub provider: String,
    pub window: String,
    pub reset_at: i64,
    pub estimated: bool,
    /// How long it has been stopped past the reset (ms).
    pub past_reset_ms: i64,
}

pub fn stats(conn: &Connection, since_ms: i64, now: i64) -> Result<QuotaStopStats> {
    let mut s = QuotaStopStats { since_ms, ..Default::default() };
    let mut stmt = conn.prepare(
        "SELECT node_id, provider, window, reset_at, estimated, cleared_at FROM quota_stops
         WHERE stopped_at >= ?1 OR cleared_at IS NULL ORDER BY stopped_at",
    )?;
    let rows = stmt
        .query_map(params![since_ms], |r| {
            Ok((
                blob_to_uuid_sql(&r.get::<_, Vec<u8>>(0)?)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, bool>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (node, provider, window, reset_at, estimated, cleared) in rows {
        *s.by_window.entry(format!("{provider}/{window}")).or_default() += 1;
        match cleared {
            None if now > reset_at => {
                s.open_past_reset.push(OpenStop { node, provider, window, reset_at, estimated, past_reset_ms: now - reset_at })
            }
            None => s.open_before_reset += 1,
            Some(at) if at > reset_at => {
                s.closed_past_reset += 1;
                s.closed_past_reset_total_ms += at - reset_at;
                s.closed_past_reset_max_ms = s.closed_past_reset_max_ms.max(at - reset_at);
            }
            Some(_) => s.closed_before_reset += 1,
        }
    }
    s.open_past_reset.sort_by_key(|o| std::cmp::Reverse(o.past_reset_ms));
    Ok(s)
}

#[cfg(test)]
mod tests;
