//! Evidence imported read-only from pre-lifecycle tools.

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::improvement_audit;
use crate::improvement_runs::{self, Pass, Report};
use crate::lessons::{self, Attribution, NewLesson};
use crate::outline::uuid_blob::uuid_to_blob;
use crate::outside_findings::{self, Finding};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS improvement_import_artifacts (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        outside_id TEXT NOT NULL REFERENCES outside_findings(id) ON DELETE CASCADE,
        artifact_key TEXT NOT NULL,
        kind TEXT NOT NULL,
        data TEXT NOT NULL,
        at INTEGER NOT NULL,
        UNIQUE (outside_id, artifact_key)
    );
";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub key: String,
    pub kind: String,
    pub data: serde_json::Value,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Content {
    Outside {
        pr: String,
        finding: Finding,
        artifacts: Vec<Artifact>,
        #[serde(default)]
        replay: Option<crate::improvement_cases::Evidence>,
    },
    Replay {
        evidence: crate::improvement_cases::Evidence,
    },
    OpenFinding {
        target: String,
        summary: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub node: Uuid,
    pub key: String,
    pub at: i64,
    pub era: String,
    pub content: Content,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Import {
    pub run: Uuid,
    pub entries: Vec<Entry>,
    pub skipped: Vec<String>,
}

pub(crate) fn record(conn: &Connection, input: &Import) -> Result<Report> {
    let run = improvement_runs::get(conn, input.run)?.context("the import job is gone")?;
    ensure!(run.state == "running", "the import job is {}", run.state);
    let scope = run.request.scope;
    let mut report = Report {
        skipped: input.skipped.clone(),
        ..Default::default()
    };
    for entry in &input.entries {
        ensure!(
            scope.nodes.contains(&entry.node) && (scope.from..scope.to).contains(&entry.at),
            "the import entry is outside this job's scope"
        );
        match &entry.content {
            Content::Outside {
                pr,
                finding,
                artifacts,
                replay,
            } => {
                let (id, lesson) =
                    outside_findings::record_archived(conn, entry.node, pr, finding, entry.at)?;
                let key = format!("outside:{id}");
                let prior = if lesson.is_none() {
                    lessons::by_event(conn, &key)?
                } else {
                    None
                };
                improvement_audit::record(
                    conn,
                    input.run,
                    entry.node,
                    &key,
                    lessons::SOURCE_OUTSIDE,
                    Pass::Import,
                    entry.at,
                    prior.as_ref(),
                    improvement_audit::Attribution::default(),
                )?;
                report.derived += 1;
                if let Some(case) = lesson {
                    crate::backfill::stamp_new(conn, case, entry.at, &entry.era, input.run)?;
                    report.new += 1;
                } else {
                    report.known += 1;
                }
                if let Some(evidence) = replay {
                    let original = lesson.or_else(|| prior.as_ref().map(|row| row.id));
                    let inserted = crate::improvement_cases::record(
                        conn, entry.node, original, &format!("legacy-replay:{}", entry.key), entry.at, evidence,
                    )?;
                    report.derived += 1;
                    report.new += u64::from(inserted);
                    report.known += u64::from(!inserted);
                }
                for artifact in artifacts {
                    ensure!(
                        (scope.from..scope.to).contains(&artifact.at),
                        "an imported verdict is outside the range"
                    );
                    let inserted = conn.execute(
                        "INSERT INTO improvement_import_artifacts
                           (id, node_id, outside_id, artifact_key, kind, data, at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT(outside_id, artifact_key) DO NOTHING",
                        params![
                            uuid_to_blob(crate::natural_ids::import_artifact_id(&id, &artifact.key)),
                            uuid_to_blob(entry.node),
                            id,
                            artifact.key,
                            artifact.kind,
                            serde_json::to_string(&artifact.data)?,
                            artifact.at
                        ],
                    )?;
                    report.derived += 1;
                    report.new += inserted as u64;
                    report.known += u64::from(inserted == 0);
                }
            }
            Content::Replay { evidence } => {
                let inserted = crate::improvement_cases::record(conn, entry.node, None, &entry.key, entry.at, evidence)?;
                report.derived += 1;
                report.new += u64::from(inserted);
                report.known += u64::from(!inserted);
            }
            Content::OpenFinding { target, summary } => {
                let candidate = NewLesson {
                    node_id: entry.node,
                    source: lessons::SOURCE_SHEPHERD.into(),
                    category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                    target: target.clone(),
                    summary: summary.clone(),
                    attribution: Attribution {
                        cause: Some("tool_friction".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let prior = lessons::by_event(conn, &entry.key)?;
                improvement_audit::record(
                    conn,
                    input.run,
                    entry.node,
                    &entry.key,
                    lessons::SOURCE_SHEPHERD,
                    Pass::Import,
                    entry.at,
                    prior.as_ref(),
                    improvement_audit::derive(conn, &candidate)?,
                )?;
                let saved = lessons::record_once(conn, &candidate, &entry.key)?;
                report.derived += 1;
                if let Some(case) = saved {
                    crate::backfill::stamp_new(conn, case.id, entry.at, &entry.era, input.run)?;
                    report.new += 1;
                } else {
                    report.known += 1;
                }
            }
        }
    }
    Ok(report)
}
