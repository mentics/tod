//! Decide when a merged improvement has enough observed phase executions.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use tod_store::{TodSettings, fleet::FleetStore, improvement_changes, lessons, watch};
use uuid::Uuid;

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

#[cfg(test)]
fn exposures(
    openings: &[watch::Opening],
    merged: i64,
    overlay: Option<&str>,
) -> BTreeMap<String, BTreeSet<Uuid>> {
    let mut by_platform = BTreeMap::<String, BTreeSet<Uuid>>::new();
    for opening in openings {
        let applied = match overlay {
            Some(commit) => opening.overlay.as_deref() == Some(commit),
            None => opening.version_at >= merged,
        };
        if opening.at >= merged && applied {
            by_platform
                .entry(opening.platform.clone())
                .or_default()
                .insert(opening.node);
        }
    }
    by_platform
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Confirmed,
    NoEffect,
    Regressed,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Cohort {
    pub nodes: usize,
    pub cases: usize,
    pub opening_tokens: i64,
    pub versions: BTreeSet<String>,
    pub through: i64,
}

impl Cohort {
    fn rate(&self) -> f64 {
        self.cases as f64 / self.nodes as f64
    }
    fn mean_tokens(&self) -> f64 {
        self.opening_tokens as f64 / self.nodes as f64
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Observation {
    pub platform: String,
    pub phase: String,
    pub verdict: Verdict,
    pub before: Cohort,
    pub after: Cohort,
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
            let observed = fleet.read(|conn| {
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
                    return Ok(Vec::new());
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
                Ok(comparisons(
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
                ))
            })?;
            for observation in observed {
                tracing::debug!(change = %change.id, ?observation, "compared improvement watch cohorts");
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
    fn counts_distinct_responding_nodes_on_exposed_versions_per_platform() {
        let node = Uuid::new_v4();
        let opening = watch::Opening {
            node,
            platform: "claude".into(),
            version: "old".into(),
            at: 10,
            version_at: 9,
            overlay: None,
            tokens: 50,
        };
        let new = watch::Opening {
            version: "new".into(),
            version_at: 10,
            overlay: Some("applied".into()),
            ..opening.clone()
        };
        let other = watch::Opening {
            platform: "open_ai".into(),
            ..new.clone()
        };
        let opted_out = watch::Opening {
            node: Uuid::new_v4(),
            overlay: None,
            ..new.clone()
        };
        let openings = [opening, new.clone(), new, other, opted_out];

        let project = exposures(&openings, 10, Some("applied"));
        assert_eq!(project["claude"].len(), 1);
        assert_eq!(project["open_ai"].len(), 1);
        assert_eq!(exposures(&openings, 10, None)["claude"].len(), 2);
    }
}
