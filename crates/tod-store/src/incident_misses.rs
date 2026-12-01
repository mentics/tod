//! The classifier-miss statistic (shepherd gap 130): what tod's incident
//! classifier saw, kept long enough to show when it keeps missing.
//!
//! `incident_sightings` forgets after [`crate::incidents::WINDOW_MS`] and when
//! an incident opens, so it cannot answer "how many requests per signature per
//! hour". Every failure that reaches the classifier is therefore also appended
//! to `incident_sighting_log` (created with the incident tables: a signature,
//! its kind, the node, a normalised leading prefix of the error and a short
//! sample), pruned after [`KEEP_MS`]. [`suspected_misses`] reads it: two or
//! more signatures seen on one node each (`tool_broken` or `work`, the kinds
//! that mean "no rule matched") whose normalised prefixes agree, on different
//! nodes, are one failure the classifier hashed apart. Gap 127 (Postgres
//! resets, each its own `tool_broken:<hash>`) is the case this catches.
//! [`file_lessons`] writes one lesson per group so process review can propose a
//! classifier rule.

use crate::lessons::{self, NewLesson};
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// How long the log is kept.
pub const KEEP_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The window the statistic and the lessons read when none is given.
pub const DEFAULT_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
/// How many leading words of the normalised text decide "the same failure".
const PREFIX_WORDS: usize = 6;
const SAMPLE_CHARS: usize = 200;

/// The first words of `text`, lowercased, with numbers, addresses, hosts, ids
/// and paths masked, so texts that differ only in those compare equal.
pub fn normalise_prefix(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut prev = "";
    let mut out = Vec::new();
    for w in line.split_whitespace() {
        let masked = if is_single_label_host(prev, w) { "<host>".to_string() } else { mask_word(w) };
        prev = w;
        if !masked.is_empty() {
            out.push(masked);
        }
        if out.len() == PREFIX_WORDS {
            break;
        }
    }
    out.join(" ")
}

/// Words that introduce a host: `at "db"`, `host "db"`.
fn is_host_cue(word: &str) -> bool {
    let w = word.trim_matches(|c: char| !c.is_ascii_alphabetic()).to_lowercase();
    matches!(w.as_str(), "host" | "hostname" | "server" | "at" | "to" | "on" | "from")
}

/// A one-word host (a compose service such as `db`; gap 131 treats these as
/// local, so they differ per node and must not split a failure): only where
/// the text marks it as a host, never an ordinary word. Marked is a quoted
/// word after a host cue, `host=x`, `scheme://x`, or `x:port`.
fn is_single_label_host(prev: &str, word: &str) -> bool {
    let label = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let has_letter = |s: &str| s.chars().any(|c| c.is_ascii_alphabetic());
    let w = word.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '[' | ']'));
    if let Some((_, rest)) = w.split_once("://") {
        let host = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
        let host = host.split(['/', ':']).next().unwrap_or("");
        return label(host) && has_letter(host);
    }
    if let Some((key, v)) = w.split_once('=') {
        let v = v.trim_matches(|c: char| matches!(c, '"' | '\''));
        return matches!(key.to_lowercase().as_str(), "host" | "hostname") && label(v) && has_letter(v);
    }
    if let Some((h, port)) = w.rsplit_once(':') {
        let port = port.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';'));
        return label(h) && has_letter(h) && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit());
    }
    let quoted = w
        .strip_prefix('"')
        .and_then(|r| r.strip_suffix('"'))
        .or_else(|| w.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')));
    if let Some(inner) = quoted {
        return is_host_cue(prev) && label(inner) && has_letter(inner);
    }
    false
}

fn mask_word(word: &str) -> String {
    let w = word
        .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | ':' | '.'))
        .to_lowercase();
    if w.is_empty() {
        return String::new();
    }
    if w.contains('/') || w.contains('\\') {
        return "<path>".into();
    }
    // A dotted name (a host, a file) with letters: its letters are its
    // identity, not the failure's. Without letters it is an address or number.
    if w.contains('.') && w.chars().any(|c| c.is_ascii_alphabetic()) && !w.starts_with("0x") {
        return "<host>".into();
    }
    if w.chars().any(|c| c.is_ascii_digit()) {
        return "#".into();
    }
    if w.len() >= 8 && w.chars().all(|c| c.is_ascii_hexdigit()) {
        return "<id>".into();
    }
    w
}

/// Append one sighting to the log, and prune what has aged out.
pub fn log(conn: &Connection, node: Uuid, kind: &str, signature: &str, error: &str, now: i64) -> Result<()> {
    conn.execute("DELETE FROM incident_sighting_log WHERE seen_at < ?1", params![now - KEEP_MS])?;
    let sample: String = error.trim().chars().take(SAMPLE_CHARS).collect();
    conn.execute(
        "INSERT INTO incident_sighting_log (seen_at, node_id, signature, kind, prefix, sample)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![now, uuid_to_blob(node), signature, kind, normalise_prefix(error), sample],
    )?;
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SightingStats {
    /// The window start (ms).
    pub since_ms: i64,
    pub total: u64,
    pub by_kind: BTreeMap<String, u64>,
    pub signatures: u64,
    /// Signatures seen on exactly one node.
    pub single_node_signatures: u64,
    /// Sightings by whole hours before now (0 = the last hour).
    pub by_hours_ago: BTreeMap<u64, u64>,
    pub suspected_misses: Vec<Miss>,
}

/// Singleton signatures on different nodes whose texts share a leading prefix.
#[derive(Debug, Clone, Serialize)]
pub struct Miss {
    /// The normalised prefix; the group's key.
    pub prefix: String,
    /// The signatures hashed apart, one node each.
    pub signatures: Vec<String>,
    pub nodes: Vec<Uuid>,
    pub count: u64,
    pub sample: String,
    pub first_node: Uuid,
}

impl Miss {
    /// The lesson's event key: once per group.
    pub fn key(&self) -> String {
        format!("sighting_miss:{}", crate::failure_signature::hash_hex(&self.prefix))
    }
}

struct Row {
    node: Uuid,
    signature: String,
    kind: String,
    prefix: String,
    sample: String,
    seen_at: i64,
}

fn rows(conn: &Connection, since_ms: i64) -> Result<Vec<Row>> {
    let mut stmt = conn.prepare(
        "SELECT node_id, signature, kind, prefix, sample, seen_at FROM incident_sighting_log
         WHERE seen_at >= ?1 ORDER BY seen_at, id",
    )?;
    let out = stmt
        .query_map(params![since_ms], |r| {
            Ok(Row {
                node: blob_to_uuid_sql(&r.get::<_, Vec<u8>>(0)?)?,
                signature: r.get(1)?,
                kind: r.get(2)?,
                prefix: r.get(3)?,
                sample: r.get(4)?,
                seen_at: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(out)
}

fn misses_of(rows: &[Row]) -> Vec<Miss> {
    let mut nodes_of: BTreeMap<&str, BTreeSet<Uuid>> = BTreeMap::new();
    for r in rows {
        nodes_of.entry(&r.signature).or_default().insert(r.node);
    }
    let mut groups: BTreeMap<&str, Vec<&Row>> = BTreeMap::new();
    for r in rows {
        let singleton = nodes_of.get(r.signature.as_str()).is_some_and(|n| n.len() == 1);
        if singleton && matches!(r.kind.as_str(), "tool_broken" | "work") && !r.prefix.is_empty() {
            groups.entry(&r.prefix).or_default().push(r);
        }
    }
    let mut out = Vec::new();
    for (prefix, group) in groups {
        let signatures: BTreeSet<String> = group.iter().map(|r| r.signature.clone()).collect();
        let nodes: BTreeSet<Uuid> = group.iter().map(|r| r.node).collect();
        if signatures.len() < 2 || nodes.len() < 2 {
            continue;
        }
        out.push(Miss {
            prefix: prefix.to_string(),
            signatures: signatures.into_iter().collect(),
            nodes: nodes.into_iter().collect(),
            count: group.len() as u64,
            sample: group[0].sample.clone(),
            first_node: group[0].node,
        });
    }
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.prefix.cmp(&b.prefix)));
    out
}

/// The suspected misses in the window starting at `since_ms`.
pub fn suspected_misses(conn: &Connection, since_ms: i64) -> Result<Vec<Miss>> {
    Ok(misses_of(&rows(conn, since_ms)?))
}

/// The statistic over the window from `since_ms` to `now`.
pub fn stats(conn: &Connection, since_ms: i64, now: i64) -> Result<SightingStats> {
    let rows = rows(conn, since_ms)?;
    let mut s = SightingStats { since_ms, ..Default::default() };
    let mut sig_nodes: BTreeMap<&str, BTreeSet<Uuid>> = BTreeMap::new();
    for r in &rows {
        s.total += 1;
        *s.by_kind.entry(r.kind.clone()).or_default() += 1;
        sig_nodes.entry(&r.signature).or_default().insert(r.node);
        let hours = u64::try_from(((now - r.seen_at) / 3_600_000).max(0)).unwrap_or(0);
        *s.by_hours_ago.entry(hours).or_default() += 1;
    }
    s.signatures = sig_nodes.len() as u64;
    s.single_node_signatures = sig_nodes.values().filter(|n| n.len() == 1).count() as u64;
    s.suspected_misses = misses_of(&rows);
    Ok(s)
}

/// Write one lesson for each suspected-miss group of the last
/// [`DEFAULT_WINDOW_MS`], once per group key. Returns how many were written.
pub fn file_lessons(conn: &Connection, now: i64) -> Result<usize> {
    let mut written = 0;
    for miss in suspected_misses(conn, now - DEFAULT_WINDOW_MS)? {
        let summary = format!(
            "{} failures on {} nodes hashed to {} different signatures but start alike (`{}`), so no incident opened. \
             The classifier is missing a rule for this failure (as it was for the Postgres resets of gap 127). Sample: {}",
            miss.count,
            miss.nodes.len(),
            miss.signatures.len(),
            miss.prefix,
            miss.sample
        );
        let new = NewLesson {
            node_id: miss.first_node,
            source: lessons::SOURCE_INCIDENT.to_string(),
            category: lessons::CATEGORY_APP_SHOULD_HANDLE.to_string(),
            target: "tod code: incident_class (a classifier rule)".to_string(),
            summary,
            ..Default::default()
        };
        if lessons::record_once(conn, &new, &miss.key())?.is_some() {
            written += 1;
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests;
