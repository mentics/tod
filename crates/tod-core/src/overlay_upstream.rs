//! The bounded, read-only selection pass for upstream overlay proposals.

use std::collections::BTreeMap;

use anyhow::Result;
use tod_store::{
    TodPaths, TodSettings,
    fleet::FleetStore,
    overlay::upstream::{self, Candidate},
};

pub fn due(fleet: &FleetStore, now: i64) -> Result<BTreeMap<String, Vec<Candidate>>> {
    let settings = TodSettings::load(&TodPaths::at(fleet.paths().root()))?
        .process_review
        .overlay;
    let interval = i64::from(settings.upstream_review_days) * 86_400_000;
    fleet.read(|conn| upstream::due(conn, now, interval, settings.upstream_min_effect_percent))
}
