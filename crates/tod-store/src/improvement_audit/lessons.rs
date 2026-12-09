use anyhow::Result;
use rusqlite::Connection;
use uuid::Uuid;

use super::{Class, Entry, entries};
use crate::lessons::{self, Attribution, NewLesson};

const ATTRIBUTION: &str = "crates/tod/media/context/surface/attribution.md";
const EFFICIENCY: &str = "crates/tod/media/context/surface/efficiency.md";
const MATCHER: &str = "crates/tod-store/src/patterns.rs";
const THRESHOLD: &str = "crates/tod-store/src/settings.rs";

pub(crate) fn record_lessons(conn: &Connection, run: Uuid) -> Result<()> {
    let events = entries(conn, run)?;
    let mut comparable = 0usize;
    let mut unstable = Vec::new();
    for event in &events {
        let observed = &event.evidence.observed;
        if event.evidence.before.is_some()
            && (observed.origin.is_some() || observed.cause.is_some() || observed.pattern.is_some())
        {
            comparable += 1;
        }
        let (target, summary) = match event.class {
            Class::Known | Class::New => continue,
            Class::Unstable => {
                unstable.push(event);
                continue;
            }
            Class::CaptureGap => {
                let target = match event.source.as_str() {
                    lessons::SOURCE_EFFICIENCY => EFFICIENCY,
                    lessons::SOURCE_OUTSIDE => "crates/tod/media/context/surface/review-on-pr.md",
                    _ => ATTRIBUTION,
                };
                (
                    target,
                    format!(
                        "Live {} capture missed event {} after it was enabled. Audit observation {}.",
                        event.source, event.key, event.id
                    ),
                )
            }
            Class::Recurrence => (
                THRESHOLD,
                format!(
                    "A later case recurred after a change had been confirmed. Review the watch threshold and the change evidence in audit observation {}.",
                    event.id
                ),
            ),
            Class::PatternGap => (
                MATCHER,
                format!(
                    "Eligible live cases had no matching pattern. Review patterns::assign with the evidence in audit observation {}.",
                    event.id
                ),
            ),
            Class::PassedOver => (
                THRESHOLD,
                format!(
                    "A finished improvement review selected this pattern but recorded no change. Review prioritisation with the saved selection in audit observation {}.",
                    event.id
                ),
            ),
        };
        write(
            conn,
            run,
            event,
            target,
            &summary,
            &format!("audit:{}:{}", event.class.label(), event.key),
        )?;
    }
    if let Some(first) = unstable.first() {
        let rate = unstable.len() as f64 * 100.0 / comparable.max(1) as f64;
        let details = unstable
            .iter()
            .take(8)
            .map(|event| event.id.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        write(
            conn,
            run,
            first,
            ATTRIBUTION,
            &format!(
                "Attribution varied for {} of {comparable} comparable observations ({rate:.1}%). Audit {run}. First observation IDs: {details}.",
                unstable.len()
            ),
            &format!("audit:unstable:{run}"),
        )?;
    }
    Ok(())
}

fn write(
    conn: &Connection,
    run: Uuid,
    event: &Entry,
    target: &str,
    summary: &str,
    key: &str,
) -> Result<()> {
    lessons::record_once(
        conn,
        &NewLesson {
            node_id: event.node,
            source: lessons::SOURCE_AUDIT.into(),
            category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
            target: target.into(),
            summary: summary.into(),
            attribution: Attribution {
                cause: Some(event.class.label().into()),
                run_id: Some(run),
                ..Default::default()
            },
            ..Default::default()
        },
        key,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::improvement_audit::{Attribution as Observed, record};
    use crate::improvement_runs::Pass;

    #[test]
    fn records_capture_gap_and_one_instability_lesson_with_the_rate() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-audit-lessons");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        let node = Uuid::new_v4();
        let run = Uuid::new_v4();
        crate::outline::repos::NodeRepo::new(&conn).create_with_id(node, "case", "Case")?;
        let source = lessons::SOURCE_REVIEW;
        let common = Observed {
            cause: Some("missing_rule".into()),
            ..Default::default()
        };
        let prior = lessons::record(
            &conn,
            &NewLesson {
                node_id: node,
                source: source.into(),
                category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                summary: "Finding".into(),
                attribution: Attribution {
                    cause: common.cause.clone(),
                    ..Default::default()
                },
                ..Default::default()
            },
        )?;
        super::super::mark_live(&conn, source, 1)?;
        record(
            &conn,
            run,
            node,
            "known",
            source,
            Pass::Mechanical,
            2,
            Some(&prior),
            common,
        )?;
        for key in ["changed:1", "changed:2"] {
            record(
                &conn,
                run,
                node,
                key,
                source,
                Pass::Mechanical,
                2,
                Some(&prior),
                Observed {
                    cause: Some("missing_context".into()),
                    ..Default::default()
                },
            )?;
        }
        record(
            &conn,
            run,
            node,
            "deleted",
            source,
            Pass::Mechanical,
            2,
            None,
            Observed::default(),
        )?;
        record_lessons(&conn, run)?;
        record_lessons(&conn, run)?;
        let instability = lessons::by_event(&conn, &format!("audit:unstable:{run}"))?.unwrap();
        assert!(
            instability
                .summary
                .contains("2 of 3 comparable observations (66.7%)")
        );
        assert_eq!(instability.source, lessons::SOURCE_AUDIT);
        let gap = lessons::by_event(&conn, "audit:capture_gap:deleted")?.unwrap();
        assert_eq!(gap.target, ATTRIBUTION);
        let count: u64 = conn.query_row(
            "SELECT COUNT(*) FROM improvement_lessons WHERE source = 'audit'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(count, 2);
        Ok(())
    }
}
