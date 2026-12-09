//! The bounded set of lessons an attribution conversation can decide.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::conversation::{ConversationRepo, Focus, ProtocolKind};
use crate::lessons::{self, Lesson};
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS attribution_batches (
        id BLOB PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        review_round BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        lessons TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_attribution_batches_node ON attribution_batches(node_id, review_round);
";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    pub conversation: Uuid,
    pub node: Uuid,
    pub round: Uuid,
    pub lessons: Vec<Uuid>,
}

/// The conversation and its scope are created in the same writer transaction.
pub(crate) fn create(conn: &Connection, batch: &Batch) -> Result<()> {
    ensure!(
        !batch.lessons.is_empty(),
        "an attribution batch needs lessons"
    );
    let waiting = lessons::needs_attribution(conn, batch.node, batch.round)?;
    let unique = batch
        .lessons
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
    ensure!(
        unique.len() == batch.lessons.len(),
        "an attribution batch contains duplicate lessons"
    );
    ensure!(
        batch
            .lessons
            .iter()
            .all(|id| waiting.iter().any(|lesson| lesson.id == *id)),
        "the batch includes a lesson outside the undecided review round"
    );
    ensure!(
        round_batches(conn, batch.node, batch.round)?
            .iter()
            .all(|(prior, _)| { !prior.lessons.iter().any(|id| unique.contains(id)) }),
        "a batch is already assigned to one of these lessons"
    );
    ConversationRepo::new(conn).create_with_id(
        batch.conversation,
        Focus::Node(batch.node),
        ProtocolKind::Attribution,
        None,
        None,
        None,
    )?;
    conn.execute(
        "INSERT INTO attribution_batches (id, node_id, review_round, lessons) VALUES (?1, ?2, ?3, ?4)",
        params![uuid_to_blob(batch.conversation), uuid_to_blob(batch.node), uuid_to_blob(batch.round),
                serde_json::to_string(&batch.lessons)?],
    )?;
    Ok(())
}

pub fn get(conn: &Connection, conversation: Uuid) -> Result<Option<Batch>> {
    let row = conn
        .query_row(
            "SELECT node_id, review_round, lessons FROM attribution_batches WHERE id = ?1",
            [uuid_to_blob(conversation)],
            |row| {
                Ok((
                    blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                    blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((node, round, lessons)) = row else {
        return Ok(None);
    };
    Ok(Some(Batch {
        conversation,
        node,
        round,
        lessons: serde_json::from_str(&lessons)?,
    }))
}

pub fn remaining(conn: &Connection, conversation: Uuid) -> Result<Vec<Lesson>> {
    let batch = get(conn, conversation)?.context("the conversation has no attribution batch")?;
    let mut remaining = lessons::needs_attribution(conn, batch.node, batch.round)?;
    remaining.retain(|lesson| batch.lessons.contains(&lesson.id));
    Ok(remaining)
}

/// An attribution session decides its assigned review findings. Learn
/// decides the outside findings of the task it is finishing.
pub(crate) fn attribute(
    conn: &Connection,
    session: &crate::conversation::Conversation,
    lesson: &Lesson,
    origin: &str,
    cause: &str,
    missed_by: &[(String, String)],
) -> Result<()> {
    if session.protocol == ProtocolKind::Attribution {
        let batch = get(conn, session.id)?.context("the conversation has no attribution batch")?;
        ensure!(
            lesson.node_id == batch.node
                && lesson.source == lessons::SOURCE_REVIEW
                && batch.lessons.contains(&lesson.id),
            "the lesson is not in this attribution batch"
        );
    } else {
        ensure!(
            session.protocol == ProtocolKind::Phase
                && session.from_state.as_deref() == Some("learn"),
            "only an attribution session or the Learn phase may attribute a lesson"
        );
        let node = session
            .focus
            .node_id()
            .context("this Learn session is not on a task")?;
        ensure!(
            node == lesson.node_id
                && lesson.source == lessons::SOURCE_OUTSIDE
                && lesson.attribution.outside_finding_id.is_some(),
            "Learn can only attribute its own task's outside findings"
        );
        ensure!(
            crate::outline::repos::NodeRepo::new(conn)
                .get_lifecycle(node)?
                .as_deref()
                == Some("learn"),
            "the task has already left Learn"
        );
    }
    let phase_ok = |phase| {
        crate::settings::VALID_LIFECYCLE_STATES.contains(&phase)
            || crate::lifecycle_config::is_phase(phase)
    };
    ensure!(phase_ok(origin), "unknown origin phase `{origin}`");
    ensure!(
        lessons::CAUSES.contains(&cause),
        "unknown attribution cause `{cause}`"
    );
    for (phase, cause) in missed_by {
        ensure!(phase_ok(phase), "unknown missed phase `{phase}`");
        ensure!(
            lessons::CAUSES.contains(&cause.as_str()),
            "unknown miss cause `{cause}`"
        );
    }
    ensure!(
        lesson.status != lessons::STATUS_DECLINED
            && lesson.attribution.cause.as_deref() != Some("noise"),
        "this lesson is closed to attribution"
    );
    if let Some(decided) = &lesson.attribution.origin_phase {
        ensure!(
            decided == origin && lesson.attribution.cause.as_deref() == Some(cause),
            "this lesson already has a different attribution"
        );
        return Ok(());
    }

    conn.execute(
        "UPDATE improvement_lessons SET origin_phase = ?2, cause = ?3, attribution_reason = NULL,
                 updated_at = ?4 WHERE id = ?1",
        params![
            uuid_to_blob(lesson.id),
            origin,
            cause,
            crate::outline::now_ms()
        ],
    )?;
    for (phase, cause) in missed_by {
        lessons::misses::record(
            conn,
            lesson.id,
            &lessons::misses::Miss {
                phase: phase.clone(),
                round: None,
                reviewer: None,
                lens: None,
                cause: cause.clone(),
            },
        )?;
    }
    Ok(())
}

pub(crate) fn ensure_retry_columns(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_TABLE)?;
    for (column, definition) in [
        ("retry_at", "INTEGER NOT NULL DEFAULT 0"),
        ("last_error", "TEXT"),
    ] {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('attribution_batches') WHERE name = ?1)",
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute_batch(&format!(
                "ALTER TABLE attribution_batches ADD COLUMN {column} {definition}"
            ))?;
        }
    }
    Ok(())
}

/// Pending review rounds from closed stays. The main review conversation is
/// the round ID and both reviewers contribute lessons to it.
pub fn pending_rounds(conn: &Connection) -> Result<Vec<(Uuid, Uuid)>> {
    let mut stmt = conn.prepare(
        "SELECT l.node_id, COALESCE(c.review_round, c.id)
         FROM improvement_lessons l
         JOIN conversations c ON c.id = l.conversation_id
         JOIN node_lifecycle n ON n.node_id = l.node_id
         WHERE l.source = 'review' AND l.origin_phase IS NULL AND l.cause IS NOT 'noise'
           AND l.status != 'declined' AND n.state != 'review'
         GROUP BY l.node_id, COALESCE(c.review_round, c.id)
         ORDER BY MIN(l.created_at), l.node_id, COALESCE(c.review_round, c.id)",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub fn round_batches(conn: &Connection, node: Uuid, round: Uuid) -> Result<Vec<(Batch, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT id, lessons, retry_at FROM attribution_batches
         WHERE node_id = ?1 AND review_round = ?2 ORDER BY retry_at, rowid",
    )?;
    let mut rows = stmt.query(params![uuid_to_blob(node), uuid_to_blob(round)])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let conversation = blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?;
        let lessons = serde_json::from_str(&row.get::<_, String>(1)?)?;
        let batch = Batch {
            conversation,
            node,
            round,
            lessons,
        };
        out.push((batch, row.get(2)?));
    }
    Ok(out)
}

/// A crashed or failed worker releases its claim on the next pass after
/// this cooldown. The worker's wall-clock deadline is shorter.
const CLAIM_MS: i64 = 15 * 60 * 1_000;

pub(crate) fn claim(conn: &Connection, conversation: Uuid, at: i64) -> Result<bool> {
    if remaining(conn, conversation)?.is_empty() {
        return Ok(false);
    }
    let count = conn.execute(
        "UPDATE attribution_batches SET retry_at = ?2 WHERE id = ?1 AND retry_at <= ?3
         AND EXISTS (SELECT 1 FROM node_lifecycle n WHERE n.node_id = attribution_batches.node_id AND n.state != 'review')",
        params![uuid_to_blob(conversation), at.saturating_add(CLAIM_MS), at],
    )?;
    Ok(count > 0)
}

pub(crate) fn record_result(
    conn: &Connection,
    conversation: Uuid,
    error: Option<&str>,
) -> Result<()> {
    let batch = get(conn, conversation)?.context("the failed attribution batch is missing")?;
    conn.execute(
        "UPDATE attribution_batches SET last_error = ?2 WHERE id = ?1",
        params![uuid_to_blob(conversation), error],
    )?;
    let Some(error) = error else { return Ok(()) };
    let phase = crate::outline::repos::NodeRepo::new(conn)
        .get_lifecycle(batch.node)?
        .unwrap_or_else(|| "review".into());
    let entry = crate::node_timeline::TimelineEntry::new(
        batch.node,
        crate::node_timeline::KIND_NOTE,
        &phase,
        "Attribution will retry",
        true,
        format!("Round {}: {error}", batch.round),
    );
    crate::node_timeline::TimelineRepo::new(conn).record(&entry)
}
