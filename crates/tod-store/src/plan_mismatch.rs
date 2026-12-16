//! The request a node files when its only plan steps belong to a phase after
//! the node's own state (ENG-2506: a node in `active` whose nine steps were
//! all phase `released`, so "implement the plan" found nothing and the run
//! stopped `no_plan` with nothing anybody could answer).
//!
//! The autopilot's two `no_plan` stops file it ([`mismatch`]): one pending request (protocol [`PROTOCOL`]) naming the mismatch, with
//! two options:
//!
//! - [`RETARGET`]: the steps are implementation work after all. Answering it
//!   moves every step that is not due by the node's state to `active`.
//! - [`KEEP`]: leave the plan; the user moves the node or edits the steps.

use crate::decisions::{DecisionRepo, NewDecision, REASON_OTHER};
use crate::outline::repos::plan_steps::{PHASE_ACTIVE, PlanStep, due_by};
use crate::outline::repos::{NodeRepo, PlanStepRepo};
use anyhow::{Result, bail};
use rusqlite::Connection;
use uuid::Uuid;

pub const PROTOCOL: &str = "plan_phase_mismatch";
pub const RETARGET: &str = "Treat these steps as implementation work (make them active)";
pub const KEEP: &str = "Leave the plan; I will move the node or fix the steps";

/// The node's plan steps that are not due by `state`, when it has none that
/// are (so the plan is not empty but waits wholly on a later phase).
pub fn later_phase_steps(conn: &Connection, node: Uuid, state: &str) -> Result<Vec<PlanStep>> {
    let steps = PlanStepRepo::new(conn).list_for_node(node)?;
    if steps.iter().any(|s| s.due_by(state)) {
        return Ok(Vec::new());
    }
    Ok(steps.into_iter().filter(|s| !due_by(&s.phase, state)).collect())
}

/// Whether one of these requests is open on the node.
pub fn is_open(conn: &Connection, node: Uuid) -> Result<bool> {
    Ok(DecisionRepo::new(conn)
        .list_open_for_node(node)?
        .iter()
        .any(|d| d.protocol.as_deref() == Some(PROTOCOL)))
}

/// The mismatch, when the node's steps all belong to a later phase than
/// `state`: the later phases they are in, and the request that names it.
/// `None` when this is not that situation.
pub fn mismatch(conn: &Connection, node: Uuid, state: &str) -> Result<Option<(Vec<String>, NewDecision)>> {
    let steps = later_phase_steps(conn, node, state)?;
    if steps.is_empty() {
        return Ok(None);
    }
    let mut phases: Vec<String> = Vec::new();
    for s in &steps {
        if !phases.contains(&s.phase) {
            phases.push(s.phase.clone());
        }
    }
    let listed: String = steps.iter().take(10).map(|s| format!("\n- ({}) {}", s.phase, s.body)).collect();
    let question = format!(
        "This task is in `{state}`, and all {} of its plan steps belong to a later phase ({}), so there is \
         nothing for `{state}` to implement and the run cannot go on:{listed}\n\n\
         Make the steps implementation work (tod moves them to `active`), or leave the plan and move the \
         node or edit the steps yourself?",
        steps.len(),
        phases.join(", "),
    );
    let decision = NewDecision {
        question,
        options: vec![RETARGET.to_string(), KEEP.to_string()],
        reason: REASON_OTHER.to_string(),
        ..Default::default()
    };
    Ok(Some((phases, decision)))
}

/// What answering does: option 1 moves the steps that wait on a later phase
/// to `active`. A step is moved only once nothing it depends on, or that
/// depends on it, would then wait on later work, so the steps go in as many
/// passes as it takes; any left over is an error naming it.
pub(crate) fn on_answer(conn: &Connection, node: Uuid, option: Option<i64>) -> Result<()> {
    if option != Some(1) {
        return Ok(());
    }
    let Some(state) = NodeRepo::new(conn).get_lifecycle(node)? else { return Ok(()) };
    let repo = PlanStepRepo::new(conn);
    let mut left = later_phase_steps(conn, node, &state)?;
    while !left.is_empty() {
        let before = left.len();
        let mut stuck = Vec::new();
        let mut last_err = None;
        for step in left {
            if let Err(e) = repo.set_phase(step.id, PHASE_ACTIVE) {
                last_err = Some(e);
                stuck.push(step);
            }
        }
        if stuck.len() == before {
            bail!("could not make the plan steps active: {}", last_err.unwrap());
        }
        left = stuck;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::schema;

    fn setup(state: &str, phases: &[&str]) -> (Connection, Uuid) {
        let dir = tod_test_util::scratch_dir(format!("tod-plan-mismatch-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(node, "n", "N").unwrap();
        NodeRepo::new(&conn).set_lifecycle(node, state).unwrap();
        let steps = PlanStepRepo::new(&conn);
        for (i, phase) in phases.iter().enumerate() {
            let id = Uuid::new_v4();
            steps.insert_at(id, node, i, &format!("step {i}")).unwrap();
            conn.execute(
                "UPDATE node_plan_steps SET phase = ?1 WHERE id = ?2",
                rusqlite::params![phase, crate::outline::uuid_blob::uuid_to_blob(id)],
            )
            .unwrap();
        }
        (conn, node)
    }

    #[test]
    fn only_a_plan_wholly_in_a_later_phase_is_a_mismatch() {
        let (conn, node) = setup("active", &["active", "released"]);
        assert!(mismatch(&conn, node, "active").unwrap().is_none());
        let (conn, node) = setup("active", &[]);
        assert!(mismatch(&conn, node, "active").unwrap().is_none());
        let (conn, node) = setup("active", &["merged", "released"]);
        let (phases, decision) = mismatch(&conn, node, "active").unwrap().unwrap();
        assert_eq!(phases, ["merged", "released"]);
        assert_eq!(decision.options, [RETARGET, KEEP]);
        assert!(decision.question.contains("all 2 of its plan steps"), "{}", decision.question);
    }

    #[test]
    fn making_the_steps_active_moves_them_all_even_when_they_depend_on_each_other() {
        let (conn, node) = setup("active", &["released", "released"]);
        let steps = PlanStepRepo::new(&conn).list_for_node(node).unwrap();
        PlanStepRepo::new(&conn).add_dependency(steps[1].id, steps[0].id).unwrap();
        let (_, decision) = mismatch(&conn, node, "active").unwrap().unwrap();
        let id = DecisionRepo::new(&conn).create(node, None, Some(PROTOCOL), &decision).unwrap().id;
        DecisionRepo::new(&conn).answer(id, Some(1), None, "user").unwrap();
        let phases: Vec<_> = PlanStepRepo::new(&conn).list_for_node(node).unwrap().into_iter().map(|s| s.phase).collect();
        assert_eq!(phases, ["active", "active"]);
        assert!(mismatch(&conn, node, "active").unwrap().is_none());
    }

    #[test]
    fn keeping_the_plan_changes_nothing() {
        let (conn, node) = setup("active", &["released"]);
        let (_, decision) = mismatch(&conn, node, "active").unwrap().unwrap();
        let id = DecisionRepo::new(&conn).create(node, None, Some(PROTOCOL), &decision).unwrap().id;
        DecisionRepo::new(&conn).answer(id, Some(2), None, "user").unwrap();
        assert_eq!(PlanStepRepo::new(&conn).list_for_node(node).unwrap()[0].phase, "released");
    }
}
