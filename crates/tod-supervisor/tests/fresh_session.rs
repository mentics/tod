//! The app's request for a new session (`FRESH_SESSION_REQUEST_FILE`, left in
//! the supervisor's state directory) is taken when the supervisor wakes: the
//! file is deleted and the autopilot is told (`Autopilot::new` then starts a
//! conversation of its own: see `tod_core::autopilot` tests).

mod common;

use common::{Temp, app_database, budget, config, in_the_cloud, seed, serve, workspace_with_origin};
use tod_store::fleet::FleetStore;
use tod_supervisor::orchestrator::Orchestrator;
use tod_supervisor::{Woke, wake};

#[test]
fn a_requested_new_session_is_taken_once_and_runs_despite_a_pending_wait() {
    let tmp = Temp::new("fresh");
    let base = tmp.0.clone();

    let orch_url = serve(&base);
    let app = base.join("app");
    let node = app_database(&app, |_, node| in_the_cloud(&app, node));
    seed(&orch_url, &app, &base.join("snap.db"));
    let orchestrator = Orchestrator::new(orch_url.clone(), "alice", node.to_string());

    workspace_with_origin(&base, false);
    let state_dir = base.join("supervisor");
    let request = state_dir.join(tod_core::autopilot::FRESH_SESSION_REQUEST_FILE);
    let big = || {
        let mut c = config(&orchestrator, node, &base);
        c.budget = budget(10);
        c
    };

    let woke = wake(config(&orchestrator, node, &base)).unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "first wake: {woke:?}");

    // Scenario: a request despite a pending wait. A wait the last run recorded
    // (a pull request to be marked ready, say) does not stop a run the user
    // asked for: the request cancels it, and the run works instead of stopping
    // at its first step.
    // The run left a wait an hour out, as `pr_draft` does for the review.
    let wait = {
        let local = FleetStore::open(&state_dir).unwrap();
        local
            .interview(
                "test",
                tod_store::interview::InterviewCommand::RecordWait {
                    node_id: node,
                    wait: tod_store::waits::NewWait::event("github:pr:1:ready_for_review", now_ms() + 3_600_000),
                },
            )
            .unwrap();
        local.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(node)).unwrap()[0].id
    };

    std::fs::write(&request, b"").unwrap();
    let woke = wake(big()).unwrap();
    match &woke {
        Woke::Ran(tod_core::autopilot::Outcome::Stopped { reason }) => {
            assert!(!reason.starts_with("waiting:"), "request with a pending wait: stopped on the old wait: {reason}")
        }
        Woke::Ran(_) => {}
        other => panic!("request with a pending wait: {other:?}"),
    }
    assert!(!request.exists(), "request with a pending wait: the request was taken");
    {
        let local = FleetStore::open(&state_dir).unwrap();
        let state = local
            .read(|conn| Ok(tod_store::waits::WaitRepo::new(conn).get(wait)?.unwrap().state))
            .unwrap();
        assert_eq!(state, tod_store::waits::WAIT_CANCELLED, "request with a pending wait");
    }
    // Taken once: a wake with no new request leaves nothing to take.
    let woke = wake(config(&orchestrator, node, &base)).unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "after the request with a wait: {woke:?}");
    assert!(!request.exists(), "after the request with a wait: no new session asked");

    // Scenario: a request with no wait. The app's request arrives while it sleeps.
    {
        let local = FleetStore::open(&state_dir).unwrap();
        let pending = local.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(node)).unwrap();
        assert!(pending.is_empty(), "request with no wait, precondition: {pending:?}");
    }
    std::fs::write(&request, b"").unwrap();
    let woke = wake(big()).unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "request with no wait: {woke:?}");
    assert!(!request.exists(), "request with no wait: the request was taken");
    // Taken once: a wake with no new request leaves nothing to take.
    let woke = wake(config(&orchestrator, node, &base)).unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "after the request with no wait: {woke:?}");
    assert!(!request.exists(), "after the request with no wait: no new session asked");
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}
