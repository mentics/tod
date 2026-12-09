use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use uuid::Uuid;

use super::{Attribution, Class, Evidence, PatternKey, entries, insert};
use crate::improvement_runs::{self, Pass, Scope};
use crate::lessons::{self, Lesson};
use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use crate::patterns;
use crate::settings::ProcessReviewSettings;

const DAY_MS: i64 = 86_400_000;

pub(crate) fn check_patterns(
    conn: &Connection,
    run: Uuid,
    settings: &ProcessReviewSettings,
) -> Result<()> {
    let job = improvement_runs::get(conn, run)?.context("the audit run is gone")?;
    ensure!(job.state == "running", "the audit job is {}", job.state);
    let scope = &job.request.scope;
    let entries = entries(conn, run)?;
    let mut candidates = BTreeMap::<PatternKey, Vec<Lesson>>::new();
    let mut pattern_ids = BTreeSet::new();
    for lesson in lessons::for_backfill(conn, run)? {
        pattern_ids.extend(lesson.pattern_id);
    }
    for event in entries {
        let key = event.evidence.observed.pattern;
        let lesson = event.evidence.lesson;
        let Some(lesson) = lesson
            .map(|id| lessons::get(conn, id))
            .transpose()?
            .flatten()
        else {
            continue;
        };
        if lesson.status == lessons::STATUS_DECLINED {
            continue;
        }
        pattern_ids.extend(lesson.pattern_id);
        if event.class == Class::Known
            && !lesson.attribution.backfill
            && event
                .evidence
                .before
                .is_some_and(|before| before.pattern.is_none())
            && let Some(key) = key
        {
            candidates.entry(key).or_default().push(lesson);
        }
    }
    let since = scope
        .to
        .saturating_sub(i64::from(settings.pattern_window_days) * DAY_MS);
    for (key, mut cases) in candidates {
        cases.retain(|case| case.created_at >= since);
        cases.sort_by_key(|case| (case.created_at, case.id));
        cases.dedup_by_key(|case| case.id);
        if !eligible(&cases, settings) {
            continue;
        }
        if let Some(first) = cases.first() {
            save(
                conn,
                run,
                first,
                &key,
                Class::PatternGap,
                &format!("pattern_gap:{}:{}", key.target, key.cause),
                cases.iter().map(|case| case.id).collect(),
                None,
                None,
            )?;
        }
    }
    for id in pattern_ids {
        let id = patterns::canonical(conn, id)?;
        let pattern = patterns::get(conn, id)?.context("the audited pattern is gone")?;
        let key = PatternKey {
            target: pattern.target,
            cause: pattern.cause,
        };
        let cases: Vec<_> = lessons::for_pattern(conn, id)?
            .into_iter()
            .filter(|case| {
                case.status != lessons::STATUS_DECLINED
                    && scope.nodes.contains(&case.node_id)
                    && (scope.from..scope.to).contains(&case.created_at)
            })
            .collect();
        if cases.is_empty() {
            continue;
        }
        recurrence(conn, run, id, &key, &cases)?;
        passed_over(conn, run, scope, id, &key, &cases)?;
    }
    Ok(())
}

fn eligible(cases: &[Lesson], settings: &ProcessReviewSettings) -> bool {
    let nodes: BTreeSet<_> = cases.iter().map(|case| case.node_id).collect();
    let tokens = cases.iter().fold(0u64, |sum, case| {
        sum.saturating_add(case.attribution.cost_tokens.unwrap_or_default())
    });
    nodes.len() >= settings.min_nodes as usize
        || tokens >= settings.pattern_min_cost_tokens
        || cases.iter().any(|case| case.attribution.urgent)
}

fn recurrence(
    conn: &Connection,
    run: Uuid,
    pattern: Uuid,
    key: &PatternKey,
    cases: &[Lesson],
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT id, created_at FROM improvement_changes
         WHERE pattern_id = ?1 AND verdict = 'confirmed' ORDER BY created_at, id",
    )?;
    let rows = stmt
        .query_map([uuid_to_blob(pattern)], |row| {
            Ok((
                blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                row.get::<_, i64>(1)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (change, changed_at) in rows {
        if let Some(case) = cases
            .iter()
            .filter(|case| case.created_at > changed_at)
            .min_by_key(|case| (case.created_at, case.id))
        {
            save(
                conn,
                run,
                case,
                key,
                Class::Recurrence,
                &format!("recurrence:{change}"),
                vec![case.id],
                Some(change),
                None,
            )?;
            conn.execute(
                "UPDATE improvement_changes SET verdict = 'no_effect' WHERE id = ?1",
                [uuid_to_blob(change)],
            )?;
            conn.execute(
                "UPDATE improvement_patterns SET status = 'open', updated_at = ?2 WHERE id = ?1",
                params![uuid_to_blob(pattern), now_ms()],
            )?;
        }
    }
    Ok(())
}

fn passed_over(
    conn: &Connection,
    run: Uuid,
    scope: &Scope,
    pattern: Uuid,
    key: &PatternKey,
    cases: &[Lesson],
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT r.node_id, r.selection, r.created_at
         FROM improvement_review_runs r JOIN node_lifecycle n ON n.node_id = r.node_id
         WHERE r.created_at >= ?1 AND r.created_at < ?2 AND n.state = 'done'
           AND n.updated_at < ?2 ORDER BY r.created_at",
    )?;
    let rows = stmt.query_map(params![scope.from, scope.to], |row| {
        Ok((
            blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (review, saved, reviewed_at) = row?;
        let selection: patterns::Selection = serde_json::from_str(&saved)?;
        if !selection.ranked.iter().any(|ranked| ranked.id == pattern) {
            continue;
        }
        let changed: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM improvement_changes
              WHERE node_id = ?1 AND pattern_id = ?2 AND created_at < ?3)",
            params![uuid_to_blob(review), uuid_to_blob(pattern), scope.to],
            |row| row.get(0),
        )?;
        if changed {
            continue;
        }
        if let Some(case) = cases
            .iter()
            .filter(|case| case.created_at <= reviewed_at)
            .find(|case| selection.lessons.contains(&case.id))
        {
            save(
                conn,
                run,
                case,
                key,
                Class::PassedOver,
                &format!("passed_over:{review}:{pattern}"),
                vec![case.id],
                None,
                Some(review),
            )?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn save(
    conn: &Connection,
    run: Uuid,
    case: &Lesson,
    pattern: &PatternKey,
    class: Class,
    key: &str,
    supporting_lessons: Vec<Uuid>,
    change: Option<Uuid>,
    review: Option<Uuid>,
) -> Result<()> {
    insert(
        conn,
        run,
        case.node_id,
        key,
        &case.source,
        Pass::Patterns,
        case.created_at,
        class,
        &Evidence {
            before: None,
            observed: Attribution {
                pattern: Some(pattern.clone()),
                ..Default::default()
            },
            lesson: Some(case.id),
            supporting_lessons,
            change,
            review,
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::improvement_changes::{self, Mechanism, NewChange};
    use crate::improvement_runs::{ImportPaths, Kind, Op, Request, Unit};
    use crate::lessons::{Attribution as LessonAttribution, NewLesson};

    #[test]
    fn reports_ranked_omissions_and_gaps_and_reopens_a_confirmed_change() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-pattern-audit");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        let node = Uuid::new_v4();
        let previous_review = Uuid::new_v4();
        let passed_review = Uuid::new_v4();
        for (id, title) in [
            (node, "case"),
            (previous_review, "changed"),
            (passed_review, "passed"),
        ] {
            crate::outline::repos::NodeRepo::new(&conn).create_with_id(id, title, title)?;
        }
        let make = |target: &str, at| -> Result<Lesson> {
            let lesson = lessons::record_once(
                &conn,
                &NewLesson {
                    node_id: node,
                    source: lessons::SOURCE_REVIEW.into(),
                    category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                    target: target.into(),
                    summary: "Stored review finding".into(),
                    attribution: LessonAttribution {
                        cause: Some("missing_rule".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                target,
            )?
            .context("fixture lesson already existed")?;
            conn.execute(
                "UPDATE improvement_lessons SET created_at = ?2 WHERE id = ?1",
                params![uuid_to_blob(lesson.id), at],
            )?;
            lessons::get(&conn, lesson.id)?.context("fixture lesson disappeared")
        };
        let earlier = make("doc/recurrence-old.md", 20_i64)?;
        let recurrence_case = make("doc/recurrence.md", 50_i64)?;
        let gap = make("doc/gap.md", 30_i64)?;
        let passed = make("doc/passed.md", 25_i64)?;
        let recurring = patterns::assign(&conn, &recurrence_case)?.context("unmatched case")?;
        let selected = patterns::assign(&conn, &passed)?.context("unmatched case")?;
        patterns::attach(&conn, earlier.id, recurring)?;
        let change = improvement_changes::record(
            &conn,
            &NewChange {
                run: previous_review,
                pattern: recurring,
                target: "recurrence.md".into(),
                evidence: vec![earlier.id],
                mechanism: Mechanism::Rule,
                stronger_ruled_out: "Already tried".into(),
                expects: "No new cases".into(),
                contradicts: None,
                reconciled: None,
                commit: "fixture-commit".into(),
            },
        )?;
        conn.execute(
            "UPDATE improvement_changes SET created_at = 40, verdict = 'confirmed' WHERE id = ?1",
            [uuid_to_blob(change)],
        )?;
        conn.execute(
            "UPDATE improvement_patterns SET status = 'resolved' WHERE id = ?1",
            [uuid_to_blob(recurring)],
        )?;
        patterns::record_run(
            &conn,
            passed_review,
            &patterns::Selection {
                ranked: vec![patterns::Ranked {
                    id: selected,
                    nodes: 1,
                    cases: 1,
                    tokens: 100,
                    turns: 5,
                    urgent: false,
                    earliest: 25,
                }],
                unsorted: Vec::new(),
                lessons: vec![passed.id],
            },
            60,
        )?;
        conn.execute("INSERT INTO node_lifecycle (node_id, state, updated_at) VALUES (?1, 'done', 70)
            ON CONFLICT(node_id) DO UPDATE SET state = excluded.state, updated_at = excluded.updated_at", [uuid_to_blob(passed_review)])?;
        let started = improvement_runs::execute(
            &conn,
            &Op::Start {
                request: Request {
                    kind: Kind::Mine,
                    scope: Scope {
                        from: 10,
                        to: 100,
                        nodes: vec![node],
                        under: None,
                        platform: None,
                    },
                    passes: vec![Pass::Patterns],
                    miner_version: 1,
                    budget_micros: 0,
                    then_review: false,
                    imports: ImportPaths::default(),
                },
                units: vec![Unit {
                    pass: Pass::Patterns,
                    node: None,
                }],
            },
        )?;
        let run: Uuid = serde_json::from_value(started["id"].clone())?;
        improvement_runs::execute(&conn, &Op::Begin { run })?;
        for case in [&gap, &passed, &recurrence_case] {
            let lesson = lessons::get(&conn, case.id)?.context("fixture lesson disappeared")?;
            let observed = super::super::derive(
                &conn,
                &NewLesson {
                    target: lesson.target.clone(),
                    attribution: lesson.attribution.clone(),
                    ..Default::default()
                },
            )?;
            super::super::record(
                &conn,
                run,
                node,
                &lesson.target,
                lessons::SOURCE_REVIEW,
                Pass::Mechanical,
                lesson.created_at,
                Some(&lesson),
                observed,
            )?;
        }
        let settings = ProcessReviewSettings {
            min_nodes: 1,
            ..Default::default()
        };
        check_patterns(&conn, run, &settings)?;
        check_patterns(&conn, run, &settings)?;
        let classes: Vec<_> = entries(&conn, run)?
            .into_iter()
            .filter(|event| event.pass == "patterns")
            .map(|event| event.class)
            .collect();
        assert_eq!(
            classes,
            [Class::PassedOver, Class::PatternGap, Class::Recurrence]
        );
        assert_eq!(
            improvement_changes::get(&conn, change)?
                .unwrap()
                .verdict
                .as_deref(),
            Some("no_effect")
        );
        assert_eq!(
            patterns::get(&conn, recurring)?.unwrap().status,
            patterns::OPEN
        );
        Ok(())
    }
}
