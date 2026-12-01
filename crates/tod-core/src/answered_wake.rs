//! Waking a cloud supervisor that stopped for the user once the node has been
//! answered or moved (gap 139).
//!
//! The local daemon continues a local run that stopped for a non-request
//! `NeedsHuman` (`run_state::answered_stops`, gap 134). A supervised run is the
//! supervisor's, so only a wake reaches it, and the wakes were scattered: a
//! user's answer through the app or `tod-cli` woke it
//! (`cloud_sync::wake_after_answer`), but a bare state move (the state chip,
//! `tod-cli lifecycle set`, `send_back::apply_move`), an answer recorded by tod
//! or by triage, and any answer whose wake failed (it only warned) did not.
//!
//! The one shared point is the run row: every answer and every move, whoever
//! records it, leaves a stopped supervisor row older than the node's latest
//! answer or stay (`run_state::answered_supervisor_stops`). The daemon's tick
//! wakes each such node ([`wake_with_retries`]); the wake rewrites the row,
//! which ends the match, so a node is woken only while it is actually stopped
//! on something the answer or move resolves (a wake costs a sandbox). A wake
//! that cannot be made after its bounded retries is recorded on the node
//! ([`record_failure`]) as a failed runner the user sees and resumes, never
//! only logged.

use anyhow::Result;
use std::time::Duration;
use tod_store::fleet::FleetStore;
use uuid::Uuid;

/// How many times a wake is tried before the failure is put on the node.
pub const ATTEMPTS: usize = 3;

/// The wait before each retry (after the first attempt, the second).
pub const BACKOFF: [Duration; ATTEMPTS - 1] = [Duration::from_secs(20), Duration::from_secs(60)];

/// Puts a failed wake on the node: its run row says the runner failed, with
/// what failed, so the task panel shows it and offers Resume.
pub fn record_failure(fleet: &FleetStore, node: Uuid, what: &str, err: &anyhow::Error) -> Result<()> {
    let text = format!("{what} failed: {err:#}");
    crate::run_state::record(fleet, node, crate::run_state::runner_failed(&text), "app")?;
    Ok(())
}

/// Runs `wake` up to [`ATTEMPTS`] times, waiting `backoff` between tries
/// (`sleep` is how). Ok on the first success. When every try fails, the
/// failure is recorded on the node and returned.
pub fn wake_with_retries(
    fleet: &FleetStore,
    node: Uuid,
    wake: &mut dyn FnMut() -> Result<()>,
    backoff: &[Duration],
    sleep: &mut dyn FnMut(Duration),
) -> Result<()> {
    let mut last = None;
    for attempt in 0..ATTEMPTS {
        match wake() {
            Ok(()) => return Ok(()),
            Err(err) => {
                tracing::warn!(%node, attempt = attempt + 1, "waking the supervisor after an answer or move failed: {err:#}");
                last = Some(err);
            }
        }
        if attempt + 1 < ATTEMPTS
            && let Some(wait) = backoff.get(attempt)
        {
            sleep(*wait);
        }
    }
    let err = last.expect("at least one attempt");
    let what = format!("waking the node's supervisor after your answer or move, {ATTEMPTS} tries");
    if let Err(rec) = record_failure(fleet, node, &what, &err) {
        return Err(err.context(format!("(and the failure could not be recorded on the node: {rec:#})")));
    }
    Err(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_state::{self, kind};
    use tod_store::interview::InterviewCommand;
    use tod_store::outline::OutlineMutation;
    use tod_store::run_state::{Draft, Phase, RESUMABLE_BY_YOU};

    fn fresh() -> (FleetStore, Uuid, std::path::PathBuf) {
        let root = tod_test_util::scratch_dir("answered-wake");
        let fleet = FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        fleet.writer().flush().unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: None,
                list_id,
                parent_id: None,
                anchor_id: None,
                position: tod_store::outline::CreatePosition::Below,
                title: "N".into(),
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().unwrap();
        let node = fleet.flatten_outline(list_id).unwrap()[0].node.id;
        fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![tod_store::outline::Capability::Lifecycle],
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        (fleet, node, root)
    }

    fn stopped_by_supervisor(fleet: &FleetStore, node: Uuid, reason_kind: &str) {
        let draft = Draft {
            phase: Phase::Stopped,
            reason_kind: reason_kind.into(),
            reason_text: "refused a third send-back".into(),
            resumable_by: RESUMABLE_BY_YOU.into(),
        };
        run_state::record(fleet, node, draft, "supervisor:node-1").unwrap();
    }

    fn answer(fleet: &FleetStore, node: Uuid, who: &str) {
        let asked = fleet
            .interview(
                "agent",
                InterviewCommand::AskDecision {
                    node_id: node,
                    conversation_id: None,
                    protocol: Some(tod_store::send_back::LOOP_PROTOCOL.into()),
                    decision: tod_store::decisions::NewDecision {
                        question: "Send it back anyway?".into(),
                        options: vec!["Send it back anyway".into(), "Keep it here".into()],
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        let decision_id: Uuid = asked["id"].as_str().unwrap().parse().unwrap();
        std::thread::sleep(Duration::from_millis(5));
        fleet.interview(who, InterviewCommand::AnswerDecision { decision_id, option: Some(1), text: None }).unwrap();
        fleet.reload_if_stale().unwrap();
    }

    fn owed(fleet: &FleetStore, node: Uuid) -> bool {
        run_state::answered_supervisor_stops(fleet).unwrap().iter().any(|s| s.node == node)
    }

    /// (2) An answer whoever records it (the user, tod, triage) leaves the
    /// supervisor's stopped row owed a wake; one given before the stop, a
    /// stop that is the user's own pause, and a local row do not.
    #[test]
    fn every_answer_leaves_a_supervisors_stopped_row_owed_a_wake() {
        for who in ["user", "tod", "triage", "shepherd:s1"] {
            let (fleet, node, _root) = fresh();
            stopped_by_supervisor(&fleet, node, kind::SEND_BACK_LOOP);
            assert!(!owed(&fleet, node), "{who}: nothing answered yet");
            answer(&fleet, node, who);
            assert!(owed(&fleet, node), "{who}: answered after the stop");
            // A wake that reaches the supervisor rewrites the row: not owed.
            run_state::record(&fleet, node, run_state::sending_now("starting"), "app").unwrap();
            assert!(!owed(&fleet, node), "{who}: woken");
        }
        let (fleet, node, _root) = fresh();
        answer(&fleet, node, "user");
        std::thread::sleep(Duration::from_millis(5));
        stopped_by_supervisor(&fleet, node, kind::SEND_BACK_LOOP);
        assert!(!owed(&fleet, node), "answered before the stop");

        let (fleet, node, _root) = fresh();
        stopped_by_supervisor(&fleet, node, kind::PAUSED);
        answer(&fleet, node, "user");
        assert!(!owed(&fleet, node), "the user's pause is theirs");

        let (fleet, node, _root) = fresh();
        let draft = Draft {
            phase: Phase::Stopped,
            reason_kind: kind::SEND_BACK_LOOP.into(),
            reason_text: "x".into(),
            resumable_by: RESUMABLE_BY_YOU.into(),
        };
        run_state::record(&fleet, node, draft, run_state::LOCAL_WRITER).unwrap();
        answer(&fleet, node, "user");
        assert!(!owed(&fleet, node), "a local row is the daemon's own");
        assert_eq!(run_state::answered_stops(&fleet).unwrap().len(), 1);
    }

    /// (1) A bare move of the node (no answer at all) leaves the row owed.
    #[test]
    fn a_bare_state_move_leaves_a_supervisors_stopped_row_owed_a_wake() {
        let (fleet, node, _root) = fresh();
        crate::lifecycle::set_lifecycle(&fleet, node, "active").unwrap();
        fleet.writer().flush().unwrap();
        stopped_by_supervisor(&fleet, node, kind::NO_PROGRESS);
        fleet.reload_if_stale().unwrap();
        assert!(!owed(&fleet, node));
        std::thread::sleep(Duration::from_millis(5));
        crate::lifecycle::set_lifecycle(&fleet, node, "verifying").unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().unwrap();
        assert!(owed(&fleet, node), "moved after the stop");
    }

    /// (3) A wake that keeps failing is retried a bounded number of times and
    /// then recorded on the node, where the user sees it; a success on a later
    /// try records nothing.
    #[test]
    fn a_failed_wake_is_retried_then_put_on_the_node() {
        let (fleet, node, _root) = fresh();
        stopped_by_supervisor(&fleet, node, kind::SEND_BACK_LOOP);
        let mut tries = 0;
        let mut slept = Vec::new();
        let err = wake_with_retries(
            &fleet,
            node,
            &mut || {
                tries += 1;
                Err(anyhow::anyhow!("blaxel unreachable"))
            },
            &BACKOFF,
            &mut |d| slept.push(d),
        )
        .unwrap_err();
        assert_eq!(tries, ATTEMPTS);
        assert_eq!(slept, BACKOFF.to_vec());
        assert!(format!("{err:#}").contains("blaxel unreachable"));
        fleet.reload_if_stale().unwrap();
        let row = fleet.read(|c| tod_store::run_state::get(c, node)).unwrap().unwrap();
        assert_eq!(row.reason_kind, kind::FAILED, "{row:?}");
        assert!(row.reason_text.contains("blaxel unreachable"), "{row:?}");
        assert!(!owed(&fleet, node), "the failure is the user's now, not retried forever");

        let (fleet, node, _root) = fresh();
        stopped_by_supervisor(&fleet, node, kind::SEND_BACK_LOOP);
        let mut tries = 0;
        wake_with_retries(
            &fleet,
            node,
            &mut || {
                tries += 1;
                if tries < 2 { Err(anyhow::anyhow!("flaky")) } else { Ok(()) }
            },
            &BACKOFF,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(tries, 2);
        let row = fleet.read(|c| tod_store::run_state::get(c, node)).unwrap().unwrap();
        assert_eq!(row.reason_kind, kind::SEND_BACK_LOOP, "nothing recorded on success");
    }
}
