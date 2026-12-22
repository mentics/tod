//! The menu a person sees, its confirmations and doing them, against a test
//! store, real git worktrees and a played daemon.

use super::*;
use crate::autopilot::Outcome;
use crate::autopilot::local::{Live, RunnerState};
use crate::environment_reset::tests::{git, made_worktree, make_stale};
use crate::interview::test_support::{Fixture, fixture};
use crate::runner_operator::Daemon;
use std::cell::{Cell, RefCell};
use tod_store::fleet::FleetMutation;
use tod_store::outline::{Capability, OutlineMutation};

/// A daemon with one run; a stop ends it after `ends_after` more looks.
struct Played {
    node: Uuid,
    running: Cell<bool>,
    ends_after: Cell<Option<u32>>,
    calls: RefCell<Vec<&'static str>>,
}

impl Played {
    fn new(node: Uuid, running: bool) -> Self {
        Self { node, running: Cell::new(running), ends_after: Cell::new(None), calls: RefCell::default() }
    }
}

impl Daemon for Played {
    fn snapshot(&self) -> Result<Vec<RunnerState>> {
        if let Some(left) = self.ends_after.get() {
            match left {
                0 => self.running.set(false),
                _ => self.ends_after.set(Some(left - 1)),
            }
        }
        let running = self.running.get();
        let outcome = (!running).then(|| Outcome::Stopped { reason: "stopped".into() });
        Ok(vec![RunnerState { node: self.node, running, pausing: false, since: 0, live: Live::default(), outcome }])
    }
    fn start(&self, _: Uuid, _: bool) -> Result<()> {
        self.calls.borrow_mut().push("start");
        Ok(())
    }
    fn pause(&self, _: Uuid) -> Result<()> {
        self.calls.borrow_mut().push("pause");
        Ok(())
    }
    fn stop(&self, _: Uuid) -> Result<()> {
        self.calls.borrow_mut().push("stop");
        Ok(())
    }
}

/// For a run that ends: only a hang reaches the limit.
const PATIENT: Bounds =
    Bounds { poll: Duration::from_millis(1), local: Duration::from_secs(30), supervised: Duration::from_secs(30) };

/// For a run that does not end.
const QUICK: Bounds =
    Bounds { poll: Duration::from_millis(1), local: Duration::from_millis(200), supervised: Duration::from_millis(200) };

fn task() -> Fixture {
    let fx = fixture();
    fx.outline(OutlineMutation::EnableCapabilities { node_id: fx.node, capabilities: vec![Capability::Lifecycle] });
    fx.fleet.writer().flush().unwrap();
    crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
    fx
}

fn ctx<'a>(fx: &'a Fixture, daemon: &'a Played) -> Ctx<'a> {
    Ctx { fleet: &fx.fleet, root: &fx.root, daemon: Some(daemon) }
}

fn go(fx: &Fixture, daemon: &Played, what: Act) -> Result<Done> {
    act_within(&ctx(fx, daemon), fx.node, &what, &Who::Operator, &mut |_| {}, PATIENT)
}

fn run_act(verb: Verb) -> Act {
    Act::Run { verb, stop: false }
}

fn migrate_to(location: &str) -> Act {
    Act::Migrate { location: location.into(), left_sandbox: false }
}

/// What the files dialog does once confirmed.
fn remove(fx: &Fixture, affected: &[AffectedLocation]) {
    let paths = tod_store::TodPaths::at(&fx.root);
    let settings = tod_store::TodSettings::load(&paths).unwrap();
    for a in affected {
        provision::remove_location(&fx.fleet, &paths, &settings, &a.node_id, &mut |_| {}).unwrap();
    }
}

fn place(fx: &Fixture, name: &str) -> String {
    tod_store::fleet::places::save(
        &fx.fleet,
        &FilesPlace { name: name.into(), repo: Some("/src/elsewhere".into()), ..Default::default() },
    )
    .unwrap()
    .id
}

fn labels(board: &Board) -> Vec<&'static str> {
    board.offers().map(|o| o.label).collect()
}

#[test]
fn a_running_task_offers_stop_now_and_never_pause() {
    let fx = task();
    let board = board(&ctx(&fx, &Played::new(fx.node, true)), fx.node).unwrap();
    assert!(board.active);
    assert_eq!(board.default.as_ref().map(|o| o.label), Some("Stop now"));
    let shown = labels(&board);
    assert!(!shown.contains(&"Pause"), "{shown:?}");
    assert_eq!(shown.iter().filter(|l| **l == "Stop now").count(), 1);
    let refused = go(&fx, &Played::new(fx.node, true), run_act(Verb::Pause)).unwrap_err();
    assert!(refused.to_string().contains("defer it"), "{refused}");
}

#[test]
fn a_stopped_task_offers_what_the_old_menu_does_and_marks_what_is_confirmed() {
    let fx = task();
    let board = board(&ctx(&fx, &Played::new(fx.node, false)), fx.node).unwrap();
    assert_eq!(
        labels(&board),
        ["Resume", "Resume with a fresh budget", "Run with a new session", "Check now", "Rerun this phase", "Migrate to…"]
    );
    let confirmed: Vec<_> = board.offers().filter(|o| o.confirms).map(|o| o.verb).collect();
    assert_eq!(confirmed, [Verb::Migrate]);
}

#[test]
fn an_action_not_offered_is_refused_in_the_menus_words() {
    let fx = task();
    let error = go(&fx, &Played::new(fx.node, true), run_act(Verb::CheckNow)).unwrap_err().to_string();
    assert!(error.starts_with("Check now is not offered for this task now: its run is running."), "{error}");
    let error = confirm(&ctx(&fx, &Played::new(fx.node, false)), fx.node, Verb::DeleteSandbox, None).unwrap_err();
    assert!(error.to_string().starts_with("Delete sandbox is not offered"), "{error}");
}

#[test]
fn migrating_names_the_files_to_remove_and_moves_once_they_are_gone() {
    let fx = task();
    let (_, _, origin, dir) = made_worktree(&fx.fleet, &fx.root, fx.node);
    let to = place(&fx, "Elsewhere");
    let daemon = Played::new(fx.node, false);
    let board = board(&ctx(&fx, &daemon), fx.node).unwrap();
    let marked: Vec<_> = board.locations.iter().map(|l| (l.name.as_str(), l.current)).collect();
    assert_eq!(marked, [("Elsewhere", false), ("wt", true)]);

    let asked = confirm(&ctx(&fx, &daemon), fx.node, Verb::Migrate, Some(&to)).unwrap();
    assert_eq!(asked.question, "Migrate this task to Elsewhere?");
    assert_eq!((asked.apply, asked.stop), ("Remove and migrate", false));
    assert_eq!(asked.affected.len(), 1);
    assert!(asked.affected[0].location.describe().contains(dir.to_str().unwrap()), "{asked:?}");
    assert!(dir.exists(), "asking changes nothing");

    let early = go(&fx, &daemon, migrate_to(&to)).unwrap_err().to_string();
    assert!(early.contains("are still in") && early.contains(dir.to_str().unwrap()), "{early}");
    assert!(dir.exists(), "moving removes nothing itself");

    let branch = git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]);
    remove(&fx, &asked.affected);
    let done = go(&fx, &daemon, migrate_to(&to)).unwrap();
    assert_eq!(done.message, "Migrated to Elsewhere. Nothing was started.");
    assert!(!dir.exists());
    git(&origin, &["rev-parse", "--verify", branch.trim()]);
    let here = go(&fx, &daemon, migrate_to(&to)).unwrap_err();
    assert_eq!(here.to_string(), "This task is already in Elsewhere.");
}

#[test]
fn migrating_a_running_task_stops_it_then_asks_again() {
    let fx = task();
    let to = place(&fx, "Elsewhere");
    let daemon = Played::new(fx.node, true);
    let ask = || confirm(&ctx(&fx, &daemon), fx.node, Verb::Migrate, Some(&to)).unwrap();
    assert!(ask().stop && ask().affected.is_empty());

    let error = go(&fx, &daemon, migrate_to(&to)).unwrap_err().to_string();
    assert!(error.contains("started running since you were asked"), "{error}");
    assert!(daemon.calls.borrow().is_empty());

    // A run that does not end is an error.
    let error = act_within(&ctx(&fx, &daemon), fx.node, &Act::Stop, &Who::Operator, &mut |_| {}, QUICK).unwrap_err().to_string();
    assert!(error.contains("had not ended"), "{error}");

    daemon.ends_after.set(Some(4));
    assert_eq!(go(&fx, &daemon, Act::Stop).unwrap().message, "Stopped.");
    assert_eq!(*daemon.calls.borrow(), ["stop", "stop"]);
    assert_eq!((ask().apply, ask().stop), ("Migrate", false));
    go(&fx, &daemon, migrate_to(&to)).unwrap();
}

#[test]
fn a_location_that_went_and_a_task_with_children_are_refused() {
    let fx = task();
    let daemon = Played::new(fx.node, false);
    let error = confirm(&ctx(&fx, &daemon), fx.node, Verb::Migrate, Some("gone")).unwrap_err().to_string();
    assert!(error.contains("was deleted"), "{error}");
    let list_id = fx.fleet.list_outline_lists().unwrap()[0].id;
    fx.outline(OutlineMutation::CreateNode {
        node_id: None,
        list_id,
        parent_id: Some(fx.node),
        anchor_id: None,
        position: tod_store::outline::CreatePosition::Below,
        title: "child".into(),
    });
    fx.fleet.writer().flush().unwrap();
    let error = confirm(&ctx(&fx, &daemon), fx.node, Verb::Migrate, Some("gone")).unwrap_err().to_string();
    assert!(error.contains("has children"), "{error}");
}

/// A task whose Files are a cloud sandbox called `box-1`, if `made`. Its runs
/// are said by its standing alone: no daemon and no network.
fn in_sandbox(fx: &Fixture, made: bool) {
    crate::runner_place::test_support::set_files(&fx.fleet, fx.node, crate::runner_place::test_support::sandbox(), false);
    if made {
        let id = fx.node.to_string();
        let recipe = fx.fleet.resolve_files_for_node(&id).unwrap().unwrap().recipe_key();
        fx.fleet
            .enqueue(FleetMutation::RecordFilesLocation {
                location: tod_store::fleet::FilesLocation {
                    node_id: id.clone(),
                    source_node_id: id,
                    recipe,
                    repo: Some("/work".into()),
                    container: None,
                    worktree_path: None,
                    worktree_lease_id: None,
                    worktree_lease_holder: None,
                    sandbox: Some("box-1".into()),
                    created_at: 0,
                },
            })
            .unwrap();
    }
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().unwrap();
}

#[test]
fn a_sandbox_offers_reset_and_both_deletes_with_their_impact() {
    let fx = task();
    in_sandbox(&fx, true);
    let daemon = Played::new(fx.node, false);
    let context = ctx(&fx, &daemon);
    let shown = board(&context, fx.node).unwrap();
    let confirmed: Vec<_> = shown.offers().filter(|o| o.confirms).map(|o| o.label).collect();
    assert_eq!(confirmed, ["Migrate to…", "Reset environment", "Delete sandbox", "Delete sandbox without a checkpoint"]);
    assert!(labels(&shown).contains(&"Sync now"));

    let kept = confirm(&context, fx.node, Verb::DeleteSandbox, None).unwrap();
    assert!(kept.impact[0].contains("sandbox box-1") && kept.impact[0].contains("saved first"), "{kept:?}");
    let lost = confirm(&context, fx.node, Verb::DeleteSandboxAnyway, None).unwrap();
    assert!(lost.impact[0].contains("lost and cannot be brought back"), "{lost:?}");
    let reset = confirm(&context, fx.node, Verb::ResetEnvironment, None).unwrap();
    assert_eq!(reset.impact[0], "Nothing is deleted.");
    assert!(reset.impact[1].contains("sandbox box-1"), "{reset:?}");
}

#[test]
fn a_sandbox_not_made_yet_has_nothing_to_delete() {
    let fx = task();
    in_sandbox(&fx, false);
    let daemon = Played::new(fx.node, false);
    let shown = labels(&board(&ctx(&fx, &daemon), fx.node).unwrap());
    assert!(shown.contains(&"Reset environment") && !shown.contains(&"Delete sandbox"), "{shown:?}");
    let reset = confirm(&ctx(&fx, &daemon), fx.node, Verb::ResetEnvironment, None).unwrap();
    assert!(reset.impact[1].contains("one is made"), "{reset:?}");
}

#[test]
fn files_made_from_older_settings_point_at_reset() {
    let fx = task();
    made_worktree(&fx.fleet, &fx.root, fx.node);
    make_stale(&fx.fleet, fx.node);
    let current = fx.fleet.resolve_files_for_node(&fx.node.to_string()).unwrap().unwrap().place_id.unwrap();
    let daemon = Played::new(fx.node, false);
    let error = confirm(&ctx(&fx, &daemon), fx.node, Verb::Migrate, Some(&current)).unwrap_err().to_string();
    assert!(error.contains("since changed") && error.contains("Reset environment"), "{error}");
}

#[test]
fn a_task_waiting_on_the_user_is_deferred_for_a_time_and_brought_back() {
    let fx = task();
    let daemon = Played::new(fx.node, false);
    let deferring = || board(&ctx(&fx, &daemon), fx.node).unwrap().deferring;
    assert_eq!(deferring(), Deferring::Offered);
    assert!(defer_choices().iter().all(|how| how.until(chrono::Local::now()).is_some()));
    assert!(go(&fx, &daemon, Act::Defer(DeferFor::UntilReturned)).is_err());
    assert_eq!(go(&fx, &daemon, Act::Defer(DeferFor::OneHour)).unwrap().message, "Deferred: 1 hour.");
    fx.fleet.reload_if_stale().unwrap();
    assert!(matches!(deferring(), Deferring::Until(Some(_))), "{:?}", deferring());
    go(&fx, &daemon, Act::BringBack).unwrap();
    assert_eq!(deferring(), Deferring::Offered);
}
