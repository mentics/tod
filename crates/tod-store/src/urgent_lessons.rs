//! One operator decision for a newly recorded urgent lesson.

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::{
    decisions::{DECISION_ANSWERED, DECISION_WITHDRAWN, DecisionRepo, EvidenceRef, NewDecision},
    lessons::{self, Lesson},
    outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob},
};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS urgent_lesson_requests (
        id BLOB PRIMARY KEY NOT NULL REFERENCES improvement_lessons(id) ON DELETE CASCADE,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        decision_id BLOB NOT NULL UNIQUE REFERENCES decisions(id) ON DELETE CASCADE,
        handled INTEGER NOT NULL DEFAULT 0
    );
";

pub const PROTOCOL: &str = "urgent_lesson";

pub fn waiting(conn: &Connection, since: i64) -> Result<Vec<Lesson>> {
    let mut statement = conn.prepare(
        "SELECT l.id FROM improvement_lessons l LEFT JOIN urgent_lesson_requests a ON a.id = l.id
         WHERE l.urgent = 1 AND l.status NOT IN ('declined','applied') AND a.id IS NULL
           AND l.created_at >= ?1 ORDER BY l.created_at, l.id LIMIT 32",
    )?;
    let ids = statement
        .query_map([since], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ids.into_iter()
        .map(|id| lessons::get(conn, id)?.context("urgent lesson disappeared"))
        .collect()
}

pub(crate) fn raise(conn: &Connection, node: Uuid, lesson: Uuid) -> Result<()> {
    let existing = conn
        .query_row(
            "SELECT 1 FROM urgent_lesson_requests WHERE id = ?1",
            [uuid_to_blob(lesson)],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    if existing.is_some() {
        return Ok(());
    }
    let evidence = lessons::get(conn, lesson)?.context("the urgent lesson disappeared")?;
    ensure!(
        evidence.attribution.urgent,
        "only urgent lessons can raise requests"
    );
    let decision = DecisionRepo::new(conn).create(
        node,
        None,
        Some(PROTOCOL),
        &NewDecision {
            question: format!(
                "Review urgent lesson {lesson}? {} ({})",
                evidence.summary, evidence.target
            ),
            options: vec![
                "Start a process review now".into(),
                "Dismiss this request".into(),
            ],
            evidence: evidence
                .conversation_id
                .into_iter()
                .map(|id| EvidenceRef {
                    kind: "conversation".into(),
                    id,
                })
                .collect(),
            ..Default::default()
        },
    )?;
    conn.execute(
        "INSERT INTO urgent_lesson_requests (id, node_id, decision_id) VALUES (?1, ?2, ?3)",
        params![
            uuid_to_blob(lesson),
            uuid_to_blob(node),
            uuid_to_blob(decision.id)
        ],
    )?;
    Ok(())
}

pub fn answered(conn: &Connection) -> Result<Vec<(Uuid, bool)>> {
    let mut statement = conn.prepare(
        "SELECT r.id, r.decision_id FROM urgent_lesson_requests r JOIN decisions d ON d.id = r.decision_id
         WHERE r.handled = 0 AND d.status IN (?1, ?2) ORDER BY d.created_at, d.id LIMIT 32",
    )?;
    let mut rows = statement.query([DECISION_ANSWERED, DECISION_WITHDRAWN])?;
    let mut pending = Vec::new();
    while let Some(row) = rows.next()? {
        let lesson = blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?;
        let decision = blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?;
        let answer = DecisionRepo::new(conn)
            .get_with_answers(decision)?
            .context("urgent request disappeared")?;
        let start = answer.decision.status == DECISION_ANSWERED
            && answer
                .answers
                .last()
                .is_some_and(|answer| answer.option == Some(1) && !answer.is_automatic());
        pending.push((lesson, start));
    }
    Ok(pending)
}

pub(crate) fn finish(conn: &Connection, lesson: Uuid) -> Result<()> {
    conn.execute(
        "UPDATE urgent_lesson_requests SET handled = 1 WHERE id = ?1 AND handled = 0",
        [uuid_to_blob(lesson)],
    )?;
    Ok(())
}
