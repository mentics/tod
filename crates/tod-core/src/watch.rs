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

pub fn pass(fleet: &FleetStore, now: i64) -> Result<()> {
    let changes = fleet.read(improvement_changes::awaiting_watch)?;
    if changes.is_empty() {
        return Ok(());
    }
    let minimum = TodSettings::load(&tod_store::TodPaths::at(fleet.paths().root()))?
        .process_review
        .watch_nodes as usize;
    fleet.read(|conn| {
        for (change, merged) in changes {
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
                continue;
            };
            let overlay = change
                .draft
                .target
                .starts_with("project ")
                .then_some(change.draft.commit.as_str());
            let openings = watch::openings(conn, &phase, change.draft.run, merged, now)?;
            for (platform, nodes) in exposures(&openings, merged, overlay) {
                if nodes.len() >= minimum {
                    tracing::debug!(change = %change.id, %phase, %platform, nodes = nodes.len(),
                        "improvement watch cohort has enough phase executions");
                }
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
