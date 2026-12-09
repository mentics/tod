use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use tod_store::fleet::{FleetStore, Workdir, changes::base_ref};
use tod_store::improvement_changes::ArchivedChange;
use tod_store::improvement_runs::{Report, Run};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::lessons;
use tod_store::patterns::{self, Pattern};
use uuid::Uuid;

use super::CompletedUnit;

pub fn patterns_pass(fleet: &FleetStore, run: &Run) -> Result<CompletedUnit> {
    let backfilled = fleet.read(|conn| lessons::for_backfill(conn, run.id))?;
    let unassigned: Vec<_> = backfilled
        .iter()
        .filter(|case| case.pattern_id.is_none())
        .map(|case| case.id)
        .collect();
    if !unassigned.is_empty() {
        fleet.interview(
            ACTOR_USER,
            InterviewCommand::MatchPatterns {
                lessons: unassigned.clone(),
            },
        )?;
    }
    let mut attached = BTreeMap::<Uuid, Uuid>::new();
    let mut report = Report::default();
    for case in fleet.read(|conn| lessons::for_backfill(conn, run.id))? {
        report.derived += 1;
        if let Some(pattern) = case.pattern_id {
            attached.entry(pattern).or_insert(case.node_id);
            if unassigned.contains(&case.id) {
                report.new += 1;
            } else {
                report.known += 1;
            }
        } else if case.attribution.cause.as_deref() != Some("noise") {
            report.skipped.push(format!(
                "lesson {} has no structured pattern target and cause",
                case.id
            ));
        } else {
            report.known += 1;
        }
    }
    for (id, node) in attached {
        let pattern = fleet
            .read(|conn| patterns::get(conn, id))?
            .context("the matched pattern disappeared")?;
        if !matches!(pattern.status.as_str(), patterns::OPEN | patterns::RESOLVED) {
            report.notes.push(format!(
                "kept the {} pattern {}",
                pattern.status, pattern.id
            ));
            continue;
        }
        match historical_change(fleet, run, node, &pattern) {
            Ok(Some(archived)) => {
                report.derived += 1;
                let response = fleet
                    .interview(ACTOR_USER, InterviewCommand::RecordArchivedChange(archived))?;
                if response["changed"] == true {
                    report.new += 1;
                    report.notes.push(format!(
                        "stored history for {} ({})",
                        pattern.title, pattern.id
                    ));
                } else {
                    report.known += 1;
                }
            }
            Ok(None) => {}
            Err(error) => report.skipped.push(format!("pattern {id}: {error:#}")),
        }
    }
    let settings = tod_store::TodSettings::load(&tod_store::TodPaths::at(fleet.paths().root()))?
        .process_review;
    fleet.interview(
        ACTOR_USER,
        InterviewCommand::AuditImprovementPatterns {
            run: run.id,
            settings,
        },
    )?;
    Ok(CompletedUnit {
        report,
        spent_micros: 0,
    })
}

fn historical_change(
    fleet: &FleetStore,
    run: &Run,
    node: Uuid,
    pattern: &Pattern,
) -> Result<Option<ArchivedChange>> {
    let Some(first) = pattern.first_case else {
        return Ok(None);
    };
    let path = repository_path(&pattern.target)
        .context("the target does not name a file with Git history")?;
    let files = fleet
        .resolve_files_for_node(&node.to_string())?
        .context("the task has no repository settings")?;
    let dir = match files.ready_directory() {
        Some(dir @ Workdir::Host(_)) => dir,
        _ => {
            let local = files
                .repo()
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_dir())
                .context("the task has no available host repository")?;
            Workdir::Host(local)
        }
    };
    let reference = base_ref(&dir)?;
    let scope = &run.request.scope;
    let Some((at, commit)) = changed_since(
        &dir,
        &reference,
        &path,
        first.max(scope.from.saturating_sub(1)),
        scope.to,
    )?
    else {
        return Ok(None);
    };
    Ok(Some(ArchivedChange {
        run: run.id,
        node,
        pattern: pattern.id,
        path,
        commit,
        at,
    }))
}

fn repository_path(target: &str) -> Option<String> {
    let entry = if let Some(fragment) = target.strip_prefix("fragment:") {
        format!("crates/tod/media/context/{fragment}.md")
    } else {
        target
            .strip_prefix("file_read:")
            .unwrap_or(target)
            .to_string()
    };
    let path = std::path::Path::new(&entry);
    if entry.contains(':')
        || entry.chars().any(char::is_whitespace)
        || path.extension().is_none()
        || !path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
    {
        return None;
    }
    Some(entry)
}

fn changed_since(
    dir: &Workdir,
    reference: &str,
    path: &str,
    first: i64,
    before: i64,
) -> Result<Option<(i64, String)>> {
    let since = format!("--since-as-filter=@{}", first.div_euclid(1_000));
    let until = format!("--until=@{}", before.saturating_sub(1).div_euclid(1_000));
    let log = dir.git(&[
        "log",
        "--first-parent",
        "--format=%ct %H",
        &since,
        &until,
        reference,
        "--",
        path,
    ])?;
    for line in log.lines() {
        let (time, commit) = line
            .split_once(' ')
            .context("Git history is missing a commit ID")?;
        let at = time
            .parse::<i64>()?
            .checked_mul(1_000)
            .context("a Git commit date is out of range")?;
        ensure!(
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Git reported an invalid commit ID"
        );
        if at > first && at < before {
            return Ok(Some((at, commit.into())));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::fleet::{FilesPlace, FleetMutation};
    use tod_store::improvement_runs::{ImportPaths, Kind, Pass, Request, Scope};
    use tod_store::outline::{Capability, OutlineMutation};

    #[test]
    fn historical_commit_resolves_a_pattern_until_a_later_case_recurs() {
        let root = tod_test_util::scratch_dir("tod-mining-pattern");
        let checkout = root.join("repo");
        std::fs::create_dir_all(&checkout).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(&checkout)
                .env("GIT_AUTHOR_DATE", "2026-12-02T10:00:00Z")
                .env("GIT_COMMITTER_DATE", "2026-12-02T10:00:00Z")
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        git(&["init", "-qb", "main"]);
        std::fs::write(checkout.join("rules.md"), "A changed rule.\n").unwrap();
        git(&["add", "rules.md"]);
        git(&["commit", "-qm", "Change guidance"]);
        let commit = git(&["rev-parse", "HEAD"]);
        let at = |timestamp| {
            chrono::DateTime::parse_from_rfc3339(timestamp)
                .unwrap()
                .timestamp_millis()
        };
        let node = Uuid::new_v4();
        {
            let conn =
                tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
            tod_store::outline::repos::NodeRepo::new(&conn)
                .create_with_id(node, "case", "Case")
                .unwrap();
        }
        let fleet = FleetStore::open(&root).unwrap();
        fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::Files],
            })
            .unwrap();
        let place = FilesPlace {
            id: Uuid::new_v4().to_string(),
            name: "Repo".into(),
            repo: Some(checkout.display().to_string()),
            ..Default::default()
        };
        let place_id = place.id.clone();
        fleet
            .enqueue(FleetMutation::SaveFilesPlace { place })
            .unwrap();
        fleet
            .enqueue(FleetMutation::SetNodeFilesPlace {
                node_id: node.to_string(),
                place_id: Some(place_id),
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        let request = Request {
            kind: Kind::Mine,
            passes: vec![Pass::Patterns],
            miner_version: 0,
            budget_micros: 0,
            scope: Scope {
                from: at("2026-12-01T00:00:00Z"),
                to: at("2026-12-04T00:00:00Z"),
                nodes: vec![node],
                under: None,
                platform: None,
            },
            then_review: false,
            imports: ImportPaths::default(),
        };
        let add_case = |job, time| {
            let conn =
                tod_store::fleet::schema::open_writer_connection(fleet.paths().db()).unwrap();
            let case = lessons::record(
                &conn,
                &lessons::NewLesson {
                    node_id: node,
                    target: "rules.md".into(),
                    source: lessons::SOURCE_REVIEW.into(),
                    category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                    summary: "Rule was unclear".into(),
                    attribution: lessons::Attribution {
                        cause: Some("missing_rule".into()),
                        run_id: Some(job),
                        backfill: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .unwrap();
            conn.execute(
                "UPDATE improvement_lessons SET created_at = ?2 WHERE id = ?1",
                rusqlite::params![case.id.as_bytes().to_vec(), at(time)],
            )
            .unwrap();
            case.id
        };
        let first = super::super::start(&fleet, request.clone()).unwrap();
        let case = add_case(first, "2026-12-01T08:00:00Z");
        assert!(super::super::run_next(&fleet, |job, _| patterns_pass(&fleet, job)).unwrap());
        let pattern = fleet
            .read(|conn| Ok(lessons::get(conn, case)?.unwrap().pattern_id.unwrap()))
            .unwrap();
        assert_eq!(
            fleet
                .read(|conn| Ok(patterns::get(conn, pattern)?.unwrap().status))
                .unwrap(),
            patterns::RESOLVED
        );
        let second = super::super::start(&fleet, request).unwrap();
        add_case(second, "2026-12-03T08:00:00Z");
        assert!(super::super::run_next(&fleet, |job, _| patterns_pass(&fleet, job)).unwrap());
        let ledger = fleet
            .read(|conn| tod_store::improvement_changes::for_target(conn, "rules.md"))
            .unwrap();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0].draft.commit, commit);
        assert_eq!(ledger[0].verdict.as_deref(), Some("no_effect"));
        assert_eq!(
            fleet
                .read(|conn| Ok(patterns::get(conn, pattern)?.unwrap().status))
                .unwrap(),
            patterns::OPEN
        );
    }
}
