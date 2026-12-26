//! The user's answers to the questions the supervisor and the watchdog ask
//! (`tod_core::stop_questions`) take effect on the next wake.

mod common;

use common::{Temp, fake_relay, seed, serve, workspace_with_origin};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tod_core::autopilot::{Budget, Outcome};
use tod_core::stop_questions;
use tod_store::decisions::{DecisionRepo, NewDecision};
use tod_store::fleet::FleetStore;
use tod_supervisor::hold::RelayHolder;
use tod_supervisor::orchestrator::Orchestrator;
use tod_supervisor::{Woke, wake};
use uuid::Uuid;

/// The shared node, with where its repository is on the user's machine (the
/// supervisor points its copy at its own checkout).
fn app_database(root: &Path) -> Uuid {
    common::app_database(root, |fleet, node| {
        fleet
            .enqueue(tod_store::fleet::FleetMutation::UpdateTaskRepo {
                id: node.to_string(),
                repo: Some("C:/Users/someone/src/repo".into()),
            })
            .unwrap();
    })
}

fn count(db: &Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.busy_timeout(Duration::from_secs(10)).unwrap();
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

struct Setup {
    _tmp: Temp,
    base: PathBuf,
    node: Uuid,
    orchestrator: Orchestrator,
    workspace: PathBuf,
    remote_db: PathBuf,
}

fn setup(name: &str) -> Setup {
    let tmp = Temp::new(name);
    let base = tmp.0.clone();
    let orch_url = serve(&base);
    let app = base.join("app");
    let node = app_database(&app);
    seed(&orch_url, &app, &base.join("snap.db"));
    let orchestrator = Orchestrator::new(orch_url, "alice", node.to_string());
    workspace_with_origin(&base, true);
    let workspace = base.join("workspace");
    let remote_db = base.join("orchestrator").join("users").join("alice").join("tod.db");
    Setup { _tmp: tmp, base, node, orchestrator, workspace, remote_db }
}

fn wake_once(s: &Setup, relay: String, max_sessions: u32) -> Woke {
    let mut config = common::config(&s.orchestrator, s.node, &s.base);
    config.workspace = s.workspace.clone();
    config.holder = Arc::new(RelayHolder::new(relay));
    config.budget = common::budget(max_sessions);
    wake(config).unwrap()
}

/// Answers the node's latest stop question on the orchestrator's store, as
/// the app's answer would arrive there by sync.
fn answer(s: &Setup, option: i64) {
    let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
    conn.busy_timeout(Duration::from_secs(10)).unwrap();
    let latest = stop_questions::latest(&conn, s.node).unwrap().expect("a stop question");
    DecisionRepo::new(&conn).answer(latest.decision, Some(option), None, "user").unwrap();
}

/// A request row the app wrote (as sync delivers it to the orchestrator).
fn request(s: &Setup, kind: &str) -> Uuid {
    let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
    conn.busy_timeout(Duration::from_secs(10)).unwrap();
    tod_store::node_requests::record(&conn, s.node, kind, "app", 1).unwrap()
}

/// `(consumed_at set, consumed_by)` of a request, read from the orchestrator.
fn consumption(s: &Setup, id: Uuid) -> (bool, Option<String>) {
    let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
    conn.busy_timeout(Duration::from_secs(10)).unwrap();
    let row = tod_store::node_requests::list_for_node(&conn, s.node)
        .unwrap()
        .into_iter()
        .find(|r| r.id == id)
        .unwrap();
    (row.consumed_at.is_some(), row.consumed_by)
}

/// Marks every pending request consumed, as the step that follows must start
/// with none.
fn clear_requests(s: &Setup) {
    let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
    conn.busy_timeout(Duration::from_secs(10)).unwrap();
    for row in tod_store::node_requests::pending_for_node(&conn, s.node).unwrap() {
        tod_store::node_requests::consume(&conn, row.id, "test", 2).unwrap();
    }
    assert!(tod_store::node_requests::pending_for_node(&conn, s.node).unwrap().is_empty());
}

/// The node's latest stop question is still unanswered.
fn pending_question(s: &Setup) -> bool {
    let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
    conn.busy_timeout(Duration::from_secs(10)).unwrap();
    stop_questions::latest(&conn, s.node).unwrap().is_some_and(|l| l.answer == stop_questions::Answer::Pending)
}

fn turns(s: &Setup) -> i64 {
    count(&s.remote_db, "SELECT COUNT(*) FROM conversation_turns")
}

/// A spent budget asks once; "Keep going" grants another, and so does a plain
/// wake of "Check now" once the question has been answered.
#[test]
fn keep_going_after_the_budget_grants_another() {
    let s = setup("budget");
    // Scenario: the budget is spent.
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(Outcome::BudgetExhausted { .. })), "spent: {woke:?}");
    let latest = {
        let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
        stop_questions::latest(&conn, s.node).unwrap().expect("spent: asked")
    };
    assert_eq!(latest.kind, stop_questions::BUDGET, "spent");
    assert_eq!(latest.answer, stop_questions::Answer::Pending, "spent");
    // The question says what was spent and what each answer does, and the
    // beat the wake left says why it stopped.
    let (question, beat) = {
        let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
        let question: String = conn.query_row("SELECT question FROM decisions", [], |r| r.get(0)).unwrap();
        (question, tod_store::cloud_activity::get(&conn, s.node).unwrap().unwrap())
    };
    assert!(
        question.starts_with("Used 1 of 1 sessions in ")
            && question.contains("Keep going gives it 1 more sessions in ")
            && question.contains("Leave it stopped keeps it stopped until you change this answer."),
        "spent: {question}"
    );
    assert!(beat.is_idle() && beat.stopped.as_deref().is_some_and(|r| r.contains("budget is spent")), "spent: {beat:?}");

    // Scenario: unanswered, it stays stopped on the question, and does not ask again.
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(Outcome::BudgetExhausted { .. })), "unanswered: {woke:?}");
    assert_eq!(count(&s.remote_db, "SELECT COUNT(*) FROM decisions"), 1, "unanswered");

    // Scenario: "Keep going", with no request present.
    let before = turns(&s);
    answer(&s, 1); // Keep going
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(_)), "keep going: {woke:?}");
    assert!(turns(&s) > before, "keep going: the wake went on past the first budget");

    // Scenario (gap 139): the wake the app's daemon sends for an answered or
    // moved node is a plain "Check now" (no request to run). A supervisor
    // stopped on a question that was then answered to continue goes on with
    // it, as the local daemon continues an answered stop, and takes the request.
    assert!(pending_question(&s), "check now, precondition: the granted budget is spent and asked about");
    answer(&s, 1); // Keep going
    let id = request(&s, tod_store::node_requests::KIND_CHECK_NOW);
    let before = turns(&s);
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(_)), "check now: {woke:?}");
    assert!(turns(&s) > before, "check now: the node ran");
    assert!(consumption(&s, id).0, "check now: the wake took the request");
}

/// "Check now", Pause and Stop now do not countermand a stop answer; a request
/// to run, written while the supervisor slept, does.
#[test]
fn only_a_request_to_run_supersedes_leave_it_stopped() {
    let s = setup("row-stopped");
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(Outcome::BudgetExhausted { .. })), "spent: {woke:?}");
    answer(&s, 2); // Leave it stopped

    // Scenario: "Check now" does not countermand a stop answer the way a
    // request to run does.
    let id = request(&s, tod_store::node_requests::KIND_CHECK_NOW);
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::LeftStopped(_)), "check now: {woke:?}");
    assert_eq!(consumption(&s, id), (false, None), "check now");
    clear_requests(&s);

    // Scenario: neither pause nor stop-now countermands a stop answer.
    let pause = request(&s, tod_store::node_requests::KIND_PAUSE);
    let stop = request(&s, tod_store::node_requests::KIND_STOP_NOW);
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::LeftStopped(_)), "pause and stop now: {woke:?}");
    assert_eq!((consumption(&s, pause).0, consumption(&s, stop).0), (false, false), "pause and stop now");
    clear_requests(&s);

    // Scenario: a request written while the supervisor was not running is
    // consumed at its next wake, supersedes the older answer to leave the node
    // stopped, and records who took it and when; the next wake has nothing to
    // take.
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::LeftStopped(_)), "keep-going row, precondition: {woke:?}");
    let id = request(&s, tod_store::node_requests::KIND_KEEP_GOING);
    assert_eq!(consumption(&s, id), (false, None), "keep-going row");
    let before = turns(&s);
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(_)), "keep-going row: {woke:?}");
    assert!(turns(&s) > before, "keep-going row: the node ran");
    let (consumed, by) = consumption(&s, id);
    assert!(consumed, "keep-going row: consumed at the wake");
    assert!(by.unwrap().starts_with("supervisor:"), "keep-going row");
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(!matches!(woke, Woke::LeftStopped(_)), "after the keep-going row: {woke:?}");
}

#[test]
fn leave_it_stopped_after_failures_keeps_the_node_stopped() {
    let s = setup("failures");
    // The question a supervisor asks after repeated failures.
    {
        let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
        conn.busy_timeout(Duration::from_secs(10)).unwrap();
        DecisionRepo::new(&conn)
            .create(
                s.node,
                None,
                Some(stop_questions::FAILURES),
                &NewDecision {
                    question: "The agent failed 3 times in a row. Keep going?".into(),
                    options: stop_questions::SUPERVISOR_OPTIONS.iter().map(|o| o.to_string()).collect(),
                    evidence: Vec::new(),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    answer(&s, 2); // Leave it stopped
    let turns = count(&s.remote_db, "SELECT COUNT(*) FROM conversation_turns");
    let (relay, seen) = fake_relay();
    let woke = wake_once(&s, relay, 30);
    assert!(matches!(woke, Woke::LeftStopped(_)), "{woke:?}");
    // The beat it left says so, naming the question and what resumes it.
    {
        let conn = rusqlite::Connection::open(&s.remote_db).unwrap();
        let beat = tod_store::cloud_activity::get(&conn, s.node).unwrap().unwrap();
        let reason = beat.stopped.expect("a wake that left the node stopped left no reason");
        assert!(
            reason.starts_with("left stopped: ") && reason.contains("failing several times") && reason.contains("Leave it stopped"),
            "{reason}"
        );
        let state = tod_store::run_state::get(&conn, s.node).unwrap().expect("no run state left");
        assert_eq!(state.phase, tod_store::run_state::Phase::Stopped);
        assert_eq!(state.reason_kind, tod_core::run_state::kind::LEFT_STOPPED);
        assert_eq!(state.reason_text, reason);
    }
    // Held only while it looked: released before going back to sleep.
    let seen = seen.lock().unwrap().clone();
    assert!(seen.last().is_some_and(|l| l.starts_with("POST /release?reason=supervisor ")), "{seen:?}");
    assert_eq!(count(&s.remote_db, "SELECT COUNT(*) FROM conversation_turns"), turns);
    // And it asked nothing more.
    assert_eq!(count(&s.remote_db, "SELECT COUNT(*) FROM decisions"), 1);
}

#[test]
fn a_request_to_run_overrides_leave_it_stopped_and_is_taken() {
    let s = setup("override");
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(Outcome::BudgetExhausted { .. })), "{woke:?}");
    answer(&s, 2); // Leave it stopped
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::LeftStopped(_)), "{woke:?}");

    // "Run with a new session": the request file.
    let state = s.base.join("supervisor");
    let request = state.join(tod_core::autopilot::FRESH_SESSION_REQUEST_FILE);
    std::fs::write(&request, b"").unwrap();
    let turns = count(&s.remote_db, "SELECT COUNT(*) FROM conversation_turns");
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(_)), "{woke:?}");
    assert!(!request.exists(), "the request was taken");
    assert!(count(&s.remote_db, "SELECT COUNT(*) FROM conversation_turns") > turns, "the node ran");

    // The next scheduled wake, with no request, does not revert to stopped.
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(!matches!(woke, Woke::LeftStopped(_)), "{woke:?}");
}

/// Pause and Stop now end a run and are taken; a wake that exits early takes
/// nothing.
#[test]
fn pause_and_stop_now_stop_the_run_and_an_early_exit_takes_nothing() {
    let s = setup("row-pause");
    let state = s.base.join("supervisor");

    // Scenario: a pause asked for while the node ran stops it at the next
    // boundary, as the user's own stop, and is consumed: the wake after it does
    // not pause again.
    let id = request(&s, tod_store::node_requests::KIND_PAUSE);
    let woke = wake_once(&s, fake_relay().0, 5);
    let Woke::Ran(Outcome::Stopped { reason }) = &woke else { panic!("pause: {woke:?}") };
    assert_eq!(reason, tod_core::autopilot::local::PAUSED, "pause");
    let (consumed, by) = consumption(&s, id);
    assert!(consumed && by.unwrap().starts_with("supervisor:"), "pause");
    let woke = wake_once(&s, fake_relay().0, 5);
    assert!(
        !matches!(&woke, Woke::Ran(Outcome::Stopped { reason }) if reason == tod_core::autopilot::local::PAUSED),
        "after the pause: {woke:?}"
    );

    // Scenario: the stop-now marker (the app's file, seen mid-turn) and its row
    // stop the run as the user's stop; both are taken. The paused node is asked
    // to run again, or the wake would leave it as the user left it.
    let run = request(&s, tod_store::node_requests::KIND_RUN);
    let id = request(&s, tod_store::node_requests::KIND_STOP_NOW);
    let marker = state.join(tod_core::autopilot::STOP_NOW_REQUEST_FILE);
    std::fs::write(&marker, b"").unwrap();
    let woke = wake_once(&s, fake_relay().0, 5);
    let Woke::Ran(Outcome::Stopped { reason }) = &woke else { panic!("stop now: {woke:?}") };
    assert_eq!(reason, tod_core::autopilot::local::STOPPED, "stop now");
    assert!(!marker.exists(), "stop now: the marker is taken");
    assert!(consumption(&s, id).0, "stop now: the row is taken");
    assert!(consumption(&s, run).0, "stop now: the request to run is taken");

    // Scenario: a wake that exits early (another supervisor holds the node)
    // takes nothing: the request is still there for the next wake.
    let id = request(&s, tod_store::node_requests::KIND_RUN);
    let held = match tod_supervisor::lock::acquire(&state).unwrap() {
        tod_supervisor::lock::Taken::Held(l) => l,
        tod_supervisor::lock::Taken::Busy { .. } => panic!("early exit: nobody holds it yet"),
    };
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::AlreadyRunning { .. }), "early exit: {woke:?}");
    assert_eq!(consumption(&s, id), (false, None), "early exit: an early exit consumes nothing");
    drop(held);

    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(_)), "after the early exit: {woke:?}");
    assert!(consumption(&s, id).0, "after the early exit: the next wake took it");
}

/// A fresh budget goes on past a spent one, like a "Keep going" answer; and a
/// budget question the limits have outgrown is withdrawn.
#[test]
fn a_fresh_budget_grants_another_once_and_an_outgrown_question_is_withdrawn() {
    let s = setup("row-fresh-budget");
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(Outcome::BudgetExhausted { .. })), "spent: {woke:?}");

    // Scenario: a fresh budget request.
    answer(&s, 2); // Leave it stopped: the fresh budget overrides it
    let id = request(&s, tod_store::node_requests::KIND_FRESH_BUDGET);
    let before = turns(&s);
    let woke = wake_once(&s, fake_relay().0, 1);
    assert!(matches!(woke, Woke::Ran(_)), "fresh budget: {woke:?}");
    assert!(turns(&s) > before, "fresh budget: the node ran past the first budget");
    assert!(consumption(&s, id).0, "fresh budget");
    // One grant: the overridden budget answer and the request are one budget.
    let acted = std::fs::read_to_string(s.base.join("supervisor").join("stop-answers.json")).unwrap();
    let acted: serde_json::Value = serde_json::from_str(&acted).unwrap();
    assert_eq!(acted["budget_grants"], 1, "fresh budget: {acted}");

    // Scenario (gap 123): a budget question asked under smaller limits (an
    // older build's whole-run count, or limits raised since) no longer holds
    // the node once the run's counts are within the wake's budget: it is
    // withdrawn and the wake goes on, as after any other stop. Under the same
    // limits it stays.
    assert!(pending_question(&s), "outgrown, precondition: a budget question is pending");
    let before = turns(&s);
    let woke = wake_once(&s, fake_relay().0, 1000);
    assert!(!matches!(woke, Woke::Ran(Outcome::BudgetExhausted { .. })), "outgrown: {woke:?}");
    assert!(!pending_question(&s), "outgrown: the question its run outgrew is no longer pending");
    assert!(turns(&s) > before, "outgrown: the wake went on without anyone answering");
}

/// `before_wake_requested` grants a request's budget once, however many wakes
/// see the request before it is consumed.
#[test]
fn before_wake_requested_grants_a_fresh_budget_request_once() {
    let tmp = Temp::new("grant");
    let fleet = FleetStore::open(&tmp.0).unwrap();
    let state = tmp.0.join("state");
    let budget = Budget { max_sessions: 10, max_run_sessions: 10, max_duration: Duration::from_secs(100), max_run_duration: Duration::from_secs(100) };
    let node = Uuid::new_v4();
    let request = Uuid::new_v4();
    let go = |ids: &[Uuid]| match tod_supervisor::answers::before_wake_requested(&fleet, node, &state, budget, false, ids).unwrap() {
        tod_supervisor::answers::Before::Go(b) => b,
        other => panic!("{other:?}"),
    };
    assert_eq!(go(&[]).max_sessions, 10);
    assert_eq!(go(&[request]).max_sessions, 20);
    assert_eq!(go(&[request]).max_sessions, 20, "the same request grants nothing more");
    assert_eq!(go(&[Uuid::new_v4()]).max_sessions, 30, "another request grants another");
}
