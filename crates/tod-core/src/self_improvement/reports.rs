//! The ledger, patterns, measurements, and run progress shared by the UI and CLI.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;
use tod_store::{
    context_opening_stats::{self, Opening},
    improvement_changes::{self, Change, ReplayCheck},
    improvement_runs::{self, Run},
    measures::{self, Filter, Report},
    patterns::{self, Pattern, Ranked},
    settings::ProcessReviewSettings,
    watch,
};

#[derive(Serialize)]
pub struct PatternReport {
    #[serde(flatten)]
    pub pattern: Pattern,
    pub rank: Option<usize>,
    pub recent: Option<Ranked>,
}

pub fn patterns(
    conn: &Connection,
    settings: &ProcessReviewSettings,
    now: i64,
    status: Option<&str>,
    target: Option<&str>,
) -> Result<Vec<PatternReport>> {
    let mut rank: BTreeMap<_, _> = patterns::eligible(conn, now, settings)?
        .into_iter()
        .enumerate()
        .map(|(index, row)| (row.id, (index + 1, row)))
        .collect();
    let mut rows = patterns::list(conn, status, target)?
        .into_iter()
        .map(|pattern| {
            let (position, recent) = rank
                .remove(&pattern.id)
                .map_or((None, None), |(position, recent)| {
                    (Some(position), Some(recent))
                });
            PatternReport {
                pattern,
                rank: position,
                recent,
            }
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| {
        (
            row.rank.unwrap_or(usize::MAX),
            row.pattern.title.to_lowercase(),
        )
    });
    Ok(rows)
}

#[derive(Serialize)]
pub struct ChangeReport {
    #[serde(flatten)]
    pub change: Change,
    pub watch: Option<watch::Record>,
    pub replay: Option<ReplayCheck>,
}

pub fn changes(conn: &Connection, target: Option<&str>, limit: usize) -> Result<Vec<ChangeReport>> {
    improvement_changes::recent(conn, target, limit)?
        .into_iter()
        .map(|change| {
            Ok(ChangeReport {
                watch: watch::record_for_change(conn, change.id)?,
                replay: improvement_changes::replay_check(conn, change.id)?,
                change,
            })
        })
        .collect()
}

#[derive(Serialize)]
pub struct PhaseBudget {
    pub phase: &'static str,
    pub max_tokens: i64,
    pub openings: Vec<Opening>,
}

pub fn budget(conn: &Connection, settings: &ProcessReviewSettings) -> Result<Vec<PhaseBudget>> {
    let mut by_phase = BTreeMap::<String, Vec<Opening>>::new();
    for opening in context_opening_stats::report(conn, None)? {
        by_phase
            .entry(opening.phase.clone())
            .or_default()
            .push(opening);
    }
    let max = &settings.budget.max_tokens;
    Ok([
        ("design", max.design),
        ("active", max.active),
        ("review", max.review),
        ("review_risk", max.review),
        ("fix", max.fix),
    ]
    .into_iter()
    .map(|(phase, max_tokens)| PhaseBudget {
        phase,
        max_tokens,
        openings: by_phase.remove(phase).unwrap_or_default(),
    })
    .collect())
}

pub fn measures(conn: &Connection) -> Result<Report> {
    measures::compute(conn, Filter::default())
}

#[derive(Serialize)]
pub struct RunProgress {
    #[serde(flatten)]
    pub run: Run,
    pub completed: usize,
    pub total: usize,
}

pub fn runs(conn: &Connection) -> Result<Vec<RunProgress>> {
    improvement_runs::list(conn)?
        .into_iter()
        .map(|run| {
            let checkpoints = improvement_runs::checkpoints(conn, run.id)?;
            let completed = checkpoints
                .iter()
                .filter(|checkpoint| checkpoint.report.is_some())
                .count();
            Ok(RunProgress {
                run,
                completed,
                total: checkpoints.len(),
            })
        })
        .collect()
}

#[derive(Serialize)]
pub struct Status {
    pub patterns: BTreeMap<String, usize>,
    pub changes: BTreeMap<String, usize>,
    pub runs: Vec<RunProgress>,
}

pub fn status(conn: &Connection) -> Result<Status> {
    let mut patterns_by_status = BTreeMap::new();
    for pattern in patterns::list(conn, None, None)? {
        *patterns_by_status.entry(pattern.status).or_default() += 1;
    }
    Ok(Status {
        patterns: patterns_by_status,
        changes: improvement_changes::watch_counts(conn)?,
        runs: runs(conn)?,
    })
}
