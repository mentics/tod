//! Evidence and measured effects of a process-review change.

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::{
    now_ms,
    uuid_blob::{blob_to_uuid_sql, uuid_to_blob},
};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS improvement_changes (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        pattern_id BLOB NOT NULL REFERENCES improvement_patterns(id),
        target TEXT NOT NULL,
        evidence TEXT NOT NULL,
        mechanism TEXT NOT NULL CHECK (mechanism IN ('check','context','trigger','rule','consolidation','code')),
        stronger_ruled_out TEXT NOT NULL,
        expects TEXT NOT NULL,
        contradicts BLOB REFERENCES improvement_changes(id) ON DELETE SET NULL,
        reconciled TEXT,
        commit_sha TEXT NOT NULL,
        tokens_delta INTEGER,
        rules_delta INTEGER,
        context_version_after TEXT,
        verdict TEXT,
        created_at INTEGER NOT NULL,
        UNIQUE (node_id, pattern_id, target, commit_sha)
    );
    CREATE INDEX IF NOT EXISTS idx_improvement_changes_target
        ON improvement_changes(target, created_at, id);
    CREATE INDEX IF NOT EXISTS idx_improvement_changes_run_commit
        ON improvement_changes(node_id, commit_sha);
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mechanism {
    Check,
    Context,
    Trigger,
    Rule,
    Consolidation,
    Code,
}

impl Mechanism {
    pub fn name(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Context => "context",
            Self::Trigger => "trigger",
            Self::Rule => "rule",
            Self::Consolidation => "consolidation",
            Self::Code => "code",
        }
    }
}

impl std::str::FromStr for Mechanism {
    type Err = anyhow::Error;

    fn from_str(name: &str) -> Result<Self> {
        match name {
            "check" => Ok(Self::Check),
            "context" => Ok(Self::Context),
            "trigger" => Ok(Self::Trigger),
            "rule" => Ok(Self::Rule),
            "consolidation" => Ok(Self::Consolidation),
            "code" => Ok(Self::Code),
            _ => anyhow::bail!("unknown improvement mechanism `{name}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewChange {
    pub run: Uuid,
    pub pattern: Uuid,
    pub target: String,
    pub evidence: Vec<Uuid>,
    pub mechanism: Mechanism,
    pub stronger_ruled_out: String,
    pub expects: String,
    pub contradicts: Option<Uuid>,
    pub reconciled: Option<String>,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub id: Uuid,
    #[serde(flatten)]
    pub draft: NewChange,
    pub tokens_delta: Option<i64>,
    pub rules_delta: Option<i64>,
    pub context_version_after: Option<String>,
    pub verdict: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordChange {
    pub pattern: Uuid,
    pub target: String,
    pub mechanism: Mechanism,
    pub stronger_ruled_out: String,
    pub expects: String,
    pub contradicts: Option<Uuid>,
    pub reconciled: Option<String>,
    pub commit: String,
    pub evidence: Vec<Uuid>,
}

pub fn run_for_actor(conn: &Connection, actor: &str) -> Result<Uuid> {
    use crate::conversation::{Focus, ProtocolKind};
    use anyhow::Context;
    let (_, session) = crate::lessons::session_of(conn, actor)?
        .context("only a process-review session records changes")?;
    let Focus::Node(run) = session.focus else {
        anyhow::bail!("the process review needs a run node");
    };
    ensure!(
        session.protocol == ProtocolKind::ProcessReview,
        "only a process-review session records changes"
    );
    ensure!(
        crate::patterns::selection(conn, run)?.is_some(),
        "the review needs a ranked pattern selection"
    );
    Ok(run)
}

pub(crate) fn record_for_session(
    conn: &Connection,
    actor: &str,
    request: &RecordChange,
) -> Result<Uuid> {
    use anyhow::Context;
    let run = run_for_actor(conn, actor)?;
    let selection =
        crate::patterns::selection(conn, run)?.context("the review has no selection")?;
    ensure!(
        selection
            .ranked
            .iter()
            .any(|pattern| pattern.id == request.pattern),
        "the pattern was not ranked for this review"
    );
    ensure!(
        matches!(request.commit.len(), 40 | 64)
            && request.commit.bytes().all(|b| b.is_ascii_hexdigit()),
        "record the full Git commit ID"
    );
    if let Some(previous) = request.contradicts {
        let previous =
            get(conn, previous)?.context("the change being reconciled does not exist")?;
        ensure!(
            previous.draft.target == request.target && previous.draft.commit != request.commit,
            "reconcile an earlier change to this target"
        );
    }
    let offered: Vec<_> = crate::lessons::for_run(conn, run)?
        .into_iter()
        .filter(|case| {
            case.pattern_id == Some(request.pattern)
                && case.status != crate::lessons::STATUS_DECLINED
        })
        .map(|case| case.id)
        .collect();
    let mut evidence = if request.evidence.is_empty() {
        offered
    } else {
        ensure!(
            request.evidence.iter().all(|id| offered.contains(id)),
            "all evidence must belong to the offered pattern"
        );
        request.evidence.clone()
    };
    evidence.sort();
    evidence.dedup();
    record(
        conn,
        &NewChange {
            run,
            pattern: request.pattern,
            target: request.target.clone(),
            evidence,
            mechanism: request.mechanism,
            stronger_ruled_out: request.stronger_ruled_out.clone(),
            expects: request.expects.clone(),
            contradicts: request.contradicts,
            reconciled: request.reconciled.clone(),
            commit: request.commit.to_ascii_lowercase(),
        },
    )
}

pub(crate) fn require_evidence(
    conn: &Connection,
    run: Uuid,
    commit: &str,
    cases: &[Uuid],
) -> Result<String> {
    let commit = commit.trim().to_ascii_lowercase();
    ensure!(
        commit.len() >= 7 && commit.bytes().all(|b| b.is_ascii_hexdigit()),
        "name the recorded commit by Git ID"
    );
    let changes: Vec<_> = for_run(conn, run)?
        .into_iter()
        .filter(|row| row.draft.commit.starts_with(&commit))
        .collect();
    let recorded = &changes
        .first()
        .ok_or_else(|| anyhow::anyhow!("no improvement change was recorded for {commit}"))?
        .draft
        .commit;
    ensure!(
        changes.iter().all(|row| row.draft.commit == *recorded),
        "the commit prefix matches multiple recorded commits"
    );
    for case in cases {
        ensure!(
            changes.iter().any(|row| row.draft.evidence.contains(case)),
            "lesson {case} is missing from the ledger for {recorded}"
        );
    }
    Ok(recorded.clone())
}

pub fn record(conn: &Connection, draft: &NewChange) -> Result<Uuid> {
    ensure!(
        !draft.evidence.is_empty(),
        "an improvement change needs evidence"
    );
    for (value, name) in [
        (&draft.target, "target"),
        (&draft.stronger_ruled_out, "reason for the mechanism"),
        (&draft.expects, "expected effect"),
        (&draft.commit, "commit"),
    ] {
        ensure!(
            !value.trim().is_empty(),
            "an improvement change needs a {name}"
        );
    }
    ensure!(
        match (draft.contradicts, draft.reconciled.as_deref()) {
            (None, None) => true,
            (Some(_), Some(text)) => !text.trim().is_empty(),
            _ => false,
        },
        "a contradiction and its reconciliation must be recorded together"
    );
    let id = crate::natural_ids::improvement_change_id(draft.run, draft.pattern, &draft.target, &draft.commit);
    let inserted = conn.execute(
        "INSERT INTO improvement_changes
           (id, node_id, pattern_id, target, evidence, mechanism, stronger_ruled_out,
            expects, contradicts, reconciled, commit_sha, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(node_id, pattern_id, target, commit_sha) DO NOTHING",
        params![
            uuid_to_blob(id),
            uuid_to_blob(draft.run),
            uuid_to_blob(draft.pattern),
            draft.target,
            serde_json::to_string(&draft.evidence)?,
            draft.mechanism.name(),
            draft.stronger_ruled_out,
            draft.expects,
            draft.contradicts.map(uuid_to_blob),
            draft.reconciled,
            draft.commit,
            now_ms()
        ],
    )?;
    if inserted == 1 {
        return Ok(id);
    }
    let existing = for_run(conn, draft.run)?
        .into_iter()
        .find(|entry| {
            entry.draft.pattern == draft.pattern
                && entry.draft.target == draft.target
                && entry.draft.commit == draft.commit
        })
        .ok_or_else(|| anyhow::anyhow!("the conflicting improvement change is unavailable"))?;
    ensure!(
        existing.draft == *draft,
        "this commit already has different evidence for the target and pattern"
    );
    Ok(existing.id)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MeasuredChange {
    pub id: Uuid,
    pub tokens: i64,
    pub rules: i64,
}

pub(crate) fn set_sizes(conn: &Connection, run: Uuid, measured: &[MeasuredChange]) -> Result<()> {
    for size in measured {
        let count = conn.execute(
            "UPDATE improvement_changes SET tokens_delta = ?3, rules_delta = ?4
             WHERE id = ?1 AND node_id = ?2 AND (tokens_delta IS NOT ?3 OR rules_delta IS NOT ?4)",
            params![
                uuid_to_blob(size.id),
                uuid_to_blob(run),
                size.tokens,
                size.rules
            ],
        )?;
        if count == 0 {
            ensure!(
                get(conn, size.id)?.is_some_and(|change| change.draft.run == run),
                "the measured change {} does not belong to this run",
                size.id
            );
        }
    }
    Ok(())
}

const ARCHIVED_REASON: &str =
    "Historical change. The original mechanism rationale was not recorded.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedChange {
    pub run: Uuid,
    pub node: Uuid,
    pub pattern: Uuid,
    pub path: String,
    pub commit: String,
    pub at: i64,
}

pub(crate) fn record_archived(conn: &Connection, change: &ArchivedChange) -> Result<bool> {
    use anyhow::Context;

    let job =
        crate::improvement_runs::get(conn, change.run)?.context("the mining job disappeared")?;
    let scope = job.request.scope;
    ensure!(
        job.state == "running"
            && scope.nodes.contains(&change.node)
            && (scope.from..scope.to).contains(&change.at),
        "the change is outside the mining scope"
    );
    let cases: Vec<_> = crate::lessons::for_pattern(conn, change.pattern)?
        .into_iter()
        .filter(|case| {
            case.status != crate::lessons::STATUS_DECLINED
                && scope.nodes.contains(&case.node_id)
                && (scope.from..scope.to).contains(&case.created_at)
        })
        .collect();
    ensure!(
        cases.iter().any(|case| case.node_id == change.node),
        "the pattern has no case on this task"
    );
    let newest = cases
        .iter()
        .map(|case| case.created_at)
        .max()
        .context("the pattern has no dated case")?;
    let evidence: Vec<_> = cases
        .iter()
        .filter(|case| case.created_at < change.at)
        .map(|case| case.id)
        .collect();
    ensure!(!evidence.is_empty(), "the commit does not follow a case");
    let verdict = (newest > change.at).then_some("no_effect");
    let status = if verdict.is_some() {
        crate::patterns::OPEN
    } else {
        crate::patterns::RESOLVED
    };

    if let Some(existing) = for_target(conn, &change.path)?
        .into_iter()
        .find(|row| row.draft.pattern == change.pattern && row.draft.commit == change.commit)
    {
        if existing.draft.stronger_ruled_out != ARCHIVED_REASON
            || existing.verdict.as_deref() == verdict
        {
            return Ok(false);
        }
        conn.execute(
            "UPDATE improvement_changes SET verdict = ?2 WHERE id = ?1",
            params![uuid_to_blob(existing.id), verdict],
        )?;
    } else {
        let id = record(
            conn,
            &NewChange {
                run: change.node,
                pattern: change.pattern,
                target: change.path.clone(),
                evidence,
                mechanism: Mechanism::Code,
                stronger_ruled_out: ARCHIVED_REASON.into(),
                expects: "Check whether additional cases followed the commit".into(),
                contradicts: None,
                reconciled: None,
                commit: change.commit.clone(),
            },
        )?;
        conn.execute(
            "UPDATE improvement_changes SET created_at = ?2, verdict = ?3 WHERE id = ?1",
            params![uuid_to_blob(id), change.at, verdict],
        )?;
    }
    conn.execute(
        "UPDATE improvement_patterns SET status = ?2, updated_at = ?3
        WHERE id = ?1 AND status IN ('open','resolved') AND status != ?2",
        params![uuid_to_blob(change.pattern), status, now_ms()],
    )?;
    Ok(true)
}

const COLUMNS: &str =
    "id, node_id, pattern_id, target, evidence, mechanism, stronger_ruled_out, expects,
     contradicts, reconciled, commit_sha, tokens_delta, rules_delta, context_version_after,
     verdict, created_at";

fn decode(row: &Row<'_>) -> rusqlite::Result<Change> {
    use rusqlite::types::Type;
    let evidence: String = row.get(4)?;
    let mechanism: String = row.get(5)?;
    Ok(Change {
        id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
        draft: NewChange {
            run: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
            pattern: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(2)?)?,
            target: row.get(3)?,
            evidence: serde_json::from_str(&evidence).map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(4, Type::Text, Box::new(err))
            })?,
            mechanism: mechanism.parse::<Mechanism>().map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(5, Type::Text, err.into())
            })?,
            stronger_ruled_out: row.get(6)?,
            expects: row.get(7)?,
            contradicts: row
                .get::<_, Option<Vec<u8>>>(8)?
                .as_deref()
                .map(blob_to_uuid_sql)
                .transpose()?,
            reconciled: row.get(9)?,
            commit: row.get(10)?,
        },
        tokens_delta: row.get(11)?,
        rules_delta: row.get(12)?,
        context_version_after: row.get(13)?,
        verdict: row.get(14)?,
        created_at: row.get(15)?,
    })
}

pub fn get(conn: &Connection, id: Uuid) -> Result<Option<Change>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM improvement_changes WHERE id = ?1"),
            [uuid_to_blob(id)],
            decode,
        )
        .optional()?)
}

/// Only live ledger changes with an observed merge can enter the watch.
pub fn awaiting_watch(conn: &Connection) -> Result<Vec<(Change, i64)>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS}, (SELECT MIN(t.at) FROM node_timeline t
            WHERE t.node_id = improvement_changes.node_id AND t.kind = 'phase'
              AND t.phase = 'merged' AND (
                  t.at >= improvement_changes.created_at OR EXISTS (
                      SELECT 1 FROM overlay_reviews o
                      WHERE o.node_id = t.node_id AND o.applied_commit = improvement_changes.commit_sha
                  )
              )) AS merged_at
         FROM improvement_changes
         WHERE verdict IS NULL AND stronger_ruled_out != ?1 AND merged_at IS NOT NULL
         ORDER BY merged_at, id",
    ))?;
    Ok(statement
        .query_map([ARCHIVED_REASON], |row| Ok((decode(row)?, row.get(16)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayCheck {
    pub fingerprint: String,
    pub clear: bool,
    pub detail: String,
    pub comparisons: serde_json::Value,
}

pub(crate) fn ensure_replay(conn: &Connection) -> Result<()> {
    let exists = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('improvement_changes') WHERE name = 'replay')",
        [], |row| row.get::<_, bool>(0),
    )?;
    if !exists {
        conn.execute_batch("ALTER TABLE improvement_changes ADD COLUMN replay TEXT")?;
    }
    Ok(())
}

pub fn replay_check(conn: &Connection, id: Uuid) -> Result<Option<ReplayCheck>> {
    let saved = conn.query_row(
        "SELECT replay FROM improvement_changes WHERE id = ?1",
        [uuid_to_blob(id)], |row| row.get::<_, Option<String>>(0),
    ).optional()?.flatten();
    saved.map(|text| serde_json::from_str(&text).map_err(Into::into)).transpose()
}

pub(crate) fn record_replay(conn: &Connection, node: Uuid, ids: &[Uuid], check: &ReplayCheck) -> Result<()> {
    let replay = serde_json::to_string(check)?;
    for id in ids {
        let changed = conn.execute(
            "UPDATE improvement_changes SET replay = ?3 WHERE node_id = ?1 AND id = ?2",
            params![uuid_to_blob(node), uuid_to_blob(*id), replay],
        )?;
        ensure!(changed == 1, "the replay change {id} does not belong to {node}");
    }
    Ok(())
}

pub fn reclaimable(conn: &Connection) -> Result<Vec<Change>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM improvement_changes c
         WHERE verdict = 'no_effect' AND (tokens_delta > 0 OR rules_delta > 0)
           AND NOT EXISTS (SELECT 1 FROM improvement_changes later
                WHERE later.target = c.target AND later.created_at > c.created_at
                  AND later.verdict = 'confirmed')
         ORDER BY tokens_delta DESC, rules_delta DESC, created_at DESC LIMIT 10",
    ))?;
    Ok(statement.query_map([], decode)?.collect::<rusqlite::Result<_>>()?)
}

pub fn apply_watch_effects(conn: &Connection, change: &Change, verdict: &str, at: i64) -> Result<()> {
    let status = match verdict {
        "confirmed" => crate::patterns::RESOLVED,
        "regressed" | "no_effect" => crate::patterns::OPEN,
        _ => anyhow::bail!("unknown watch verdict {verdict:?}"),
    };
    conn.execute(
        "UPDATE improvement_patterns SET status = ?2, updated_at = ?3
         WHERE id = ?1 AND status IN ('open', 'resolved') AND status != ?2",
        params![uuid_to_blob(change.draft.pattern), status, at],
    )?;
    if verdict == "regressed" {
        let lesson = crate::lessons::NewLesson {
            node_id: change.draft.run,
            source: crate::lessons::SOURCE_WATCH.into(),
            category: crate::lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
            target: change.draft.target.clone(),
            summary: format!(
                "Propose reverting commit {}: improvement change {} regressed in the watch.",
                change.draft.commit, change.id,
            ),
            attribution: crate::lessons::Attribution {
                urgent: true,
                cause: Some("watch_regression".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        crate::lessons::record_once(conn, &lesson, &format!("watch:revert:{}", change.id))?;
    }
    Ok(())
}

pub fn recent(conn: &Connection, target: Option<&str>, limit: usize) -> Result<Vec<Change>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM improvement_changes WHERE (?1 IS NULL OR target = ?1)
         ORDER BY created_at DESC, id DESC LIMIT ?2"
    ))?;
    Ok(statement.query_map(params![target, limit], decode)?.collect::<rusqlite::Result<_>>()?)
}

pub fn watch_counts(conn: &Connection) -> Result<std::collections::BTreeMap<String, usize>> {
    let mut statement = conn.prepare(
        "SELECT COALESCE(verdict, 'pending'), COUNT(*) FROM improvement_changes GROUP BY verdict"
    )?;
    Ok(statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn for_run(conn: &Connection, run: Uuid) -> Result<Vec<Change>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM improvement_changes WHERE node_id = ?1 ORDER BY created_at, id"
    ))?;
    Ok(stmt
        .query_map([uuid_to_blob(run)], decode)?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn for_target(conn: &Connection, target: &str) -> Result<Vec<Change>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM improvement_changes WHERE target = ?1 ORDER BY created_at, id"
    ))?;
    Ok(stmt
        .query_map([target], decode)?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::schema;
    use crate::outline::repos::NodeRepo;

    #[test]
    fn only_the_ranked_review_can_record_evidence_and_apply_it() {
        use crate::conversation::{self, ConversationRepo, Focus, ProtocolKind};
        use crate::lessons::{self, NewLesson, Op};
        use crate::patterns::{self, Ranked, Selection};

        let root = tod_test_util::scratch_dir("tod-ledger-actor");
        let conn = schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let run = Uuid::new_v4();
        let task = Uuid::new_v4();
        let nodes = NodeRepo::new(&conn);
        nodes.create_with_id(run, "review", "Review").unwrap();
        nodes.create_with_id(task, "task", "Task").unwrap();
        let case = lessons::record(
            &conn,
            &NewLesson {
                node_id: task,
                source: lessons::SOURCE_REVIEW.into(),
                category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                summary: "Validate the input".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let pattern = patterns::create(&conn, "src/input.rs", "unchecked", "Check input").unwrap();
        patterns::attach(&conn, case.id, pattern).unwrap();
        patterns::record_run(
            &conn,
            run,
            &Selection {
                ranked: vec![Ranked {
                    id: pattern,
                    cases: 1,
                    nodes: 1,
                    tokens: 10_000,
                    turns: 0,
                    urgent: false,
                    earliest: 1,
                }],
                lessons: vec![case.id],
                unsorted: Vec::new(),
            },
            1,
        )
        .unwrap();
        let review = ConversationRepo::new(&conn)
            .create(
                Focus::Node(run),
                ProtocolKind::ProcessReview,
                None,
                None,
                None,
            )
            .unwrap();
        let reviewer = conversation::agent_actor_for(review.id);
        let commit = "abcd0123".repeat(5);
        let op = Op::Apply {
            ids: vec![case.id],
            applied_ref: commit[..8].to_string(),
        };
        assert!(lessons::run_op(&conn, &reviewer, &op).is_err());

        let mut request = RecordChange {
            pattern,
            target: "src/input.rs".into(),
            evidence: vec![Uuid::new_v4()],
            mechanism: Mechanism::Check,
            stronger_ruled_out: "A check is strongest".into(),
            expects: "Fewer invalid-input findings".into(),
            contradicts: None,
            reconciled: None,
            commit: commit.clone(),
        };
        assert!(record_for_session(&conn, &reviewer, &request).is_err());
        request.evidence.clear();
        assert!(record_for_session(&conn, "user", &request).is_err());
        let change = record_for_session(&conn, &reviewer, &request).unwrap();
        assert_eq!(
            get(&conn, change).unwrap().unwrap().draft.evidence,
            [case.id]
        );
        lessons::run_op(&conn, &reviewer, &op).unwrap();
        assert_eq!(
            lessons::get(&conn, case.id).unwrap().unwrap().applied_ref,
            commit
        );
    }

    #[test]
    fn ledger_round_trips_and_journals_to_its_run() {
        let root = tod_test_util::scratch_dir("tod-change-ledger");
        let db = root.join("tod.db");
        let run = Uuid::new_v4();
        let other = Uuid::new_v4();
        let conn = schema::open_writer_connection(&db).unwrap();
        let nodes = NodeRepo::new(&conn);
        nodes.create_with_id(run, "review", "Review").unwrap();
        nodes.create_with_id(other, "other", "Other").unwrap();
        let pattern =
            crate::patterns::create(&conn, "src/input.rs", "unchecked", "Check input").unwrap();
        let mut draft = NewChange {
            run,
            pattern,
            target: "src/input.rs".into(),
            evidence: vec![Uuid::new_v4()],
            mechanism: Mechanism::Check,
            stronger_ruled_out: "The check runs at the boundary.".into(),
            expects: "Fewer reopened findings.".into(),
            contradicts: None,
            reconciled: None,
            commit: "abcd".into(),
        };
        let first = record(&conn, &draft).unwrap();
        assert_eq!(record(&conn, &draft).unwrap(), first);
        draft.expects = "Fewer review turns.".into();
        assert!(record(&conn, &draft).is_err());
        draft.commit = "abce".into();
        draft.contradicts = Some(first);
        assert!(record(&conn, &draft).is_err());
        draft.reconciled = Some("Empty optional headers still pass.".into());
        let second = record(&conn, &draft).unwrap();
        let saved = get(&conn, second).unwrap().unwrap();
        assert_eq!(saved.draft, draft);
        assert!(saved.tokens_delta.is_none() && saved.verdict.is_none());
        assert_eq!(for_target(&conn, "src/input.rs").unwrap().len(), 2);
        let changes = crate::journey_changes::changes_after(&conn, 0).unwrap();
        assert_eq!(
            changes
                .iter()
                .filter(|change| change.table == "improvement_changes" && change.node_id == run)
                .count(),
            2
        );
        drop(conn);

        let slice = root.join("review.db");
        crate::sync::slice::snapshot_slice(&db, run, &slice).unwrap();
        let conn = schema::open_read_connection(&slice).unwrap();
        assert_eq!(for_run(&conn, run).unwrap().len(), 2);
        assert!(crate::patterns::get(&conn, pattern).unwrap().is_some());
        let slice = root.join("other.db");
        crate::sync::slice::snapshot_slice(&db, other, &slice).unwrap();
        let conn = schema::open_read_connection(&slice).unwrap();
        assert!(get(&conn, first).unwrap().is_none());
    }
}
