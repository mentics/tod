//! Process-improvement patterns. Membership stays on the lessons. A pattern
//! is shared across tasks; its size and cost are read from cases when needed.
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

pub const TABLE: &str = "improvement_patterns";
pub const OPEN: &str = "open";
pub const ADDRESSED: &str = "addressed";
pub const RESOLVED: &str = "resolved";
pub const DECLINED: &str = "declined";
pub const STATUSES: &[&str] = &[OPEN, ADDRESSED, RESOLVED, DECLINED];

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS improvement_patterns (
        id BLOB PRIMARY KEY NOT NULL,
        target TEXT NOT NULL,
        cause TEXT NOT NULL,
        title TEXT NOT NULL,
        platforms TEXT NOT NULL DEFAULT '[]',
        status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','addressed','resolved','declined')),
        first_case INTEGER,
        last_case INTEGER,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        UNIQUE(target, cause)
    );
";

pub(crate) fn ensure_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_TABLE)?;
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('improvement_lessons') WHERE name = 'pattern_id')",
        [], |row| row.get(0),
    )?;
    if !exists {
        conn.execute_batch(
            "ALTER TABLE improvement_lessons ADD COLUMN pattern_id BLOB
            REFERENCES improvement_patterns(id) ON DELETE SET NULL;",
        )?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_improvement_lessons_pattern
        ON improvement_lessons(pattern_id, created_at);",
    )?;
    conn.execute_batch(&crate::journey_changes::patterns_triggers_sql())?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pattern {
    pub id: Uuid,
    pub target: String,
    pub cause: String,
    pub title: String,
    pub platforms: Vec<String>,
    pub status: String,
    pub first_case: Option<i64>,
    pub last_case: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub fn get(conn: &Connection, id: Uuid) -> Result<Option<Pattern>> {
    let saved = conn.query_row(
        "SELECT id, target, cause, title, platforms, status, first_case, last_case, created_at, updated_at
         FROM improvement_patterns WHERE id = ?1",
        params![uuid_to_blob(id)], |row| Ok((
            Pattern {
                id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                target: row.get(1)?, cause: row.get(2)?, title: row.get(3)?, platforms: Vec::new(),
                status: row.get(5)?, first_case: row.get(6)?, last_case: row.get(7)?, created_at: row.get(8)?, updated_at: row.get(9)?,
            },
            row.get::<_, String>(4)?,
        )),
    ).optional()?;
    let Some((mut pattern, platforms)) = saved else {
        return Ok(None);
    };
    pattern.platforms = serde_json::from_str(&platforms)?;
    Ok(Some(pattern))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lessons::{self, NewLesson};
    use crate::outline::repos::NodeRepo;

    #[test]
    fn pattern_membership_is_scoped_to_the_linked_task_and_journaled() {
        let root = tod_test_util::scratch_dir("tod-patterns");
        let db = root.join("tod.db");
        let conn = crate::fleet::schema::open_writer_connection(&db).unwrap();
        let node = Uuid::new_v4();
        let unrelated = Uuid::new_v4();
        let nodes = NodeRepo::new(&conn);
        nodes.create_with_id(node, "case", "Case").unwrap();
        nodes
            .create_with_id(unrelated, "unrelated", "Unrelated")
            .unwrap();
        let pattern = Uuid::new_v4();
        conn.execute(
            "INSERT INTO improvement_patterns (id, target, cause, title, created_at, updated_at)
                      VALUES (?1, 'src/test.rs', 'missing_rule', 'Missing rule', 1, 1)",
            [uuid_to_blob(pattern)],
        )
        .unwrap();
        let lesson = lessons::record(
            &conn,
            &NewLesson {
                node_id: node,
                source: lessons::SOURCE_REVIEW.into(),
                category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                summary: "Handle the missing input".into(),
                ..Default::default()
            },
        )
        .unwrap();
        conn.execute(
            "UPDATE improvement_lessons SET pattern_id = ?2 WHERE id = ?1",
            params![uuid_to_blob(lesson.id), uuid_to_blob(pattern)],
        )
        .unwrap();
        conn.execute(
            "UPDATE improvement_patterns SET status = 'addressed' WHERE id = ?1",
            [uuid_to_blob(pattern)],
        )
        .unwrap();
        let journaled: u64 = conn.query_row("SELECT COUNT(*) FROM journey_changes WHERE tbl = 'improvement_patterns' AND node_id = ?1",
                                            [uuid_to_blob(node)], |row| row.get(0)).unwrap();
        assert_eq!(journaled, 1);
        drop(conn);

        let include = root.join("include.db");
        crate::sync::slice::snapshot_slice(&db, node, &include).unwrap();
        let scoped = crate::fleet::schema::open_read_connection(&include).unwrap();
        assert_eq!(get(&scoped, pattern).unwrap().unwrap().status, ADDRESSED);
        assert_eq!(
            lessons::get(&scoped, lesson.id)
                .unwrap()
                .unwrap()
                .pattern_id,
            Some(pattern)
        );
        let exclude = root.join("exclude.db");
        crate::sync::slice::snapshot_slice(&db, unrelated, &exclude).unwrap();
        let scoped = crate::fleet::schema::open_read_connection(&exclude).unwrap();
        assert!(get(&scoped, pattern).unwrap().is_none());
    }
}
