//! A context change the orchestrator marked on a running node is taken at
//! the supervisor's next stopping point: the node is moved back when its
//! state no longer holds, the current conversation's session is ended (said
//! in its transcript), and the mark is remembered so it is taken once.

mod common;

use common::{Temp, app_database, config, git, in_the_cloud, seed, serve};
use std::path::Path;
use std::time::Duration;
use tod_supervisor::orchestrator::Orchestrator;
use tod_supervisor::{Woke, context, wake};

fn remote(base: &Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(base.join("orchestrator").join("users").join("alice").join("tod.db")).unwrap();
    conn.busy_timeout(Duration::from_secs(10)).unwrap();
    conn
}

fn context_notes(conn: &rusqlite::Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT body FROM conversation_turns WHERE role = 'rotation' AND body LIKE 'The context changed%'")
        .unwrap();
    stmt.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

#[test]
fn a_context_change_is_taken_at_the_next_stopping_point() {
    let tmp = Temp::new("context");
    let base = tmp.0.clone();

    let orch_url = serve(&base);
    let app = base.join("app");
    let node = app_database(&app, |_, node| in_the_cloud(&app, node));
    seed(&orch_url, &app, &base.join("snap.db"));
    let orchestrator = Orchestrator::new(orch_url.clone(), "alice", node.to_string());

    let workspace = base.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    git(&workspace, &["init", "--quiet"]);

    // A first wake: no mark yet; it leaves a conversation behind.
    let woke = wake(config(&orchestrator, node, &base)).unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "{woke:?}");
    assert!(context_notes(&remote(&base)).is_empty());
    assert_eq!(context::load_seen(&base.join("supervisor")), 0);

    // Meanwhile, the node is put in `review` with its plan still open (its
    // state no longer holds) and the orchestrator marks its context changed,
    // as `impact_handler` does.
    let mark = 1_000_000;
    {
        let conn = remote(&base);
        conn.execute("UPDATE node_lifecycle SET state = 'review' WHERE node_id = ?1", [node.as_bytes().to_vec()])
            .unwrap();
        tod_store::cloud_nodes::mark_context_changed(&conn, node, mark).unwrap();
    }

    let woke = wake(config(&orchestrator, node, &base)).unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "{woke:?}");
    assert_eq!(context::load_seen(&base.join("supervisor")), mark, "the mark was taken");
    let notes = context_notes(&remote(&base));
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("`review` no longer holds, so the supervisor moved the node back to"), "{notes:?}");

    // Taken once: another wake with no new mark adds no note.
    let woke = wake(config(&orchestrator, node, &base)).unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "{woke:?}");
    assert_eq!(context_notes(&remote(&base)).len(), 1);
}
