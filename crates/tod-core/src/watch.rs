//! Decide when a merged improvement has enough observed phase executions.

use std::collections::BTreeSet;

use anyhow::Result;
use tod_store::{TodSettings, fleet::FleetStore, improvement_changes, lessons, watch};
use watch::{Cohort, Observation, Verdict};

const DOABLE_PHASES: &[&str] = &[
    "requirements",
    "design",
    "planning",
    "implement",
    "review",
    "review_risk",
    "fix",
    "verify",
    "process_review",
];

fn phase(change: &improvement_changes::Change, evidence: &[lessons::Lesson]) -> Option<String> {
    let target = watch::phase_key(change.draft.target.trim());
    if DOABLE_PHASES.contains(&target) {
        return Some(target.to_owned());
    }
    let phases = evidence
        .iter()
        .filter_map(|case| case.attribution.origin_phase.as_deref())
        .map(watch::phase_key)
        .collect::<BTreeSet<_>>();
    if phases.len() == 1 {
        let phase = *phases.first()?;
        return DOABLE_PHASES.contains(&phase).then(|| phase.to_owned());
    }
    None
}

fn direction(before: f64, after: f64, percent: u32) -> Verdict {
    let delta = after - before;
    let threshold = before * f64::from(percent) / 100.0;
    if delta > 0.0 && delta >= threshold {
        Verdict::Regressed
    } else if delta < 0.0 && -delta >= threshold {
        Verdict::Confirmed
    } else {
        Verdict::NoEffect
    }
}

pub fn verdict(before: &Cohort, after: &Cohort, expects: &str, percent: u32) -> Verdict {
    let rate = direction(before.rate(), after.rate(), percent);
    if rate != Verdict::Regressed && expects.starts_with("opening_tokens_down: ") {
        direction(before.mean_tokens(), after.mean_tokens(), percent)
    } else {
        rate
    }
}

fn cohort(openings: &[&watch::Opening], cases: &[lessons::Lesson], through: i64) -> Cohort {
    let cases = cases
        .iter()
        .filter(|case| {
            case.status != lessons::STATUS_DECLINED
                && !case.attribution.backfill
                && case.created_at <= through
                && openings.iter().any(|opening| {
                    case.node_id == opening.node
                        && case.created_at >= opening.at
                        && case.attribution.platform.as_deref() == Some(opening.platform.as_str())
                        && case
                            .attribution
                            .context_version
                            .as_deref()
                            .is_none_or(|version| version == opening.version)
                })
        })
        .count();
    Cohort {
        cases,
        nodes: openings.len(),
        opening_tokens: openings.iter().map(|opening| opening.tokens).sum(),
        versions: openings
            .iter()
            .map(|opening| opening.version.clone())
            .collect(),
        first_version: openings[0].version.clone(),
        through,
    }
}

fn distinct<'a>(
    openings: impl Iterator<Item = &'a watch::Opening>,
    limit: usize,
) -> Vec<&'a watch::Opening> {
    let mut seen = BTreeSet::new();
    openings
        .filter(|opening| seen.insert(opening.node))
        .take(limit)
        .collect()
}

struct OverlayRevisions {
    before: BTreeSet<String>,
    after: BTreeSet<String>,
}

fn overlay_revisions(
    root: &std::path::Path,
    target: &str,
    commit: &str,
) -> Result<Option<OverlayRevisions>> {
    let Some(target) = target.strip_prefix("project ") else {
        return Ok(None);
    };
    let mut parts = target.splitn(3, '/');
    let (Some(owner), Some(repo), Some(_)) = (parts.next(), parts.next(), parts.next()) else {
        anyhow::bail!("invalid overlay target {target:?}");
    };
    let project = tod_store::github::GithubRepo {
        owner: owner.into(),
        repo: repo.into(),
    };
    let overlay = tod_store::overlay::Overlay::open(root, &project)?
        .ok_or_else(|| anyhow::anyhow!("the project overlay for {project} is missing"))?;
    let workdir = tod_store::fleet::Workdir::host(overlay.path());
    let before = workdir.git(&["rev-list", &format!("{commit}^")])?;
    let after = workdir.git(&["rev-list", "--ancestry-path", &format!("{commit}..HEAD")])?;
    Ok(Some(OverlayRevisions {
        before: before.lines().map(str::to_owned).collect(),
        after: after
            .lines()
            .map(str::to_owned)
            .chain([commit.to_owned()])
            .collect(),
    }))
}

struct Sample<'a> {
    phase: &'a str,
    expects: &'a str,
    merged: i64,
    now: i64,
    minimum: usize,
    percent: u32,
    overlay: Option<&'a OverlayRevisions>,
}

fn comparisons(
    sample: Sample<'_>,
    openings: &[watch::Opening],
    cases: &[lessons::Lesson],
) -> Vec<Observation> {
    let platforms = openings
        .iter()
        .map(|opening| &opening.platform)
        .collect::<BTreeSet<_>>();
    platforms
        .into_iter()
        .filter_map(|platform| {
            let on_platform = || {
                openings
                    .iter()
                    .filter(|opening| &opening.platform == platform)
            };
            let after = distinct(
                on_platform().filter(|opening| {
                    opening.at >= sample.merged
                        && match sample.overlay {
                            Some(scope) => opening
                                .overlay
                                .as_ref()
                                .is_some_and(|revision| scope.after.contains(revision)),
                            None => opening.version_at >= sample.merged,
                        }
                }),
                sample.minimum,
            );
            if after.len() < sample.minimum {
                return None;
            }
            let before = distinct(
                on_platform().rev().filter(|opening| {
                    opening.at < sample.merged
                        && match sample.overlay {
                            Some(scope) => opening
                                .overlay
                                .as_ref()
                                .is_some_and(|revision| scope.before.contains(revision)),
                            None => true,
                        }
                }),
                sample.minimum,
            );
            if before.len() < sample.minimum {
                return None;
            }
            let before = cohort(&before, cases, sample.merged.saturating_sub(1));
            let after = cohort(&after, cases, sample.now);
            Some(Observation {
                platform: platform.clone(),
                phase: sample.phase.into(),
                verdict: verdict(&before, &after, sample.expects, sample.percent),
                before,
                after,
            })
        })
        .collect()
}

pub fn pass(fleet: &FleetStore, now: i64) -> Result<()> {
    let changes = fleet.read(improvement_changes::awaiting_watch)?;
    if changes.is_empty() {
        return Ok(());
    }
    let settings =
        TodSettings::load(&tod_store::TodPaths::at(fleet.paths().root()))?.process_review;
    let mut errors = Vec::new();
    for (change, merged) in changes {
        let result = (|| -> Result<()> {
            let overlay = overlay_revisions(
                fleet.paths().root(),
                &change.draft.target,
                &change.draft.commit,
            )?;
            let (required, observed) = fleet.read(|conn| {
                let evidence = change
                    .draft
                    .evidence
                    .iter()
                    .map(|id| lessons::get(conn, *id))
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>();
                let Some(phase) = phase(&change, &evidence) else {
                    return Ok((BTreeSet::new(), Vec::new()));
                };
                let window = i64::from(settings.pattern_window_days) * 86_400_000;
                let openings = watch::openings(
                    conn,
                    &phase,
                    change.draft.run,
                    merged.saturating_sub(window),
                    now,
                )?;
                let cases = lessons::for_pattern(conn, change.draft.pattern)?;
                let Some(pattern) = tod_store::patterns::get(conn, change.draft.pattern)? else {
                    anyhow::bail!("watch pattern {} disappeared", change.draft.pattern);
                };
                let mut required = pattern.platforms.into_iter().collect::<BTreeSet<_>>();
                if required.is_empty() {
                    required.extend(
                        openings
                            .iter()
                            .filter(|opening| opening.at < merged)
                            .map(|opening| opening.platform.clone()),
                    );
                }
                Ok((
                    required,
                    comparisons(
                        Sample {
                            phase: &phase,
                            expects: &change.draft.expects,
                            merged,
                            now,
                            minimum: settings.watch_nodes as usize,
                            percent: settings.watch_change_percent,
                            overlay: overlay.as_ref(),
                        },
                        &openings,
                        &cases,
                    ),
                ))
            })?;
            if !observed.is_empty() {
                fleet.interview(
                    tod_store::interview::ACTOR_USER,
                    tod_store::interview::InterviewCommand::SaveChangeWatch {
                        change: change.id,
                        merged_at: merged,
                        required,
                        observations: observed,
                    },
                )?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            errors.push(format!("change {}: {error:#}", change.id));
        }
    }
    anyhow::ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_regression_confirmation_and_no_effect() {
        assert_eq!(direction(0.5, 0.2, 20), Verdict::Confirmed);
        assert_eq!(direction(0.5, 0.49, 20), Verdict::NoEffect);
        assert_eq!(direction(0.5, 0.7, 20), Verdict::Regressed);
        assert_eq!(direction(0.0, 0.1, 20), Verdict::Regressed);
        assert_eq!(direction(0.0, 0.0, 20), Verdict::NoEffect);
    }

    #[test]
    fn requires_distinct_exposed_nodes_on_each_platform() {
        let opening = |platform: &str, version: &str, at, overlay: Option<&str>| watch::Opening {
            node: uuid::Uuid::new_v4(),
            platform: platform.into(),
            version: version.into(),
            at,
            version_at: at,
            overlay: overlay.map(str::to_owned),
            tokens: if at < 10 { 50 } else { 20 },
        };
        let mut openings = vec![
            opening("claude", "old", 1, Some("base")),
            opening("claude", "old", 2, Some("base")),
            opening("open_ai", "old", 3, Some("base")),
            opening("open_ai", "old", 4, Some("base")),
            opening("claude", "new", 11, Some("applied")),
            opening("claude", "excluded", 12, None),
            opening("open_ai", "new", 13, Some("applied")),
        ];
        openings.push(openings[4].clone());
        let overlay = OverlayRevisions {
            before: BTreeSet::from(["base".into()]),
            after: BTreeSet::from(["applied".into(), "descendant".into()]),
        };
        let compare = |openings: &[watch::Opening]| {
            comparisons(
                Sample {
                    phase: "implement",
                    expects: "opening_tokens_down: compact the opening",
                    merged: 10,
                    now: 20,
                    minimum: 2,
                    percent: 20,
                    overlay: Some(&overlay),
                },
                openings,
                &[],
            )
        };
        assert!(compare(&openings).is_empty());
        openings.push(opening("claude", "newer", 14, Some("descendant")));
        let observed = compare(&openings);
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].platform, "claude");
        assert_eq!(observed[0].verdict, Verdict::Confirmed);
        assert_eq!(observed[0].after.nodes, 2);
    }
}
