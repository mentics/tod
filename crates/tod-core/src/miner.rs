//! Central mining job orchestration. Substantive work is done one checkpoint
//! at a time and dispatched by the daemon after an explicit operator request.

use anyhow::{Context, Result};
use tod_store::fleet::FleetStore;
use tod_store::improvement_runs::{self as store, Op, Pass, Report, Request, Run, Unit};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use uuid::Uuid;

mod import;
mod mechanical;
mod models;
mod patterns;
mod report;
pub use import::import;
pub use mechanical::mechanical;
pub use models::model_pass;
pub use patterns::patterns_pass;
pub use report::{preview, scope, summary};

pub const MINER_VERSION: u32 = 7;

pub fn plan(request: &Request) -> Vec<Unit> {
    let mut units = Vec::new();
    for pass in Pass::ALL
        .into_iter()
        .filter(|pass| request.passes.contains(pass))
    {
        match pass {
            Pass::Import | Pass::Patterns => units.push(Unit { pass, node: None }),
            _ => units.extend(request.scope.nodes.iter().map(|node| Unit {
                pass,
                node: Some(*node),
            })),
        }
    }
    units
}

pub fn start(fleet: &FleetStore, mut request: Request) -> Result<Uuid> {
    request.miner_version = MINER_VERSION;
    let mut seen = std::collections::HashSet::new();
    request.scope.nodes.retain(|node| seen.insert(*node));
    let units = plan(&request);
    let output = fleet.interview(
        ACTOR_USER,
        InterviewCommand::ImprovementRun(Op::Start { request, units }),
    )?;
    serde_json::from_value(output["id"].clone())
        .context("the writer did not return a mining run ID")
}

pub struct CompletedUnit {
    pub report: Report,
    pub spent_micros: i64,
}

/// Run at most one checkpoint. The caller serializes ticks on a machine.
/// A stopped or failed run is skipped until the operator resumes it.
pub fn run_next(
    fleet: &FleetStore,
    execute: impl FnOnce(&Run, &Unit) -> Result<CompletedUnit>,
) -> Result<bool> {
    let Some(run) = fleet.read(store::next_run)? else {
        return Ok(false);
    };
    let begun = fleet.interview(
        ACTOR_USER,
        InterviewCommand::ImprovementRun(Op::Begin { run: run.id }),
    )?;
    if begun["begun"] != true {
        return Ok(false);
    }
    let finish = || -> Result<()> {
        anyhow::ensure!(
            run.request.miner_version == MINER_VERSION,
            "this job uses miner version {}, but the current miner is version {MINER_VERSION}; start a new run",
            run.request.miner_version
        );
        let next = fleet
            .read(|conn| store::pending(conn, run.id))?
            .context("a runnable mining job has no unfinished unit")?;
        let completed = execute(&run, &next.unit)
            .with_context(|| format!("{} checkpoint {}", next.unit.pass.label(), next.id))?;
        fleet.interview(
            ACTOR_USER,
            InterviewCommand::ImprovementRun(Op::Finish {
                run: run.id,
                unit: next.id,
                report: completed.report,
                spent_micros: completed.spent_micros,
            }),
        )?;
        Ok(())
    };
    if let Err(error) = finish() {
        fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::ImprovementRun(Op::Fail {
                    run: run.id,
                    reason: format!("{error:#}"),
                }),
            )
            .with_context(|| {
                format!(
                    "could not record failure of mining run {}: {error:#}",
                    run.id
                )
            })?;
        return Err(error);
    }
    Ok(true)
}

/// Dispatch one queued unit or one completed handoff. A single daemon
/// drives this function, and every new unit checks the job's saved state.
pub fn daemon_step(
    fleet: &FleetStore,
    agent: &mut impl crate::conversation::AgentAccess,
    config: impl FnOnce() -> Result<crate::conversation::ConversationConfig>,
) -> Result<bool> {
    if let Some(job) = fleet.read(store::pending_handoff)? {
        if let Err(error) = handoff(fleet, &job) {
            fleet.interview(
                ACTOR_USER,
                InterviewCommand::ImprovementRun(Op::Handoff {
                    run: job.id,
                    nodes: Vec::new(),
                    error: Some(format!("{error:#}")),
                }),
            )?;
        }
        return Ok(true);
    }
    run_next(fleet, |run, unit| match unit.pass {
        Pass::Mechanical => mechanical(
            fleet,
            run,
            unit.node.context("mechanical work needs a task")?,
        ),
        Pass::Import => import(fleet, run),
        Pass::Attribute | Pass::Transcripts => model_pass(fleet, config()?, agent, run, unit),
        Pass::Patterns => patterns_pass(fleet, run),
    })
}

fn handoff(fleet: &FleetStore, job: &Run) -> Result<()> {
    use tod_store::{lessons, patterns};
    let settings = tod_store::TodSettings::load(&tod_store::TodPaths::at(fleet.paths().root()))?
        .process_review;
    let selection = fleet.read(|conn| {
        let mined = lessons::for_backfill(conn, job.id)?;
        let matches: std::collections::BTreeSet<_> =
            mined.iter().filter_map(|case| case.pattern_id).collect();
        let ranked: Vec<_> = patterns::eligible(conn, job.request.scope.to, &settings)?
            .into_iter()
            .filter(|pattern| matches.contains(&pattern.id))
            .take(settings.max_patterns)
            .collect();
        let unsorted: Vec<_> = mined
            .into_iter()
            .filter(|case| {
                case.pattern_id.is_none()
                    && case.status == lessons::STATUS_NEW
                    && case.attribution.cause.as_deref() != Some("noise")
            })
            .take(20)
            .map(|case| case.id)
            .collect();
        let mut lessons = unsorted.clone();
        for pattern in &ranked {
            lessons.extend(
                lessons::for_pattern(conn, pattern.id)?
                    .into_iter()
                    .map(|case| case.id),
            );
        }
        Ok(patterns::Selection {
            ranked,
            unsorted,
            lessons,
        })
    })?;
    crate::process_review::start_with_handoff(
        fleet,
        &settings,
        &selection,
        tod_store::outline::now_ms(),
        Some(job.id),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::improvement_runs::{ImportPaths, Kind, Scope};
    use tod_store::outline::repos::NodeRepo;

    #[test]
    fn a_stopped_mining_run_reopens_at_the_next_task() {
        let root = tod_test_util::scratch_dir("tod-miner-resume");
        let one = Uuid::new_v4();
        let two = Uuid::new_v4();
        {
            let conn =
                tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
            let nodes = NodeRepo::new(&conn);
            nodes.create_with_id(one, "first", "First").unwrap();
            nodes.create_with_id(two, "second", "Second").unwrap();
        }
        let fleet = FleetStore::open(&root).unwrap();
        let run = start(
            &fleet,
            Request {
                kind: Kind::Mine,
                scope: Scope {
                    from: 1,
                    to: 2,
                    nodes: vec![one, two],
                    under: None,
                    platform: None,
                },
                passes: vec![Pass::Mechanical],
                budget_micros: 100,
                miner_version: 0,
                then_review: false,
                imports: ImportPaths::default(),
            },
        )
        .unwrap();
        let complete = |node| {
            move |_: &Run, unit: &Unit| {
                assert_eq!(unit.node, Some(node));
                Ok(CompletedUnit {
                    report: Report {
                        derived: 1,
                        new: 1,
                        ..Default::default()
                    },
                    spent_micros: 50,
                })
            }
        };
        assert!(run_next(&fleet, complete(one)).unwrap());
        fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::ImprovementRun(Op::Stop { run }),
            )
            .unwrap();
        assert!(!run_next(&fleet, |_, _| panic!("stopped run cannot take work")).unwrap());
        drop(fleet);
        let fleet = FleetStore::open(&root).unwrap();
        fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::ImprovementRun(Op::Resume { run }),
            )
            .unwrap();
        assert!(run_next(&fleet, complete(two)).unwrap());
        assert!(!run_next(&fleet, |_, _| panic!("complete run cannot take work")).unwrap());
        let (saved, steps) = fleet
            .read(|conn| {
                Ok((
                    store::get(conn, run)?.unwrap(),
                    store::checkpoints(conn, run)?,
                ))
            })
            .unwrap();
        assert_eq!(
            (saved.state.as_str(), saved.spent_micros),
            ("complete", 100)
        );
        assert_eq!(steps.iter().filter(|step| step.report.is_some()).count(), 2);
        assert_eq!(saved.request.miner_version, MINER_VERSION);
    }
}
