//! Immutable, node-owned evidence for a review replay.

use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Component, Path},
};
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS improvement_cases (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        lesson_id BLOB REFERENCES improvement_lessons(id) ON DELETE SET NULL,
        event_key TEXT NOT NULL,
        evidence TEXT NOT NULL,
        at INTEGER NOT NULL,
        UNIQUE (node_id, event_key)
    );
    CREATE INDEX IF NOT EXISTS idx_improvement_cases_lesson ON improvement_cases(lesson_id);
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub repository: String,
    pub base: String,
    pub head: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Workspace-relative file, with the submodule prefix when needed.
    pub path: String,
    pub line: Option<i64>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// An empty key denotes the workspace root. Other keys are submodule paths.
    pub repositories: BTreeMap<String, Pin>,
    pub platform: Option<String>,
    pub brief: String,
    /// An empty list is a reviewed clean control.
    pub expected: Vec<Finding>,
}

#[derive(Debug, Clone)]
pub struct Case {
    pub id: Uuid,
    pub node: Uuid,
    pub evidence: Evidence,
}

pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".." | ".git"))
        && !path.contains(['\\', '\0'])
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub fn full_commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl Evidence {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.repositories.contains_key(""),
            "the replay is missing its root repository"
        );
        for (path, pin) in &self.repositories {
            ensure!(
                path.is_empty() || safe_path(path),
                "invalid replay repository path {path:?}"
            );
            ensure!(
                safe_path(&pin.repository) && pin.repository.split('/').count() == 2,
                "replay repository must be an owner/name pair"
            );
            ensure!(
                full_commit(&pin.base) && full_commit(&pin.head),
                "replay requires full Git object IDs"
            );
        }
        for finding in &self.expected {
            ensure!(
                safe_path(&finding.path)
                    && finding.line.is_none_or(|line| line > 0)
                    && !finding.summary.trim().is_empty(),
                "invalid replay finding at {:?}",
                finding.path
            );
        }
        Ok(())
    }
}

pub(crate) fn record(
    conn: &Connection,
    node: Uuid,
    lesson: Option<Uuid>,
    key: &str,
    at: i64,
    evidence: &Evidence,
) -> Result<bool> {
    evidence.validate()?;
    ensure!(
        !key.trim().is_empty(),
        "the replay case is missing its event key"
    );
    Ok(conn.execute(
        "INSERT INTO improvement_cases (id, node_id, lesson_id, event_key, evidence, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(node_id, event_key) DO NOTHING",
        params![
            uuid_to_blob(crate::natural_ids::improvement_case_id(node, key)),
            uuid_to_blob(node),
            lesson.map(uuid_to_blob),
            key,
            serde_json::to_string(evidence)?,
            at
        ],
    )? > 0)
}

pub fn for_patterns(conn: &Connection, patterns: &[Uuid], clean_limit: usize) -> Result<Vec<Case>> {
    let pattern_ids = patterns
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let mut statement = conn.prepare(
        "SELECT c.id, c.node_id, c.evidence, l.pattern_id
         FROM improvement_cases c LEFT JOIN improvement_lessons l ON l.id = c.lesson_id
         WHERE l.status IS NULL OR l.status != 'declined' ORDER BY c.at DESC, c.id",
    )?;
    let mut rows = statement.query([])?;
    let mut cases = Vec::new();
    let mut clean = 0;
    while let Some(row) = rows.next()? {
        let evidence: Evidence = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let pattern = row
            .get::<_, Option<Vec<u8>>>(3)?
            .as_deref()
            .map(blob_to_uuid_sql)
            .transpose()?;
        if evidence.expected.is_empty() && clean < clean_limit {
            clean += 1;
        } else if !pattern.is_some_and(|id| pattern_ids.contains(&id)) {
            continue;
        }
        cases.push(Case {
            id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
            node: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
            evidence,
        });
    }
    Ok(cases)
}
