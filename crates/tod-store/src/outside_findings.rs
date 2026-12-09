//! GitHub findings and the outcomes of the reads that collected them.
//! Both tables are synced and journaled with their node.

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::uuid_blob::uuid_to_blob;

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS outside_findings (
        id TEXT PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        pr TEXT NOT NULL,
        github_id TEXT NOT NULL,
        kind TEXT NOT NULL,
        author TEXT,
        author_kind TEXT,
        path TEXT,
        line INTEGER,
        body TEXT NOT NULL,
        created_at INTEGER,
        resolved INTEGER,
        source_problem TEXT,
        seen_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_outside_findings_node ON outside_findings(node_id, pr, created_at);
    CREATE TABLE IF NOT EXISTS outside_finding_checks (
        id TEXT PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        pr TEXT NOT NULL,
        checked_at INTEGER NOT NULL,
        error TEXT
    );
    CREATE INDEX IF NOT EXISTS idx_outside_checks_node ON outside_finding_checks(node_id, checked_at);
";

pub const THREAD: &str = "review thread";
pub const REVIEW: &str = "review";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// GraphQL thread ID or the REST review's numeric ID, prefixed by kind.
    pub github_id: String,
    pub kind: String,
    pub author: Option<String>,
    pub author_kind: Option<String>,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub body: String,
    pub created_at: Option<i64>,
    pub resolved: Option<bool>,
    pub source_problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scan {
    pub node: Uuid,
    pub pr: String,
    pub checked_at: i64,
    pub findings: Vec<Finding>,
    pub error: Option<String>,
}

/// Current snapshot status, last successful findings retained on a failure.
/// Called inside the store's writer transaction.
pub(crate) fn record(conn: &Connection, scan: &Scan) -> Result<()> {
    ensure!(
        !scan.pr.trim().is_empty(),
        "an outside finding scan needs a pull request"
    );
    let node = uuid_to_blob(scan.node);
    let pr_id = format!("{}:{}", scan.node, scan.pr);
    let newer: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM outside_finding_checks
         WHERE node_id = ?1 AND pr = ?2 AND checked_at > ?3 AND error IS NULL)",
        params![node, scan.pr, scan.checked_at],
        |row| row.get(0),
    )?;
    let check_id = format!("{pr_id}:{}", scan.checked_at);
    conn.execute(
        "INSERT INTO outside_finding_checks (id, node_id, pr, checked_at, error)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET error = excluded.error
         WHERE outside_finding_checks.error IS NOT excluded.error",
        params![check_id, node, scan.pr, scan.checked_at, scan.error],
    )?;
    if newer {
        return Ok(());
    }
    let mut put = conn.prepare(
        "INSERT INTO outside_findings (id, node_id, pr, github_id, kind, author, author_kind, path, line,
            body, created_at, resolved, source_problem, seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT(id) DO UPDATE SET author = excluded.author, author_kind = excluded.author_kind,
            path = excluded.path, line = excluded.line, body = excluded.body, created_at = excluded.created_at,
            resolved = excluded.resolved, source_problem = excluded.source_problem, seen_at = excluded.seen_at
         WHERE excluded.seen_at >= outside_findings.seen_at
           AND (outside_findings.body IS NOT excluded.body
             OR outside_findings.author IS NOT excluded.author
             OR outside_findings.author_kind IS NOT excluded.author_kind
             OR outside_findings.path IS NOT excluded.path
             OR outside_findings.line IS NOT excluded.line
             OR outside_findings.created_at IS NOT excluded.created_at
             OR outside_findings.resolved IS NOT excluded.resolved
             OR outside_findings.source_problem IS NOT excluded.source_problem)",
    )?;
    for finding in &scan.findings {
        ensure!(
            !finding.github_id.is_empty(),
            "an outside finding needs the source ID"
        );
        let id = format!("{pr_id}:{}", finding.github_id);
        put.execute(params![
            id,
            node,
            scan.pr,
            finding.github_id,
            finding.kind,
            finding.author,
            finding.author_kind,
            finding.path,
            finding.line,
            finding.body,
            finding.created_at,
            finding.resolved,
            finding.source_problem,
            scan.checked_at,
        ])?;
        let _ = record_lesson(conn, scan.node, &id, finding)?;
    }
    Ok(())
}

/// An archived comment has its own stable source ID. It does not advance
/// the live provider's last successful scan.
pub(crate) fn record_archived(
    conn: &Connection, node: Uuid, pr: &str, finding: &Finding, seen_at: i64,
) -> Result<(String, Option<Uuid>)> {
    let existing: Option<String> = conn.query_row(
        "SELECT id FROM outside_findings WHERE node_id = ?1 AND pr = ?2
           AND (github_id = ?3 OR (kind = ?4 AND created_at = ?5 AND path IS ?6 AND body = ?7))
         ORDER BY CASE WHEN github_id = ?3 THEN 0 ELSE 1 END, id LIMIT 1",
        params![uuid_to_blob(node), pr, finding.github_id, finding.kind,
                finding.created_at, finding.path, finding.body],
        |row| row.get(0),
    ).optional()?;
    let id = existing.unwrap_or_else(|| format!("{node}:{pr}:{}", finding.github_id));
    conn.execute("INSERT INTO outside_findings (id, node_id, pr, github_id, kind, author,
        author_kind, path, line, body, created_at, resolved, source_problem, seen_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
        ON CONFLICT(id) DO NOTHING",
        params![id, uuid_to_blob(node), pr, finding.github_id, finding.kind, finding.author,
            finding.author_kind, finding.path, finding.line, finding.body, finding.created_at,
            finding.resolved, finding.source_problem, seen_at])?;
    let lesson = record_lesson(conn, node, &id, finding)?;
    Ok((id, lesson))
}

fn record_lesson(conn: &Connection, node: Uuid, id: &str, finding: &Finding) -> Result<Option<Uuid>> {
    use crate::lessons::{self, Attribution, NewLesson, misses::Miss};

    let summary = if finding.body.trim().is_empty() {
        format!("Outside {} has no recorded text", finding.kind)
    } else {
        finding.body.clone()
    };
    let lesson = NewLesson {
        node_id: node,
        source: lessons::SOURCE_OUTSIDE.into(),
        category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
        target: finding.path.clone().unwrap_or_default(),
        summary,
        attribution: Attribution {
            outside_finding_id: Some(id.into()),
            attribution_reason: Some(finding.source_problem.clone()
                .unwrap_or_else(|| "an outside reviewer found it; the origin needs attribution".into())),
            ..Default::default()
        },
        ..Default::default()
    };
    if let Some(lesson) = lessons::record_once(conn, &lesson, &format!("outside:{id}"))? {
        lessons::misses::record(conn, lesson.id, &Miss {
            phase: "review".into(),
            round: None,
            reviewer: None,
            lens: None,
            cause: "shallow_review".into(),
        })?;
        return Ok(Some(lesson.id));
    }
    Ok(None)
}

pub fn for_pr(conn: &Connection, node: Uuid, pr: &str, since: Option<i64>) -> Result<Vec<Finding>> {
    let mut stmt = conn.prepare(
        "SELECT github_id, kind, author, author_kind, path, line, body, created_at, resolved, source_problem
         FROM outside_findings
         WHERE node_id = ?1 AND pr = ?2 AND (?3 IS NULL OR created_at IS NULL OR created_at > ?3)
         ORDER BY CASE kind WHEN 'review thread' THEN 0 ELSE 1 END, created_at, id",
    )?;
    Ok(stmt
        .query_map(params![uuid_to_blob(node), pr, since], |row| {
            Ok(Finding {
                github_id: row.get(0)?,
                kind: row.get(1)?,
                author: row.get(2)?,
                author_kind: row.get(3)?,
                path: row.get(4)?,
                line: row.get(5)?,
                body: row.get(6)?,
                created_at: row.get(7)?,
                resolved: row.get(8)?,
                source_problem: row.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}
