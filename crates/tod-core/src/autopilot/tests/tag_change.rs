//! The tag-change check (`crate::tag_change`): a task past `planning` whose tag
//! changed gets one small session, once per change, and its answer is recorded.

use super::*;
use tod_store::node_timeline::{KIND_TAG_CHECK, TimelineRepo};
use tod_store::outline::now_ms;
use tod_store::relationships::Op as TagOp;

fn tag_op(fx: &Fixture, op: TagOp) {
    fx.fleet.interview(tod_store::interview::ACTOR_USER, InterviewCommand::Relationships(op)).unwrap();
}

fn describe(fx: &Fixture, description: &str) {
    tag_op(fx, TagOp::DescribeTag { tag: "pay".into(), description: description.into(), at: now_ms() });
}

fn carry_pay(fx: &Fixture) {
    fx.fleet.enqueue_outline(OutlineMutation::EnableCapabilities { node_id: fx.node, capabilities: vec![Capability::Tags] }).unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet.enqueue_outline(OutlineMutation::SetNodeTags { node_id: fx.node, tags: vec!["pay".into()] }).unwrap();
}

/// A task carrying `pay`, entered `ready` (which takes the baseline) and then
/// moved to `state`.
fn tagged(state: &str) -> Fixture {
    let fx = setup();
    describe(&fx, "Money handling");
    carry_pay(&fx);
    for to in ["ready", state] {
        fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: to.into() }).unwrap();
    }
    fx.fleet.writer().flush().unwrap();
    fx
}

fn checks(fx: &Fixture) -> Vec<tod_store::tag_checks::Checked> {
    fx.fleet
        .read(|conn| Ok(TimelineRepo::new(conn).list(fx.node)?.into_iter().filter(|e| e.kind == KIND_TAG_CHECK).filter_map(|e| e.tag_check()).collect()))
        .unwrap()
}

fn tag_turns(agent: &FakeAgent) -> usize {
    agent.log.lock().unwrap().iter().filter(|(kind, _)| *kind == ProtocolKind::TagChange).count()
}

#[test]
fn a_changed_tag_gets_one_check_and_the_answer_is_recorded_once() {
    let fx = tagged("active");
    let mut agent = FakeAgent::new(&fx.fleet);
    assert_eq!(crate::tag_change::pass(&fx.fleet, config(&fx), &mut agent, now_ms()).unwrap(), 0, "nothing changed yet");
    assert_eq!(tag_turns(&agent), 0);

    describe(&fx, "Money handling, and tax");
    assert_eq!(crate::tag_change::pass(&fx.fleet, config(&fx), &mut agent, now_ms()).unwrap(), 1);
    assert_eq!(tag_turns(&agent), 1);
    let sent = agent.log.lock().unwrap().iter().find(|(k, _)| *k == ProtocolKind::TagChange).unwrap().1.clone();
    assert!(sent.contains("Money handling, and tax"), "the session is given the change: {sent}");
    assert!(sent.contains("State: active"), "and the task's state: {sent}");
    let found = checks(&fx);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].answer, tod_store::tag_checks::NO_ACTION);

    assert_eq!(crate::tag_change::pass(&fx.fleet, config(&fx), &mut agent, now_ms()).unwrap(), 0, "the same change is checked once");
    assert_eq!(tag_turns(&agent), 1);
    assert_eq!(checks(&fx).len(), 1);
}

#[test]
fn an_answer_can_send_the_task_back() {
    let fx = tagged("active");
    describe(&fx, "Money handling. tod-mock: send_back design");
    let mut agent = FakeAgent::new(&fx.fleet);
    assert_eq!(crate::tag_change::pass(&fx.fleet, config(&fx), &mut agent, now_ms()).unwrap(), 1);
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "design");
    let found = checks(&fx);
    assert_eq!(found[0].answer, tod_store::tag_checks::SEND_BACK);
    assert_eq!(found[0].to.as_deref(), Some("design"));
}

#[test]
fn a_task_before_ready_or_done_is_not_checked() {
    let fx = setup();
    describe(&fx, "Money handling");
    carry_pay(&fx);
    fx.fleet.writer().flush().unwrap();
    describe(&fx, "Money handling, and tax");
    assert!(crate::tag_change::due(&fx.fleet, now_ms()).unwrap().is_empty());

    let done = tagged("done");
    describe(&done, "Money handling, tax and fees");
    assert!(crate::tag_change::due(&done.fleet, now_ms()).unwrap().is_empty());
}

#[test]
fn a_failed_check_is_recorded_and_tried_again_after_a_gap() {
    let fx = tagged("active");
    describe(&fx, "Money handling, and tax");
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_turns = Some("the provider is down".into());
    let now = now_ms();
    assert_eq!(crate::tag_change::pass(&fx.fleet, config(&fx), &mut agent, now).unwrap(), 0);
    let found = checks(&fx);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].answer, tod_store::tag_checks::FAILED);
    assert!(found[0].reason.contains("the provider is down"), "{}", found[0].reason);
    assert!(crate::tag_change::due(&fx.fleet, now + 1000).unwrap().is_empty(), "not again at once");
    assert_eq!(crate::tag_change::due(&fx.fleet, now + crate::tag_change::RETRY_AFTER_MS + 1).unwrap(), vec![fx.node]);
}
