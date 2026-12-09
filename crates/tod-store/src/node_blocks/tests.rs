use super::*;
use crate::fleet::schema;
use crate::outline::repos::NodeRepo;

fn setup() -> (Connection, Uuid, Uuid) {
    let dir = tod_test_util::scratch_dir(format!("tod-node-blocks-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    NodeRepo::new(&conn).create_with_id(a, "a", "A").unwrap();
    NodeRepo::new(&conn).create_with_id(b, "b", "B").unwrap();
    (conn, a, b)
}

#[test]
fn blocks_and_clears_and_keeps_the_history() {
    let (conn, a, b) = setup();
    let block = block(&conn, "user", a, b, "needs the history table").unwrap();
    assert!(block.is_active());
    assert_eq!(active_for_node(&conn, a).unwrap().unwrap().blocked_on_node_id, b);
    assert!(list_active(&conn).unwrap().iter().any(|block| block.node_id == a));
    let cleared = clear(&conn, a, CLEARED_BY_AUTOPILOT).unwrap();
    assert_eq!(cleared.cleared_by.as_deref(), Some("autopilot"));
    assert!(active_for_node(&conn, a).unwrap().is_none());
    assert_eq!(history_for_node(&conn, a).unwrap().len(), 1);
    assert!(clear(&conn, a, "user").unwrap_err().to_string().contains("not blocked"));
}

#[test]
fn the_same_block_is_idempotent_and_another_blocker_is_refused() {
    let (conn, a, b) = setup();
    let c = Uuid::new_v4();
    NodeRepo::new(&conn).create_with_id(c, "c", "C").unwrap();
    let first = block(&conn, "agent", a, b, "r").unwrap();
    assert_eq!(block(&conn, "agent", a, b, "r").unwrap().id, first.id);
    assert!(block(&conn, "agent", a, c, "r").unwrap_err().to_string().contains("already blocked"));
}

#[test]
fn refuses_itself_a_cycle_a_missing_node_and_no_reason() {
    let (conn, a, b) = setup();
    assert!(block(&conn, "user", a, a, "r").unwrap_err().to_string().contains("itself"));
    assert!(block(&conn, "user", a, Uuid::new_v4(), "r").unwrap_err().to_string().contains("no node"));
    assert!(block(&conn, "user", a, b, "  ").unwrap_err().to_string().contains("reason"));
    block(&conn, "user", a, b, "r").unwrap();
    assert!(block(&conn, "user", b, a, "r").unwrap_err().to_string().contains("cycle"));
}

#[test]
fn a_deleted_blocker_leaves_the_block_in_place() {
    let (conn, a, b) = setup();
    block(&conn, "user", a, b, "r").unwrap();
    conn.execute("DELETE FROM nodes WHERE id = ?1", params![uuid_to_blob(b)]).unwrap();
    // Not cascaded away: the autopilot has to see it and say so.
    assert_eq!(active_for_node(&conn, a).unwrap().unwrap().blocked_on_node_id, b);
}

#[test]
fn a_block_is_journaled() {
    let (conn, a, b) = setup();
    block(&conn, "user", a, b, "r").unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM journey_changes WHERE tbl = 'node_blocks'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    clear(&conn, a, "user").unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM journey_changes WHERE tbl = 'node_blocks'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2);
}

#[test]
fn release_dependencies_are_idempotent_and_check_every_branch_for_cycles() {
    let (conn, a, b) = setup();
    let c = Uuid::new_v4();
    NodeRepo::new(&conn).create_with_id(c, "c", "C").unwrap();

    require_release(&conn, "agent", a, b, "r").unwrap();
    let other = require_release(&conn, "agent", a, c, "r").unwrap();
    assert_eq!(require_release(&conn, "agent", a, c, "r").unwrap().id, other.id);
    assert!(require_release(&conn, "agent", c, a, "r").unwrap_err().to_string().contains("cycle"));

    clear_block(&conn, a, other.id, "user").unwrap();
    let remaining = active_blocks(&conn, a).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].blocked_on_node_id, b);
}
