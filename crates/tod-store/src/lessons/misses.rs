//! A recorded miss about a lesson, synced and journaled with its node.

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS lesson_misses (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        lesson_id BLOB NOT NULL REFERENCES improvement_lessons(id) ON DELETE CASCADE,
        phase TEXT NOT NULL,
        round INTEGER,
        reviewer TEXT,
        lens TEXT,
        cause TEXT NOT NULL
    );
    CREATE UNIQUE INDEX IF NOT EXISTS idx_lesson_misses_case ON lesson_misses
        (lesson_id, phase, COALESCE(round, 0), COALESCE(reviewer, ''), COALESCE(lens, ''), cause);
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Miss {
    pub phase: String,
    pub round: Option<i64>,
    pub reviewer: Option<String>,
    pub lens: Option<String>,
    pub cause: String,
}

pub fn record(conn: &Connection, lesson: Uuid, miss: &Miss) -> Result<bool> {
    let node = conn
        .query_row(
            "SELECT node_id FROM improvement_lessons WHERE id = ?1",
            [uuid_to_blob(lesson)],
            |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?),
        )
        .with_context(|| format!("read the node for lesson {lesson}"))?;
    let rows = conn.execute(
        "INSERT INTO lesson_misses (id, node_id, lesson_id, phase, round, reviewer, lens, cause)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT DO NOTHING",
        params![
            uuid_to_blob(crate::natural_ids::lesson_miss_id(
                lesson,
                &miss.phase,
                miss.round,
                miss.reviewer.as_deref(),
                miss.lens.as_deref(),
                &miss.cause,
            )),
            uuid_to_blob(node),
            uuid_to_blob(lesson),
            miss.phase,
            miss.round,
            miss.reviewer,
            miss.lens,
            miss.cause
        ],
    )?;
    Ok(rows != 0)
}

pub fn list(conn: &Connection, lesson: Uuid) -> Result<Vec<Miss>> {
    let mut stmt = conn.prepare(
        "SELECT phase, round, reviewer, lens, cause FROM lesson_misses
         WHERE lesson_id = ?1 ORDER BY round, phase, reviewer, lens, cause",
    )?;
    Ok(stmt
        .query_map([uuid_to_blob(lesson)], |row| {
            Ok(Miss {
                phase: row.get(0)?,
                round: row.get(1)?,
                reviewer: row.get(2)?,
                lens: row.get(3)?,
                cause: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}
