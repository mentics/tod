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
    let has_merge_target: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('improvement_patterns') WHERE name = 'merged_into')",
        [], |row| row.get(0),
    )?;
    if !has_merge_target {
        conn.execute_batch(
            "ALTER TABLE improvement_patterns ADD COLUMN merged_into BLOB REFERENCES improvement_patterns(id);",
        )?;
    }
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

/// Mechanically match a stable target and a known cause. Free text is left
/// for the process review to sort, as is a case pending attribution.
pub fn assign(conn: &Connection, lesson: &crate::lessons::Lesson) -> Result<Option<Uuid>> {
    if lesson.pattern_id.is_some() || lesson.status == crate::lessons::STATUS_DECLINED {
        return Ok(lesson.pattern_id);
    }
    let Some((target, cause)) = key(conn, lesson)? else {
        return Ok(None);
    };
    let pattern = create(
        conn,
        &target,
        &cause,
        &format!("{target} · {}", cause.replace('_', " ")),
    )?;
    attach(conn, lesson.id, pattern)?;
    Ok(Some(pattern))
}

fn key(conn: &Connection, lesson: &crate::lessons::Lesson) -> Result<Option<(String, String)>> {
    structured_key(conn, &lesson.target, &lesson.attribution)
}

pub(crate) fn structured_key(
    conn: &Connection,
    raw_target: &str,
    attribution: &crate::lessons::Attribution,
) -> Result<Option<(String, String)>> {
    let Some(cause) = attribution
        .cause
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    else {
        return Ok(None);
    };
    if cause.eq_ignore_ascii_case("noise") {
        return Ok(None);
    }
    let target = if let Some(finding) = attribution.review_finding_id {
        crate::review::ReviewRepo::new(conn)
            .get(finding)?
            .and_then(|finding| finding.file)
            .and_then(|file| path_key(&file))
    } else {
        normalize_target(raw_target)
    };
    Ok(target.map(|target| (target, cause.to_ascii_lowercase())))
}

fn normalize_target(raw: &str) -> Option<String> {
    let target = raw.trim().trim_matches('`');
    if let Some((kind, key)) = target.split_once(':')
        && matches!(
            kind,
            "file_read"
                | "search"
                | "failed_command"
                | "help_topic"
                | "check"
                | "fragment"
                | "skill"
        )
    {
        let name = key.split_whitespace().collect::<Vec<_>>().join(" ");
        return (!name.is_empty()).then(|| format!("{kind}:{name}"));
    }
    if let Some(path) = target
        .strip_prefix("role doc of the ")
        .and_then(|s| s.rsplit_once(" ("))
        .and_then(|(_, path)| path.strip_suffix(')'))
    {
        return path_key(path);
    }
    if let Some(check) = target
        .strip_prefix("the configured fix of the check `")
        .and_then(|s| s.split_once('`'))
    {
        return (!check.0.trim().is_empty()).then(|| format!("check:{}", check.0.trim()));
    }
    if target.chars().any(char::is_whitespace) {
        return None;
    }
    let file = target
        .rsplit_once(':')
        .filter(|(_, line)| !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()))
        .map_or(target, |(path, _)| path);
    if !file.contains('/') && std::path::Path::new(file).extension().is_none() {
        return None;
    }
    path_key(file)
}

fn path_key(raw: &str) -> Option<String> {
    use std::path::{Component, Path};
    let raw = raw.replace('\\', "/");
    let path = Path::new(raw.trim_start_matches("./"));
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return None;
    }
    let segments: Vec<_> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    Some(segments.join("/"))
}

pub(crate) fn create(conn: &Connection, target: &str, cause: &str, title: &str) -> Result<Uuid> {
    use sha2::{Digest, Sha256};
    anyhow::ensure!(
        !target.trim().is_empty() && !cause.trim().is_empty() && !title.trim().is_empty(),
        "a pattern needs a target, cause and title"
    );
    let mut hash = Sha256::new();
    hash.update(b"tod:improvement-pattern\0");
    hash.update(target.as_bytes());
    hash.update(b"\0");
    hash.update(cause.as_bytes());
    let hash = hash.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    // UUID version 8 uses a custom deterministic ID.
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let id = Uuid::from_bytes(bytes);
    conn.execute(
        "INSERT INTO improvement_patterns (id, target, cause, title, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5) ON CONFLICT DO NOTHING",
        params![
            uuid_to_blob(id),
            target,
            cause,
            title,
            crate::outline::now_ms()
        ],
    )?;
    let id = conn.query_row(
        "SELECT id FROM improvement_patterns WHERE target = ?1 AND cause = ?2",
        params![target, cause],
        |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?),
    )?;
    canonical(conn, id)
}

pub(crate) fn attach(conn: &Connection, lesson: Uuid, pattern: Uuid) -> Result<()> {
    use anyhow::Context;
    let before = crate::lessons::get(conn, lesson)?.context("the lesson has gone away")?;
    if before.pattern_id == Some(pattern) {
        return Ok(());
    }
    conn.execute(
        "UPDATE improvement_lessons SET pattern_id = ?2, updated_at = ?3 WHERE id = ?1",
        params![
            uuid_to_blob(lesson),
            uuid_to_blob(pattern),
            crate::outline::now_ms()
        ],
    )?;
    refresh(conn, pattern)?;
    crate::watch::reopen(conn, &before, pattern)?;
    if let Some(old) = before.pattern_id {
        refresh(conn, old)?;
    }
    Ok(())
}

fn refresh(conn: &Connection, pattern: Uuid) -> Result<()> {
    conn.execute(
        "UPDATE improvement_patterns SET
            first_case = (SELECT MIN(created_at) FROM improvement_lessons WHERE pattern_id = ?1),
            last_case = (SELECT MAX(created_at) FROM improvement_lessons WHERE pattern_id = ?1),
            platforms = (SELECT json_group_array(platform) FROM (
                SELECT DISTINCT platform FROM improvement_lessons WHERE pattern_id = ?1 AND platform IS NOT NULL
                ORDER BY platform
            )), updated_at = ?2 WHERE id = ?1",
        params![uuid_to_blob(pattern), crate::outline::now_ms()],
    )?;
    Ok(())
}

pub fn list(conn: &Connection, status: Option<&str>, target: Option<&str>) -> Result<Vec<Pattern>> {
    if let Some(status) = status {
        anyhow::ensure!(
            STATUSES.contains(&status),
            "--status is one of {}",
            STATUSES.join(", ")
        );
    }
    let mut stmt = conn.prepare(
        "SELECT id FROM improvement_patterns WHERE merged_into IS NULL
         AND (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR target = ?2)
         ORDER BY last_case DESC, target, cause",
    )?;
    let ids = stmt.query_map(params![status, target], |row| {
        blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)
    })?;
    ids.map(|id| {
        let id = id?;
        get(conn, id)?.ok_or_else(|| anyhow::anyhow!("pattern {id} disappeared while listing"))
    })
    .collect()
}

#[derive(Serialize)]
pub struct Evidence {
    pub lesson: crate::lessons::Lesson,
    pub sessions: Vec<crate::efficiency::Case>,
}

pub fn history(conn: &Connection, id: Uuid) -> Result<(Pattern, Vec<Evidence>)> {
    let id = canonical(conn, id)?;
    let pattern = get(conn, id)?.ok_or_else(|| anyhow::anyhow!("pattern {id} is unavailable"))?;
    let evidence = crate::lessons::for_pattern(conn, id)?
        .into_iter()
        .map(|lesson| {
            Ok(Evidence {
                sessions: crate::efficiency::cases(conn, lesson.id)?,
                lesson,
            })
        })
        .collect::<Result<_>>()?;
    Ok((pattern, evidence))
}

pub(crate) fn canonical(conn: &Connection, mut id: Uuid) -> Result<Uuid> {
    loop {
        let found: Option<Option<Vec<u8>>> = conn
            .query_row(
                "SELECT merged_into FROM improvement_patterns WHERE id = ?1",
                [uuid_to_blob(id)],
                |row| row.get(0),
            )
            .optional()?;
        let next = found.ok_or_else(|| anyhow::anyhow!("pattern {id} is unavailable"))?;
        match next {
            Some(next) => id = blob_to_uuid_sql(&next)?,
            None => return Ok(id),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum Sort {
    Assign {
        lesson: Uuid,
        pattern: Uuid,
    },
    New {
        lesson: Uuid,
        target: String,
        cause: String,
        title: String,
    },
    Merge {
        from: Uuid,
        into: Uuid,
    },
}

pub(crate) fn sort(conn: &Connection, actor: &str, sort: &Sort) -> Result<Uuid> {
    use crate::conversation::{Focus, ProtocolKind};
    use anyhow::{Context, ensure};

    let cases = if actor == crate::interview::ACTOR_USER {
        None
    } else {
        let (_, conversation) = crate::lessons::session_of(conn, actor)?
            .context("pattern sorting is for a process-review session or the user")?;
        let Focus::Node(run) = conversation.focus else {
            anyhow::bail!("the process review needs a run node");
        };
        ensure!(
            conversation.protocol == ProtocolKind::ProcessReview,
            "pattern sorting is for a process-review session"
        );
        Some(crate::lessons::for_run(conn, run)?)
    };

    let check_lesson = |lesson: Uuid| -> Result<()> {
        let saved = crate::lessons::get(conn, lesson)?.context("lesson does not exist")?;
        ensure!(
            saved.status != crate::lessons::STATUS_DECLINED,
            "the lesson was declined"
        );
        ensure!(
            saved.pattern_id.is_none(),
            "the lesson already has a pattern"
        );
        ensure!(
            cases
                .as_ref()
                .is_none_or(|cases| cases.iter().any(|case| case.id == lesson)),
            "the lesson was not offered in this process review"
        );
        Ok(())
    };
    conn.execute_batch("SAVEPOINT pattern_sort;")?;
    let result = (|| -> Result<Uuid> {
        let pattern = match sort {
            Sort::Assign { lesson, pattern } => {
                check_lesson(*lesson)?;
                let pattern = canonical(conn, *pattern)?;
                attach(conn, *lesson, pattern)?;
                pattern
            }
            Sort::New {
                lesson,
                target,
                cause,
                title,
            } => {
                check_lesson(*lesson)?;
                let target = normalize_target(target).unwrap_or_else(|| target.trim().to_string());
                let pattern = create(
                    conn,
                    &target,
                    &cause.trim().to_ascii_lowercase(),
                    title.trim(),
                )?;
                attach(conn, *lesson, pattern)?;
                pattern
            }
            Sort::Merge { from, into } => {
                let from = canonical(conn, *from)?;
                let into = canonical(conn, *into)?;
                if from != into {
                    for id in [from, into] {
                        let pattern = get(conn, id)?.context("pattern does not exist")?;
                        ensure!(pattern.status == OPEN, "only open patterns can be merged");
                        ensure!(
                            cases.as_ref().is_none_or(|cases| cases
                                .iter()
                                .any(|case| case.pattern_id == Some(id))),
                            "both patterns must be offered in this process review"
                        );
                    }
                    conn.execute(
                        "UPDATE improvement_patterns SET merged_into = ?2 WHERE id = ?1",
                        params![uuid_to_blob(from), uuid_to_blob(into)],
                    )?;
                    conn.execute(
                    "UPDATE improvement_lessons SET pattern_id = ?2, updated_at = ?3 WHERE pattern_id = ?1",
                    params![uuid_to_blob(from), uuid_to_blob(into), crate::outline::now_ms()],
                )?;
                    refresh(conn, from)?;
                    refresh(conn, into)?;
                }
                into
            }
        };
        Ok(pattern)
    })();
    if result.is_err() {
        conn.execute_batch("ROLLBACK TO pattern_sort;")?;
    }
    conn.execute_batch("RELEASE pattern_sort;")?;
    result
}

/// Recent evidence used to select a pattern. Full history remains on its
/// lessons, including cases outside the window and declined evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Ranked {
    pub id: Uuid,
    pub nodes: u64,
    pub cases: u64,
    pub tokens: u64,
    pub turns: u64,
    pub urgent: bool,
    pub earliest: i64,
}

/// Keep one row per case. A shared efficiency lesson may represent many
/// tasks, so its subtotal is replaced by its individual cases.
pub fn eligible(
    conn: &Connection,
    now: i64,
    settings: &crate::settings::ProcessReviewSettings,
) -> Result<Vec<Ranked>> {
    let since = now.saturating_sub(i64::from(settings.pattern_window_days) * 86_400_000);
    let mut stmt = conn.prepare(
        "WITH evidence AS (
            SELECT l.pattern_id, l.node_id, l.created_at AS observed_at,
                   l.cost_tokens AS tokens, l.cost_turns AS turns, l.urgent
            FROM improvement_lessons l
            WHERE l.pattern_id IS NOT NULL AND l.status != 'declined'
              AND NOT EXISTS (SELECT 1 FROM efficiency_cases e WHERE e.lesson_id = l.id)
            UNION ALL
            SELECT l.pattern_id, e.case_node_id,
                   COALESCE(p.ended_at, c.created_at, l.created_at),
                   e.cost_tokens,
                   CASE WHEN e.calls IS NULL THEN e.last_turn - e.first_turn + 1 END,
                   l.urgent
            FROM efficiency_cases e
            JOIN improvement_lessons l ON l.id = e.lesson_id
            LEFT JOIN session_profiles p ON p.id = e.conversation_id
            LEFT JOIN conversations c ON c.id = e.conversation_id
            WHERE l.pattern_id IS NOT NULL AND l.status != 'declined'
        ), ranked AS (
            SELECT p.id, COUNT(DISTINCT e.node_id) AS nodes, COUNT(*) AS cases,
                   COALESCE(SUM(e.tokens), 0) AS tokens, COALESCE(SUM(e.turns), 0) AS turns,
                   MAX(e.urgent) AS urgent, MIN(e.observed_at) AS earliest
            FROM evidence e JOIN improvement_patterns p ON p.id = e.pattern_id
            WHERE p.status = 'open' AND p.merged_into IS NULL AND e.observed_at BETWEEN ?1 AND ?2
            GROUP BY p.id
        )
        SELECT id, nodes, cases, tokens, turns, urgent, earliest FROM ranked
        WHERE nodes >= ?3 OR tokens >= ?4 OR urgent != 0
        ORDER BY urgent DESC, tokens DESC, turns DESC, cases DESC, id",
    )?;
    let rows = stmt.query_map(
        params![
            since,
            now,
            settings.min_nodes,
            settings.pattern_min_cost_tokens
        ],
        |row| {
            Ok(Ranked {
                id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                nodes: row.get(1)?,
                cases: row.get(2)?,
                tokens: row.get(3)?,
                turns: row.get(4)?,
                urgent: row.get(5)?,
                earliest: row.get(6)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) const CREATE_RUNS: &str = "
    CREATE TABLE IF NOT EXISTS improvement_review_runs (
        node_id BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        selection TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_improvement_review_runs_date ON improvement_review_runs(created_at);
";

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Selection {
    pub ranked: Vec<Ranked>,
    pub unsorted: Vec<Uuid>,
    pub lessons: Vec<Uuid>,
}

pub(crate) fn record_run(
    conn: &Connection,
    node: Uuid,
    selection: &Selection,
    now: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO improvement_review_runs (node_id, selection, created_at) VALUES (?1, ?2, ?3)",
        params![uuid_to_blob(node), serde_json::to_string(selection)?, now],
    )?;
    Ok(())
}

pub fn selection(conn: &Connection, node: Uuid) -> Result<Option<Selection>> {
    let saved: Option<String> = conn
        .query_row(
            "SELECT selection FROM improvement_review_runs WHERE node_id = ?1",
            [uuid_to_blob(node)],
            |row| row.get(0),
        )
        .optional()?;
    saved
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(Into::into)
}

pub fn last_review(conn: &Connection) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MAX(created_at) FROM improvement_review_runs",
        [],
        |row| row.get(0),
    )?)
}

pub fn unassigned(conn: &Connection) -> Result<Vec<crate::lessons::Lesson>> {
    crate::lessons::unassigned_patterns(conn)
}

pub fn ready(conn: &Connection) -> Result<Vec<Uuid>> {
    let mut found = Vec::new();
    for lesson in unassigned(conn)? {
        if key(conn, &lesson)?.is_some() {
            found.push(lesson.id);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod matching_tests {
    use super::*;
    use crate::lessons::{self, Attribution, NewLesson};
    use crate::outline::repos::NodeRepo;

    #[test]
    fn eligibility_counts_current_tasks_and_cost_once() {
        let root = tod_test_util::scratch_dir("tod-pattern-rank");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = || {
            let id = Uuid::new_v4();
            NodeRepo::new(&conn)
                .create_with_id(id, &id.to_string(), "Case")
                .unwrap();
            id
        };
        let save = |node: Uuid, target: &str, cost: u64, urgent: bool, at: i64| {
            let case = lessons::record(
                &conn,
                &NewLesson {
                    node_id: node,
                    target: target.into(),
                    source: lessons::SOURCE_REVIEW.into(),
                    category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                    summary: "Handle missing input".into(),
                    attribution: Attribution {
                        cause: Some("missing_rule".into()),
                        cost_tokens: Some(cost),
                        urgent,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
            conn.execute(
                "UPDATE improvement_lessons SET created_at = ?2 WHERE id = ?1",
                params![uuid_to_blob(case.id), at],
            )
            .unwrap();
            let case = lessons::get(&conn, case.id).unwrap().unwrap();
            (case.id, assign(&conn, &case).unwrap().unwrap())
        };
        let one = node();
        let two = node();
        let three = node();
        let now = 100 * 86_400_000;
        let (case, shared) = save(one, "src/shared.rs", 90_000, false, now);
        for task in [one, two, three] {
            conn.execute(
                "INSERT INTO efficiency_cases (id, node_id, lesson_id, case_node_id, conversation_id,
                    first_turn, last_turn, calls, cost_tokens, estimated)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, 1, 100, 1)",
                params![uuid_to_blob(Uuid::new_v4()), uuid_to_blob(one), uuid_to_blob(case),
                        uuid_to_blob(task), uuid_to_blob(Uuid::new_v4())],
            ).unwrap();
        }
        let (_, expensive) = save(one, "src/high.rs", 20_000, false, now);
        save(two, "src/shared.rs", 50_000, false, 0);
        save(one, "src/single.rs", 20, false, now);
        save(one, "src/single.rs", 20, false, now);
        save(one, "src/single.rs", 20, false, now);
        let (_, urgent) = save(one, "src/urgent.rs", 0, true, now);
        let ranked = eligible(&conn, now, &Default::default()).unwrap();
        assert_eq!(
            ranked.iter().map(|p| p.id).collect::<Vec<_>>(),
            [urgent, expensive, shared]
        );
        assert_eq!(
            (ranked[2].nodes, ranked[2].cases, ranked[2].tokens),
            (3, 3, 300)
        );
        assert_eq!(get(&conn, shared).unwrap().unwrap().first_case, Some(0));
    }

    #[test]
    fn sorting_is_authorized_and_merged_keys_keep_matching() {
        let root = tod_test_util::scratch_dir("tod-pattern-sorting");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn)
            .create_with_id(node, "case", "Case")
            .unwrap();
        let lesson = |target: &str| {
            lessons::record(
                &conn,
                &NewLesson {
                    node_id: node,
                    target: target.into(),
                    source: lessons::SOURCE_REVIEW.into(),
                    category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                    summary: "Handle missing input".into(),
                    attribution: Attribution {
                        cause: Some("missing_rule".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let from = assign(&conn, &lesson("src/old.rs")).unwrap().unwrap();
        let into = assign(&conn, &lesson("src/new.rs")).unwrap().unwrap();
        let unsorted = lesson("also check the caller");
        let op = Sort::Assign {
            lesson: unsorted.id,
            pattern: from,
        };
        assert!(sort(&conn, crate::interview::ACTOR_AGENT, &op).is_err());
        sort(&conn, crate::interview::ACTOR_USER, &op).unwrap();
        sort(
            &conn,
            crate::interview::ACTOR_USER,
            &Sort::Merge { from, into },
        )
        .unwrap();
        assert_eq!(
            lessons::get(&conn, unsorted.id)
                .unwrap()
                .unwrap()
                .pattern_id,
            Some(into)
        );
        assert_eq!(assign(&conn, &lesson("src/old.rs")).unwrap(), Some(into));
        assert_eq!(get(&conn, from).unwrap().unwrap().first_case, None);
    }

    #[test]
    fn the_same_target_and_cause_match_a_month_apart() {
        let root = tod_test_util::scratch_dir("tod-pattern-matching");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn)
            .create_with_id(node, "case", "Case")
            .unwrap();
        let lesson = |target: &str, platform: &str, at: i64| {
            let saved = lessons::record(
                &conn,
                &NewLesson {
                    node_id: node,
                    source: lessons::SOURCE_REVIEW.into(),
                    category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                    summary: "A failure at the same target".into(),
                    target: target.into(),
                    attribution: Attribution {
                        cause: Some("missing_rule".into()),
                        platform: Some(platform.into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
            conn.execute(
                "UPDATE improvement_lessons SET created_at = ?2 WHERE id = ?1",
                params![uuid_to_blob(saved.id), at],
            )
            .unwrap();
            lessons::get(&conn, saved.id).unwrap().unwrap()
        };
        let month = 30 * 86_400_000;
        let first = lesson("./src/test.rs:12", "claude", 1);
        let second = lesson("src/test.rs:13", "open_ai", month);
        let unsorted = lesson("Explain how the program works", "claude", month + 1);
        assert_eq!(ready(&conn).unwrap().len(), 2);
        let pattern = assign(&conn, &first).unwrap().unwrap();
        assert_eq!(assign(&conn, &second).unwrap(), Some(pattern));
        assert_eq!(assign(&conn, &unsorted).unwrap(), None);
        assert_eq!(unassigned(&conn).unwrap()[0].id, unsorted.id);
        let saved = get(&conn, pattern).unwrap().unwrap();
        assert_eq!(saved.target, "src/test.rs");
        assert_eq!((saved.first_case, saved.last_case), (Some(1), Some(month)));
        assert_eq!(saved.platforms, ["claude", "open_ai"]);
    }
}
