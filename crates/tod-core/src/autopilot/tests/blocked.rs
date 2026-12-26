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
fn release_prerequisites_allow_implementation_but_hold_review_until_all_ship() {
    let fx = setup();
    let first = blocker(&fx, "merged");
    let second = blocker(&fx, "pr_review");
    for on in [first, second] {
        fx.fleet.interview("user", InterviewCommand::RequireRelease {
            node_id: fx.node,
            on,
            reason: "Remove the last remaining flag callers first".into(),
        }).unwrap();
    }

    set_state(&fx, fx.node, "active");
    assert!(crate::node_block::guard(&fx.fleet, fx.node).unwrap().is_none());

    set_state(&fx, fx.node, "verifying");
    assert!(matches!(crate::node_block::guard(&fx.fleet, fx.node).unwrap(), Some(Outcome::Waiting { .. })));
    assert!(lifecycle::advance(&fx.fleet, fx.node).is_err());

    set_state(&fx, first, "learn");
    set_state(&fx, fx.node, "pr_draft");
    assert!(matches!(crate::node_block::guard(&fx.fleet, fx.node).unwrap(), Some(Outcome::Waiting { .. })));
    assert_eq!(active(&fx, fx.node).unwrap().blocked_on_node_id, second);

    set_state(&fx, second, "released");
    assert!(crate::node_block::guard(&fx.fleet, fx.node).unwrap().is_none());
    assert!(active(&fx, fx.node).is_none());
}

/// One blocked node, through both ways a block ends: the user clears it, then
/// the run clears it itself once a second blocker is released.
#[test]
fn a_blocked_node_takes_no_step_until_the_user_unblocks_it_or_its_blocker_ships() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let before = lifecycle::current_state(&fx.fleet, fx.node).unwrap();
    let other = blocker(&fx, "pr_review");
    block_on(&fx, fx.node, other);

    // Blocked on a blocker that has not shipped: no step.
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { what, due_at_ms } = &outcome else { panic!("{outcome:?}") };
    assert!(what.contains("blocked on") && what.contains("Adds history to the table"), "blocked: {what}");
    assert!(*due_at_ms > state::now_ms(), "blocked");
    assert_eq!(agent.turns, 0, "blocked: no agent turn");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), before, "blocked: no step moved it");
    assert!(active(&fx, fx.node).is_some(), "blocked: still blocked");
    // Again: still nothing, however often it is asked.
    let again = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(again, Outcome::Waiting { .. }), "asked again: {again:?}");
    assert_eq!(agent.turns, 0, "asked again");
    assert_eq!(crate::node_block::clearable(&fx.fleet).unwrap(), Vec::<Uuid>::new(), "asked again");

    // An agent cannot unblock; the user can, and the node takes a turn.
    let err = fx.fleet.interview("conversation:abc", InterviewCommand::UnblockNode { node_id: fx.node }).unwrap_err();
    assert!(err.to_string().contains("only the user"), "agent unblock: {err}");
    assert!(active(&fx, fx.node).is_some(), "agent unblock");
    fx.fleet.interview("user", InterviewCommand::UnblockNode { node_id: fx.node }).unwrap();
    let outcome = autopilot(&fx, Budget { max_sessions: 1, ..Budget::default() }).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::BudgetExhausted { .. }), "user unblock: {outcome:?}");
    assert!(agent.turns > 0, "user unblock: it takes a turn");

    // Blocked again: the block clears itself once the blocker is released.
    let spent = agent.turns;
    let other = blocker(&fx, "merged");
    block_on(&fx, fx.node, other);
    let waiting = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(waiting, Outcome::Waiting { .. }), "blocked again: {waiting:?}");
    assert_eq!(agent.turns, spent, "blocked again");
    assert_eq!(crate::node_block::clearable(&fx.fleet).unwrap(), Vec::<Uuid>::new(), "blocked again");
    let unblocked_notes = || {
        let timeline = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
        timeline
            .iter()
            .filter(|e| e.kind == tod_store::node_timeline::KIND_NOTE && e.title.starts_with("Unblocked:"))
            .count()
    };
    let notes = unblocked_notes();

    set_state(&fx, other, "released");
    assert_eq!(crate::node_block::clearable(&fx.fleet).unwrap(), vec![fx.node], "released: the daemon's tick starts it");
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "released: the node went on to the end");
    assert!(agent.turns > spent, "released");
    assert!(active(&fx, fx.node).is_none(), "released");
    let history = fx.fleet.read(|conn| node_blocks::history_for_node(conn, fx.node)).unwrap();
    assert_eq!(history.len(), 2, "released: {history:?}");
    let mut cleared_by: Vec<&str> = history.iter().filter_map(|b| b.cleared_by.as_deref()).collect();
    cleared_by.sort();
    assert_eq!(cleared_by, ["autopilot", "user"], "released");
    assert_eq!(unblocked_notes(), notes + 1, "released: noted in the Activity");
    // No lessons were grouped for this node, so the whole run to the end never
    // ran the process review.
    assert!(
        agent.log.lock().unwrap().iter().all(|(kind, _)| *kind != ProtocolKind::ProcessReview),
        "a node without grouped lessons never runs the review"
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

/// A cloud supervisor's database is a slice with no other node in it: the
/// blocker cannot be read there, so the node waits (never "no longer exists")
/// and the user's machine is what clears the block.
#[test]
fn in_a_slice_replica_an_unreadable_blocker_is_a_wait_not_an_error() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let other = blocker(&fx, "active");
    block_on(&fx, fx.node, other);
    let db = fx.fleet.paths().db().to_path_buf();
    let conn = tod_store::fleet::schema::open_writer_connection(&db).unwrap();
    conn.execute("DELETE FROM nodes WHERE id = ?1", [tod_store::outline::uuid_blob::uuid_to_blob(other)]).unwrap();
    conn.execute_batch(
        "CREATE TABLE sync_slice (id INTEGER PRIMARY KEY CHECK (id = 1), node_id BLOB NOT NULL, slice_id TEXT NOT NULL, last_seq INTEGER NOT NULL);
         INSERT INTO sync_slice (id, node_id, slice_id, last_seq) VALUES (1, zeroblob(16), 's', 0);",
    )
    .unwrap();
    drop(conn);

    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(agent.turns, 0);
    assert!(active(&fx, fx.node).is_some());
    // Cleared on the user's side, the row syncs down and the run goes on.
    fx.fleet.interview("autopilot", InterviewCommand::UnblockNode { node_id: fx.node }).unwrap();
    let after = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(!matches!(&after, Outcome::Waiting { what, .. } if what.contains("blocked on")), "{after:?}");
}

#[test]
fn clear_if_shipped_clears_for_a_caller_that_does_not_run_the_node() {
    let fx = setup();
    let other = blocker(&fx, "merged");
    block_on(&fx, fx.node, other);
    assert!(!crate::node_block::clear_if_shipped(&fx.fleet, fx.node).unwrap());
    set_state(&fx, other, "done");
    assert!(crate::node_block::clear_if_shipped(&fx.fleet, fx.node).unwrap());
    assert!(active(&fx, fx.node).is_none());
}

#[test]
fn an_evaluator_may_not_block_a_node() {
    let fx = setup();
    let other = blocker(&fx, "active");
    let db = fx.fleet.paths().db().to_path_buf();
    let conn = tod_store::fleet::schema::open_writer_connection(&db).unwrap();
    let conversation = tod_store::conversation::ConversationRepo::new(&conn)
        .create(tod_store::conversation::Focus::Node(fx.node), tod_store::conversation::ProtocolKind::Evaluate, None, None, None)
        .unwrap()
        .id;
    drop(conn);
    let actor = tod_store::conversation::actor_for(conversation);
    let err = fx
        .fleet
        .interview(&actor, InterviewCommand::BlockNode { node_id: fx.node, on: other, reason: "r".into() })
        .unwrap_err();
    assert!(err.to_string().contains("evaluator"), "{err}");
    assert!(active(&fx, fx.node).is_none());
}

#[test]
fn check_now_holds_a_blocked_node_and_goes_on_once_the_blocker_shipped() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let other = blocker(&fx, "active");
    block_on(&fx, fx.node, other);
    let held = crate::lifecycle::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(held.advanced.is_none());
    assert!(held.held.as_deref().is_some_and(|h| h.contains("blocked on")), "{:?}", held.held);
    assert!(active(&fx, fx.node).is_some());
    set_state(&fx, other, "released");
    let after = crate::lifecycle::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(!after.held.as_deref().is_some_and(|h| h.contains("blocked on")), "{:?}", after.held);
    assert!(active(&fx, fx.node).is_none());
}

fn delete_row(fx: &Fixture, node: Uuid) {
    let conn = tod_store::fleet::schema::open_writer_connection(fx.fleet.paths().db()).unwrap();
    conn.execute("DELETE FROM nodes WHERE id = ?1", [tod_store::outline::uuid_blob::uuid_to_blob(node)]).unwrap();
}

/// Gap 173: a supervised node whose blocker is deleted cannot see it in its
/// slice and would wait forever; the user's side records the error on the
/// node, keeps the block, wakes nothing, and writes nothing more when it
/// finds it again.
#[test]
fn a_supervised_node_blocked_on_a_deleted_node_is_stopped_with_the_error() {
    let fx = setup();
    let other = blocker(&fx, "active");
    block_on(&fx, fx.node, other);
    delete_row(&fx, other);
    let cloud = crate::node_block::CloudBlocks::default();
    assert_eq!(cloud.candidates(&fx.fleet).unwrap(), vec![fx.node]);
    let mut wakes = 0;
    let step = cloud
        .step(&fx.fleet, fx.node, &mut |_| {
            wakes += 1;
            Ok(())
        })
        .unwrap();
    let crate::node_block::CloudStep::Broken(reason) = step else { panic!("{step:?}") };
    assert!(reason.contains("no longer exists"), "{reason}");
    assert_eq!(wakes, 0);
    assert!(active(&fx, fx.node).is_some(), "the block is kept");
    let row = fx.fleet.read(|conn| tod_store::run_state::get(conn, fx.node)).unwrap().unwrap();
    assert_eq!(row.phase, tod_store::run_state::Phase::Stopped);
    assert!(row.reason_text.contains("no longer exists"), "{}", row.reason_text);
    // Found again: unchanged.
    let at = row.updated_at;
    cloud.step(&fx.fleet, fx.node, &mut |_| Ok(())).unwrap();
    let again = fx.fleet.read(|conn| tod_store::run_state::get(conn, fx.node)).unwrap().unwrap();
    assert_eq!(again.updated_at, at, "no rewrite every tick");
}

/// Gap 173: a satisfied block is cleared and the supervisor woken; a wake that
/// fails is retried on later ticks (the block is gone, so nothing else would).
#[test]
fn a_failed_wake_after_the_block_cleared_is_retried_until_it_succeeds() {
    let fx = setup();
    let other = blocker(&fx, "active");
    block_on(&fx, fx.node, other);
    let cloud = crate::node_block::CloudBlocks::default();
    let idle = cloud.step(&fx.fleet, fx.node, &mut |_| panic!("not shipped")).unwrap();
    assert_eq!(idle, crate::node_block::CloudStep::Idle);

    set_state(&fx, other, "released");
    let mut attempts = 0;
    let err = cloud
        .step(&fx.fleet, fx.node, &mut |_| {
            attempts += 1;
            anyhow::bail!("sandbox unreachable")
        })
        .unwrap_err();
    assert!(format!("{err:#}").contains("sandbox unreachable"), "{err:#}");
    assert!(active(&fx, fx.node).is_none(), "cleared");
    assert!(cloud.owes_wake(fx.node));
    assert!(crate::node_block::clearable(&fx.fleet).unwrap().is_empty());
    assert!(cloud.candidates(&fx.fleet).unwrap().is_empty(), "backing off: not found again at once");
    let later = tod_store::outline::uuid_blob::now_ms() + crate::node_block::WAKE_RETRY_MAX_MS;
    assert_eq!(cloud.candidates_at(&fx.fleet, later).unwrap(), vec![fx.node], "found again, for its wake");

    let second = cloud.step(&fx.fleet, fx.node, &mut |_| {
        attempts += 1;
        anyhow::bail!("still down")
    });
    assert!(second.is_err());
    let woken = cloud
        .step(&fx.fleet, fx.node, &mut |_| {
            attempts += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(woken, crate::node_block::CloudStep::Woken);
    assert_eq!(attempts, 3);
    assert!(!cloud.owes_wake(fx.node));
    assert!(cloud.candidates(&fx.fleet).unwrap().is_empty(), "done: nothing more to find");
}

#[test]
fn one_node_has_one_cloud_block_step_in_flight() {
    let fx = setup();
    let other = blocker(&fx, "released");
    block_on(&fx, fx.node, other);
    let cloud = crate::node_block::CloudBlocks::default();
    let mut inner = None;
    let outer = cloud
        .step(&fx.fleet, fx.node, &mut |node| {
            inner = Some(cloud.step(&fx.fleet, node, &mut |_| panic!("a second wake")).unwrap());
            Ok(())
        })
        .unwrap();
    assert_eq!(outer, crate::node_block::CloudStep::Woken);
    assert_eq!(inner, Some(crate::node_block::CloudStep::Busy));
}

/// Gap 173: the retry of a wake backs off, and gives up for a node that
/// cannot be woken, instead of logging every tick forever.
#[test]
fn a_wake_that_never_succeeds_backs_off_and_is_given_up() {
    let fx = setup();
    let other = blocker(&fx, "released");
    block_on(&fx, fx.node, other);
    let cloud = crate::node_block::CloudBlocks::default();
    let mut last = String::new();
    for n in 1..=crate::node_block::WAKE_RETRY_LIMIT {
        let err = cloud.step(&fx.fleet, fx.node, &mut |_| anyhow::bail!("sandbox gone")).unwrap_err();
        last = format!("{err:#}");
        assert_eq!(cloud.owes_wake(fx.node), n < crate::node_block::WAKE_RETRY_LIMIT, "after {n}");
        assert!(cloud.candidates(&fx.fleet).unwrap().is_empty(), "not again at once after {n}");
    }
    assert!(last.contains("giving up"), "{last}");
}

#[test]
fn an_owed_wake_is_forgotten_when_the_node_left_the_cloud() {
    let fx = setup();
    let other = blocker(&fx, "released");
    block_on(&fx, fx.node, other);
    let cloud = crate::node_block::CloudBlocks::default();
    assert!(cloud.step(&fx.fleet, fx.node, &mut |_| anyhow::bail!("down")).is_err());
    assert!(cloud.owes_wake(fx.node));
    cloud.forget(fx.node);
    assert!(!cloud.owes_wake(fx.node));
}
