//! Repeated lookups and the sessions behind efficiency lessons.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::lessons::{self, Attribution, NewLesson};
use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};

pub const KIND_AVOIDABLE_RESEARCH: &str = "avoidable_research";
pub const KIND_STUMBLE: &str = "stumble";
pub const KIND_GOOSE_CHASE: &str = "goose_chase";
pub const KIND_REDUNDANT_WORK: &str = "redundant_work";
pub const KINDS: &[&str] = &[
    KIND_AVOIDABLE_RESEARCH,
    KIND_STUMBLE,
    KIND_GOOSE_CHASE,
    KIND_REDUNDANT_WORK,
];

pub(crate) const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS session_lookups (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB REFERENCES nodes(id) ON DELETE CASCADE,
        conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        session TEXT NOT NULL,
        kind TEXT NOT NULL,
        lookup_key TEXT NOT NULL,
        calls INTEGER NOT NULL,
        estimated_tokens INTEGER NOT NULL,
        ended_at INTEGER NOT NULL,
        profiled_at INTEGER NOT NULL,
        UNIQUE (conversation_id, session, kind, lookup_key)
    );
    CREATE INDEX IF NOT EXISTS idx_session_lookups_window ON session_lookups(ended_at, kind, lookup_key);
    CREATE TABLE IF NOT EXISTS efficiency_cases (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        lesson_id BLOB NOT NULL REFERENCES improvement_lessons(id) ON DELETE CASCADE,
        case_node_id BLOB NOT NULL,
        conversation_id BLOB NOT NULL,
        first_turn INTEGER NOT NULL,
        last_turn INTEGER NOT NULL,
        calls INTEGER,
        cost_tokens INTEGER,
        estimated INTEGER NOT NULL,
        UNIQUE(lesson_id, conversation_id, first_turn, last_turn)
    );
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lookup {
    pub kind: String,
    pub key: String,
    pub calls: u64,
    /// Estimate from command text and the transcript result's byte length.
    pub estimated_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonLookup {
    pub kind: String,
    pub key: String,
    pub nodes: u64,
    pub calls: u64,
    pub estimated_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Case {
    pub node: Uuid,
    pub conversation: Uuid,
    pub first_turn: i64,
    pub last_turn: i64,
    pub calls: Option<u64>,
    pub cost_tokens: Option<u64>,
    pub estimated: bool,
}

pub(crate) fn record_lookups(
    conn: &Connection,
    node: Option<Uuid>,
    observation: &crate::session_profiles::Observation,
    session: &str,
) -> Result<()> {
    let conversation = uuid_to_blob(observation.conversation);
    let mut put = conn.prepare(
        "INSERT INTO session_lookups (id, node_id, conversation_id, session, kind, lookup_key,
              calls, estimated_tokens, ended_at, profiled_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(conversation_id, session, kind, lookup_key) DO UPDATE SET
              calls = excluded.calls, estimated_tokens = excluded.estimated_tokens,
              ended_at = excluded.ended_at, profiled_at = excluded.profiled_at",
    )?;
    for lookup in &observation.lookups {
        ensure!(
            lookup.calls > 0 && !lookup.key.trim().is_empty(),
            "empty session lookup"
        );
        put.execute(params![
            uuid_to_blob(crate::natural_ids::session_lookup_id(
                observation.conversation,
                session,
                &lookup.kind,
                &lookup.key,
            )),
            node.map(uuid_to_blob),
            conversation,
            session,
            lookup.kind,
            lookup.key,
            lookup.calls,
            lookup.estimated_tokens,
            observation.ended_at,
            observation.profiled_at
        ])?;
    }
    conn.execute(
        "DELETE FROM session_lookups WHERE conversation_id = ?1 AND session = ?2
         AND (ended_at != ?3 OR profiled_at != ?4)",
        params![
            conversation,
            session,
            observation.ended_at,
            observation.profiled_at
        ],
    )?;
    Ok(())
}

pub fn common_lookups(
    conn: &Connection,
    since: i64,
    before: i64,
    min_nodes: usize,
) -> Result<Vec<CommonLookup>> {
    let mut query = conn.prepare(
        "SELECT kind, lookup_key, COUNT(DISTINCT node_id), SUM(calls), SUM(estimated_tokens)
         FROM session_lookups WHERE ended_at >= ?1 AND ended_at < ?2 AND node_id IS NOT NULL
         GROUP BY kind, lookup_key HAVING COUNT(DISTINCT node_id) >= ?3
         ORDER BY SUM(estimated_tokens) DESC, kind, lookup_key",
    )?;
    let rows = query
        .query_map(params![since, before, min_nodes], |row| {
            Ok(CommonLookup {
                kind: row.get(0)?,
                key: row.get(1)?,
                nodes: row.get(2)?,
                calls: row.get(3)?,
                estimated_tokens: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

fn lookup_cases(
    conn: &Connection,
    item: &CommonLookup,
    since: i64,
    before: i64,
) -> Result<Vec<Case>> {
    let mut query = conn.prepare(
        "SELECT node_id, conversation_id, SUM(calls), SUM(estimated_tokens)
         FROM session_lookups WHERE ended_at >= ?1 AND ended_at < ?2 AND node_id IS NOT NULL
           AND kind = ?3 AND lookup_key = ?4
         GROUP BY node_id, conversation_id ORDER BY MIN(ended_at), node_id, conversation_id",
    )?;
    let cases = query
        .query_map(params![since, before, item.kind, item.key], |row| {
            Ok(Case {
                node: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                conversation: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
                first_turn: 0,
                last_turn: 0,
                calls: row.get(2)?,
                cost_tokens: row.get(3)?,
                estimated: true,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(cases)
}

pub(crate) fn put_case(conn: &Connection, lesson: Uuid, case: &Case) -> Result<()> {
    conn.execute(
        "INSERT INTO efficiency_cases (id, node_id, case_node_id, lesson_id, conversation_id, first_turn, last_turn, calls, cost_tokens, estimated)
         VALUES (?1, (SELECT node_id FROM improvement_lessons WHERE id = ?3), ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(lesson_id, conversation_id, first_turn, last_turn) DO UPDATE SET
              calls = excluded.calls, cost_tokens = excluded.cost_tokens, estimated = excluded.estimated
         WHERE efficiency_cases.calls IS NOT excluded.calls OR efficiency_cases.cost_tokens IS NOT excluded.cost_tokens
            OR efficiency_cases.estimated != excluded.estimated",
        params![uuid_to_blob(crate::natural_ids::efficiency_case_id(lesson, case.conversation, case.first_turn, case.last_turn)), uuid_to_blob(case.node), uuid_to_blob(lesson), uuid_to_blob(case.conversation),
            case.first_turn, case.last_turn, case.calls, case.cost_tokens, case.estimated],
    )?;
    Ok(())
}

pub fn cases(conn: &Connection, lesson: Uuid) -> Result<Vec<Case>> {
    let mut query = conn.prepare(
        "SELECT case_node_id, conversation_id, first_turn, last_turn, calls, cost_tokens, estimated
         FROM efficiency_cases WHERE lesson_id = ?1 ORDER BY rowid",
    )?;
    let rows = query
        .query_map([uuid_to_blob(lesson)], |row| {
            Ok(Case {
                node: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                conversation: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
                first_turn: row.get(2)?,
                last_turn: row.get(3)?,
                calls: row.get(4)?,
                cost_tokens: row.get(5)?,
                estimated: row.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub(crate) fn record_common(
    conn: &Connection,
    since: i64,
    before: i64,
    min_nodes: usize,
) -> Result<()> {
    for item in common_lookups(conn, since, before, min_nodes)? {
        let cases = lookup_cases(conn, &item, since, before)?;
        let first = cases.first().context("a common lookup without cases")?;
        let key = format!("efficiency:lookup:{}:{}", item.kind, item.key);
        let kind = if item.kind == "failed_command" {
            KIND_STUMBLE
        } else {
            KIND_AVOIDABLE_RESEARCH
        };
        let summary = format!(
            "{} `{}` took {} calls across {} tasks in the observation window (about {} tokens of tool text).",
            item.kind.replace('_', " "),
            item.key,
            item.calls,
            item.nodes,
            item.estimated_tokens
        );
        let existing = lessons::by_event(conn, &key)?;
        let lesson = match existing {
            Some(lesson) => {
                if lesson.status == lessons::STATUS_NEW
                    && (lesson.summary != summary
                        || lesson.attribution.cost_tokens != Some(item.estimated_tokens))
                {
                    conn.execute("UPDATE improvement_lessons SET summary = ?2, cost_tokens = ?3, updated_at = ?4 WHERE id = ?1",
                        params![uuid_to_blob(lesson.id), summary, item.estimated_tokens, now_ms()])?;
                }
                lesson
            }
            None => lessons::record_once(
                conn,
                &NewLesson {
                    node_id: first.node,
                    conversation_id: Some(first.conversation),
                    source: lessons::SOURCE_EFFICIENCY.into(),
                    category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                    target: format!("{}:{}", item.kind, item.key),
                    summary,
                    attribution: Attribution {
                        cause: Some(kind.into()),
                        cost_tokens: Some(item.estimated_tokens),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                &key,
            )?
            .context("could not create the common lookup lesson")?,
        };
        for case in &cases {
            put_case(conn, lesson.id, case)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{ConversationRepo, Focus, ProtocolKind};
    use crate::outline::repos::NodeRepo;
    use crate::session_profiles::{self, Observation, Profile};

    #[test]
    fn a_file_read_by_three_tasks_becomes_one_lesson_with_three_cases() {
        let root = tod_test_util::scratch_dir("efficiency-common-lookup");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        for seen in 1..=3 {
            let node = Uuid::new_v4();
            NodeRepo::new(&conn)
                .create_with_id(node, &format!("task-{seen}"), "Task")
                .unwrap();
            let conversation = ConversationRepo::new(&conn)
                .create(Focus::Node(node), ProtocolKind::Review, None, None, None)
                .unwrap()
                .id;
            session_profiles::record(
                &conn,
                &Observation {
                    conversation,
                    session: Some(format!("session-{seen}")),
                    ended_at: seen,
                    profiled_at: seen,
                    profile: Some(Profile::default()),
                    problems: Vec::new(),
                    lookups: vec![Lookup {
                        kind: "file_read".into(),
                        key: "src/shared.rs".into(),
                        calls: 1,
                        estimated_tokens: 20,
                    }],
                },
            )
            .unwrap();
            record_common(&conn, 0, 10, 3).unwrap();
            assert_eq!(
                lessons::list(&conn, None, Some("efficiency"))
                    .unwrap()
                    .len(),
                usize::from(seen == 3)
            );
        }
        record_common(&conn, 0, 10, 3).unwrap();
        let lesson = lessons::list(&conn, None, Some("efficiency"))
            .unwrap()
            .remove(0);
        assert_eq!(
            lesson.attribution.cause.as_deref(),
            Some("avoidable_research")
        );
        assert_eq!(lesson.attribution.cost_tokens, Some(60));
        let history = cases(&conn, lesson.id).unwrap();
        assert_eq!(history.len(), 3);
        assert!(
            history
                .iter()
                .all(|case| case.calls == Some(1) && case.estimated)
        );
        assert_eq!(common_lookups(&conn, 2, 10, 3).unwrap().len(), 0);
    }
}
