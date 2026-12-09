use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use anyhow::{Context, Result};
use tod_store::fleet::{FleetStore, Workdir};
use tod_store::improvement_changes::{self, Change, MeasuredChange};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::outline::{GateCriterion, OUTCOME_FAIL, OUTCOME_PASS};
use tod_store::settings::ProcessBudget;
use tod_store::{TodPaths, TodSettings, patterns};
use uuid::Uuid;

use super::{Delta, Measurement, Size, Tree, git_names, measure, size};
use crate::phase::CriterionCheck;

pub const CRITERION: &str = "process-review.budget";
const WARN_RULES: usize = 100;

fn settings(fleet: &FleetStore) -> Result<ProcessBudget> {
    Ok(TodSettings::load(&TodPaths::at(fleet.paths().root()))?
        .process_review
        .budget)
}

fn workdir(fleet: &FleetStore, run: Uuid) -> Result<Workdir> {
    fleet
        .resolve_files_for_node(&run.to_string())?
        .and_then(|files| files.ready_directory())
        .context("the process review has no ready checkout")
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
    let settings = settings(fleet)?;
    let measured = measure(fleet, run)?;
    let dir = workdir(fleet, run)?;
    let entries = fleet.read(|conn| improvement_changes::for_run(conn, run))?;
    let covered = matching_commits(&dir, &measured, &entries)?;
    let (failures, warnings) = verdict(&measured, &settings, &covered);
    let sizes = entry_sizes(&dir, &measured, &covered)?;
    if !sizes.is_empty() {
        fleet.interview(
            ACTOR_USER,
            InterviewCommand::MeasureImprovementChanges { node: run, sizes },
        )?;
    }
    let ok = failures.is_empty();
    let mut detail = failures;
    detail.extend(warnings);
    if detail.is_empty() {
        detail.push(format!(
            "{} changed target(s) measured and recorded.",
            measured.targets.len()
        ));
    }
    Ok(Some(CriterionCheck {
        criterion: GateCriterion {
            id: Uuid::from_u128(0xaf99_f49d_6e35_4d24_aad9_95c5_1ebe_018b),
            from_state: from.into(),
            to_state: to.into(),
            slug: CRITERION.into(),
            label: "Process changes fit the guidance budget and have evidence".into(),
            sort_order: 910,
            active: true,
        },
        outcome: if ok { OUTCOME_PASS } else { OUTCOME_FAIL },
        detail: detail.join("\n"),
    }))
}

fn matching_commits<'a>(
    dir: &Workdir,
    measured: &Measurement,
    entries: &'a [Change],
) -> Result<BTreeMap<String, Vec<&'a Change>>> {
    let range = format!("{}..{}", measured.base, measured.head);
    let revisions = dir.git(&["rev-list", &range])?;
    let revisions: BTreeSet<_> = revisions.lines().collect();
    let mut changed = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut matched = BTreeMap::<String, Vec<&Change>>::new();
    for entry in entries {
        let draft = &entry.draft;
        if !revisions.contains(draft.commit.as_str())
            || !measured.targets.contains_key(&draft.target)
        {
            continue;
        }
        let commit = draft.commit.as_str();
        if !changed.contains_key(commit) {
            changed.insert(
                commit,
                git_names(
                    dir,
                    &[
                        "diff-tree",
                        "--root",
                        "--no-commit-id",
                        "--name-only",
                        "--no-renames",
                        "-r",
                        "-z",
                        commit,
                    ],
                )?,
            );
        }
        if changed[commit].contains(&draft.target) {
            matched.entry(draft.target.clone()).or_default().push(entry);
        }
    }
    Ok(matched)
}

fn verdict(
    measured: &Measurement,
    settings: &ProcessBudget,
    covered: &BTreeMap<String, Vec<&Change>>,
) -> (Vec<String>, Vec<String>) {
    let mut failures = Vec::new();
    let mut warnings = Vec::new();
    for (target, delta) in &measured.targets {
        let allowance = permitted_growth(delta.before.tokens, settings.step_percent);
        let growth = delta.after.tokens - delta.before.tokens;
        if growth > allowance {
            failures.push(format!(
                "{target} grew by {growth} tokens, with {allowance} allowed."
            ));
        }
        if let Some(rows) = covered.get(target).filter(|rows| !rows.is_empty()) {
            for row in rows {
                let draft = &row.draft;
                let explained = draft
                    .reconciled
                    .as_deref()
                    .is_some_and(|text| !text.trim().is_empty());
                if draft.contradicts.is_some() != explained {
                    failures.push(format!(
                        "Change {} on {target} needs a linked reconciliation.",
                        row.id
                    ));
                }
            }
        } else {
            failures.push(format!(
                "{target} has no ledger row for a commit on this branch."
            ));
        }
    }
    for (&phase, delta) in &measured.phases {
        let limit = settings
            .max_tokens
            .for_phase(phase)
            .expect("the measured phase has a limit");
        if delta.after.tokens > limit && delta.after.tokens > delta.before.tokens {
            failures.push(format!(
                "{phase} grew from {} to {} tokens with a maximum of {limit}.",
                delta.before.tokens, delta.after.tokens
            ));
        }
        if delta.after.rules > settings.max_rules && delta.after.rules > delta.before.rules {
            failures.push(format!(
                "{phase} grew from {} to {} distinct rules with a maximum of {}.",
                delta.before.rules, delta.after.rules, settings.max_rules
            ));
        }
        if delta.after.rules >= WARN_RULES {
            warnings.push(format!("{phase} has {} distinct rules.", delta.after.rules));
        }
    }
    (failures, warnings)
}

fn permitted_growth(tokens: i64, step_percent: u8) -> i64 {
    (i128::from(tokens) * i128::from(step_percent) / 100) as i64
}

fn entry_sizes(
    dir: &Workdir,
    measured: &Measurement,
    covered: &BTreeMap<String, Vec<&Change>>,
) -> Result<Vec<MeasuredChange>> {
    let mut sizes = Vec::new();
    for (target, rows) in covered {
        let delta = &measured.targets[target];
        let guidance = delta.before != Size::default() || delta.after != Size::default();
        let mut seen = BTreeSet::new();
        for row in rows {
            let mut tokens = 0;
            let mut rules = 0;
            if guidance && seen.insert(&row.draft.commit) {
                let delta = commit_delta(dir, &row.draft.commit, target)?;
                tokens = delta.after.tokens - delta.before.tokens;
                rules = i64::try_from(delta.after.rules)? - i64::try_from(delta.before.rules)?;
            }
            sizes.push(MeasuredChange {
                id: row.id,
                tokens,
                rules,
            });
        }
    }
    Ok(sizes)
}

fn commit_delta(dir: &Workdir, commit: &str, target: &str) -> Result<Delta> {
    let parents = dir.git(&["rev-list", "--parents", "-n", "1", commit])?;
    let before = match parents.split_whitespace().nth(1) {
        Some(parent) => Tree::read(dir, parent)?.text(target)?.unwrap_or_default(),
        None => String::new(),
    };
    let after = Tree::read(dir, commit)?.text(target)?.unwrap_or_default();
    Ok(Delta {
        before: size(&before),
        after: size(&after),
    })
}

pub fn opening_allowance(fleet: &FleetStore, run: Uuid) -> Result<String> {
    let Some(selection) = fleet.read(|conn| patterns::selection(conn, run))? else {
        return Ok(String::new());
    };
    let targets = fleet.read(|conn| {
        selection
            .ranked
            .iter()
            .map(|ranked| {
                Ok(patterns::get(conn, ranked.id)?
                    .with_context(|| format!("pattern {} is unavailable", ranked.id))?
                    .target)
            })
            .collect::<Result<BTreeSet<_>>>()
    })?;
    let dir = workdir(fleet, run)?;
    let base = dir.git(&[
        "merge-base",
        &tod_store::fleet::changes::base_ref(&dir)?,
        "HEAD",
    ])?;
    let tree = Tree::read(&dir, &base)?;
    let limits = settings(fleet)?;
    let mut out = format!(
        "### Guidance budget\n\nEach target can grow by up to {}% from its merge-base size.\n",
        limits.step_percent
    );
    let _ = writeln!(
        out,
        "Phase maxima are {} tokens for design, {} for implementation, {} for either review, and {} for fix. The rule maximum is {}.\n",
        limits.max_tokens.design,
        limits.max_tokens.active,
        limits.max_tokens.review,
        limits.max_tokens.fix,
        limits.max_rules
    );
    for (phase, delta) in measure(fleet, run)?.phases {
        if delta.after.rules >= WARN_RULES {
            let _ = writeln!(
                out,
                "- {phase} already has {} distinct rules.",
                delta.after.rules
            );
        }
    }
    for target in targets {
        let path = if let Some(fragment) = target.strip_prefix("fragment:") {
            format!("crates/tod/media/context/{fragment}.md")
        } else if let Some(skill) = target.strip_prefix("skill:") {
            tree.skill_path(skill).map_or(target, |(path, _)| path)
        } else {
            target
        };
        if !super::guidance_target(&path, &[]) {
            continue;
        }
        let before = size(&tree.text(&path)?.unwrap_or_default());
        let _ = writeln!(
            out,
            "- `{path}` has {} tokens and {} rules at the base. It can add up to {} tokens within the phase maxima.",
            before.tokens,
            before.rules,
            permitted_growth(before.tokens, limits.step_percent)
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::improvement_changes::{Mechanism, NewChange};

    #[test]
    fn growth_at_or_above_the_phase_cap_must_be_paid_for() {
        let settings = ProcessBudget::default();
        let cap = settings.max_tokens.review;
        let phase = |before, after, rules_before, rules_after| Delta {
            before: Size {
                tokens: before,
                rules: rules_before,
            },
            after: Size {
                tokens: after,
                rules: rules_after,
            },
        };
        let mut measured = Measurement {
            base: String::new(),
            head: String::new(),
            targets: BTreeMap::new(),
            phases: BTreeMap::from([("review_risk", phase(cap, cap + 1, 150, 151))]),
        };
        let (failures, warnings) = verdict(&measured, &settings, &BTreeMap::new());
        assert_eq!(failures.len(), 2);
        assert_eq!(warnings.len(), 1);
        measured
            .phases
            .insert("review_risk", phase(cap, cap, 150, 150));
        assert!(verdict(&measured, &settings, &BTreeMap::new()).0.is_empty());
        measured
            .phases
            .insert("review_risk", phase(cap + 40, cap + 20, 160, 155));
        assert!(verdict(&measured, &settings, &BTreeMap::new()).0.is_empty());
    }

    #[test]
    fn target_growth_and_ledger_coverage_are_independent() {
        let mut measured = Measurement {
            base: String::new(),
            head: String::new(),
            phases: BTreeMap::new(),
            targets: BTreeMap::from([(
                "a.md".into(),
                Delta {
                    before: Size {
                        tokens: 100,
                        rules: 1,
                    },
                    after: Size {
                        tokens: 106,
                        rules: 1,
                    },
                },
            )]),
        };
        let row = Change {
            id: Uuid::new_v4(),
            draft: NewChange {
                run: Uuid::new_v4(),
                pattern: Uuid::new_v4(),
                target: "a.md".into(),
                mechanism: Mechanism::Rule,
                expects: "Fewer rejected checks".into(),
                stronger_ruled_out: "Needs wording".into(),
                evidence: vec![Uuid::new_v4()],
                contradicts: None,
                reconciled: None,
                commit: "abc".into(),
            },
            tokens_delta: None,
            rules_delta: None,
            context_version_after: None,
            verdict: None,
            created_at: 1,
        };
        let settings = ProcessBudget::default();
        let covered = BTreeMap::from([("a.md".into(), vec![&row])]);
        assert_eq!(verdict(&measured, &settings, &covered).0.len(), 1);
        measured.targets.get_mut("a.md").unwrap().after.tokens = 104;
        assert!(verdict(&measured, &settings, &covered).0.is_empty());
        assert_eq!(verdict(&measured, &settings, &BTreeMap::new()).0.len(), 1);
    }
}
