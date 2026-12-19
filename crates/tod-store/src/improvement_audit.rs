//! Structured observations from mining compared with the evidence already
//! captured by the live process.

use anyhow::{Context, Result};

mod lessons;
mod pattern_checks;
mod versions;
pub(crate) use lessons::record_lessons;
pub(crate) use pattern_checks::check_patterns;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
pub use versions::{VersionComparison, compare_versions};

use crate::improvement_runs::Pass;
use crate::lessons::Lesson;
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

/// Capture commencement is recorded on the primary store when a live
/// writer is first exercised. It is not inferred from lesson dates or
/// replicated to a node sandbox.
pub(crate) const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS improvement_capture_epochs (
        source TEXT PRIMARY KEY NOT NULL,
        enabled_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS improvement_audit_events (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        run_id BLOB NOT NULL,
        event_key TEXT NOT NULL,
        source TEXT NOT NULL,
        pass TEXT NOT NULL,
        at INTEGER NOT NULL,
        class TEXT NOT NULL,
        evidence TEXT NOT NULL,
        UNIQUE (run_id, event_key)
    );
";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PatternKey {
    pub target: String,
    pub cause: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribution {
    pub origin: Option<String>,
    pub cause: Option<String>,
    pub pattern: Option<PatternKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    Known,
    Unstable,
    CaptureGap,
    New,
    Recurrence,
    PatternGap,
    PassedOver,
}

impl Class {
    pub fn is_finding(self) -> bool {
        !matches!(self, Self::Known | Self::New)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Known => "known",
            Self::Unstable => "unstable",
            Self::CaptureGap => "capture_gap",
            Self::New => "new",
            Self::Recurrence => "recurrence",
            Self::PatternGap => "pattern_gap",
            Self::PassedOver => "passed_over",
        }
    }
}

impl std::str::FromStr for Class {
    type Err = anyhow::Error;
    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "known" => Ok(Self::Known),
            "unstable" => Ok(Self::Unstable),
            "capture_gap" => Ok(Self::CaptureGap),
            "new" => Ok(Self::New),
            "recurrence" => Ok(Self::Recurrence),
            "pattern_gap" => Ok(Self::PatternGap),
            "passed_over" => Ok(Self::PassedOver),
            _ => anyhow::bail!("unknown improvement audit classification {raw}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub before: Option<Attribution>,
    pub observed: Attribution,
    pub lesson: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supporting_lessons: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: Uuid,
    pub node: Uuid,
    pub key: String,
    pub source: String,
    pub pass: String,
    pub at: i64,
    pub class: Class,
    pub evidence: Evidence,
}

impl Entry {
    pub fn comparable(&self) -> bool {
        let observed = &self.evidence.observed;
        self.evidence.before.is_some()
            && (observed.origin.is_some() || observed.cause.is_some() || observed.pattern.is_some())
    }
}

pub(crate) fn mark_live(conn: &Connection, source: &str, at: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO improvement_capture_epochs (source, enabled_at) VALUES (?1, ?2)
         ON CONFLICT(source) DO NOTHING",
        params![source, at],
    )?;
    Ok(())
}

pub fn enabled_at(conn: &Connection, source: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT enabled_at FROM improvement_capture_epochs WHERE source = ?1",
            [source],
            |row| row.get(0),
        )
        .optional()?)
}

fn classify(
    before: Option<&Attribution>,
    observed: &Attribution,
    enabled: Option<i64>,
    at: i64,
) -> Class {
    let Some(before) = before else {
        return if enabled.is_some_and(|enabled| at >= enabled) {
            Class::CaptureGap
        } else {
            Class::New
        };
    };
    if observed
        .origin
        .as_ref()
        .is_some_and(|value| before.origin.as_ref() != Some(value))
        || observed
            .cause
            .as_ref()
            .is_some_and(|value| before.cause.as_ref() != Some(value))
        || matches!((&observed.pattern, &before.pattern), (Some(a), Some(b)) if a != b)
    {
        Class::Unstable
    } else {
        Class::Known
    }
}

pub(crate) fn derive(conn: &Connection, lesson: &crate::lessons::NewLesson) -> Result<Attribution> {
    let pattern = crate::patterns::structured_key(conn, &lesson.target, &lesson.attribution)?
        .map(|(target, cause)| -> Result<PatternKey> {
            let id = conn
                .query_row(
                    "SELECT id FROM improvement_patterns WHERE target = ?1 AND cause = ?2",
                    params![target, cause],
                    |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?),
                )
                .optional()?;
            match id {
                Some(id) => pattern_key(conn, id),
                None => Ok(PatternKey { target, cause }),
            }
        })
        .transpose()?;
    Ok(Attribution {
        origin: lesson.attribution.origin_phase.clone(),
        cause: lesson.attribution.cause.clone(),
        pattern,
    })
}

fn pattern_key(conn: &Connection, id: Uuid) -> Result<PatternKey> {
    let id = crate::patterns::canonical(conn, id)?;
    let pattern = crate::patterns::get(conn, id)?
        .with_context(|| format!("existing pattern {id} is missing"))?;
    Ok(PatternKey {
        target: pattern.target,
        cause: pattern.cause,
    })
}

pub(crate) fn record(
    conn: &Connection,
    run: Uuid,
    node: Uuid,
    key: &str,
    source: &str,
    pass: Pass,
    at: i64,
    prior: Option<&Lesson>,
    observed: Attribution,
) -> Result<()> {
    let before = prior
        .map(|lesson| -> Result<Attribution> {
            let pattern = lesson
                .pattern_id
                .map(|id| pattern_key(conn, id))
                .transpose()?;
            Ok(Attribution {
                origin: lesson.attribution.origin_phase.clone(),
                cause: lesson.attribution.cause.clone(),
                pattern,
            })
        })
        .transpose()?;
    let class = classify(before.as_ref(), &observed, enabled_at(conn, source)?, at);
    insert(
        conn,
        run,
        node,
        key,
        source,
        pass,
        at,
        class,
        &Evidence {
            before,
            observed,
            lesson: prior.map(|lesson| lesson.id),
            supporting_lessons: Vec::new(),
            change: None,
            review: None,
        },
    )?;
    Ok(())
}

fn insert(
    conn: &Connection,
    run: Uuid,
    node: Uuid,
    key: &str,
    source: &str,
    pass: Pass,
    at: i64,
    class: Class,
    evidence: &Evidence,
) -> Result<bool> {
    let count = conn.execute(
        "INSERT INTO improvement_audit_events
        (id, node_id, run_id, event_key, source, pass, at, class, evidence)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
        ON CONFLICT(run_id, event_key) DO NOTHING",
        params![
            uuid_to_blob(crate::natural_ids::audit_event_id(run, key)),
            uuid_to_blob(node),
            uuid_to_blob(run),
            key,
            source,
            pass.label(),
            at,
            class.label(),
            serde_json::to_string(evidence)?
        ],
    )?;
    Ok(count == 1)
}

pub fn entries(conn: &Connection, run: Uuid) -> Result<Vec<Entry>> {
    let mut stmt = conn.prepare(
        "SELECT id, node_id, event_key, source, pass, at, class, evidence
         FROM improvement_audit_events WHERE run_id = ?1 ORDER BY at, event_key",
    )?;
    let rows = stmt.query_map([uuid_to_blob(run)], |row| {
        Ok((
            blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
            blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, String>(7)?,
        ))
    })?;
    rows.map(|row| {
        let (id, node, key, source, pass, at, class, evidence) = row?;
        Ok(Entry {
            id,
            node,
            key,
            source,
            pass,
            at,
            class: class.parse()?,
            evidence: serde_json::from_str(&evidence)?,
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_structured_attribution_and_uses_the_live_capture_boundary() {
        let before = Attribution {
            origin: Some("implementation".into()),
            cause: Some("missing_validation".into()),
            pattern: None,
        };
        assert_eq!(classify(Some(&before), &before, Some(20), 21), Class::Known);
        let flipped = Attribution {
            cause: Some("tool_friction".into()),
            ..before.clone()
        };
        assert_eq!(
            classify(Some(&before), &flipped, Some(20), 21),
            Class::Unstable
        );
        assert_eq!(classify(None, &before, Some(20), 20), Class::CaptureGap);
        assert_eq!(classify(None, &before, Some(20), 19), Class::New);
        assert_eq!(classify(None, &before, None, 21), Class::New);
    }
}
