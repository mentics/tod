//! The daemon's pass that checks what a changed tag means for the tasks
//! carrying it (`doc/redesign/tags-and-relationships.md`; the detection and
//! the answers are `tod_store::tag_checks`, the session is
//! `crate::conversation::tag_change`).
//!
//! A task reads its tags live, so there is nothing to push when one changes.
//! This pass finds each task past `planning` (and not `done`) whose tags differ
//! from what it last checked, deterministically, and runs ONE small model
//! session for it. The session's answer brings the task's recorded tags up to
//! date, so a change is checked once per task. A task a runner is working on
//! this moment is left for the next pass (the session may move it); a check
//! that fails is recorded in the task's Activity and tried again after a gap.

use crate::conversation::{AgentAccess, ConversationConfig};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::Mutex;
use tod_store::conversation::{Focus, ProtocolKind};
use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::tag_checks::{self, Op};
use uuid::Uuid;

/// How long after a failed check the same task is tried again.
pub const RETRY_AFTER_MS: i64 = 30 * 60 * 1000;

/// The most checks one pass runs.
const PER_PASS: usize = 20;

static FAILED_AT: Mutex<Option<HashMap<Uuid, i64>>> = Mutex::new(None);

fn retry_due(node: Uuid, now: i64) -> bool {
    let guard = FAILED_AT.lock().expect("tag check retry map");
    guard.as_ref().and_then(|m| m.get(&node)).is_none_or(|at| now - at >= RETRY_AFTER_MS)
}

fn note_failure(node: Uuid, now: i64) {
    FAILED_AT.lock().expect("tag check retry map").get_or_insert_with(HashMap::new).insert(node, now);
}

fn clear_failure(node: Uuid) {
    if let Some(map) = FAILED_AT.lock().expect("tag check retry map").as_mut() {
        map.remove(&node);
    }
}

/// The nodes owed a check now: their tags changed since they last checked,
/// no run is working on them, and a failed check's gap has passed.
pub fn due(fleet: &FleetStore, now: i64) -> Result<Vec<Uuid>> {
    let owed = fleet.read(tag_checks::all_owed)?;
    let mut out = Vec::new();
    for (node, _) in owed {
        let leases = fleet.read(|conn| tod_store::activity::ActivityRepo::new(conn).list_for_nodes(&[node]))?;
        if leases.iter().any(|l| l.is_lifecycle() && l.is_live(now)) || !retry_due(node, now) {
            continue;
        }
        out.push(node);
    }
    Ok(out)
}

/// Run the check for each due node, one session at a time. Returns how many
/// were answered. A failure is recorded on that node's Activity and the pass
/// goes on to the next node; it is never dropped.
pub fn pass<A: AgentAccess + ?Sized>(fleet: &FleetStore, config: ConversationConfig, agent: &mut A, now: i64) -> Result<usize> {
    let mut answered = 0;
    for node in due(fleet, now)?.into_iter().take(PER_PASS) {
        match check(fleet, config.clone(), agent, node) {
            Ok(()) => {
                clear_failure(node);
                answered += 1;
            }
            Err(err) => {
                note_failure(node, now);
                tracing::error!(%node, "the tag-change check failed: {err:#}");
                fleet
                    .interview(ACTOR_USER, InterviewCommand::TagCheck(Op::Failed { node, error: format!("{err:#}") }))
                    .map_err(|e| anyhow::anyhow!("could not record the failed tag check of {node}: {e}"))?;
            }
        }
    }
    Ok(answered)
}

/// One node's check: the session, then confirm it answered.
pub fn check<A: AgentAccess + ?Sized>(fleet: &FleetStore, config: ConversationConfig, agent: &mut A, node: Uuid) -> Result<()> {
    crate::conversation::drive_new(
        fleet,
        config,
        agent,
        Focus::Node(node),
        ProtocolKind::TagChange,
        crate::conversation::tag_change::STARTER,
    )?;
    if fleet.read(|conn| tag_checks::owed(conn, node))?.is_some() {
        anyhow::bail!("the check ended without recording an answer (`tod-cli tagcheck answer`)");
    }
    Ok(())
}
