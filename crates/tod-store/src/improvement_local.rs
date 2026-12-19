//! What the user's self-improvement work keeps on this machine
//! (`doc/redesign/self-improvement.md`): where a lesson was captured, the
//! analyses run over a selection or a saved view, and the metrics watched on a
//! saved view. The lessons, patterns and changes themselves are
//! `crate::lessons`, `crate::patterns` and `crate::improvement_changes`.
//!
//! Machine-local, no schema version, not synced and not journaled: an
//! analysis names the saved collection of this machine's window, and a metric
//! belongs to the view that watches it. Only the user writes them; an agent
//! session is refused.

use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS lesson_origins (
        lesson_id   BLOB PRIMARY KEY NOT NULL,
        surface     TEXT NOT NULL,
        key         TEXT NOT NULL,
        session     TEXT NOT NULL DEFAULT '',
        turn        INTEGER,
        excerpt     TEXT NOT NULL DEFAULT '',
        at          INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS analyses (
        id          TEXT PRIMARY KEY NOT NULL,
        name        TEXT NOT NULL,
        parent      TEXT,
        source      TEXT NOT NULL,
        members     TEXT NOT NULL,
        window_from INTEGER,
        window_to   INTEGER NOT NULL,
        definitions TEXT NOT NULL,
        report      TEXT NOT NULL,
        every_hours INTEGER,
        created_at  INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS analysis_repeat_failures (
        analysis_id TEXT PRIMARY KEY NOT NULL,
        error       TEXT NOT NULL,
        at          INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS watched_metrics (
        id           TEXT PRIMARY KEY NOT NULL,
        name         TEXT NOT NULL,
        measure      TEXT NOT NULL,
        view_id      TEXT NOT NULL,
        baseline     REAL NOT NULL,
        threshold    REAL NOT NULL,
        direction    TEXT NOT NULL CHECK (direction IN ('above', 'below')),
        window_days  INTEGER NOT NULL,
        change_id    BLOB,
        effective_at INTEGER,
        created_at   INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS improvement_tasks (
        task_id     BLOB PRIMARY KEY NOT NULL,
        source      TEXT NOT NULL,
        finding     TEXT NOT NULL,
        created_at  INTEGER NOT NULL
    );
";

/// Where a lesson was captured, so it can be followed back to the words it
/// came from: a conversation turn (`surface` `chat`: `key` the chat's item,
/// `session` the session, `turn` the message) or an item (`surface` `item`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub surface: String,
    pub key: String,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub turn: Option<i64>,
    /// The words the lesson is about (the agent's reply, or the item's name).
    #[serde(default)]
    pub excerpt: String,
}

/// One analysis, with the input it recorded and the report it made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    pub id: String,
    pub name: String,
    /// The analysis this one repeats (same members, a later window).
    pub parent: Option<String>,
    /// `selection`, or `view:<saved collection id>`.
    pub source: String,
    /// The item ids it looked at, as they were when it ran.
    pub members: Vec<String>,
    pub window_from: Option<i64>,
    pub window_to: i64,
    /// What each figure in the report means.
    pub definitions: Vec<(String, String)>,
    pub report: serde_json::Value,
    /// Run again on fresh matches of a view every this many hours.
    pub every_hours: Option<i64>,
    pub created_at: i64,
}

/// A metric watched on a saved view, with the change it is meant to move.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    pub id: String,
    pub name: String,
    /// `throughput`, `cycle_time`, `rework`, `interruptions` or `cost`
    /// (`tod_core::self_improvement::metrics::MEASURES`).
    pub measure: String,
    /// The saved collection whose tasks it measures.
    pub view_id: String,
    pub baseline: f64,
    /// A value past this, in `direction`, is an alert.
    pub threshold: f64,
    pub direction: String,
    /// Each comparison group is this many days.
    pub window_days: i64,
    /// The improvement change it is linked to, and when its version took effect.
    pub change_id: Option<Uuid>,
    pub effective_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    RecordOrigin { lesson: Uuid, origin: Origin, at: i64 },
    PutAnalysis { analysis: Analysis },
    DeleteAnalysis { id: String },
    /// A scheduled repeat of analysis `id` failed: kept on it so the user sees
    /// why, and so the daemon waits before trying again. Cleared when a repeat
    /// of it is saved, when it is saved again, or when it is deleted.
    RepeatFailed { id: String, error: String, at: i64 },
    PutMetric { metric: Metric },
    DeleteMetric { id: String },
    /// Record when the version carrying a change took effect.
    TookEffect { metric: String, at: i64 },
    /// The task made to act on a finding: `source` is the improvement item
    /// (an analysis or a pattern) and `finding` its words, as they were.
    LinkTask { task: Uuid, source: String, finding: String, at: i64 },
}

/// A task made from a finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskLink {
    pub task: Uuid,
    pub source: String,
    pub finding: String,
    pub created_at: i64,
}

/// The tasks made from findings of the improvement item `source`, oldest first.
pub fn tasks_for(conn: &Connection, source: &str) -> Result<Vec<TaskLink>> {
    let mut statement = conn.prepare(
        "SELECT task_id, source, finding, created_at FROM improvement_tasks WHERE source = ?1 ORDER BY created_at, rowid",
    )?;
    let rows = statement.query_map([source], |row| {
        Ok(TaskLink { task: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?, source: row.get(1)?, finding: row.get(2)?, created_at: row.get(3)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The finding a task was made from, if it was made from one.
pub fn task_origin(conn: &Connection, task: Uuid) -> Result<Option<TaskLink>> {
    Ok(conn
        .query_row(
            "SELECT task_id, source, finding, created_at FROM improvement_tasks WHERE task_id = ?1",
            [uuid_to_blob(task)],
            |row| Ok(TaskLink { task: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?, source: row.get(1)?, finding: row.get(2)?, created_at: row.get(3)? }),
        )
        .optional()?)
}

pub fn origin(conn: &Connection, lesson: Uuid) -> Result<Option<Origin>> {
    Ok(conn
        .query_row(
            "SELECT surface, key, session, turn, excerpt FROM lesson_origins WHERE lesson_id = ?1",
            [uuid_to_blob(lesson)],
            |row| {
                Ok(Origin { surface: row.get(0)?, key: row.get(1)?, session: row.get(2)?, turn: row.get(3)?, excerpt: row.get(4)? })
            },
        )
        .optional()?)
}

fn analysis_of(row: &rusqlite::Row<'_>) -> Result<Analysis> {
    let text = |i| row.get::<_, String>(i);
    Ok(Analysis {
        id: text(0)?,
        name: text(1)?,
        parent: row.get(2)?,
        source: text(3)?,
        members: serde_json::from_str(&text(4)?)?,
        window_from: row.get(5)?,
        window_to: row.get(6)?,
        definitions: serde_json::from_str(&text(7)?)?,
        report: serde_json::from_str(&text(8)?)?,
        every_hours: row.get(9)?,
        created_at: row.get(10)?,
    })
}

const ANALYSIS_COLUMNS: &str =
    "id, name, parent, source, members, window_from, window_to, definitions, report, every_hours, created_at";

pub fn analyses(conn: &Connection) -> Result<Vec<Analysis>> {
    let mut stmt = conn.prepare(&format!("SELECT {ANALYSIS_COLUMNS} FROM analyses ORDER BY created_at DESC, id"))?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(analysis_of(row)?);
    }
    Ok(out)
}

/// Why the last scheduled repeat of each analysis failed, and when: by analysis id.
pub fn repeat_failures(conn: &Connection) -> Result<std::collections::BTreeMap<String, (String, i64)>> {
    let mut stmt = conn.prepare("SELECT analysis_id, error, at FROM analysis_repeat_failures")?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, (row.get::<_, String>(1)?, row.get::<_, i64>(2)?))))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn analysis(conn: &Connection, id: &str) -> Result<Option<Analysis>> {
    let mut stmt = conn.prepare(&format!("SELECT {ANALYSIS_COLUMNS} FROM analyses WHERE id = ?1"))?;
    let mut rows = stmt.query([id])?;
    match rows.next()? {
        Some(row) => Ok(Some(analysis_of(row)?)),
        None => Ok(None),
    }
}

const METRIC_COLUMNS: &str =
    "id, name, measure, view_id, baseline, threshold, direction, window_days, change_id, effective_at, created_at";

fn metric_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Metric> {
    Ok(Metric {
        id: row.get(0)?,
        name: row.get(1)?,
        measure: row.get(2)?,
        view_id: row.get(3)?,
        baseline: row.get(4)?,
        threshold: row.get(5)?,
        direction: row.get(6)?,
        window_days: row.get(7)?,
        change_id: row.get::<_, Option<Vec<u8>>>(8)?.map(|b| blob_to_uuid_sql(&b)).transpose()?,
        effective_at: row.get(9)?,
        created_at: row.get(10)?,
    })
}

pub fn metrics(conn: &Connection) -> Result<Vec<Metric>> {
    let mut stmt = conn.prepare(&format!("SELECT {METRIC_COLUMNS} FROM watched_metrics ORDER BY created_at DESC, id"))?;
    let rows = stmt.query_map([], metric_of)?.collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn metric(conn: &Connection, id: &str) -> Result<Option<Metric>> {
    Ok(conn
        .query_row(&format!("SELECT {METRIC_COLUMNS} FROM watched_metrics WHERE id = ?1"), [id], metric_of)
        .optional()?)
}

/// Apply `op` as `actor`. Only the user writes these.
pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    if crate::conversation::actor_conversation(actor).is_some()
        || crate::conversation::agent_actor_conversation(actor).is_some()
    {
        bail!("analyses, metrics and where a lesson came from are the user's; an agent session cannot change them");
    }
    match op {
        Op::RecordOrigin { lesson, origin, at } => {
            ensure!(!origin.surface.trim().is_empty() && !origin.key.trim().is_empty(), "an origin needs a surface and a key");
            conn.execute(
                "INSERT OR REPLACE INTO lesson_origins (lesson_id, surface, key, session, turn, excerpt, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![uuid_to_blob(*lesson), origin.surface, origin.key, origin.session, origin.turn, origin.excerpt, at],
            )?;
        }
        Op::PutAnalysis { analysis } => {
            ensure!(!analysis.id.trim().is_empty() && !analysis.name.trim().is_empty(), "an analysis needs an id and a name");
            conn.execute("DELETE FROM analysis_repeat_failures WHERE analysis_id = ?1", [&analysis.id])?;
            if let Some(parent) = &analysis.parent {
                conn.execute("DELETE FROM analysis_repeat_failures WHERE analysis_id = ?1", [parent])?;
            }
            conn.execute(
                &format!("INSERT OR REPLACE INTO analyses ({ANALYSIS_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"),
                params![
                    analysis.id,
                    analysis.name,
                    analysis.parent,
                    analysis.source,
                    serde_json::to_string(&analysis.members)?,
                    analysis.window_from,
                    analysis.window_to,
                    serde_json::to_string(&analysis.definitions)?,
                    serde_json::to_string(&analysis.report)?,
                    analysis.every_hours,
                    analysis.created_at,
                ],
            )?;
        }
        Op::DeleteAnalysis { id } => {
            conn.execute("UPDATE analyses SET parent = NULL WHERE parent = ?1", [id])?;
            conn.execute("DELETE FROM analyses WHERE id = ?1", [id])?;
            conn.execute("DELETE FROM analysis_repeat_failures WHERE analysis_id = ?1", [id])?;
        }
        Op::RepeatFailed { id, error, at } => {
            ensure!(analysis(conn, id)?.is_some(), "analysis {id} is gone");
            ensure!(!error.trim().is_empty(), "a failure needs its reason");
            conn.execute(
                "INSERT OR REPLACE INTO analysis_repeat_failures (analysis_id, error, at) VALUES (?1, ?2, ?3)",
                params![id, error, at],
            )?;
        }
        Op::PutMetric { metric } => {
            ensure!(!metric.id.trim().is_empty() && !metric.name.trim().is_empty(), "a metric needs an id and a name");
            ensure!(metric.window_days > 0, "a comparison group is at least a day");
            ensure!(matches!(metric.direction.as_str(), "above" | "below"), "a threshold is `above` or `below`");
            conn.execute(
                &format!("INSERT OR REPLACE INTO watched_metrics ({METRIC_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)"),
                params![
                    metric.id,
                    metric.name,
                    metric.measure,
                    metric.view_id,
                    metric.baseline,
                    metric.threshold,
                    metric.direction,
                    metric.window_days,
                    metric.change_id.map(uuid_to_blob),
                    metric.effective_at,
                    metric.created_at,
                ],
            )?;
        }
        Op::DeleteMetric { id } => {
            conn.execute("DELETE FROM watched_metrics WHERE id = ?1", [id])?;
        }
        Op::TookEffect { metric, at } => {
            let changed = conn.execute("UPDATE watched_metrics SET effective_at = ?2 WHERE id = ?1", params![metric, at])?;
            ensure!(changed == 1, "no metric {metric}");
        }
        Op::LinkTask { task, source, finding, at } => {
            ensure!(!source.trim().is_empty() && !finding.trim().is_empty(), "a task link needs its source and the finding");
            conn.execute(
                "INSERT OR REPLACE INTO improvement_tasks (task_id, source, finding, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![uuid_to_blob(*task), source, finding, at],
            )?;
        }
    }
    Ok(serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(CREATE_TABLES).unwrap();
        conn
    }

    #[test]
    fn an_origin_is_kept_and_read_back() {
        let conn = conn();
        let lesson = Uuid::new_v4();
        let origin = Origin { surface: "chat".into(), key: "k".into(), session: "s".into(), turn: Some(3), excerpt: "words".into() };
        run_op(&conn, "user", &Op::RecordOrigin { lesson, origin: origin.clone(), at: 1 }).unwrap();
        assert_eq!(super::origin(&conn, lesson).unwrap(), Some(origin));
        assert_eq!(super::origin(&conn, Uuid::new_v4()).unwrap(), None);
    }

    #[test]
    fn an_analysis_round_trips_and_deleting_a_parent_keeps_the_repeat() {
        let conn = conn();
        let mut first = Analysis {
            id: "a".into(),
            name: "First".into(),
            parent: None,
            source: "selection".into(),
            members: vec!["x".into()],
            window_from: Some(1),
            window_to: 5,
            definitions: vec![("Lessons".into(), "count".into())],
            report: serde_json::json!({"n": 1}),
            every_hours: None,
            created_at: 5,
        };
        run_op(&conn, "user", &Op::PutAnalysis { analysis: first.clone() }).unwrap();
        first.id = "b".into();
        first.parent = Some("a".into());
        run_op(&conn, "user", &Op::PutAnalysis { analysis: first }).unwrap();
        assert_eq!(analyses(&conn).unwrap().len(), 2);
        run_op(&conn, "user", &Op::DeleteAnalysis { id: "a".into() }).unwrap();
        let left = analyses(&conn).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].parent, None);
    }

    #[test]
    fn a_failed_repeat_is_kept_until_a_repeat_is_saved() {
        let conn = conn();
        let first = Analysis {
            id: "a".into(),
            name: "First".into(),
            parent: None,
            source: "view:v".into(),
            members: vec![],
            window_from: None,
            window_to: 5,
            definitions: vec![],
            report: serde_json::json!({}),
            every_hours: Some(24),
            created_at: 5,
        };
        run_op(&conn, "user", &Op::PutAnalysis { analysis: first.clone() }).unwrap();
        run_op(&conn, "analysis:daemon", &Op::RepeatFailed { id: "a".into(), error: "the view is gone".into(), at: 9 }).unwrap();
        assert_eq!(repeat_failures(&conn).unwrap()["a"], ("the view is gone".to_string(), 9));
        assert!(run_op(&conn, "analysis:daemon", &Op::RepeatFailed { id: "zz".into(), error: "x".into(), at: 9 }).is_err());
        let mut next = first;
        next.id = "b".into();
        next.parent = Some("a".into());
        run_op(&conn, "user", &Op::PutAnalysis { analysis: next }).unwrap();
        assert!(repeat_failures(&conn).unwrap().is_empty());
    }

    #[test]
    fn a_metric_is_validated_and_took_effect_is_recorded() {
        let conn = conn();
        let metric = Metric {
            id: "m".into(),
            name: "Rework".into(),
            measure: "rework".into(),
            view_id: "all".into(),
            baseline: 2.0,
            threshold: 3.0,
            direction: "above".into(),
            window_days: 7,
            change_id: None,
            effective_at: None,
            created_at: 1,
        };
        let bad = Metric { direction: "sideways".into(), ..metric.clone() };
        assert!(run_op(&conn, "user", &Op::PutMetric { metric: bad }).is_err());
        run_op(&conn, "user", &Op::PutMetric { metric: metric.clone() }).unwrap();
        run_op(&conn, "user", &Op::TookEffect { metric: "m".into(), at: 9 }).unwrap();
        assert_eq!(super::metric(&conn, "m").unwrap().unwrap().effective_at, Some(9));
        assert!(run_op(&conn, "user", &Op::TookEffect { metric: "nope".into(), at: 9 }).is_err());
    }
}
