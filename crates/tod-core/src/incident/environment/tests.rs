use super::*;
use crate::incident::{PROTOCOL, set_enabled, take_released, tick};
use crate::interview::test_support::{Fixture, fixture};
use std::cell::{Cell, RefCell};
use tod_store::decisions::DecisionRepo;

const STOPPED: &str = "Dev container `dev-1` is not running — start it, then try again";
const MINUTE: i64 = 60_000;

#[derive(Default)]
struct Fake {
    running: Cell<bool>,
    /// A start works.
    startable: bool,
    /// Frozen: it runs and answers nothing.
    frozen: Cell<bool>,
    started: RefCell<Vec<String>>,
}

impl Machine for Fake {
    fn docker(&self) -> Result<()> {
        Ok(())
    }
    fn running(&self, _: &str) -> Result<bool> {
        Ok(self.running.get())
    }
    fn start(&self, container: &str) -> Result<()> {
        self.started.borrow_mut().push(container.into());
        self.running.set(self.startable);
        Ok(())
    }
    fn answers(&self, container: &str) -> Result<()> {
        if self.frozen.get() {
            bail!("Dev container `{container}` is not answering");
        }
        Ok(())
    }
    fn finds(&self, _: &str, _: Option<&str>) -> Result<bool> {
        Ok(self.running.get())
    }
}

fn parked(fx: &Fixture) -> bool {
    parking(&fx.fleet, fx.node).unwrap().is_some()
}

fn requests(fx: &Fixture) -> Vec<tod_store::decisions::Decision> {
    fx.fleet.read(|conn| DecisionRepo::new(conn).list_pending_by_protocol(PROTOCOL)).unwrap()
}

/// One task is enough to hold it, a stopped container is started once, and the
/// task resumes with nobody asked and no task tried to find out.
#[test]
fn a_stopped_container_is_started_and_its_tasks_resume_without_the_user() {
    set_enabled(true);
    let fx = fixture();
    let outcome = park(&fx.fleet, fx.node, "running the task", STOPPED).unwrap();
    assert!(matches!(outcome, Some(Outcome::Waiting { .. })), "{outcome:?}");
    assert!(park(&fx.fleet, fx.node, "running the task", "cargo test failed").unwrap().is_none());

    let passed = tick(&fx.fleet).unwrap();
    assert!(passed.resumed.is_empty() && passed.requests.is_empty() && passed.investigations.is_empty(), "{passed:?}");
    assert!(parked(&fx));

    let machine = Fake { startable: true, ..Default::default() };
    recover_on(&fx.fleet, &machine, crate::incident::now_ms()).unwrap();
    assert_eq!(*machine.started.borrow(), ["dev-1"]);
    assert!(!tick(&fx.fleet).unwrap().resumed.is_empty());
    assert_eq!(take_released(&fx.fleet).unwrap(), [fx.node]);
    assert!(requests(&fx).is_empty());
}

/// A start that does not help is not repeated: the user is asked once, with
/// the command, and their answer has tod look at once.
#[test]
fn a_container_that_will_not_start_becomes_one_request_and_the_answer_is_checked() {
    set_enabled(true);
    let fx = fixture();
    park(&fx.fleet, fx.node, "running the task", STOPPED).unwrap();
    let machine = Fake::default();
    let now = crate::incident::now_ms();
    for minute in 0..4 {
        recover_on(&fx.fleet, &machine, now + minute * (MINUTE + 1)).unwrap();
        tick(&fx.fleet).unwrap();
    }
    assert_eq!(machine.started.borrow().len(), 1);
    let asked = requests(&fx);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].brief.command, "docker start dev-1");

    fx.fleet
        .interview(
            tod_store::interview::ACTOR_USER,
            tod_store::interview::InterviewCommand::AnswerDecision {
                decision_id: asked[0].id,
                option: Some(1),
                text: None,
            },
        )
        .unwrap();
    tick(&fx.fleet).unwrap();
    machine.running.set(true);
    recover_on(&fx.fleet, &machine, crate::incident::now_ms()).unwrap();
    assert!(!tick(&fx.fleet).unwrap().resumed.is_empty());
}

/// Seen live: the Mac slept and OrbStack froze its containers for over an
/// hour. The task waits for it, nothing is started, nobody is asked, and it
/// goes on when the container answers.
#[test]
fn a_frozen_container_is_waited_for_and_the_user_is_asked_only_after_hours() {
    set_enabled(true);
    let fx = fixture();
    let error = "find the files: Dev container `dev-1` is not answering (`git` in /w was stopped)";
    assert!(park(&fx.fleet, fx.node, "running the task", error).unwrap().is_some());
    let machine = Fake::default();
    machine.running.set(true);
    machine.frozen.set(true);
    let now = crate::incident::now_ms();
    for minute in 0..119 {
        recover_on(&fx.fleet, &machine, now + minute * (MINUTE + 1)).unwrap();
    }
    tick(&fx.fleet).unwrap();
    assert!(parked(&fx) && requests(&fx).is_empty() && machine.started.borrow().is_empty());
    recover_on(&fx.fleet, &machine, now + 119 * (MINUTE + 1)).unwrap();
    tick(&fx.fleet).unwrap();
    assert_eq!(requests(&fx)[0].brief.command, "docker restart dev-1");

    machine.frozen.set(false);
    recover_on(&fx.fleet, &machine, now + 121 * (MINUTE + 1)).unwrap();
    assert!(fx.fleet.read(tod_store::incidents::list_open).unwrap().is_empty(), "over, so its tasks are let go");
    assert!(requests(&fx).is_empty(), "the request leaves with its cause");
}

/// It looks fine each time and fails again: looking proves nothing, so it goes
/// to the user instead of resuming the tasks for ever.
#[test]
fn a_container_that_keeps_going_down_is_not_resumed_for_ever() {
    set_enabled(true);
    let fx = fixture();
    let machine = Fake { startable: true, ..Default::default() };
    machine.running.set(true);
    for _ in 0..3 {
        park(&fx.fleet, fx.node, "running the task", STOPPED).unwrap();
        recover_on(&fx.fleet, &machine, crate::incident::now_ms()).unwrap();
        assert!(!tick(&fx.fleet).unwrap().resumed.is_empty());
    }
    park(&fx.fleet, fx.node, "running the task", STOPPED).unwrap();
    let now = crate::incident::now_ms();
    for minute in 0..3 {
        recover_on(&fx.fleet, &machine, now + minute * (MINUTE + 1)).unwrap();
    }
    assert!(parked(&fx));
    tick(&fx.fleet).unwrap();
    assert_eq!(requests(&fx).len(), 1);
}

/// Against Docker itself. Needs `TOD_TEST_STOPPED_CONTAINER`, a stopped
/// container that keeps running once started.
#[test]
fn a_real_stopped_container_is_started() {
    let Ok(name) = std::env::var("TOD_TEST_STOPPED_CONTAINER") else { return };
    set_enabled(true);
    let fx = fixture();
    let error = format!("Dev container `{name}` is not running — start it, then try again");
    assert!(park(&fx.fleet, fx.node, "running the task", &error).unwrap().is_some());
    assert!(!devcontainer::is_running(&name).unwrap());
    recover_on(&fx.fleet, &Here(&fx.fleet), crate::incident::now_ms()).unwrap();
    assert!(devcontainer::is_running(&name).unwrap());
    tick(&fx.fleet).unwrap();
    assert_eq!(take_released(&fx.fleet).unwrap(), [fx.node]);
}
