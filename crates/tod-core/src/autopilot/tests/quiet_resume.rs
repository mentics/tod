//! A run resumed from a `waiting` row re-checks quietly (gap 79). Anything it
//! does that is real work, however it is reached, says so (gap 80), and a wait
//! that is over is never left on the row.

use super::*;
use crate::autopilot::local::{Hook, LocalEvent, Request};
use std::sync::atomic::{AtomicBool, AtomicU8};

fn hook<'a>(fx: &Fixture, sink: &'a mut dyn FnMut(LocalEvent)) -> Hook<'a, &'a mut dyn FnMut(LocalEvent)> {
    Hook::new(
        fx.node,
        fx.fleet.clone(),
        Arc::new(AtomicU8::new(Request::Run as u8)),
        Arc::new(AtomicBool::new(false)),
        Box::leak(Box::new(sink)),
    )
}

fn wait_row(fx: &Fixture) -> tod_store::run_state::RunState {
    fx.fleet.read(|conn| tod_store::run_state::get(conn, fx.node)).unwrap().unwrap()
}

fn wait_on(fx: &Fixture, what: &str) {
    crate::run_state::record(&fx.fleet, fx.node, crate::run_state::waiting_outside(what), "test").unwrap();
}

fn live_run_lease(fx: &Fixture) -> bool {
    let now = chrono::Utc::now().timestamp_millis();
    fx.fleet
        .read(|conn| tod_store::activity::ActivityRepo::new(conn).list_for_nodes(&[fx.node]))
        .unwrap()
        .iter()
        .any(|l| l.kind == tod_store::activity::KIND_RUN && l.is_live(now))
}

/// A quiet re-check that has to run the phase's commands is work, not a look:
/// the row says `working`, with the activity lease, before the first runs.
#[test]
fn a_quiet_resume_that_runs_stale_checks_writes_working_with_its_lease_before_the_commands_run() {
    let fx = setup();
    retire_outside_criteria(&fx);
    // The command records what the node's row said at the moment it ran.
    let probe = fx.root.join("row-when-run");
    let db = fx.fleet.paths().db().display().to_string();
    let command = format!(
        "sqlite3 '{db}' \"select reason_kind from run_state\" > '{}' 2>&1 || echo no-sqlite3 > '{}'",
        probe.display(),
        probe.display()
    );
    with_check(&fx, "review", "probe", &command);
    wait_on(&fx, "a release");
    let mut sink = |_: LocalEvent| {};
    let mut hook = hook(&fx, &mut sink);
    hook.resume(&fx.fleet).unwrap();
    assert!(!live_run_lease(&fx), "a quiet resume takes no lease");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    pilot.checks_round(&fx.fleet, &mut agent, &mut hook, "review").unwrap();
    let row = wait_row(&fx);
    assert_eq!(row.reason_kind, crate::run_state::kind::WORKING, "{row:?}");
    assert!(row.reason_text.contains("running the Review checks"), "{row:?}");
    assert!(live_run_lease(&fx), "the work holds the activity lease");
    // Before the command ran, not after: the row it read said working.
    let seen = std::fs::read_to_string(&probe).unwrap_or_default();
    if !seen.contains("no-sqlite3") {
        assert!(seen.contains(crate::run_state::kind::WORKING), "the command saw {seen:?}");
    }
}

/// A phase with no commands configured has nothing to run: the re-check stays
/// quiet (gap 79 holds).
#[test]
fn a_quiet_resume_of_a_phase_with_no_checks_still_writes_nothing() {
    let fx = setup();
    retire_outside_criteria(&fx);
    wait_on(&fx, "a release");
    let before = wait_row(&fx);
    let mut sink = |_: LocalEvent| {};
    let mut hook = hook(&fx, &mut sink);
    hook.resume(&fx.fleet).unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    pilot.checks_round(&fx.fleet, &mut agent, &mut hook, "review").unwrap();
    assert_eq!(wait_row(&fx).since, before.since, "{:?}", wait_row(&fx));
    assert!(!live_run_lease(&fx));
}

/// Gate settling that runs the phase's commands is work too.
#[test]
fn a_quiet_resume_whose_gate_settling_runs_checks_writes_working() {
    let fx = setup();
    retire_outside_criteria(&fx);
    fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: "review".into() }).unwrap();
    fx.fleet.writer().flush().unwrap();
    with_check(&fx, "review", "probe", "exit 0");
    assert_eq!(crate::lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "review");
    wait_on(&fx, "a release");
    let mut sink = |_: LocalEvent| {};
    let mut hook = hook(&fx, &mut sink);
    hook.resume(&fx.fleet).unwrap();
    use crate::autopilot::StepHook;
    let mut said = Vec::new();
    crate::phase::settle_gate_notifying(&fx.fleet, fx.node, "task/{slug}", &mut |what| {
        said.push(what.to_string());
        hook.working_on(what)
    })
    .unwrap();
    assert_eq!(said, vec!["running the Review checks".to_string()]);
    let row = wait_row(&fx);
    assert_eq!(row.reason_kind, crate::run_state::kind::WORKING, "{row:?}");
}

/// Gate settling whose checks are all current stays quiet.
#[test]
fn a_quiet_resume_whose_gate_settling_finds_checks_current_writes_nothing() {
    let fx = setup();
    retire_outside_criteria(&fx);
    fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: "review".into() }).unwrap();
    fx.fleet.writer().flush().unwrap();
    with_check(&fx, "review", "probe", "exit 0");
    assert!(crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap().clear());
    wait_on(&fx, "a release");
    let before = wait_row(&fx);
    let mut sink = |_: LocalEvent| {};
    let mut hook = hook(&fx, &mut sink);
    hook.resume(&fx.fleet).unwrap();
    use crate::autopilot::StepHook;
    crate::phase::settle_gate_notifying(&fx.fleet, fx.node, "task/{slug}", &mut |what| hook.working_on(what)).unwrap();
    assert_eq!(wait_row(&fx).since, before.since, "{:?}", wait_row(&fx));
}

fn quiet_check_round_writes_nothing(fx: &Fixture) {
    wait_on(fx, "a release");
    let before = wait_row(fx);
    let mut sink = |_: LocalEvent| {};
    let mut hook = hook(fx, &mut sink);
    hook.resume(&fx.fleet).unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(fx, Budget::default());
    let round = pilot.checks_round(&fx.fleet, &mut agent, &mut hook, "review").unwrap();
    assert!(matches!(round, ChecksStep::Proceed));
    assert_eq!(wait_row(fx).since, before.since, "{:?}", wait_row(fx));
    assert!(!live_run_lease(fx));
}

/// Gap 79 with checks configured, (a): the node shares the workspace directory
/// (no worktree of its own), so only the fingerprint can say a run is current.
#[test]
fn a_quiet_resume_with_current_checks_in_a_shared_workspace_writes_nothing() {
    let fx = setup();
    retire_outside_criteria(&fx);
    with_check(&fx, "review", "probe", "exit 0");
    assert!(crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap().clear());
    quiet_check_round_writes_nothing(&fx);
}

/// The wait the run resumed from is over and the node moved on: the row must
/// not still name it.
#[test]
fn a_quiet_resume_whose_wait_was_satisfied_and_state_advanced_leaves_no_row_naming_the_old_wait() {
    let fx = setup();
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute("UPDATE gate_criteria SET active = 0", []).unwrap();
    drop(conn);
    fx.fleet.reload_if_stale().ok();
    fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: "review".into() }).unwrap();
    fx.fleet.writer().flush().unwrap();
    wait_on(&fx, "pull request #1 to be marked ready for review");
    let mut sink = |_: LocalEvent| {};
    let mut hook = hook(&fx, &mut sink);
    hook.resume(&fx.fleet).unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.gate(&fx.fleet, &mut agent, &mut hook, "review", false).unwrap();
    assert_eq!(outcome, None);
    assert_ne!(crate::lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "review", "the node advanced");
    let row = wait_row(&fx);
    assert_eq!(row.reason_kind, crate::run_state::kind::WORKING, "{row:?}");
    assert!(!row.reason_text.contains("marked ready"), "{row:?}");
}

/// Step boundaries and quiet re-checks of a run that waits, on one worktree of
/// the node's own. Only a push that really runs writes `working`.
///
/// Gap 79: a re-check of an overdue wait does no work, so it must not write
/// `working` in between (every write is a change to watchers, and the push look
/// can take minutes). `since` moves on every write, so an unchanged `since`
/// proves there was none.
///
/// Gap 81: a step boundary on a node whose branch the remote already has says
/// nothing about saving it and leaves a waiting row waiting; the same boundary
/// with a commit to push says so, as work.
#[test]
fn a_waiting_run_writes_working_at_a_step_boundary_only_when_a_push_is_needed() {
    use crate::autopilot::StepHook;
    let waiting = crate::run_state::kind::WAITING_OUTSIDE;
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = super::lost_work::workspace_is_a_clone(&fx);
    super::push_failure::node_works_in(&fx, &workspace);
    // Push once so the remote has the node's branch.
    assert!(crate::autopilot::local::push_branch(&fx.fleet, fx.node).unwrap().is_none());

    // Gap 79 with checks configured, (b): a made worktree of its own.
    with_check(&fx, "review", "probe", "exit 0");
    assert!(crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap().clear(), "current checks");
    quiet_check_round_writes_nothing(&fx);

    // Gap 81, the in-process wait loop: a run that is not quiet but is waiting
    // (it said so itself) crosses a step boundary with nothing to push and its
    // row must keep saying it waits, not flip to "saving the branch".
    {
        let mut sink = |_: LocalEvent| {};
        let mut hook = hook(&fx, &mut sink);
        hook.waiting(Some("greptile review"), None);
        let before = wait_row(&fx);
        assert_eq!(before.reason_kind, waiting, "waiting run: {before:?}");
        hook.at(&fx.fleet, Boundary::Step).unwrap();
        let after = wait_row(&fx);
        assert_eq!(after.since, before.since, "waiting run: {after:?}");
        assert_eq!(after.reason_kind, waiting, "waiting run: {after:?}");
    }

    // A quiet re-check: a step boundary, the gate's "not working" hand-offs,
    // then the wait again, and a boundary of the sleep.
    {
        wait_on(&fx, "pull request #1 to be marked ready for review");
        let before = wait_row(&fx);
        let mut sink = |_: LocalEvent| {};
        let mut hook = hook(&fx, &mut sink);
        hook.resume(&fx.fleet).unwrap();
        assert_eq!(hook.at(&fx.fleet, Boundary::Step).unwrap(), None, "quiet re-check");
        let after = wait_row(&fx);
        assert_eq!(after.since, before.since, "quiet re-check: {after:?}");
        assert_eq!(after.reason_kind, waiting, "quiet re-check: {after:?}");
        assert!(!after.reason_text.contains("saving the branch"), "quiet re-check: {after:?}");
        assert!(!live_run_lease(&fx), "quiet re-check takes no lease");
        hook.waiting(None, None);
        assert_eq!(hook.at(&fx.fleet, Boundary::Step).unwrap(), None, "quiet re-check: hand-off");
        hook.waiting(Some("pull request #1 to be marked ready for review"), Some(1));
        assert_eq!(hook.at(&fx.fleet, Boundary::Wait).unwrap(), None, "quiet re-check: sleep");
        let after = wait_row(&fx);
        assert_eq!(after.since, before.since, "quiet re-check: no write in between: {after:?}");
        assert_eq!(after.reason_kind, waiting, "quiet re-check: {after:?}");
        // Real work later must not inherit a stale "saving" status.
        hook.working_on("running the Review checks");
        assert!(!wait_row(&fx).reason_text.contains("saving"), "later work: {:?}", wait_row(&fx));
    }

    // A commit to push (of a branch the remote does not have): a real push is work.
    super::lost_work::git_in(&workspace, &["push", "-q", "origin", ":refs/heads/task/x"]);
    super::lost_work::git_in(&workspace, &["commit", "-q", "--allow-empty", "-m", "the fix"]);
    wait_on(&fx, "a release");
    let mut sink = |_: LocalEvent| {};
    let mut hook = hook(&fx, &mut sink);
    hook.resume(&fx.fleet).unwrap();
    assert_eq!(wait_row(&fx).reason_kind, waiting, "commit to push: before the boundary");
    assert_eq!(hook.at(&fx.fleet, Boundary::Step).unwrap(), None, "commit to push");
    let row = wait_row(&fx);
    assert_eq!(row.reason_kind, crate::run_state::kind::WORKING, "commit to push: {row:?}");
}

/// Seen live: a re-check held up for an hour read as "nothing is looking at
/// it". One that takes long says it is running, and stops saying so when done.
#[test]
fn a_re_check_that_takes_long_holds_the_run_lease_until_it_ends() {
    let fx = setup();
    let short = crate::autopilot::local::LateLease::start(fx.fleet.clone(), fx.node, std::time::Duration::from_secs(60)).unwrap();
    assert!(!live_run_lease(&fx));
    drop(short);
    assert!(!live_run_lease(&fx), "one that ends soon never took it");
    let long = crate::autopilot::local::LateLease::start(fx.fleet.clone(), fx.node, std::time::Duration::from_millis(1)).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !live_run_lease(&fx) {
        assert!(std::time::Instant::now() < deadline, "no lease was taken");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(long);
    assert!(!live_run_lease(&fx));
}
