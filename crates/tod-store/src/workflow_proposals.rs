//! Linked proposals to improve a workflow (`doc/redesign/lifecycles.md`,
//! REQ-LIFECYCLE-04): the lessons that prompted a revision, the reason, the
//! workflows it affects, the draft it was made in, a replay of that draft over
//! recorded runs, and the published revision that closed it. The workflow
//! rules are in `tod_core::lifecycle::workflow::proposal`; this keeps the rows.
//!
//! Machine-local, not synced, not journaled: a proposal names workflows and
//! lessons, never a node of its own.

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS workflow_proposals (
        id                  TEXT PRIMARY KEY NOT NULL,
        workflow_id         TEXT NOT NULL,
        base_revision       INTEGER NOT NULL CHECK(base_revision > 0),
        draft_generation    INTEGER NOT NULL,
        reason              TEXT NOT NULL CHECK(length(trim(reason)) > 0),
        lessons             TEXT NOT NULL CHECK(json_valid(lessons)),
        affects             TEXT NOT NULL CHECK(json_valid(affects)),
        status              TEXT NOT NULL CHECK(status IN ('open', 'published', 'declined')),
        published_revision  INTEGER,
        replay              TEXT CHECK(replay IS NULL OR json_valid(replay)),
        created_at          INTEGER NOT NULL,
        closed_at           INTEGER
    );
    CREATE INDEX IF NOT EXISTS workflow_proposals_by_workflow
        ON workflow_proposals(workflow_id, created_at);
";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub id: String,
    pub workflow_id: String,
    pub base_revision: u64,
    pub draft_generation: u64,
    pub reason: String,
    pub lessons: Vec<String>,
    pub affects: Vec<String>,
    pub status: String,
    pub published_revision: Option<u64>,
    pub replay: Option<serde_json::Value>,
    pub created_at: i64,
    pub closed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Propose {
        id: String,
        workflow_id: String,
        base_revision: u64,
        draft_generation: u64,
        reason: String,
        lessons: Vec<String>,
        affects: Vec<String>,
        at: i64,
    },
    /// Keep a replay of the proposal's draft over a recorded run.
    RecordReplay { id: String, replay: serde_json::Value },
    /// A revision of the workflow was published: its open proposals are done.
    Published { workflow_id: String, revision: u64, at: i64 },
    Decline { id: String, at: i64 },
}

pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    if crate::conversation::actor_conversation(actor).is_some()
        || crate::conversation::agent_actor_conversation(actor).is_some()
    {
        bail!("workflow proposals are the user's; an agent session cannot change them");
    }
    match op {
        Op::Propose { id, workflow_id, base_revision, draft_generation, reason, lessons, affects, at } => {
            if lessons.is_empty() {
                bail!("a proposal cites at least one lesson");
            }
            conn.execute(
                "INSERT INTO workflow_proposals
                    (id, workflow_id, base_revision, draft_generation, reason, lessons, affects, status, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'open', ?8)",
                params![
                    id,
                    workflow_id,
                    base_revision,
                    draft_generation,
                    reason,
                    serde_json::to_string(lessons)?,
                    serde_json::to_string(affects)?,
                    at
                ],
            )?;
        }
        Op::RecordReplay { id, replay } => {
            if conn.execute(
                "UPDATE workflow_proposals SET replay = ?2 WHERE id = ?1 AND status = 'open'",
                params![id, replay.to_string()],
            )? == 0
            {
                bail!("no open proposal {id}");
            }
        }
        Op::Published { workflow_id, revision, at } => {
            conn.execute(
                "UPDATE workflow_proposals
                    SET status = 'published', published_revision = ?2, closed_at = ?3
                  WHERE workflow_id = ?1 AND status = 'open'",
                params![workflow_id, revision, at],
            )?;
        }
        Op::Decline { id, at } => {
            if conn.execute(
                "UPDATE workflow_proposals SET status = 'declined', closed_at = ?2
                  WHERE id = ?1 AND status = 'open'",
                params![id, at],
            )? == 0
            {
                bail!("no open proposal {id}");
            }
        }
    }
    Ok(serde_json::Value::Null)
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(Row, String, String, Option<String>)> {
    Ok((
        Row {
            id: r.get(0)?,
            workflow_id: r.get(1)?,
            base_revision: r.get(2)?,
            draft_generation: r.get(3)?,
            reason: r.get(4)?,
            lessons: vec![],
            affects: vec![],
            status: r.get(7)?,
            published_revision: r.get(8)?,
            replay: None,
            created_at: r.get(10)?,
            closed_at: r.get(11)?,
        },
        r.get(5)?,
        r.get(6)?,
        r.get(9)?,
    ))
}

const COLUMNS: &str = "id, workflow_id, base_revision, draft_generation, reason, lessons, affects,
    status, published_revision, replay, created_at, closed_at";

fn finish((mut out, lessons, affects, replay): (Row, String, String, Option<String>)) -> Result<Row> {
    out.lessons = serde_json::from_str(&lessons)?;
    out.affects = serde_json::from_str(&affects)?;
    out.replay = replay.map(|text| serde_json::from_str(&text)).transpose()?;
    Ok(out)
}

/// A workflow's proposals, newest first; every workflow's when `workflow_id` is `None`.
pub fn list(conn: &Connection, workflow_id: Option<&str>) -> Result<Vec<Row>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM workflow_proposals
          WHERE ?1 IS NULL OR workflow_id = ?1 ORDER BY created_at DESC, id"
    ))?;
    let rows = statement.query_map(params![workflow_id], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(finish).collect()
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Row>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM workflow_proposals WHERE id = ?1"),
        params![id],
        row,
    )
    .optional()?
    .map(finish)
    .transpose()
}
