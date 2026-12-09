//! Operator-owned jobs. Their queues, source paths, and reports stay in the
//! central store: a node replica is never a mining executor. The checkpoint
//! for a unit with a task still journals its progress to that task.

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::{
    now_ms,
    uuid_blob::{blob_to_uuid_sql, uuid_to_blob},
};

pub(crate) const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS improvement_runs (
        id BLOB PRIMARY KEY NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('mine','live')),
        request TEXT NOT NULL,
        miner_version INTEGER NOT NULL,
        budget_micros INTEGER NOT NULL CHECK (budget_micros >= 0),
        spent_micros INTEGER NOT NULL DEFAULT 0 CHECK (spent_micros BETWEEN 0 AND budget_micros),
        state TEXT NOT NULL CHECK (state IN ('queued','running','stopped','complete','failed')),
        error TEXT,
        review_nodes TEXT,
        audit_count INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_improvement_runs_queue ON improvement_runs(state, created_at);
    CREATE TABLE IF NOT EXISTS improvement_run_units (
        id BLOB PRIMARY KEY NOT NULL,
        run_id BLOB NOT NULL REFERENCES improvement_runs(id) ON DELETE CASCADE,
        node_id BLOB REFERENCES nodes(id) ON DELETE SET NULL,
        ordinal INTEGER NOT NULL,
        unit TEXT NOT NULL,
        report TEXT,
        finished_at INTEGER,
        UNIQUE (run_id, ordinal)
    );
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Mine,
    Live,
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::Mine => "mine",
            Self::Live => "live",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pass {
    Mechanical,
    Import,
    Attribute,
    Transcripts,
    Patterns,
}

impl Pass {
    pub const ALL: [Self; 5] = [
        Self::Mechanical,
        Self::Import,
        Self::Attribute,
        Self::Transcripts,
        Self::Patterns,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mechanical => "mechanical",
            Self::Import => "import",
            Self::Attribute => "attribute",
            Self::Transcripts => "transcripts",
            Self::Patterns => "patterns",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub from: i64,
    pub to: i64,
    pub nodes: Vec<Uuid>,
    pub under: Option<Uuid>,
    pub platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub kind: Kind,
    pub scope: Scope,
    pub passes: Vec<Pass>,
    pub miner_version: u32,
    pub budget_micros: i64,
    pub then_review: bool,
    #[serde(default)]
    pub imports: ImportPaths,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPaths {
    #[serde(default)]
    pub greptile_state: Option<std::path::PathBuf>,
    #[serde(default)]
    pub reviews_node: Option<Uuid>,
    pub greptile: Option<std::path::PathBuf>,
    pub gaps: Option<std::path::PathBuf>,
    pub reviews: Option<std::path::PathBuf>,
    pub prose_logs: Vec<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit {
    pub pass: Pass,
    pub node: Option<Uuid>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub derived: u64,
    pub known: u64,
    pub new: u64,
    pub skipped: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mechanical_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Run {
    pub id: Uuid,
    pub request: Request,
    pub state: String,
    pub error: Option<String>,
    pub review_nodes: Option<Vec<Uuid>>,
    pub spent_micros: i64,
    pub audit_count: u64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Checkpoint {
    pub id: Uuid,
    pub unit: Unit,
    pub report: Option<Report>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Op {
    Start {
        request: Request,
        units: Vec<Unit>,
    },
    Stop {
        run: Uuid,
    },
    Resume {
        run: Uuid,
    },
    Begin {
        run: Uuid,
    },
    Finish {
        run: Uuid,
        unit: Uuid,
        report: Report,
        spent_micros: i64,
    },
    Handoff {
        run: Uuid,
        nodes: Vec<Uuid>,
        error: Option<String>,
    },
    Fail {
        run: Uuid,
        reason: String,
    },
}

pub(crate) fn execute(conn: &Connection, op: &Op) -> Result<serde_json::Value> {
    use serde_json::json;
    let now = now_ms();
    match op {
        Op::Start { request, units } => {
            ensure!(
                request.scope.from < request.scope.to,
                "the mining range must have positive length"
            );
            ensure!(!request.passes.is_empty(), "the mining run needs a pass");
            ensure!(
                request.budget_micros >= 0,
                "the mining budget must be nonnegative"
            );
            ensure!(
                units.iter().all(|unit| request.passes.contains(&unit.pass)),
                "a checkpoint is from a pass outside the request"
            );
            let id = Uuid::new_v4();
            let state = if units.is_empty() {
                "complete"
            } else {
                "queued"
            };
            conn.execute(
                "INSERT INTO improvement_runs
                (id, kind, request, miner_version, budget_micros, state, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                params![
                    uuid_to_blob(id),
                    request.kind.key(),
                    serde_json::to_string(request)?,
                    request.miner_version,
                    request.budget_micros,
                    state,
                    now
                ],
            )?;
            for (ordinal, unit) in units.iter().enumerate() {
                conn.execute(
                    "INSERT INTO improvement_run_units (id, run_id, node_id, ordinal, unit)
                    VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        uuid_to_blob(Uuid::new_v4()),
                        uuid_to_blob(id),
                        unit.node.map(uuid_to_blob),
                        ordinal,
                        serde_json::to_string(unit)?
                    ],
                )?;
            }
            Ok(json!({ "id": id }))
        }
        Op::Stop { run } => {
            set_state(
                conn,
                *run,
                "stopped",
                &["queued", "running", "stopped"],
                None,
                now,
            )?;
            Ok(json!({}))
        }
        Op::Resume { run } => {
            set_state(
                conn,
                *run,
                "queued",
                &["stopped", "failed", "queued"],
                None,
                now,
            )?;
            Ok(json!({}))
        }
        Op::Begin { run } => {
            let begun = conn.execute(
                "UPDATE improvement_runs SET state = 'running', updated_at = ?2
                WHERE id = ?1 AND state IN ('queued','running')",
                params![uuid_to_blob(*run), now],
            )?;
            Ok(json!({ "begun": begun == 1 }))
        }
        Op::Finish {
            run,
            unit,
            report,
            spent_micros,
        } => {
            finish(conn, *run, *unit, report, *spent_micros, now)?;
            Ok(json!({}))
        }
        Op::Handoff { run, nodes, error } => {
            let changed = conn.execute("UPDATE improvement_runs SET review_nodes = ?2, error = ?3, updated_at = ?4
                WHERE id = ?1 AND state = 'complete' AND review_nodes IS NULL AND json_extract(request, '$.then_review') = 1",
                params![uuid_to_blob(*run), serde_json::to_string(nodes)?, error, now])?;
            ensure!(changed == 1, "this mining job cannot hand off a review");
            Ok(json!({}))
        }
        Op::Fail { run, reason } => {
            ensure!(
                !reason.trim().is_empty(),
                "record why this mining unit failed"
            );
            set_state(
                conn,
                *run,
                "failed",
                &["running", "stopped"],
                Some(reason),
                now,
            )?;
            Ok(json!({}))
        }
    }
}

fn set_state(
    conn: &Connection,
    id: Uuid,
    state: &str,
    before: &[&str],
    error: Option<&str>,
    at: i64,
) -> Result<()> {
    let run = get(conn, id)?.context("the mining run no longer exists")?;
    ensure!(
        before.contains(&run.state.as_str()),
        "cannot set a {} mining run to {state}",
        run.state
    );
    conn.execute(
        "UPDATE improvement_runs SET state = ?2, error = ?3, updated_at = ?4 WHERE id = ?1",
        params![uuid_to_blob(id), state, error, at],
    )?;
    Ok(())
}

fn finish(
    conn: &Connection,
    id: Uuid,
    unit: Uuid,
    report: &Report,
    spent: i64,
    at: i64,
) -> Result<()> {
    let finished: Option<String> = conn
        .query_row(
            "SELECT report FROM improvement_run_units WHERE id = ?1 AND run_id = ?2",
            params![uuid_to_blob(unit), uuid_to_blob(id)],
            |row| row.get(0),
        )
        .optional()?
        .context("the checkpoint does not belong to this mining run")?;
    let text = serde_json::to_string(report)?;
    if let Some(finished) = finished {
        ensure!(
            finished == text,
            "the checkpoint already has a different result"
        );
        return Ok(());
    }
    let run = get(conn, id)?.context("the mining run no longer exists")?;
    ensure!(
        matches!(run.state.as_str(), "running" | "stopped"),
        "the mining run is {}",
        run.state
    );
    ensure!(
        spent >= 0 && spent <= run.request.budget_micros.saturating_sub(run.spent_micros),
        "the checkpoint would exceed the remaining mining budget"
    );
    let next = pending(conn, id)?.context("the mining run has no unfinished checkpoint")?;
    ensure!(
        next.id == unit,
        "a checkpoint must finish in the saved order"
    );
    conn.execute(
        "UPDATE improvement_run_units SET report = ?2, finished_at = ?3 WHERE id = ?1",
        params![uuid_to_blob(unit), text, at],
    )?;
    let state = if pending(conn, id)?.is_none() {
        crate::improvement_audit::record_lessons(conn, id)?;
        "complete"
    } else {
        run.state.as_str()
    };
    conn.execute(
        "UPDATE improvement_runs SET state = ?2, spent_micros = spent_micros + ?3,
        updated_at = ?4, audit_count = (
            SELECT COUNT(*) FROM improvement_audit_events e
            WHERE e.run_id = ?1 AND e.class NOT IN ('known', 'new')
        ) WHERE id = ?1",
        params![uuid_to_blob(id), state, spent, at],
    )?;
    Ok(())
}

pub fn get(conn: &Connection, id: Uuid) -> Result<Option<Run>> {
    let row = conn.query_row(
        "SELECT request, state, error, spent_micros, created_at, updated_at, review_nodes, audit_count FROM improvement_runs WHERE id = ?1",
        [uuid_to_blob(id)], |row| Ok((
            row.get::<_, String>(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get::<_, Option<String>>(6)?, row.get(7)?,
        )),
    ).optional()?;
    let Some((
        request,
        state,
        error,
        spent_micros,
        created_at,
        updated_at,
        review_nodes,
        audit_count,
    )) = row
    else {
        return Ok(None);
    };
    Ok(Some(Run {
        id,
        request: serde_json::from_str(&request)?,
        state,
        error,
        review_nodes: review_nodes
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?,
        spent_micros,
        audit_count,
        created_at,
        updated_at,
    }))
}

pub fn list(conn: &Connection) -> Result<Vec<Run>> {
    let mut stmt = conn.prepare("SELECT id FROM improvement_runs ORDER BY created_at DESC, id")?;
    let ids = stmt.query_map([], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?;
    ids.map(|id| get(conn, id?)?.context("the mining run disappeared while listing"))
        .collect()
}

pub fn next_run(conn: &Connection) -> Result<Option<Run>> {
    let id = conn.query_row(
        "SELECT id FROM improvement_runs WHERE state IN ('queued','running') ORDER BY created_at, id LIMIT 1",
        [], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?),
    ).optional()?;
    id.map(|id| get(conn, id)?.context("the queued run disappeared"))
        .transpose()
}

pub fn pending_handoff(conn: &Connection) -> Result<Option<Run>> {
    let id = conn
        .query_row(
            "SELECT id FROM improvement_runs WHERE state = 'complete' AND review_nodes IS NULL
         AND json_extract(request, '$.then_review') = 1 ORDER BY created_at, id LIMIT 1",
            [],
            |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?),
        )
        .optional()?;
    id.map(|id| get(conn, id)?.context("the queued handoff disappeared"))
        .transpose()
}

pub fn checkpoints(conn: &Connection, run: Uuid) -> Result<Vec<Checkpoint>> {
    load_units(conn, run, false)
}

pub fn pending(conn: &Connection, run: Uuid) -> Result<Option<Checkpoint>> {
    Ok(load_units(conn, run, true)?.into_iter().next())
}

fn load_units(conn: &Connection, run: Uuid, only_pending: bool) -> Result<Vec<Checkpoint>> {
    let mut stmt = conn.prepare(if only_pending {
        "SELECT id, unit, report FROM improvement_run_units WHERE run_id = ?1 AND report IS NULL ORDER BY ordinal LIMIT 1"
    } else {
        "SELECT id, unit, report FROM improvement_run_units WHERE run_id = ?1 ORDER BY ordinal"
    })?;
    let rows = stmt.query_map([uuid_to_blob(run)], |row| {
        Ok((
            blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    rows.map(|row| {
        let (id, unit, report) = row?;
        Ok(Checkpoint {
            id,
            unit: serde_json::from_str(&unit)?,
            report: report.as_deref().map(serde_json::from_str).transpose()?,
        })
    })
    .collect()
}
