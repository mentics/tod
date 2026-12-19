//! Linked proposals to improve a workflow (REQ-LIFECYCLE-04). A proposal names
//! the lessons that prompted a revision, the reason and the workflows it
//! affects, and stays linked to the draft it was made in, a replay of that
//! draft over recorded runs, and the revision that publishing it produced.
//! Deterministic: no model, and nothing here changes how a task runs.

use super::{catalog::Catalog, improvement};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::OptionalExtension;
use serde::Serialize;
use tod_store::{
    fleet::FleetStore,
    interview::{ACTOR_USER, InterviewCommand},
    workflow_proposals::{self, Op},
};
use uuid::Uuid;

pub use tod_store::workflow_proposals::Row as Proposal;

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn write(fleet: &FleetStore, op: Op) -> Result<()> {
    fleet.interview(ACTOR_USER, InterviewCommand::WorkflowProposals(op))?;
    Ok(())
}

/// Propose revising `workflow_id`: the open draft is the candidate, the
/// latest published revision its base. `lessons` are improvement lesson ids and
/// `affects` the other workflows that carry the same component (the workflow
/// itself is always included).
pub fn propose(
    fleet: &FleetStore,
    workflow_id: &str,
    lessons: &[Uuid],
    reason: &str,
    affects: &[String],
) -> Result<Proposal> {
    ensure!(!reason.trim().is_empty(), "Say why the workflow should change.");
    ensure!(!lessons.is_empty(), "Cite at least one lesson.");
    let catalog = Catalog::new(fleet);
    let draft = catalog
        .draft(workflow_id)?
        .context("Open the workflow's draft before proposing a change.")?;
    let base = catalog
        .revisions(workflow_id)?
        .into_iter()
        .map(|published| published.definition.revision.number)
        .max()
        .context("Publish a revision first: a proposal improves a published one.")?;
    for lesson in lessons {
        let found = fleet.read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM improvement_lessons WHERE id = ?1",
                [lesson.as_bytes().as_slice()],
                |row| row.get::<_, i64>(0),
            )?)
        })?;
        if found == 0 {
            bail!("Lesson {lesson} does not exist.");
        }
    }
    let known: Vec<String> = catalog.list()?.into_iter().map(|row| row.id).collect();
    let mut all = vec![workflow_id.to_string()];
    for other in affects {
        if !known.contains(other) {
            bail!("Workflow {other} does not exist.");
        }
        if !all.contains(other) {
            all.push(other.clone());
        }
    }
    let id = Uuid::new_v4().to_string();
    write(
        fleet,
        Op::Propose {
            id: id.clone(),
            workflow_id: workflow_id.into(),
            base_revision: base,
            draft_generation: draft.generation,
            reason: reason.trim().into(),
            lessons: lessons.iter().map(Uuid::to_string).collect(),
            affects: all,
            at: now(),
        },
    )?;
    get(fleet, &id)?.context("The proposal was not recorded.")
}

/// A lesson recorded against a part of a workflow, open to be cited.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub id: Uuid,
    pub summary: String,
    pub target: String,
    pub status: String,
}

/// Lessons recorded against `workflow_id` that no applied or declined outcome
/// has closed, newest first.
pub fn candidates(fleet: &FleetStore, workflow_id: &str) -> Result<Vec<Candidate>> {
    let like = format!(
        "workflow:{}/%",
        workflow_id.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
    );
    fleet.read(|conn| {
        let mut statement = conn.prepare(
            "SELECT id, summary, target, status FROM improvement_lessons
              WHERE target LIKE ?1 ESCAPE '\\' AND status IN ('new', 'grouped')
              ORDER BY created_at DESC",
        )?;
        let rows = statement
            .query_map([like], |row| {
                Ok((row.get::<_, Vec<u8>>(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(id, summary, target, status)| {
                Ok(Candidate { id: Uuid::from_slice(&id)?, summary, target, status })
            })
            .collect()
    })
}

pub fn get(fleet: &FleetStore, id: &str) -> Result<Option<Proposal>> {
    fleet.read(|conn| workflow_proposals::get(conn, id))
}

pub fn list(fleet: &FleetStore, workflow_id: Option<&str>) -> Result<Vec<Proposal>> {
    fleet.read(|conn| workflow_proposals::list(conn, workflow_id))
}

/// What replaying the proposal's current draft over one recorded run found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReplaySummary {
    pub run: Uuid,
    pub visits: usize,
    pub changed: usize,
    /// Visits the draft cannot decide without fresh evidence.
    pub unknown: usize,
    /// Visits whose node the draft removed.
    pub skipped: usize,
}

/// Replay the proposal's draft over `run` (the run the lesson came from) and
/// keep the summary with the proposal. The draft is read now, so a later edit
/// is a new replay.
pub fn replay(fleet: &FleetStore, id: &str, run: Option<Uuid>) -> Result<ReplaySummary> {
    let proposal = get(fleet, id)?.context("Proposal not found.")?;
    ensure!(proposal.status == "open", "The proposal is closed.");
    let run = match run {
        Some(run) => run,
        None => cited_run(fleet, &proposal)?,
    };
    let draft = Catalog::new(fleet)
        .draft(&proposal.workflow_id)?
        .context("The proposal's draft no longer exists.")?;
    let comparison = improvement::compare(fleet, run, &draft.definition)?;
    let summary = ReplaySummary {
        run,
        visits: comparison.visits.len(),
        changed: comparison.visits.iter().filter(|visit| visit.changed == Some(true)).count(),
        unknown: comparison
            .visits
            .iter()
            .filter(|visit| visit.changed.is_none() && visit.replay.is_some())
            .count(),
        skipped: comparison.visits.iter().filter(|visit| visit.replay.is_none()).count(),
    };
    write(
        fleet,
        Op::RecordReplay {
            id: id.into(),
            replay: serde_json::to_value(&summary)?,
        },
    )?;
    Ok(summary)
}

/// The latest run of the proposal's workflow on a task one of its lessons was
/// recorded against.
fn cited_run(fleet: &FleetStore, proposal: &Proposal) -> Result<Uuid> {
    let tasks = fleet.read(|conn| {
        let mut tasks = Vec::new();
        for lesson in &proposal.lessons {
            let lesson = Uuid::parse_str(lesson)?;
            let node: Option<Vec<u8>> = conn
                .query_row(
                    "SELECT node_id FROM improvement_lessons WHERE id = ?1",
                    [lesson.as_bytes().as_slice()],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(node) = node {
                tasks.push(Uuid::from_slice(&node)?);
            }
        }
        Ok(tasks)
    })?;
    let runner = super::runner::Runner::new(fleet);
    let mut latest: Option<(i64, Uuid)> = None;
    for task in tasks {
        for run in runner.history(task)? {
            if run.revision.id == proposal.workflow_id
                && latest.is_none_or(|(at, _)| run.started_at > at)
            {
                latest = Some((run.started_at, run.id));
            }
        }
    }
    latest
        .map(|(_, run)| run)
        .context("No recorded run of this workflow on the tasks the lessons name. Run it on a task first.")
}

pub fn decline(fleet: &FleetStore, id: &str) -> Result<()> {
    write(fleet, Op::Decline { id: id.into(), at: now() })
}

/// Called when a revision of `workflow_id` is published: its open proposals
/// are done, linked to that revision.
pub fn published(fleet: &FleetStore, workflow_id: &str, revision: u64) -> Result<()> {
    write(
        fleet,
        Op::Published {
            workflow_id: workflow_id.into(),
            revision,
            at: now(),
        },
    )
}

/// One side of a measurement: the runs of the workflow pinned to a revision.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Cohort {
    pub revision: u64,
    pub runs: u64,
    pub completed_runs: u64,
    /// Distinct tasks the runs were on.
    pub tasks: usize,
    /// The first run's start and the last run's last update, if there are runs.
    pub from: Option<i64>,
    pub to: Option<i64>,
    /// Means per run, over every run (an unfinished run counts at the read time).
    pub mean_visits: Option<f64>,
    /// Re-entered nodes per run: the rework.
    pub mean_revisits: Option<f64>,
    pub mean_elapsed_ms: Option<f64>,
    pub mean_wait_ms: Option<f64>,
    /// Dollars the action adapters reported, per run. Actions that report no
    /// cost add nothing, so this is a floor, not the total spend.
    pub mean_cost_dollars: Option<f64>,
}

/// A published proposal measured against its cohort: the runs on the revision
/// it was published as, next to the runs on the revision it was based on.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Measurement {
    pub proposal: String,
    pub workflow_id: String,
    pub before: Cohort,
    pub after: Cohort,
    /// Other changes to the same workflow made while either cohort ran, that
    /// might also explain a difference: published proposals and revisions in
    /// between, described.
    pub concurrent: Vec<String>,
}

impl Measurement {
    /// What it can and cannot say, in words: the sizes and windows come first.
    pub fn summary(&self) -> String {
        let side = |name: &str, c: &Cohort| {
            format!("{name}: revision {} ({} run(s) on {} task(s){})", c.revision, c.runs, c.tasks, window(c))
        };
        let mut parts = vec![side("Before", &self.before), side("After", &self.after)];
        for (label, b, a, scale, unit) in [
            ("revisits per run", self.before.mean_revisits, self.after.mean_revisits, 1.0, ""),
            ("visits per run", self.before.mean_visits, self.after.mean_visits, 1.0, ""),
            ("minutes per run", self.before.mean_elapsed_ms, self.after.mean_elapsed_ms, 60_000.0, ""),
            ("waiting minutes per run", self.before.mean_wait_ms, self.after.mean_wait_ms, 60_000.0, ""),
            ("reported cost per run", self.before.mean_cost_dollars, self.after.mean_cost_dollars, 1.0, "$"),
        ] {
            match (b, a) {
                (Some(b), Some(a)) => parts.push(format!("{label}: {unit}{:.2} before, {unit}{:.2} after", b / scale, a / scale)),
                _ => parts.push(format!("{label}: not comparable, a side has no runs")),
            }
        }
        if !self.concurrent.is_empty() {
            parts.push(format!("Other changes to read it against: {}", self.concurrent.join("; ")));
        }
        parts.join("\n")
    }
}

fn window(c: &Cohort) -> String {
    match (c.from, c.to) {
        (Some(from), Some(to)) => format!(", {} to {}", super::super::super::self_improvement::detail::when(from), super::super::super::self_improvement::detail::when(to)),
        _ => String::new(),
    }
}

/// Measure a published proposal: its cohort is the runs of its workflow on the
/// revision it was published as, compared with the runs on the revision it was
/// based on, each side with its size and window, and the other changes made
/// meanwhile. Deterministic: counts and means over what the runs recorded; no
/// model, and an open or declined proposal is refused.
pub fn measure(fleet: &FleetStore, id: &str) -> Result<Measurement> {
    let proposal = get(fleet, id)?.context("Proposal not found.")?;
    ensure!(proposal.status == "published", "Only a published proposal can be measured: this one is {}.", proposal.status);
    let after_revision = proposal.published_revision.context("The proposal is published but names no revision.")?;
    let tasks: Vec<Uuid> = fleet.read(|conn| {
        let mut statement = conn.prepare("SELECT DISTINCT node_id FROM workflow_runs WHERE workflow_id = ?1")?;
        let rows = statement
            .query_map([&proposal.workflow_id], |row| row.get::<_, Vec<u8>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(|blob| Ok(Uuid::from_slice(&blob)?)).collect()
    })?;
    let runner = super::runner::Runner::new(fleet);
    let mut runs = Vec::new();
    let mut by_task = Vec::new();
    for task in tasks {
        for run in runner.history(task)? {
            if run.revision.id == proposal.workflow_id {
                runs.push(run);
            }
        }
        by_task.push((task, super::metrics::for_task(fleet, task)?));
    }
    let cohort = |revision: u64| -> Cohort {
        let mine: Vec<_> = runs.iter().filter(|run| run.revision.number == revision).collect();
        let mut totals = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
        let mut tasks_on = std::collections::BTreeSet::new();
        for (task, per_revision) in &by_task {
            for m in per_revision.iter().filter(|m| m.revision.id == proposal.workflow_id && m.revision.number == revision) {
                tasks_on.insert(*task);
                totals = (
                    totals.0 + m.visits,
                    totals.1 + m.revisits,
                    totals.2 + m.elapsed_ms,
                    totals.3 + m.wait_ms,
                    totals.4 + m.cost_micros,
                    totals.5 + m.completed_runs,
                );
            }
        }
        let n = mine.len() as f64;
        let mean = |total: u64| (!mine.is_empty()).then(|| total as f64 / n);
        Cohort {
            revision,
            runs: mine.len() as u64,
            completed_runs: totals.5,
            tasks: tasks_on.len(),
            from: mine.iter().map(|run| run.started_at).min(),
            to: mine.iter().map(|run| run.updated_at).max(),
            mean_visits: mean(totals.0),
            mean_revisits: mean(totals.1),
            mean_elapsed_ms: mean(totals.2),
            mean_wait_ms: mean(totals.3),
            mean_cost_dollars: mean(totals.4).map(|micros| micros / 1_000_000.0),
        }
    };
    let (before, after) = (cohort(proposal.base_revision), cohort(after_revision));
    let start = [before.from, after.from].into_iter().flatten().min();
    let end = [before.to, after.to].into_iter().flatten().max();
    let mut concurrent = Vec::new();
    for other in list(fleet, Some(&proposal.workflow_id))? {
        if other.id == proposal.id || other.status != "published" {
            continue;
        }
        let in_window = other.closed_at.is_some_and(|at| start.is_some_and(|s| at >= s) && end.is_some_and(|e| at <= e));
        if in_window {
            concurrent.push(format!(
                "proposal \"{}\" was published as revision {} within the window",
                other.reason.lines().next().unwrap_or_default(),
                other.published_revision.unwrap_or_default()
            ));
        }
    }
    if after_revision > proposal.base_revision + 1 {
        concurrent.push(format!(
            "revisions {} to {} were published between the base and this one",
            proposal.base_revision + 1,
            after_revision - 1
        ));
    }
    Ok(Measurement { proposal: proposal.id, workflow_id: proposal.workflow_id, before, after, concurrent })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        interview::test_support::fixture,
        lifecycle::workflow::builtin::review_workflow,
    };
    use tod_store::lessons::Op as LessonOp;

    fn lesson(fixture: &crate::interview::test_support::Fixture, target: &str) -> Uuid {
        let result = fixture.user(InterviewCommand::Lessons(LessonOp::Add {
            node: fixture.node,
            text: "The review prompt missed the stale commit.".into(),
            category: None,
            target: target.into(),
        }));
        serde_json::from_value(result["id"].clone()).unwrap()
    }

    #[test]
    fn a_proposal_is_linked_to_its_lessons_draft_and_published_revision() {
        let fixture = fixture();
        let catalog = Catalog::new(&fixture.fleet);
        let draft = catalog.create("Review and fix", review_workflow()).unwrap();
        let id = draft.definition.revision.id.clone();
        let lesson = lesson(&fixture, &format!("workflow:{id}/review"));
        let error = propose(&fixture.fleet, &id, &[lesson], "Tighten review", &[]).unwrap_err();
        assert!(format!("{error:#}").contains("Publish a revision first"), "{error:#}");
        let published = catalog.publish(&id, draft.generation).unwrap();
        let base = published.definition.revision.number;
        let proposal = propose(&fixture.fleet, &id, &[lesson], "Tighten review", &[]).unwrap();
        assert_eq!(proposal.status, "open");
        assert_eq!(proposal.base_revision, base);
        assert_eq!(proposal.lessons, vec![lesson.to_string()]);
        assert_eq!(proposal.affects, vec![id.clone()]);
        // Unknown lessons, empty reasons and unknown workflows are refused.
        assert!(propose(&fixture.fleet, &id, &[Uuid::new_v4()], "x", &[]).is_err());
        assert!(propose(&fixture.fleet, &id, &[lesson], " ", &[]).is_err());
        assert!(propose(&fixture.fleet, &id, &[lesson], "x", &["nope".into()]).is_err());
        let found = candidates(&fixture.fleet, &id).unwrap();
        assert_eq!(found.iter().map(|c| c.id).collect::<Vec<_>>(), vec![lesson]);
        // Publishing closes it, linked to the new revision.
        let draft = catalog.draft(&id).unwrap().unwrap();
        let next = catalog.publish(&id, draft.generation).unwrap();
        published_after(&fixture, &id, next.definition.revision.number);
        let closed = get(&fixture.fleet, &proposal.id).unwrap().unwrap();
        assert_eq!(closed.status, "published");
        assert_eq!(closed.published_revision, Some(next.definition.revision.number));
        assert!(decline(&fixture.fleet, &proposal.id).is_err());
    }

    fn published_after(fixture: &crate::interview::test_support::Fixture, id: &str, revision: u64) {
        published(&fixture.fleet, id, revision).unwrap();
    }

    #[test]
    fn a_proposal_can_be_declined_once() {
        let fixture = fixture();
        let catalog = Catalog::new(&fixture.fleet);
        let draft = catalog.create("Review and fix", review_workflow()).unwrap();
        let id = draft.definition.revision.id.clone();
        catalog.publish(&id, draft.generation).unwrap();
        let lesson = lesson(&fixture, "workflow:other/review");
        let proposal = propose(&fixture.fleet, &id, &[lesson], "Because", &[]).unwrap();
        decline(&fixture.fleet, &proposal.id).unwrap();
        assert_eq!(list(&fixture.fleet, Some(&id)).unwrap()[0].status, "declined");
        assert!(decline(&fixture.fleet, &proposal.id).is_err());
    }

    #[test]
    fn a_published_proposal_is_measured_against_the_runs_on_its_base_revision() {
        let fixture = fixture();
        let catalog = Catalog::new(&fixture.fleet);
        let draft = catalog.create("Review and fix", review_workflow()).unwrap();
        let id = draft.definition.revision.id.clone();
        let base = catalog.publish(&id, draft.generation).unwrap().definition.revision;
        let lesson = lesson(&fixture, &format!("workflow:{id}/review"));
        let proposal = propose(&fixture.fleet, &id, &[lesson], "Tighten review", &[]).unwrap();
        let error = measure(&fixture.fleet, &proposal.id).unwrap_err();
        assert!(format!("{error:#}").contains("Only a published proposal"), "{error:#}");
        // Two runs on the base revision, then the proposal's revision, then one run on it.
        let runner = crate::lifecycle::workflow::runner::Runner::new(&fixture.fleet);
        for _ in 0..2 {
            let run = runner.assign(fixture.node, &base, 10).unwrap();
            runner.cancel(&run).unwrap();
        }
        let draft = catalog.draft(&id).unwrap().unwrap();
        let next = catalog.publish(&id, draft.generation).unwrap().definition.revision;
        published(&fixture.fleet, &id, next.number).unwrap();
        let run = runner.assign(fixture.node, &next, 10).unwrap();
        runner.cancel(&run).unwrap();
        let measured = measure(&fixture.fleet, &proposal.id).unwrap();
        assert_eq!((measured.before.revision, measured.before.runs, measured.before.tasks), (base.number, 2, 1));
        assert_eq!((measured.after.revision, measured.after.runs, measured.after.tasks), (next.number, 1, 1));
        assert!(measured.before.from.is_some() && measured.after.to.is_some(), "each side names its window");
        assert!(measured.concurrent.is_empty(), "{:?}", measured.concurrent);
        let summary = measured.summary();
        assert!(summary.contains("2 run(s) on 1 task(s)") && summary.contains("1 run(s) on 1 task(s)"), "{summary}");
        // A proposal whose revision nobody ran yet says so rather than inventing a figure.
        let other = lesson_proposal(&fixture, &catalog, &id);
        let measured = measure(&fixture.fleet, &other).unwrap();
        assert_eq!(measured.after.runs, 0);
        assert!(measured.summary().contains("not comparable"));
    }

    fn lesson_proposal(
        fixture: &crate::interview::test_support::Fixture,
        catalog: &Catalog<'_>,
        id: &str,
    ) -> String {
        let lesson = lesson(fixture, &format!("workflow:{id}/review"));
        let proposal = propose(&fixture.fleet, id, &[lesson], "Second change", &[]).unwrap();
        let draft = catalog.draft(id).unwrap().unwrap();
        let next = catalog.publish(id, draft.generation).unwrap().definition.revision;
        published(&fixture.fleet, id, next.number).unwrap();
        proposal.id
    }
}
