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

/// The actor can only decide a finding assigned to this attribution session.
pub(crate) fn attribute(
    conn: &Connection,
    session: &crate::conversation::Conversation,
    lesson: &Lesson,
    origin: &str,
    cause: &str,
    missed_by: &[(String, String)],
) -> Result<()> {
    ensure!(
        session.protocol == ProtocolKind::Attribution,
        "only an attribution session may attribute a lesson"
    );
    let batch = get(conn, session.id)?.context("the conversation has no attribution batch")?;
    ensure!(
        lesson.node_id == batch.node
            && lesson.source == lessons::SOURCE_REVIEW
            && batch.lessons.contains(&lesson.id),
        "the lesson is not in this attribution batch"
    );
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
