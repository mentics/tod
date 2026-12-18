//! Scheduled analyses (`doc/redesign/self-improvement.md`): an analysis with
//! `every_hours` repeats on the fresh matches of its saved view, run by
//! `tod-agentd`'s tick with the app closed. No model runs; the figures are
//! queries ([`super::analysis`]).
//!
//! A repeat that cannot run is recorded on the analysis it was repeating
//! (`improvement_local::Op::RepeatFailed`), where the item and its detail
//! show it, and is tried again an hour later ([`analysis::RETRY_AFTER_MS`]).

use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use tod_store::{
    fleet::FleetStore,
    improvement_local::{self, Analysis},
    interview::InterviewCommand,
};
use uuid::Uuid;

use super::{analysis, items};
use crate::collection::{Config, Item};

/// The actor a scheduled repeat is written as.
pub const DAEMON_ACTOR: &str = "analysis:daemon";

/// The saved collections `wanted` names, read as collections.
pub fn configs(conn: &rusqlite::Connection, wanted: &[String]) -> Result<HashMap<String, Config>> {
    let mut out = HashMap::new();
    for saved in tod_store::saved_views::collections(conn)? {
        if !wanted.contains(&saved.id) {
            continue;
        }
        let chips = crate::collection::model::chips_from_value(saved.chips)
            .map_err(|error| anyhow::anyhow!("the saved collection {} cannot be read: {error}", saved.id))?;
        out.insert(saved.id.clone(), Config { id: saved.id, name: saved.name, chips });
    }
    Ok(out)
}

/// The data root's own items, as a collection reads them.
pub fn base_items(fleet: &FleetStore, root: &Path) -> Result<Vec<Item>> {
    let standings = crate::next_actor::compute(fleet, root)?;
    fleet.read(|conn| crate::collection::items_of(conn, &standings))
}

/// The item ids the saved collection `view` selects now, tasks and all.
pub fn view_members(fleet: &FleetStore, root: &Path, view: &str, now: i64) -> Result<Vec<String>> {
    let base = base_items(fleet, root)?;
    fleet.read(|conn| {
        let config = configs(conn, &[view.to_string()])?
            .remove(view)
            .ok_or_else(|| anyhow::anyhow!("the saved collection {view} no longer exists"))?;
        let extra = items::of(conn, &base, &|id| configs(conn, &[id.to_string()]).ok()?.remove(id), now)?;
        let mut everything = base;
        everything.extend(extra);
        Ok(crate::collection::selected(&everything, &config).into_iter().map(|id| id.to_string()).collect())
    })
}

fn repeat_one(fleet: &FleetStore, root: &Path, previous: &Analysis, now: i64) -> Result<()> {
    let fresh = match previous.source.strip_prefix("view:") {
        Some(view) => Some(view_members(fleet, root, view, now)?),
        None => None,
    };
    let next_id = Uuid::new_v4().to_string();
    let made = fleet.read(|conn| analysis::repeat(conn, previous, next_id, fresh, now))?;
    fleet.interview(DAEMON_ACTOR, InterviewCommand::ImprovementLocal(improvement_local::Op::PutAnalysis { analysis: made }))?;
    Ok(())
}

/// What one pass did.
#[derive(Debug, Default)]
pub struct Report {
    /// The analyses that were repeated (the ones repeated, not the new ones).
    pub ran: Vec<String>,
    /// Those that could not be, with why; each is recorded on the analysis.
    pub failed: Vec<(String, String)>,
}

/// Repeat the scheduled analyses that are due. A failure of one is recorded
/// on it and does not stop the others; an error returned is a failure to read
/// the analyses or to record a failure, which the caller must show.
pub fn pass(fleet: &FleetStore, root: &Path, now: i64) -> Result<Report> {
    let (all, failures) = fleet.read(|conn| Ok((improvement_local::analyses(conn)?, improvement_local::repeat_failures(conn)?)))?;
    let due: Vec<Analysis> = analysis::due(&all, &failures, now).into_iter().cloned().collect();
    let mut report = Report::default();
    for previous in due {
        match repeat_one(fleet, root, &previous, now) {
            Ok(()) => report.ran.push(previous.id),
            Err(error) => {
                let why = format!("{error:#}");
                fleet
                    .interview(
                        DAEMON_ACTOR,
                        InterviewCommand::ImprovementLocal(improvement_local::Op::RepeatFailed {
                            id: previous.id.clone(),
                            error: why.clone(),
                            at: now,
                        }),
                    )
                    .with_context(|| format!("recording that the repeat of {} failed ({why})", previous.id))?;
                report.failed.push((previous.id, why));
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::interview::ACTOR_USER;

    fn analysis(id: &str, source: &str, at: i64) -> Analysis {
        Analysis {
            id: id.into(),
            name: "Daily".into(),
            parent: None,
            source: source.into(),
            members: vec![],
            window_from: None,
            window_to: at,
            definitions: vec![],
            report: serde_json::to_value(analysis::Report::default()).unwrap(),
            every_hours: Some(24),
            created_at: at,
        }
    }

    fn put(fleet: &FleetStore, analysis: Analysis) {
        fleet
            .interview(ACTOR_USER, InterviewCommand::ImprovementLocal(improvement_local::Op::PutAnalysis { analysis }))
            .unwrap();
    }

    const DAY: i64 = 24 * 3_600_000;

    #[test]
    fn a_due_analysis_repeats_and_a_failed_one_is_recorded_and_waits() {
        let root = tod_test_util::scratch_dir("tod-schedule");
        let fleet = FleetStore::open(&root).unwrap();
        put(&fleet, analysis("ok", "selection", 0));
        put(&fleet, analysis("gone", "view:missing", 0));

        let early = pass(&fleet, &root, DAY - 1).unwrap();
        assert!(early.ran.is_empty() && early.failed.is_empty(), "nothing is due before its period");

        let report = pass(&fleet, &root, DAY).unwrap();
        assert_eq!(report.ran, vec!["ok".to_string()]);
        assert_eq!(report.failed.len(), 1);
        assert_eq!(report.failed[0].0, "gone");
        assert!(report.failed[0].1.contains("no longer exists"), "{}", report.failed[0].1);

        let (all, failures) = fleet
            .read(|conn| Ok((improvement_local::analyses(conn)?, improvement_local::repeat_failures(conn)?)))
            .unwrap();
        assert_eq!(all.len(), 3, "the original and its report are kept");
        assert!(failures["gone"].0.contains("no longer exists"));
        let item = fleet.read(|conn| items::of(conn, &[], &|_| None, DAY)).unwrap();
        let failed = item.iter().find(|i| i.id.as_ref() == items::analysis_id("gone")).unwrap();
        assert_eq!(failed.status, "Failed");

        let again = pass(&fleet, &root, DAY + 1000).unwrap();
        assert!(again.failed.is_empty() && again.ran.is_empty(), "a failed repeat waits an hour");
        let later = pass(&fleet, &root, DAY + analysis::RETRY_AFTER_MS).unwrap();
        assert_eq!(later.failed.len(), 1, "then it is tried again");
    }
}
