//! Periodic upstream reconciliation for projects with a seeded overlay.

use std::path::Path;

use anyhow::{Result, bail};
use tod_store::overlay;

pub fn pass(root: &Path, now: i64) -> Result<()> {
    let overlays = overlay::listed_overlays(root)?;
    if overlays.is_empty() {
        return Ok(());
    }
    let paths = tod_store::TodPaths::at(root);
    let settings = tod_store::TodSettings::load(&paths)?.process_review.overlay;
    let interval = i64::from(settings.follow_every_hours) * 3_600_000;
    let mut errors = Vec::new();
    for project in overlays {
        match project.last_followed().and_then(|last| {
            if last.is_some_and(|last| now.saturating_sub(last) < interval) {
                return Ok(None);
            }
            project.follow(now).map(Some)
        }) {
            Ok(Some(result)) => {
                for note in result.notes {
                    tracing::warn!(project = project.project(), "{note}");
                }
                if let Some(commit) = result.commit {
                    tracing::info!(project = project.project(), %commit, paths = result.changed.len(),
                        "reconciled upstream project guidance");
                }
                for conflict in result.conflicts {
                    tracing::warn!(
                        project = project.project(),
                        path = conflict.path,
                        "project and overlay guidance both changed"
                    );
                }
            }
            Ok(None) => {}
            Err(error) => errors.push(format!("{}: {error:#}", project.project())),
        }
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("\n"));
    }
    Ok(())
}
