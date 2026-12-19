//! Mechanical evidence collected during a review stay. A stay is queued
//! when it ends, so an interrupted capture can be retried.
use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::lessons::{self, NewLesson, misses::Miss};
use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS review_turn_heads (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        seq INTEGER NOT NULL,
        edge TEXT NOT NULL CHECK (edge IN ('before', 'after')),
        at INTEGER NOT NULL,
        evidence TEXT NOT NULL,
        UNIQUE(conversation_id, seq, edge)
    );
    CREATE INDEX IF NOT EXISTS idx_review_turn_heads_node ON review_turn_heads(node_id, at);
    CREATE TABLE IF NOT EXISTS review_rejections (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        finding_id BLOB NOT NULL,
        at INTEGER NOT NULL,
        action TEXT NOT NULL CHECK (action IN ('fix_rejected', 'user_reopened'))
    );
    CREATE INDEX IF NOT EXISTS idx_review_rejections_node ON review_rejections(node_id, at);
    CREATE TABLE IF NOT EXISTS review_stays (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        phase TEXT NOT NULL,
        start_at INTEGER NOT NULL,
        end_at INTEGER NOT NULL,
        captured INTEGER NOT NULL DEFAULT 0,
        UNIQUE(node_id, phase, start_at)
    );
    CREATE INDEX IF NOT EXISTS idx_review_stays_pending ON review_stays(captured, end_at);
";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Evidence {
    Heads(BTreeMap<String, String>),
    Unavailable(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnHead {
    pub node: Uuid,
    pub conversation: Uuid,
    pub seq: i64,
    pub after: bool,
    pub at: i64,
    pub evidence: Evidence,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stay {
    pub id: Uuid,
    pub node: Uuid,
    pub phase: String,
    pub start_at: i64,
    pub end_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindingLesson {
    pub key: String,
    pub lesson: NewLesson,
    pub misses: Vec<Miss>,
    #[serde(default)]
    pub replay: Option<crate::improvement_cases::Evidence>,
}

pub fn record_head(conn: &Connection, head: &TurnHead) -> Result<()> {
    conn.execute(
        "INSERT INTO review_turn_heads (id, node_id, conversation_id, seq, edge, at, evidence)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(conversation_id, seq, edge) DO NOTHING",
        params![
            uuid_to_blob(crate::natural_ids::review_turn_head_id(
                head.conversation,
                head.seq,
                if head.after { "after" } else { "before" },
            )),
            uuid_to_blob(head.node),
            uuid_to_blob(head.conversation),
            head.seq,
            if head.after { "after" } else { "before" },
            head.at,
            serde_json::to_string(&head.evidence)?
        ],
    )?;
    Ok(())
}

pub fn record_response(
    conn: &Connection,
    actor: &str,
    finding: &crate::review::ReviewFinding,
    status: &str,
) -> Result<()> {
    use crate::review::{FINDING_OPEN, FINDING_REJECTED};
    let status = status.trim().to_ascii_lowercase();
    let action = if actor == crate::interview::ACTOR_USER
        && finding.status == FINDING_REJECTED
        && status == FINDING_OPEN
    {
        "user_reopened"
    } else if status == FINDING_REJECTED && finding.status != FINDING_REJECTED {
        let Some(id) = crate::conversation::actor_conversation(actor) else {
            return Ok(());
        };
        let conversation = crate::conversation::ConversationRepo::new(conn).get(id)?;
        if !conversation.is_some_and(|c| {
            c.protocol.as_str() == "fix" && c.focus.node_id() == Some(finding.node_id)
        }) {
            return Ok(());
        }
        "fix_rejected"
    } else {
        return Ok(());
    };
    conn.execute(
        "INSERT INTO review_rejections VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            uuid_to_blob(Uuid::new_v4()),
            uuid_to_blob(finding.node_id),
            uuid_to_blob(finding.id),
            now_ms(),
            action
        ],
    )?;
    Ok(())
}

pub fn approvals(conn: &Connection, finding: Uuid, stay: &Stay) -> Result<(bool, bool)> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(action = 'fix_rejected'), 0), COALESCE(MAX(action = 'user_reopened'), 0)
         FROM review_rejections WHERE node_id = ?1 AND finding_id = ?2 AND at >= ?3 AND at <= ?4",
        params![uuid_to_blob(stay.node), uuid_to_blob(finding), stay.start_at, stay.end_at],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

pub fn enqueue(
    conn: &Connection,
    node: Uuid,
    phase: &str,
    start_at: i64,
    end_at: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO review_stays (id, node_id, phase, start_at, end_at)
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(node_id, phase, start_at) DO NOTHING",
        params![
            uuid_to_blob(crate::natural_ids::review_stay_id(node, phase, start_at)),
            uuid_to_blob(node),
            phase,
            start_at,
            end_at
        ],
    )?;
    Ok(())
}

/// Floor of the uncaptured part of an ongoing PR phase.
pub fn uncaptured_since(
    conn: &Connection,
    node: Uuid,
    phase: &str,
    phase_start: i64,
) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(end_at), ?3) FROM review_stays
         WHERE node_id = ?1 AND phase = ?2 AND start_at >= ?3",
        params![uuid_to_blob(node), phase, phase_start],
        |row| row.get(0),
    )?)
}

pub fn pending(conn: &Connection, node: Option<Uuid>) -> Result<Vec<Stay>> {
    let mut stmt = conn.prepare(
        "SELECT id, node_id, phase, start_at, end_at FROM review_stays
         WHERE captured = 0 AND (?1 IS NULL OR node_id = ?1) ORDER BY end_at, id LIMIT 16",
    )?;
    Ok(stmt
        .query_map([node.map(uuid_to_blob)], |row| {
            Ok(Stay {
                id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                node: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
                phase: row.get(2)?,
                start_at: row.get(3)?,
                end_at: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn revision_before(conn: &Connection, conversation: Uuid, at: i64) -> Result<Option<Evidence>> {
    let saved: Option<String> = conn.query_row(
        "SELECT evidence FROM review_turn_heads
         WHERE conversation_id = ?1 AND edge = 'before' AND at <= ?2
         ORDER BY at DESC, seq DESC LIMIT 1",
        params![uuid_to_blob(conversation), at], |row| row.get(0),
    ).optional()?;
    Ok(saved.map(|text| serde_json::from_str(&text)).transpose()?)
}

pub fn heads(conn: &Connection, stay: &Stay) -> Result<Vec<(TurnHead, String)>> {
    let mut stmt = conn.prepare(
        "SELECT h.conversation_id, h.seq, h.edge, h.at, h.evidence, c.protocol
         FROM review_turn_heads h JOIN conversations c ON c.id = h.conversation_id
         WHERE h.node_id = ?1 AND h.at BETWEEN ?2 AND ?3
         ORDER BY h.at, h.seq, h.edge DESC",
    )?;
    let mut rows = stmt.query(params![uuid_to_blob(stay.node), stay.start_at, stay.end_at])?;
    let mut heads = Vec::new();
    while let Some(row) = rows.next()? {
        heads.push((
            TurnHead {
                node: stay.node,
                conversation: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                seq: row.get(1)?,
                after: row.get::<_, String>(2)? == "after",
                at: row.get(3)?,
                evidence: serde_json::from_str(&row.get::<_, String>(4)?)?,
            },
            row.get(5)?,
        ));
    }
    Ok(heads)
}

pub fn finish(conn: &Connection, stay: &Stay, writes: &[FindingLesson]) -> Result<()> {
    let changed = conn.execute(
        "UPDATE review_stays SET captured = 1 WHERE id = ?1 AND node_id = ?2 AND captured = 0",
        params![uuid_to_blob(stay.id), uuid_to_blob(stay.node)],
    )?;
    if changed == 0 {
        return Ok(());
    }
    for write in writes {
        ensure!(
            write.lesson.node_id == stay.node,
            "lesson belongs to a different node"
        );
        let Some(lesson) = lessons::record_once(conn, &write.lesson, &write.key)? else {
            continue;
        };
        for miss in &write.misses {
            lessons::misses::record(conn, lesson.id, miss)?;
        }
        if let Some(evidence) = &write.replay {
            crate::improvement_cases::record(conn, stay.node, Some(lesson.id), &write.key, stay.end_at, evidence)?;
        }
    }
    Ok(())
}
