//! Stamped phase executions used as the watch's denominators.

use anyhow::Result;
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

#[derive(Debug, Clone)]
pub struct Opening {
    pub node: Uuid,
    pub platform: String,
    pub version: String,
    pub at: i64,
    pub version_at: i64,
    pub overlay: Option<String>,
    pub tokens: i64,
}

pub fn phase_key(phase: &str) -> &str {
    match phase {
        "active" | "implementation" => "implement",
        "verifying" | "verification" => "verify",
        "risk_review" => "review_risk",
        phase => phase,
    }
}

pub fn openings(
    conn: &Connection,
    phase: &str,
    except: Uuid,
    from: i64,
    through: i64,
) -> Result<Vec<Opening>> {
    let mut statement = conn.prepare(
        "SELECT n.id, v.platform, v.hash, t.created_at, v.created_at, v.overlay_commit, t.context_tokens
         FROM conversation_turns t
         JOIN conversations c ON c.id = t.conversation_id
         JOIN nodes n ON n.id = COALESCE(c.focus_node_id, c.focus_id)
         JOIN context_versions v ON v.hash = t.context_version
         WHERE t.role = 'user' AND t.context_manifest IS NOT NULL AND t.context_tokens IS NOT NULL
           AND CASE t.context_phase
               WHEN 'active' THEN 'implement' WHEN 'implementation' THEN 'implement'
               WHEN 'verification' THEN 'verify' WHEN 'verifying' THEN 'verify'
               WHEN 'risk_review' THEN 'review_risk' ELSE t.context_phase END = ?1
           AND n.id != ?2 AND t.created_at BETWEEN ?3 AND ?4
           AND (SELECT next.role FROM conversation_turns next
                WHERE next.conversation_id = t.conversation_id AND next.seq > t.seq
                  AND next.role IN ('user', 'agent') AND next.created_at <= ?4
                ORDER BY next.seq LIMIT 1) = 'agent'
         ORDER BY t.created_at, t.id",
    )?;
    Ok(statement
        .query_map(params![phase, uuid_to_blob(except), from, through], |row| {
            Ok(Opening {
                node: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                platform: row.get(1)?,
                version: row.get(2)?,
                at: row.get(3)?,
                version_at: row.get(4)?,
                overlay: row.get(5)?,
                tokens: row.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}
