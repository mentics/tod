//! Gap 172: a node blocked on another takes no agent step until the blocker
//! has shipped, then clears the block itself and goes on.

use super::*;
use tod_store::node_blocks;

/// A node with a lifecycle in `state`, to block on.
fn blocker(fx: &Fixture, state: &str) -> Uuid {
    let list_id = fx.fleet.list_outline_lists().unwrap()[0].id;
    let node = Uuid::new_v4();
    fx.fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: tod_store::outline::CreatePosition::Below,
            title: "Adds history to the table".into(),
        })
        .unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Lifecycle] })
        .unwrap();
    fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: node, state: state.into() }).unwrap();
    fx.fleet.writer().flush().unwrap();
    node
}

fn set_state(fx: &Fixture, node: Uuid, state: &str) {
    fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: node, state: state.into() }).unwrap();
    fx.fleet.writer().flush().unwrap();
}

fn block_on(fx: &Fixture, node: Uuid, on: Uuid) {
    fx.fleet
        .interview("user", InterviewCommand::BlockNode { node_id: node, on, reason: "needs its history table".into() })
        .unwrap();
}

fn active(fx: &Fixture, node: Uuid) -> Option<node_blocks::NodeBlock> {
    fx.fleet.read(|conn| node_blocks::active_for_node(conn, node)).unwrap()
}

#[test]
fn a_blocked_node_takes_no_step_while_its_blocker_has_not_shipped() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let before = lifecycle::current_state(&fx.fleet, fx.node).unwrap();
    let other = blocker(&fx, "pr_review");
    block_on(&fx, fx.node, other);

    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { what, due_at_ms } = &outcome else { panic!("{outcome:?}") };
    assert!(what.contains("blocked on") && what.contains("Adds history to the table"), "{what}");
    assert!(*due_at_ms > state::now_ms());
    assert_eq!(agent.turns, 0, "no agent turn");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), before, "no step moved it");
    assert!(active(&fx, fx.node).is_some(), "still blocked");
    // Again: still nothing, however often it is asked.
    let again = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(again, Outcome::Waiting { .. }), "{again:?}");
    assert_eq!(agent.turns, 0);
}

#[test]
fn the_block_clears_itself_when_the_blocker_is_released_and_the_run_goes_on() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let other = blocker(&fx, "merged");
    block_on(&fx, fx.node, other);
    let mut agent = FakeAgent::new(&fx.fleet);
    assert!(matches!(autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap(), Outcome::Waiting { .. }));
    assert_eq!(agent.turns, 0);
    assert_eq!(crate::node_block::clearable(&fx.fleet).unwrap(), Vec::<Uuid>::new());

    set_state(&fx, other, "released");
    assert_eq!(crate::node_block::clearable(&fx.fleet).unwrap(), vec![fx.node], "the daemon's tick starts it");
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "the node went on to the end");
    assert!(agent.turns > 0);
    assert!(active(&fx, fx.node).is_none());
    let history = fx.fleet.read(|conn| node_blocks::history_for_node(conn, fx.node)).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].cleared_by.as_deref(), Some("autopilot"));
    let timeline = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(
        timeline.iter().any(|e| e.kind == tod_store::node_timeline::KIND_NOTE && e.title.starts_with("Unblocked:")),
        "noted in the Activity: {timeline:#?}"
    );
}

#[test]
fn a_blocker_that_was_deleted_stops_the_run_with_an_error() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let other = blocker(&fx, "active");
    block_on(&fx, fx.node, other);
    let db = fx.fleet.paths().db().to_path_buf();
    let conn = tod_store::fleet::schema::open_writer_connection(&db).unwrap();
    conn.execute("DELETE FROM nodes WHERE id = ?1", [tod_store::outline::uuid_blob::uuid_to_blob(other)]).unwrap();
    drop(conn);

    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Stopped { reason } = &outcome else { panic!("{outcome:?}") };
    assert!(reason.contains("no longer exists"), "{reason}");
    assert_eq!(agent.turns, 0);
    assert!(active(&fx, fx.node).is_some(), "not quietly dropped");
}

#[test]
fn unblocking_lets_the_node_run_again_and_an_agent_cannot_unblock() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let other = blocker(&fx, "active");
    block_on(&fx, fx.node, other);
    let err = fx.fleet.interview("conversation:abc", InterviewCommand::UnblockNode { node_id: fx.node }).unwrap_err();
    assert!(err.to_string().contains("only the user"), "{err}");
    fx.fleet.interview("user", InterviewCommand::UnblockNode { node_id: fx.node }).unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done);
}
