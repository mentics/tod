use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    path::PathBuf,
};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use tod_store::{
    TodPaths, TodSettings,
    fleet::{FleetStore, Workdir, changes::base_ref},
    improvement_cases::{self, Case},
    improvement_changes::{self, ReplayCheck},
    interview::{ACTOR_USER, InterviewCommand},
    outline::{GateCriterion, OUTCOME_FAIL, OUTCOME_PASS},
    patterns,
};
use uuid::Uuid;

use super::{DEFAULT_IMAGE, Provider, Score, prepare, review};
use crate::phase::CriterionCheck;

pub const CRITERION: &str = "process-review.replay";
const CLEAN_CASES: usize = 2;
const CASE_LIMIT: usize = 10;

pub fn is_review_surface(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path == "review.md"
        || path.ends_with("/review.md")
        || path.starts_with("crates/tod/media/context/surface/review")
        || path.starts_with("assets/process/agents/state/pr_review")
        || path.contains("code-review")
        || path.contains("review-lens")
}

fn guidance(dir: &Workdir, revision: &str) -> Result<String> {
    let files = dir.git(&["ls-tree", "-r", "--name-only", "-z", revision])?;
    let mut out = String::new();
    for path in files
        .split_terminator('\0')
        .filter(|path| path.ends_with(".md") && is_review_surface(path))
    {
        let body = dir.git(&["show", &format!("{revision}:{path}")])?;
        writeln!(out, "\n## {path}\n{body}")?;
    }
    Ok(out)
}

fn sources(
    fleet: &FleetStore,
    case: &Case,
    configured: &BTreeMap<String, PathBuf>,
) -> Result<BTreeMap<String, PathBuf>> {
    let mut sources = configured.clone();
    let directory = fleet
        .resolve_files_for_node(&case.node.to_string())?
        .and_then(|files| files.ready_directory());
    if let Some(root) = directory.as_ref().and_then(Workdir::host_path) {
        for (path, pin) in &case.evidence.repositories {
            let repo = root.join(path);
            if let std::collections::btree_map::Entry::Vacant(entry) =
                sources.entry(pin.repository.clone())
            {
                let remote = Workdir::host(&repo).git(&["remote", "get-url", "origin"])?;
                let parsed = tod_store::github::parse_remote_url(&remote);
                if parsed.is_some_and(|project| {
                    project.to_string().eq_ignore_ascii_case(&pin.repository)
                }) {
                    entry.insert(repo);
                }
            }
        }
    }
    Ok(sources)
}

#[derive(serde::Serialize)]
struct Comparison {
    id: Uuid,
    original: Score,
    candidate: Score,
}

fn compare(original: Score, candidate: Score, id: Uuid) -> Result<Comparison> {
    ensure!(
        original.expected == candidate.expected,
        "the replay used different expected findings"
    );
    Ok(Comparison {
        id,
        original,
        candidate,
    })
}

fn decision(comparisons: &[Comparison]) -> (bool, String) {
    let (before, after, expected, old_noise, new_noise) = comparisons.iter().fold(
        (0, 0, 0, 0, 0),
        |(before, after, expected, old_noise, new_noise), item| {
            (
                before + item.original.caught,
                after + item.candidate.caught,
                expected + item.original.expected,
                old_noise + item.original.clean_noise,
                new_noise + item.candidate.clean_noise,
            )
        },
    );
    let lost = comparisons
        .iter()
        .any(|item| item.candidate.caught < item.original.caught);
    let added_noise = comparisons
        .iter()
        .any(|item| item.candidate.clean_noise > item.original.clean_noise);
    (
        after > before && !lost && !added_noise,
        format!(
            "Expected findings caught {before}/{expected} → {after}/{expected}. Clean control findings {old_noise} → {new_noise}.{}{}",
            if lost {
                " At least one case lost a catch."
            } else {
                ""
            },
            if added_noise {
                " At least one clean case added noise."
            } else {
                ""
            }
        ),
    )
}

fn criterion(from: &str, to: &str, clear: bool, detail: String) -> CriterionCheck {
    CriterionCheck {
        criterion: GateCriterion {
            id: Uuid::from_u128(0x6a3c_8f8e_bbf5_48e5_be6f_d324_9561_6500),
            from_state: from.into(),
            to_state: to.into(),
            slug: CRITERION.into(),
            label: "Review changes improve their replay cases".into(),
            sort_order: 920,
            active: true,
        },
        outcome: if clear { OUTCOME_PASS } else { OUTCOME_FAIL },
        detail,
    }
}

pub fn gate_criterion(
    fleet: &FleetStore,
    run: Uuid,
    from: &str,
    to: &str,
) -> Result<Option<CriterionCheck>> {
    if !matches!(to, "pr" | "pr_draft")
        || !fleet.read(|conn| Ok(patterns::selection(conn, run)?.is_some()))?
    {
        return Ok(None);
    }
    let dir = fleet
        .resolve_files_for_node(&run.to_string())?
        .and_then(|files| files.ready_directory())
        .context("the process review has no ready Git checkout")?;
    let base = dir.git(&["merge-base", &base_ref(&dir)?, "HEAD"])?;
    let head = dir.git(&["rev-parse", "HEAD"])?;
    let changed = dir.git(&["diff", "--name-only", "-z", &base, &head])?;
    let targets = changed
        .split_terminator('\0')
        .filter(|path| is_review_surface(path))
        .collect::<BTreeSet<_>>();
    if targets.is_empty() {
        return Ok(None);
    }
    let entries = fleet
        .read(|conn| improvement_changes::for_run(conn, run))?
        .into_iter()
        .filter(|change| targets.contains(change.draft.target.as_str()))
        .collect::<Vec<_>>();
    if entries.is_empty() {
        return Ok(Some(criterion(
            from,
            to,
            false,
            "Review surface changes need a recorded pattern and replay evidence.".into(),
        )));
    }
    let mut cases = fleet.read(|conn| {
        improvement_cases::for_patterns(
            conn,
            &entries
                .iter()
                .map(|entry| entry.draft.pattern)
                .collect::<Vec<_>>(),
            CLEAN_CASES,
        )
    })?;
    cases.sort_by_key(|case| !case.evidence.expected.is_empty());
    cases.truncate(CASE_LIMIT);
    if cases.iter().all(|case| case.evidence.expected.is_empty())
        || cases.iter().all(|case| !case.evidence.expected.is_empty())
    {
        return Ok(Some(criterion(
            from,
            to,
            false,
            "Replay needs at least one case for these patterns and a reviewed clean control."
                .into(),
        )));
    }
    let ids = cases.iter().map(|case| case.id).collect::<Vec<_>>();
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(
            "review-replay-v1",
            &base,
            &head,
            ids
        ))?)
    );
    let cached = fleet.read(|conn| improvement_changes::replay_check(conn, entries[0].id))?;
    if let Some(saved) = cached.filter(|saved| saved.fingerprint == fingerprint) {
        return Ok(Some(criterion(from, to, saved.clear, saved.detail)));
    }
    let settings = TodSettings::load(&TodPaths::at(fleet.paths().root()))?.process_review;
    let image = settings.replay_image.as_deref().unwrap_or(DEFAULT_IMAGE);
    let original = guidance(&dir, &base)?;
    let candidate = guidance(&dir, &head)?;
    let mut comparisons = Vec::new();
    for case in &cases {
        let result = (|| -> Result<Comparison> {
            let sources = sources(fleet, case, &settings.replay_sources)?;
            let mut model = Provider::for_platform(case.evidence.platform.as_deref())?;
            let checkout = prepare(&case.evidence, &sources, image)?;
            compare(
                review(&checkout, &case.evidence, &original, &mut model)?,
                review(&checkout, &case.evidence, &candidate, &mut model)?,
                case.id,
            )
        })();
        match result {
            Ok(comparison) => comparisons.push(comparison),
            Err(error) => {
                return Ok(Some(criterion(
                    from,
                    to,
                    false,
                    format!("Replay case {} could not run: {error:#}", case.id),
                )));
            }
        }
    }
    let (clear, detail) = decision(&comparisons);
    fleet.interview(
        ACTOR_USER,
        InterviewCommand::SaveChangeReplay {
            node: run,
            changes: entries.iter().map(|entry| entry.id).collect(),
            check: ReplayCheck {
                fingerprint,
                clear,
                detail: detail.clone(),
                comparisons: serde_json::to_value(comparisons)?,
            },
        },
    )?;
    Ok(Some(criterion(from, to, clear, detail)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_lens_replay_blocks_lost_catches_even_if_other_cases_improve() -> Result<()> {
        let score = |caught, expected| Score {
            expected,
            caught,
            missed: expected - caught,
            clean_noise: 0,
        };
        let id = Uuid::new_v4();
        let cases = [
            compare(score(1, 1), score(0, 1), id)?,
            compare(score(0, 2), score(2, 2), id)?,
        ];
        let (clear, detail) = decision(&cases);
        let gate = criterion("approved", "pr_draft", clear, detail);
        assert_eq!(gate.outcome, OUTCOME_FAIL);
        assert!(gate.detail.contains("lost a catch"));
        assert!(is_review_surface("assets/skills/code-review-general.md"));
        assert!(decision(&[compare(score(0, 1), score(1, 1), id)?]).0);
        Ok(())
    }
}
