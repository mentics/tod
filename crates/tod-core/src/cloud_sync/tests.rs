use super::*;
use std::net::TcpListener;
use tod_store::outline::OutlineMutation;

/// Each path that readies a node's sandbox trusts the proxy CA (the install
/// does it inside `install` / `install_into_fork`). These paths reach the
/// network, so this pins the wiring in their source: ensure_supervisor (before
/// its Current / Install / BrokenNew split, which Start, reinstall and Reset
/// environment all take), the fork-with-files path of `make_sandbox`, and adoption.
#[test]
fn every_path_that_readies_a_node_sandbox_trusts_the_proxy_ca() {
    let ensure = include_str!("../cloud_sync.rs");
    let trust = ensure.find("node::prepare_shell(&bx").expect("ensure_supervisor trusts the CA");
    let split = ensure.find("match supervisor_state(made_now").unwrap();
    assert!(trust < split, "trust must come before the Current/Install split");
    let provision = include_str!("../../../tod-store/src/fleet/provision.rs");
    let fork = provision.find("} else if golden_has_tod_files {").unwrap();
    let relay = fork + provision[fork..].find("node::start_relay").unwrap();
    assert!(provision[fork..relay].contains("node::prepare_shell"), "the golden-has-files fork path trusts the CA");
    assert!(include_str!("adopt.rs").contains("node::prepare_shell"), "adoption trusts the CA");
    let node = include_str!("../../../tod-sandbox/src/node.rs");
    for f in ["pub fn install(", "pub fn install_into_fork("] {
        let at = node.find(f).unwrap();
        assert!(node[at..at + 600].contains("prepare_shell"), "{f} trusts the CA");
    }
}

#[test]
fn user_names_are_what_the_orchestrator_accepts() {
    assert_eq!(user_name("Joel Shellman").as_deref(), Some("joel-shellman"));
    assert_eq!(user_name("..-alice").as_deref(), Some("alice"));
    assert_eq!(user_name("  ").as_deref(), None);
    assert_eq!(user_name(&"x".repeat(80)).map(|u| u.len()), Some(64));
}

#[test]
fn a_sandbox_made_for_another_orchestrator_user_is_not_reused() {
    assert_eq!(sandbox_user_reason("node-a", "me", "me"), None);
    let why = sandbox_user_reason("node-a", "jshellman", "jshellman-live-verify").unwrap();
    assert!(why.contains("node-a") && why.contains("jshellman,") && why.contains("jshellman-live-verify"), "{why}");
}

#[test]
fn a_claude_node_without_a_token_fails_before_anything_is_created() {
    let err = require_claude_token(None, None).unwrap_err().to_string();
    assert!(err.contains("Settings → Cloud sandboxes → Claude subscription"), "{err}");
    assert!(require_claude_token(Some("claude"), Some("  ".into())).is_err());
    // The mock needs none, but still gets one that is there.
    assert_eq!(require_claude_token(Some("mock"), None).unwrap(), None);
    assert_eq!(require_claude_token(Some("mock"), Some("t".into())).unwrap().as_deref(), Some("t"));
    assert_eq!(require_claude_token(None, Some(" t ".into())).unwrap().as_deref(), Some("t"));
}

#[test]
fn a_sandbox_made_now_never_gets_files_installed_into_it() {
    // Healthy: nothing to do, whatever was recorded.
    assert_eq!(supervisor_state(true, None, "new", true), SupervisorState::Current);
    // Not answering with this build's relay: the golden is at fault, so an error, not an install.
    assert_eq!(supervisor_state(true, Some("new"), "new", false), SupervisorState::BrokenNew);
}

#[test]
fn a_sandbox_that_lacks_this_builds_supervisor_gets_it() {
    // An old sandbox whose relay is not this build's (the one-time upgrade
    // path for sandboxes the old creator made).
    assert!(matches!(supervisor_state(false, Some("new"), "new", false), SupervisorState::Install { .. }));
    // Its relay answers, but it was given an older install (supervisor or bundles changed).
    let SupervisorState::Install { why } = supervisor_state(false, Some("old"), "new", true) else { panic!() };
    assert!(why.contains("older install"), "{why}");
    // Nothing recorded for it counts as old.
    assert!(matches!(supervisor_state(false, None, "new", true), SupervisorState::Install { .. }));
    // Current and healthy: left alone.
    assert_eq!(supervisor_state(false, Some("new"), "new", true), SupervisorState::Current);
}

#[test]
fn remotes_become_https() {
    assert_eq!(https_repo_url("git@github.com:o/r.git").as_deref(), Some("https://github.com/o/r.git"));
    assert_eq!(https_repo_url("ssh://git@github.com:22/o/r").as_deref(), Some("https://github.com/o/r"));
    assert_eq!(https_repo_url("https://github.com/o/r").as_deref(), Some("https://github.com/o/r"));
    assert_eq!(https_repo_url("C:/src/repo"), None);
    assert_eq!(https_repo_url("/home/me/repo"), None);
}

#[test]
fn state_round_trips_and_defaults_when_missing() {
    let root = temp_root("state");
    assert_eq!(CloudSyncState::load(&root).unwrap(), CloudSyncState::default());
    let mut s = CloudSyncState { seeded: true, sent_after: 3, feed_after: 9, ..Default::default() };
    s.nodes.insert("n".into(), LegacyCloudNode { sandbox: "node-n".into(), user: "u".into(), accepted_at_ms: 1, lost_at: None });
    s.save(&root).unwrap();
    assert_eq!(CloudSyncState::load(&root).unwrap(), s);
    let _ = std::fs::remove_dir_all(&root);
}

fn temp_root(tag: &str) -> PathBuf {
    let root = tod_test_util::scratch_dir(format!("tod-cloud-sync-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn start_orchestrator(base: &Path) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tod_orchestrator::Server::new(tod_orchestrator::Config {
        base: base.to_path_buf(),
        // `/cli` is not used here.
        tod_cli: base.join("no-tod-cli"),
        tod_cli_prefix: Vec::new(),
    })
    .unwrap();
    std::thread::spawn(move || server.serve(listener));
    format!("http://127.0.0.1:{port}")
}

fn add_list(fleet: &FleetStore, slug: &str) {
    fleet
        .enqueue_outline(OutlineMutation::CreateList { slug: slug.into(), title: slug.to_uppercase() })
        .unwrap();
    fleet.writer().flush().unwrap();
}

fn lists(fleet: &FleetStore) -> Vec<String> {
    let conn = rusqlite::Connection::open(fleet.paths().db()).unwrap();
    let mut stmt = conn.prepare("SELECT slug FROM lists ORDER BY slug").unwrap();
    stmt.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

fn lists_in(db: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn.prepare("SELECT slug FROM lists ORDER BY slug").unwrap();
    stmt.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

/// What a node's supervisor sends reaches the app, and neither side gets
/// its own changes back.
#[test]
fn a_supervisors_changes_reach_the_app_and_nothing_is_echoed() {
    let base = temp_root("orch-clients");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url.clone(), None).with_client("app-test");
    let root = temp_root("app-clients");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "first");
    sync(&app, &root, &orch, "alice").unwrap();

    // The supervisor's copy, seeded from the orchestrator's snapshot.
    let replica = temp_root("replica");
    let snapshot = ureq::get(format!("{url}/users/alice/snapshot"))
        .call()
        .unwrap()
        .body_mut()
        .read_to_vec()
        .unwrap();
    std::fs::write(replica.join("seed.db"), &snapshot).unwrap();
    let pull_after = sync::last_seq(&connect(&replica.join("seed.db")).unwrap()).unwrap();
    sync::restore(&replica.join("seed.db"), &replica.join("tod.db")).unwrap();
    let copy = FleetStore::open(&replica).unwrap();
    let push_after = sync::last_seq(&connect(copy.paths().db()).unwrap()).unwrap();
    add_list(&copy, "from-supervisor");
    let outbox = sync::export_changes(&connect(copy.paths().db()).unwrap(), push_after).unwrap();
    assert!(!outbox.is_empty());
    let sent = ureq::post(format!("{url}/users/alice/changes"))
        .header(sync::CLIENT_HEADER, "supervisor-n1")
        .send_json(&outbox)
        .unwrap();
    assert_eq!(sent.status(), 200);

    // The app gets it, and its views are told: a change that arrives from
    // the cloud must reach the screen without the user doing anything.
    let mut told = app.subscribe_changes();
    while told.try_recv().is_ok() {}
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(report.received >= 1, "{report:?}");
    assert!(told.try_recv().is_ok(), "a synced change was applied but the app was never told");
    assert!(lists(&app).contains(&"from-supervisor".to_string()));

    // The app's next change goes up, and is not echoed to the app...
    add_list(&app, "from-app-2");
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(report.sent >= 1 && report.received == 0, "{report:?}");
    // ...but reaches the supervisor, which never gets its own back.
    let mut feed: serde_json::Value = ureq::get(format!("{url}/users/alice/changes?after={pull_after}"))
        .header(sync::CLIENT_HEADER, "supervisor-n1")
        .call()
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    let changes: Vec<Change> = serde_json::from_value(feed["changes"].take()).unwrap();
    let slugs: Vec<String> = changes
        .iter()
        .filter(|c| c.table == "lists")
        .filter_map(|c| match c.after.as_ref()?.get("slug")? {
            sync::SqlValue::Text(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert!(slugs.contains(&"from-app-2".to_string()), "{slugs:?}");
    assert!(!slugs.contains(&"from-supervisor".to_string()), "{slugs:?}");

    drop(app);
    drop(copy);
    for r in [root, base, replica] {
        let _ = std::fs::remove_dir_all(r);
    }
}

/// What the user sees of a node in the cloud: its supervisor's heartbeat
/// reaches the app through the orchestrator on a sync, the app is told, and
/// the node reads as working until the run ends.
#[test]
fn a_cloud_nodes_heartbeat_reaches_the_app_and_it_shows_as_working() {
    use crate::next_actor::{self, NextActor, Work, YouReason};
    let base = temp_root("orch-beat");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url.clone(), None).with_client("app-test");
    let root = temp_root("app-beat");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "t");
    let list_id = app.list_outline_lists().unwrap()[0].id;
    let node = uuid::Uuid::new_v4();
    app.enqueue_outline(OutlineMutation::CreateNode {
        node_id: Some(node),
        list_id,
        parent_id: None,
        anchor_id: None,
        position: tod_store::outline::CreatePosition::Below,
        title: "cloud node".into(),
    })
    .unwrap();
    app.enqueue_outline(OutlineMutation::EnableCapabilities {
        node_id: node,
        capabilities: vec![tod_store::outline::Capability::Lifecycle],
    })
    .unwrap();
    app.writer().flush().unwrap();
    sync(&app, &root, &orch, "alice").unwrap();
    let standing = |app: &FleetStore| {
        app.reload_if_stale().unwrap();
        next_actor::compute(app, &root).unwrap().remove(&node).expect("the node has Lifecycle").actor
    };
    assert!(matches!(standing(&app), NextActor::You { why: YouReason::NotStarted, .. }));

    // The supervisor's copy, as in the test above, says it is working.
    let replica = temp_root("replica-beat");
    let snapshot =
        ureq::get(format!("{url}/users/alice/snapshot")).call().unwrap().body_mut().read_to_vec().unwrap();
    std::fs::write(replica.join("seed.db"), &snapshot).unwrap();
    sync::restore(&replica.join("seed.db"), &replica.join("tod.db")).unwrap();
    let copy = FleetStore::open(&replica).unwrap();
    let push = |after: i64| {
        let outbox = sync::export_changes(&connect(copy.paths().db()).unwrap(), after).unwrap();
        let sent = ureq::post(format!("{url}/users/alice/changes"))
            .header(sync::CLIENT_HEADER, "supervisor-n1")
            .send_json(&outbox)
            .unwrap();
        assert_eq!(sent.status(), 200);
        outbox.iter().map(|c| c.seq).max().unwrap_or(after)
    };
    let mut pushed = sync::last_seq(&connect(copy.paths().db()).unwrap()).unwrap();
    let now = tod_store::outline::uuid_blob::now_ms();
    tod_store::cloud_activity::beat(&connect(copy.paths().db()).unwrap(), node, "active", now).unwrap();
    pushed = push(pushed);

    let mut told = app.subscribe_changes();
    while told.try_recv().is_ok() {}
    sync(&app, &root, &orch, "alice").unwrap();
    assert!(told.try_recv().is_ok(), "the heartbeat was applied but the app was never told");
    match standing(&app) {
        NextActor::Working { what: Work::Cloud, since } => assert_eq!(since, now),
        other => panic!("a node its supervisor is working on reads as {other:?}"),
    }

    // The run ends; the app is told, and the node no longer claims to work.
    tod_store::cloud_activity::idle(&connect(copy.paths().db()).unwrap(), node, now + 1).unwrap();
    push(pushed);
    while told.try_recv().is_ok() {}
    sync(&app, &root, &orch, "alice").unwrap();
    assert!(told.try_recv().is_ok(), "the run ended but the app was never told");
    assert!(matches!(standing(&app), NextActor::You { why: YouReason::NotStarted, .. }), "{:?}", standing(&app));

    drop(app);
    drop(copy);
    for r in [root, base, replica] {
        let _ = std::fs::remove_dir_all(r);
    }
}

/// A reply a supervisor is streaming reaches the app through the orchestrator
/// while the turn runs, and is gone from the app once the turn has ended.
#[test]
fn a_cloud_nodes_reply_in_flight_reaches_the_app_and_goes_when_the_turn_ends() {
    let base = temp_root("orch-live");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url.clone(), None).with_client("app-test");
    let root = temp_root("app-live");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "t");
    let list_id = app.list_outline_lists().unwrap()[0].id;
    let node = uuid::Uuid::new_v4();
    app.enqueue_outline(OutlineMutation::CreateNode {
        node_id: Some(node),
        list_id,
        parent_id: None,
        anchor_id: None,
        position: tod_store::outline::CreatePosition::Below,
        title: "cloud node".into(),
    })
    .unwrap();
    app.writer().flush().unwrap();
    sync(&app, &root, &orch, "alice").unwrap();

    let replica = temp_root("replica-live");
    let snapshot =
        ureq::get(format!("{url}/users/alice/snapshot")).call().unwrap().body_mut().read_to_vec().unwrap();
    std::fs::write(replica.join("seed.db"), &snapshot).unwrap();
    sync::restore(&replica.join("seed.db"), &replica.join("tod.db")).unwrap();
    let copy = FleetStore::open(&replica).unwrap();
    let push = |after: i64| {
        let outbox = sync::export_changes(&connect(copy.paths().db()).unwrap(), after).unwrap();
        ureq::post(format!("{url}/users/alice/changes"))
            .header(sync::CLIENT_HEADER, "supervisor-n1")
            .send_json(&outbox)
            .unwrap();
        outbox.iter().map(|c| c.seq).max().unwrap_or(after)
    };
    let mut pushed = sync::last_seq(&connect(copy.paths().db()).unwrap()).unwrap();
    let conversation = uuid::Uuid::new_v4();
    let parts = vec![
        tod_agent::ReplyPart::Text { text: "reading the plan".into() },
        tod_agent::ReplyPart::Tool { id: "t1".into(), title: "Read plan.md".into(), status: "completed".into() },
    ];
    tod_store::conversation_live::set(&connect(copy.paths().db()).unwrap(), node, conversation, &parts, 5).unwrap();
    pushed = push(pushed);
    sync(&app, &root, &orch, "alice").unwrap();
    let live = app.read(|conn| tod_store::conversation_live::get(conn, node)).unwrap().expect("the app has the reply in flight");
    assert_eq!((live.conversation_id, live.parts), (conversation, parts));

    tod_store::conversation_live::clear(&connect(copy.paths().db()).unwrap(), node).unwrap();
    push(pushed);
    sync(&app, &root, &orch, "alice").unwrap();
    assert_eq!(app.read(|conn| tod_store::conversation_live::get(conn, node)).unwrap(), None);

    drop(app);
    drop(copy);
    for r in [root, base, replica] {
        let _ = std::fs::remove_dir_all(r);
    }
}

/// The app's store and the orchestrator's copy converge: the seed, the
/// app's outbox going up, a change made on the orchestrator coming down,
/// and nothing echoed either way.
#[test]
fn the_app_and_the_orchestrator_converge() {
    let base = temp_root("orch");
    let orch = HttpOrchestrator::new(start_orchestrator(&base), None);
    let remote_db = base.join("users").join("alice").join("tod.db");

    let root = temp_root("app");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "first");
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(report.seeded);
    assert_eq!(report.received, 0, "the seed is not echoed back: {report:?}");
    assert_eq!(lists_in(&remote_db), lists(&app));

    add_list(&app, "from-app");
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(!report.seeded);
    assert!(report.sent >= 1, "{report:?}");
    assert_eq!(report.received, 0, "the app's own changes are not echoed: {report:?}");
    assert!(lists_in(&remote_db).contains(&"from-app".to_string()));

    // A change on the orchestrator's copy (as `tod-cli` there would make),
    // logged by its sync triggers.
    {
        let conn = rusqlite::Connection::open(&remote_db).unwrap();
        conn.busy_timeout(Duration::from_secs(10)).unwrap();
        conn.execute(
            "INSERT INTO lists (id, slug, title, created_at, updated_at) VALUES (?1, 'from-cloud', 'C', 0, 0)",
            [uuid::Uuid::new_v4().as_bytes().to_vec()],
        )
        .unwrap();
    }
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(report.received >= 1, "{report:?}");
    assert_eq!(report.sent, 0, "{report:?}");
    assert_eq!(lists(&app), lists_in(&remote_db));

    // Quiet: what the app received is not sent back, and nothing new comes down.
    let quiet = sync(&app, &root, &orch, "alice").unwrap();
    assert_eq!((quiet.sent, quiet.received), (0, 0), "{quiet:?}");

    drop(app);
    for r in [root, base] {
        let _ = std::fs::remove_dir_all(r);
    }
}

#[test]
fn the_origin_comes_from_the_checkout_or_the_error_says_what_was_tried() {
    let root = temp_root("origin-url");
    let fleet = FleetStore::open(&root).unwrap();
    let repo = root.join("checkout");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        assert!(std::process::Command::new("git").arg("-C").arg(&repo).args(args).status().unwrap().success());
    };
    git(&["init", "-q"]);
    git(&["remote", "add", "origin", "git@github.com:owner/repo.git"]);
    let url = origin_url_of(&fleet, "n", repo.to_str().unwrap()).unwrap();
    assert_eq!(url, "https://github.com/owner/repo.git");
    let err = origin_url_of(&fleet, "n", "/workspace/not-here").unwrap_err().to_string();
    assert!(err.contains("not a checkout on this machine") && err.contains("https://github.com/owner/repo"), "{err}");
}

#[test]
fn github_remote_url_prefers_origin_then_any_remote() {
    let both = "remote.fs.url git@github.com:o/a.git\nremote.origin.url https://github.com/o/b.git";
    assert_eq!(github_remote_url(both).as_deref(), Some("https://github.com/o/b.git"));
    let only_fs = "remote.fs.url git@github.com:Cofactr/flagship.git";
    assert_eq!(github_remote_url(only_fs).as_deref(), Some("https://github.com/Cofactr/flagship.git"));
    assert_eq!(github_remote_url(""), None);
}

#[test]
fn a_nodes_problem_reaches_the_apps_log_on_a_sync_and_only_once() {
    use crate::logging::buffer::{self, Level3, LogFilter, LogSource};
    let base = temp_root("orch-problems");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url.clone(), None).with_client("app-test");
    let root = temp_root("app-problems");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "first");
    // The first sync seeds and reads from now: nothing old is replayed.
    sync(&app, &root, &orch, "alice").unwrap();

    // A supervisor forwards one with its next request.
    let sent = ureq::post(format!("{url}/users/alice/nodes/n-problems/problems"))
        .header(sync::CLIENT_HEADER, "supervisor-n-problems")
        .send_json(serde_json::json!([
            {"time": 1, "level": "error", "process": "tod-relay", "message": "relay-boom-marker"}
        ]))
        .unwrap();
    assert_eq!(sent.status(), 200);

    let marker = |entries: Vec<buffer::LogEntry>| {
        entries.into_iter().filter(|e| e.message.contains("relay-boom-marker")).collect::<Vec<_>>()
    };
    sync(&app, &root, &orch, "alice").unwrap();
    let got = marker(buffer::snapshot(LogFilter::All));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].level, Level3::Error);
    assert_eq!(got[0].source, LogSource::Relay);
    assert!(got[0].message.starts_with("[node n-problems]"), "{}", got[0].message);

    // The cursor is saved: the next sync does not repeat it.
    sync(&app, &root, &orch, "alice").unwrap();
    assert_eq!(marker(buffer::snapshot(LogFilter::All)).len(), 1);
    assert!(CloudSyncState::load(&root).unwrap().problems_after.is_some());
}

/// Two sandboxes' supervisors see the same failure; their reports come through
/// the orchestrator's problem forwarding and one sync groups them into one
/// incident and holds both nodes (`incident::cloud`).
#[test]
fn incident_reports_from_two_supervisors_become_one_incident_and_hold_both_nodes() {
    use tod_store::outline::{CreatePosition, OutlineMutation};
    let base = temp_root("orch-incidents");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url.clone(), None).with_client("app-test");
    let root = temp_root("app-incidents");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "first");
    let list_id = app.list_outline_lists().unwrap()[0].id;
    let nodes: Vec<uuid::Uuid> = (0..2).map(|_| uuid::Uuid::new_v4()).collect();
    for (i, node) in nodes.iter().enumerate() {
        app.enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(*node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: format!("n{i}"),
        })
        .unwrap();
    }
    app.writer().flush().unwrap();
    for node in &nodes {
        // Their Files run in a sandbox, so the sync keeps their cloud records.
        crate::runner_place::test_support::set_files(&app, *node, crate::runner_place::test_support::sandbox(), false);
    }
    sync(&app, &root, &orch, "alice").unwrap();
    {
        let conn = rusqlite::Connection::open(root.join("tod.db")).unwrap();
        for node in &nodes {
            tod_store::cloud_nodes::upsert(&conn, *node, "node-sandbox", "alice", 1).unwrap();
        }
    }
    let _ = app.reload_if_stale();

    crate::incident::set_enabled(true);
    let error = "GitHub rejected the token (HTTP 401): it is expired, revoked, or mistyped";
    for node in &nodes {
        let dir = temp_root("supervisor-problems");
        crate::incident::cloud::report_failure(
            &dir,
            *node,
            tod_store::incident_class::Source::Github,
            "looking at GitHub",
            error,
        );
        let lines: Vec<serde_json::Value> =
            tod_problems::read_since(&dir, &mut tod_problems::Cursor::new()).unwrap().iter().map(tod_problems::to_json).collect();
        let sent = ureq::post(format!("{url}/users/alice/nodes/{node}/problems"))
            .header(sync::CLIENT_HEADER, format!("supervisor-{node}"))
            .send_json(serde_json::Value::Array(lines))
            .unwrap();
        assert_eq!(sent.status(), 200);
    }
    sync(&app, &root, &orch, "alice").unwrap();

    let open = app.read(|conn| tod_store::incidents::list_open(conn)).unwrap();
    assert_eq!(open.len(), 1, "one incident for both nodes: {open:?}");
    for node in &nodes {
        assert!(crate::incident::cloud::is_held(&app, *node).unwrap(), "{node} is held in its sandbox");
    }
    crate::incident::set_enabled(false);
}

#[test]
fn a_cloud_node_is_working_only_while_its_supervisor_is_beating() {
    use tod_store::interview::InterviewCommand;
    use tod_store::waits::NewWait;
    let root = temp_root("cloud-working");
    let fleet = FleetStore::open(&root).unwrap();
    add_list(&fleet, "t");
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    for title in ["working", "awaiting"] {
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: None,
                list_id,
                parent_id: None,
                anchor_id: None,
                position: tod_store::outline::CreatePosition::Below,
                title: title.into(),
            })
            .unwrap();
    }
    fleet.writer().flush().unwrap();
    fleet.reload_if_stale().unwrap();
    let nodes = fleet.flatten_outline(list_id).unwrap();
    let ids: Vec<uuid::Uuid> = nodes.iter().map(|n| n.node.id).collect();
    // Who is next is only worked out for nodes with Lifecycle.
    for id in &ids {
        fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: *id,
                capabilities: vec![tod_store::outline::Capability::Lifecycle],
            })
            .unwrap();
    }
    fleet.writer().flush().unwrap();
    for id in &ids {
        // The row's sandbox comes from the node's Files location.
        fleet
            .enqueue(FleetMutation::RecordFilesLocation {
                location: tod_store::fleet::FilesLocation {
                    node_id: id.to_string(),
                    source_node_id: id.to_string(),
                    recipe: String::new(),
                    repo: None,
                    container: None,
                    worktree_path: None,
                    worktree_lease_id: None,
                    worktree_lease_holder: None,
                    sandbox: Some("s".into()),
                    created_at: 0,
                },
            })
            .unwrap();
        fleet
            .enqueue(FleetMutation::CloudNodeUpsert { node: *id, user: "u".into(), accepted_at: 1 })
            .unwrap();
    }
    fleet.writer().flush().unwrap();
    assert!(
        working_in_cloud(&fleet).unwrap().is_empty(),
        "assigned to the cloud and waiting on nothing is not working: nothing proves a supervisor is at it"
    );

    // A live heartbeat is what makes a node working.
    let db = connect(fleet.paths().db()).unwrap();
    let now = tod_store::outline::uuid_blob::now_ms();
    tod_store::cloud_activity::beat(&db, ids[0], "active", now).unwrap();
    fleet.reload_if_stale().unwrap();
    let working = working_in_cloud(&fleet).unwrap();
    assert_eq!(working.iter().map(|w| w.node_id).collect::<Vec<_>>(), vec![ids[0]]);

    // A wake that ended stopped, a heartbeat that went stale, and a node that
    // only waits are none of them working.
    tod_store::cloud_activity::idle_stopped(&db, ids[0], Some("budget spent"), now).unwrap();
    tod_store::cloud_activity::beat(&db, ids[1], "active", now - 10 * tod_store::cloud_activity::STALE_AFTER_MS).unwrap();
    fleet.reload_if_stale().unwrap();
    assert!(working_in_cloud(&fleet).unwrap().is_empty());
    tod_store::cloud_activity::beat(&db, ids[1], "active", now).unwrap();
    fleet
        .interview(
            "test",
            InterviewCommand::RecordWait { node_id: ids[1], wait: NewWait::event("github:pr 1 checks", now + 86_400_000) },
        )
        .unwrap();
    fleet.writer().flush().unwrap();
    fleet.reload_if_stale().unwrap();
    assert_eq!(
        working_in_cloud(&fleet).unwrap().iter().map(|w| w.node_id).collect::<Vec<_>>(),
        vec![ids[1]],
        "a live heartbeat beats a pending wait, as it does for the tree's status"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_supervisor_gets_release_profiles_and_coding_agent_settings() {
    use tod_store::settings::{RepoProfile, RepoProfileSetting};
    let dir = tod_test_util::scratch_dir(format!("tod-supervisor-settings-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = tod_store::TodSettings::default();
    settings.lifecycle.repo_profiles = vec![RepoProfileSetting { repo: "acme/*".into(), profile: RepoProfile::Merge }];
    settings.pr_readiness.max_rounds = 7;
    settings.set_platform_for(tod_store::AgentRole::Default, tod_agent::AgentPlatform::OpenAi);
    settings.set_platform_for(tod_store::AgentRole::Chat, tod_agent::AgentPlatform::Cursor);
    settings.agent_provider_order = Some(vec![tod_agent::AgentPlatform::OpenAi]);
    settings.log_max_size_kb = 4321;
    settings.save(&tod_store::TodPaths::at(&dir)).unwrap();

    let yaml = super::supervisor_settings(&dir).unwrap();
    let sandbox_root = dir.join("sandbox");
    std::fs::create_dir_all(&sandbox_root).unwrap();
    std::fs::write(sandbox_root.join(tod_store::paths::SETTINGS_FILE), yaml).unwrap();
    let seen = tod_store::TodSettings::load(&tod_store::TodPaths::at(&sandbox_root)).unwrap();
    assert_eq!(seen.lifecycle.profile_for("acme", "app"), RepoProfile::Merge);
    assert_eq!(seen.pr_readiness.max_rounds, 7);
    assert_eq!(seen.platform_for(tod_store::AgentRole::Default), tod_agent::AgentPlatform::OpenAi);
    assert_eq!(seen.platform_for(tod_store::AgentRole::Chat), tod_agent::AgentPlatform::Cursor);
    assert_eq!(seen.agent_provider_order, settings.agent_provider_order);
    assert_eq!(seen.log_max_size_kb, tod_store::TodSettings::default().log_max_size_kb);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_supervisor_is_heard_from_by_a_change_to_the_node_or_by_its_heartbeat() {
    let root = temp_root("heard");
    let fleet = FleetStore::open(&root).unwrap();
    add_list(&fleet, "t");
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    let node = uuid::Uuid::new_v4();
    fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: tod_store::outline::CreatePosition::Below,
            title: "n".into(),
        })
        .unwrap();
    fleet.writer().flush().unwrap();
    fleet.reload_if_stale().unwrap();

    let sent = 1_000_000;
    assert!(!supervisor_heard(&fleet, node, &SyncReport::default(), sent).unwrap(), "silence is not a report");
    let other = SyncReport { heard_from: [uuid::Uuid::new_v4()].into(), ..Default::default() };
    assert!(!supervisor_heard(&fleet, node, &other, sent).unwrap(), "another node's change is not this one's");
    let this = SyncReport { heard_from: [node].into(), ..Default::default() };
    assert!(supervisor_heard(&fleet, node, &this, sent).unwrap());

    let db = connect(fleet.paths().db()).unwrap();
    tod_store::cloud_activity::beat(&db, node, "active", sent - 10 * CLOCK_SKEW_MS).unwrap();
    fleet.reload_if_stale().unwrap();
    assert!(
        !supervisor_heard(&fleet, node, &SyncReport::default(), sent).unwrap(),
        "a heartbeat from an earlier run is not a report of this one"
    );
    tod_store::cloud_activity::beat(&db, node, "active", sent).unwrap();
    fleet.reload_if_stale().unwrap();
    assert!(supervisor_heard(&fleet, node, &SyncReport::default(), sent).unwrap(), "a heartbeat row is a report");
    // A wake that only found a wait ended before the app looked: still heard.
    tod_store::cloud_activity::idle(&db, node, sent + 5).unwrap();
    fleet.reload_if_stale().unwrap();
    assert!(supervisor_heard(&fleet, node, &SyncReport::default(), sent).unwrap(), "an idle row is a report");
    let _ = std::fs::remove_dir_all(&root);
}

/// The app and the daemon sync one data root: a sync in one process must keep
/// a sync in the other from starting (they share the cursors in the state
/// file).
#[test]
fn a_sync_in_one_process_holds_off_a_sync_in_another() {
    let root = temp_root("sync-lock");
    let guard = sync_lock(&root).unwrap();
    // What the other process would do: its own handle on the same file.
    let other = std::fs::OpenOptions::new().write(true).open(root.join(LOCK_FILE)).unwrap();
    let err = fs2::FileExt::try_lock_exclusive(&other).expect_err("the lock was not held");
    assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
    drop(guard);
    fs2::FileExt::try_lock_exclusive(&other).expect("the lock was not released");
    let _ = std::fs::remove_dir_all(&root);
}

/// A redeployed orchestrator without its data volume holds nothing, whatever
/// the app remembers sending: it says so, and the next sync seeds it again
/// instead of sending changes that would be dropped as orphans.
#[test]
fn an_orchestrator_that_lost_its_data_is_seeded_again() {
    let base = temp_root("orch-reset");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url, None).with_client("app-test");
    let root = temp_root("app-reset");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "first");
    assert!(sync(&app, &root, &orch, "alice").unwrap().seeded);

    // The orchestrator's volume is gone; its server (and open store) is not.
    let user_root = base.join("users").join("alice");
    std::fs::remove_file(user_root.join("orchestrator-seed-seq")).unwrap();

    add_list(&app, "second");
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(report.seeded, "the app seeds again");
    assert_eq!(lists_in(&user_root.join("tod.db")), vec!["first".to_string(), "second".to_string()]);
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&root);
}

/// A seeded orchestrator may have lost its disk, and with it the routes that
/// say which repositories each of its GitHub tokens reads: every seeding is
/// followed by the app's routes, or the gate reads pull requests with no token.
#[test]
fn a_seeding_gives_the_orchestrator_the_github_routes_again() {
    let base = temp_root("orch-routes");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url, None).with_client("app-test");
    let root = temp_root("app-routes");
    tod_store::orchestrator_github::Config {
        tokens: vec![tod_store::orchestrator_github::Entry {
            id: "acme".into(),
            label: "acme/*".into(),
            repos: vec!["acme/*".into()],
        }],
    }
    .save(&root)
    .unwrap();
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "first");
    assert!(sync(&app, &root, &orch, "alice").unwrap().seeded);
    let routes: tod_store::github_routes::GithubRoutes =
        serde_json::from_value(orch.get_json("alice", "github-routes").unwrap()).unwrap();
    assert_eq!(routes.secret_for("acme", "repo"), Some("gh_acme"));

    // The disk is reset: the routes go with it, and the next seeding restores them.
    std::fs::remove_file(base.join("users").join("alice").join("orchestrator-seed-seq")).unwrap();
    let _ = std::fs::remove_file(base.join("users").join("alice").join("github-routes.json"));
    add_list(&app, "second");
    assert!(sync(&app, &root, &orch, "alice").unwrap().seeded);
    let routes: tod_store::github_routes::GithubRoutes =
        serde_json::from_value(orch.get_json("alice", "github-routes").unwrap()).unwrap();
    assert_eq!(routes.secret_for("acme", "repo"), Some("gh_acme"));
    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&root);
}

/// Another copy of the app seeds the orchestrator, replacing its database
/// (only by taking it over: without that, the orchestrator refuses). The next
/// sync sees a seeding this copy was not sent to, and seeds the orchestrator
/// with this database again (this copy's take-over), so its rows are back there.
#[test]
fn an_orchestrator_seeded_by_another_copy_is_seeded_with_this_one_again() {
    let base = temp_root("orch-other");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url.clone(), None).with_client("app-test");
    let root = temp_root("app-other");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "first");
    let first = sync(&app, &root, &orch, "alice").unwrap();
    assert!(first.seeded);
    let seed_id = CloudSyncState::load(&root).unwrap().seed_id;
    assert!(seed_id.is_some(), "the seeding is recorded");

    // The other copy's database, which does not have "first".
    let other_root = temp_root("other-app");
    let other = FleetStore::open(&other_root).unwrap();
    add_list(&other, "elsewhere");
    let snap = other_root.join("snap.db");
    sync::snapshot(other.paths().db(), &snap).unwrap();
    // Another client is refused unless the user chose to take over.
    let other_orch = HttpOrchestrator::new(url.clone(), None).with_client("app-other");
    let err = other_orch.seed("alice", &std::fs::read(&snap).unwrap()).err().expect("refused");
    assert!(format!("{err:#}").contains("app-test"), "{err:#}");
    other_orch.with_take_over(true).seed("alice", &std::fs::read(&snap).unwrap()).unwrap();
    let user_root = base.join("users").join("alice");
    assert_eq!(lists_in(&user_root.join("tod.db")), vec!["elsewhere".to_string()]);

    // Nothing changed here, but the orchestrator is on another seeding:
    // the app seeds it again, with its own database.
    add_list(&app, "second");
    // Refused while this copy has not taken over, with the error naming who seeded.
    let err = sync(&app, &root, &orch, "alice").unwrap_err();
    assert!(format!("{err:#}").contains("app-other"), "{err:#}");
    assert_eq!(lists_in(&user_root.join("tod.db")), vec!["elsewhere".to_string()]);
    let orch = HttpOrchestrator::new(url.clone(), None).with_client("app-test").with_take_over(true);
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(report.seeded, "{report:?}");
    assert_eq!(lists_in(&user_root.join("tod.db")), lists(&app));
    assert_ne!(CloudSyncState::load(&root).unwrap().seed_id, seed_id, "the new seeding is recorded");

    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&other_root);
}

#[test]
fn running_a_node_answers_a_stop_answer_to_continue() {
    use crate::stop_questions::{self, Answer};
    use tod_store::decisions::NewDecision;
    let root = temp_root("run-over-stop");
    let app = FleetStore::open(&root).unwrap();
    add_list(&app, "t");
    let list_id = app.list_outline_lists().unwrap()[0].id;
    let node = uuid::Uuid::new_v4();
    app.enqueue_outline(OutlineMutation::CreateNode {
        node_id: Some(node),
        list_id,
        parent_id: None,
        anchor_id: None,
        position: tod_store::outline::CreatePosition::Below,
        title: "n".into(),
    })
    .unwrap();
    app.writer().flush().unwrap();
    let latest = |app: &FleetStore| app.read(|c| stop_questions::latest(c, node)).unwrap().unwrap();
    // No question: nothing to answer.
    assert_eq!(continue_over_stop_answer(&app, &node.to_string()).unwrap(), None);
    app.interview(
        tod_store::interview::ACTOR_AGENT,
        tod_store::interview::InterviewCommand::AskDecision {
            node_id: node,
            conversation_id: None,
            protocol: Some(stop_questions::BUDGET.into()),
            decision: NewDecision {
                question: "Keep going?".into(),
                options: stop_questions::SUPERVISOR_OPTIONS.iter().map(|o| o.to_string()).collect(),
                evidence: Vec::new(),
                ..Default::default()
            },
        },
    )
    .unwrap();
    let id = latest(&app).decision;
    // Pending is left alone.
    assert_eq!(continue_over_stop_answer(&app, &node.to_string()).unwrap(), None);
    app.interview(
        tod_store::interview::ACTOR_USER,
        tod_store::interview::InterviewCommand::AnswerDecision { decision_id: id, option: Some(2), text: None },
    )
    .unwrap();
    assert_eq!(latest(&app).answer, Answer::Stop);
    assert_eq!(continue_over_stop_answer(&app, &node.to_string()).unwrap(), Some(id));
    assert_eq!(latest(&app).answer, Answer::Continue);
    // Answered to continue already: nothing more.
    assert_eq!(continue_over_stop_answer(&app, &node.to_string()).unwrap(), None);
}

/// What the orchestrator accepted is dropped from the app's outbox (each
/// entry holds a whole old row), and the numbering goes on: the next change
/// is still sent, and nothing already sent is sent again.
#[test]
fn what_was_sent_is_pruned_from_the_outbox_and_later_changes_still_go() {
    let base = temp_root("orch-prune");
    let orch = HttpOrchestrator::new(start_orchestrator(&base), None);
    let remote_db = base.join("users").join("alice").join("tod.db");
    let root = temp_root("app-prune");
    let app = FleetStore::open(&root).unwrap();
    let log = |app: &FleetStore| -> i64 {
        connect(app.paths().db())
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sync_changes", [], |r| r.get(0))
            .unwrap()
    };
    add_list(&app, "first");
    sync(&app, &root, &orch, "alice").unwrap();
    assert_eq!(log(&app), 0, "the seeding covered everything");

    add_list(&app, "second");
    assert!(log(&app) > 0);
    let before = sync::last_seq(&connect(app.paths().db()).unwrap()).unwrap();
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(report.sent >= 1, "{report:?}");
    assert_eq!(log(&app), 0, "what was sent is pruned");
    assert_eq!(CloudSyncState::load(&root).unwrap().sent_after, before);
    assert_eq!(sync::last_seq(&connect(app.paths().db()).unwrap()).unwrap(), before);

    add_list(&app, "third");
    let report = sync(&app, &root, &orch, "alice").unwrap();
    assert!(report.sent >= 1, "{report:?}");
    assert!(lists_in(&remote_db).contains(&"third".to_string()));
    let quiet = sync(&app, &root, &orch, "alice").unwrap();
    assert_eq!((quiet.sent, quiet.received), (0, 0), "{quiet:?}");

    drop(app);
    for r in [root, base] {
        let _ = std::fs::remove_dir_all(r);
    }
}

fn info_with(status: &str, state: Option<&str>) -> tod_sandbox::blaxel::SandboxInfo {
    tod_sandbox::blaxel::SandboxInfo {
        name: "tod-x".into(),
        status: status.into(),
        state: state.map(str::to_string),
        url: None,
        image: String::new(),
        labels: Vec::new(),
        volumes: Vec::new(),
        node_env: Vec::new(),
    }
}

#[test]
fn a_sandbox_is_dead_by_its_state_as_well_as_its_status() {
    assert!(!sandbox_is_dead(&info_with("DEPLOYED", None)));
    assert!(!sandbox_is_dead(&info_with("DEPLOYED", Some("STANDBY"))));
    assert!(!sandbox_is_dead(&info_with("DEPLOYED", Some("RUNNING"))));
    for status in ["FAILED", "terminated", "DELETING", "DELETED"] {
        assert!(sandbox_is_dead(&info_with(status, None)), "{status}");
    }
    for state in ["TERMINATED", "DELETING", "FAILED", "expired"] {
        let info = info_with("DEPLOYED", Some(state));
        assert!(sandbox_is_dead(&info), "{state}");
        assert!(sandbox_dead_reason(&info).unwrap().contains(state));
    }
}

#[test]
fn a_sandbox_that_is_only_waking_is_used_never_replaced() {
    // Standby, waking, or DEPLOYED with a workload answering WORKLOAD_UNAVAILABLE:
    // none of it is terminal in Blaxel's record.
    for (status, state) in [("DEPLOYED", Some("STANDBY")), ("DEPLOYED", None), ("DEPLOYING", None), ("DEPLOYED", Some("RUNNING"))] {
        assert_eq!(wake_verdict("tod-x", Some(&info_with(status, state)), None), WakeVerdict::Use, "{status} {state:?}");
    }
}

#[test]
fn only_a_sandbox_blaxel_lacks_or_ends_or_made_for_another_user_is_replaced() {
    assert!(matches!(wake_verdict("tod-x", None, None), WakeVerdict::Replace(r) if r.contains("no sandbox tod-x")));
    assert!(matches!(wake_verdict("tod-x", Some(&info_with("TERMINATED", None)), None), WakeVerdict::Replace(_)));
    assert!(matches!(wake_verdict("tod-x", Some(&info_with("DEPLOYED", Some("EXPIRED"))), None), WakeVerdict::Replace(_)));
    let other = sandbox_user_reason("tod-x", "a", "b");
    assert!(matches!(wake_verdict("tod-x", Some(&info_with("DEPLOYED", None)), other), WakeVerdict::Replace(_)));
}

#[test]
fn a_sandbox_that_never_wakes_is_an_error_naming_it_and_saying_nothing_was_deleted() {
    let err = still_waking_error("tod-x", REQUEST_PAUSE, &anyhow::anyhow!("last answer: 404 WORKLOAD_UNAVAILABLE"));
    let text = format!("{err:#}");
    for want in ["tod-x", "still waking", "WORKLOAD_UNAVAILABLE", "not replaced or deleted", "pause"] {
        assert!(text.contains(want), "{want}: {text}");
    }
}

/// A change the orchestrator refused is raised once per distinct error, as an
/// error the user sees, with the orchestrator-is-older hint.
#[test]
fn rejected_changes_are_raised_once_per_distinct_error() {
    use crate::logging::buffer::{self, Level3, LogFilter};
    let error = "nodes: CHECK constraint failed: state IN (rejects-test-1)";
    let report = sync::ApplyReport { rejected: 2, reject_errors: vec![error.into()], ..Default::default() };
    record_rejects(&report);
    record_rejects(&report);
    let hits: Vec<_> = buffer::snapshot(LogFilter::All)
        .into_iter()
        .filter(|e| e.message.contains("rejects-test-1"))
        .collect();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].level, Level3::Error);
    assert!(hits[0].message.contains("older than this app"), "{}", hits[0].message);
    // No rejects, nothing raised.
    record_rejects(&sync::ApplyReport::default());
}


/// A node whose sandbox is gone still knows its repository from the cloud row
/// recorded when it ran; replacing it must not need the dead sandbox to say.
#[test]
fn a_gone_sandbox_does_not_stop_its_node_from_naming_its_repository() {
    use tod_store::outline::{CreatePosition, OutlineMutation};
    let root = temp_root("recorded-repo");
    let fleet = FleetStore::open(&root).unwrap();
    add_list(&fleet, "t");
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    let node = uuid::Uuid::new_v4();
    fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "n".into(),
        })
        .unwrap();
    fleet.writer().flush().unwrap();
    {
        let conn = rusqlite::Connection::open(root.join("tod.db")).unwrap();
        tod_store::cloud_nodes::upsert(&conn, node, "node-gone", "alice", 1).unwrap();
        tod_store::cloud_nodes::set_ownership(
            &conn,
            node,
            &tod_store::cloud_nodes::Ownership { workspace: None, owner_client: None, repo: Some("acme/app".into()) },
        )
        .unwrap();
    }
    let _ = fleet.reload_if_stale();
    // `/workspace/app` is not a checkout on this machine and the sandbox is gone.
    let url = origin_url_of(&fleet, &node.to_string(), "/workspace/app").unwrap();
    assert_eq!(url, "https://github.com/acme/app.git");
    let _ = std::fs::remove_dir_all(&root);
}

/// The orchestrator records which secret names its proxy holds (never values),
/// so a root's apply can tell what it would drop; none recorded reads as `None`.
#[test]
fn the_orchestrator_records_the_names_of_the_secrets_its_proxy_holds() {
    let base = temp_root("orch-secrets");
    let url = start_orchestrator(&base);
    let orch = HttpOrchestrator::new(url.clone(), None).with_client("app-test");
    assert_eq!(orch.github_secrets().unwrap(), None);
    orch.put_github_secrets(&["gh_a".to_string(), "gh_b".to_string()]).unwrap();
    assert_eq!(orch.github_secrets().unwrap(), Some(vec!["gh_a".to_string(), "gh_b".to_string()]));
    orch.put_github_secrets(&["gh_a".to_string()]).unwrap();
    assert_eq!(orch.github_secrets().unwrap(), Some(vec!["gh_a".to_string()]));
    assert!(orch.put_github_secrets(&["bad name".to_string()]).is_err());
    let _ = std::fs::remove_dir_all(&base);
}

/// A Start that fails after the node was marked "starting" must not leave it
/// saying "working: starting in the cloud" for the minutes a supervisor is
/// given to report in: the failure replaces the row and is still returned.
#[test]
fn a_start_that_fails_leaves_the_node_failed_not_starting() {
    let root = temp_root("start-fails");
    let fleet = FleetStore::open(&root).unwrap();
    add_list(&fleet, "t");
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    let node = uuid::Uuid::new_v4();
    fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: tod_store::outline::CreatePosition::Below,
            title: "cloud node".into(),
        })
        .unwrap();
    fleet.writer().flush().unwrap();
    let id = node.to_string();
    record_starting(&fleet, &id).unwrap();
    let err = failing_start_is_recorded::<()>(&fleet, &id, || Err(anyhow!("the golden sandbox g does not exist")))
        .unwrap_err();
    assert!(format!("{err:#}").contains("the golden sandbox g does not exist"), "{err:#}");
    let row = fleet.read(|conn| tod_store::run_state::get(conn, node)).unwrap().unwrap();
    assert_eq!(row.phase, tod_store::run_state::Phase::Stopped);
    assert!(row.reason_text.contains("the golden sandbox g does not exist"), "{}", row.reason_text);
    let _ = std::fs::remove_dir_all(&root);
}

fn plain_node(fleet: &FleetStore) -> uuid::Uuid {
    add_list(fleet, "t");
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    let node = uuid::Uuid::new_v4();
    fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: tod_store::outline::CreatePosition::Below,
            title: "cloud node".into(),
        })
        .unwrap();
    fleet.writer().flush().unwrap();
    node
}

/// The wake path (Run with a new session, Resume, ...): a request that fails
/// while the node's state is still the `starting` it wrote replaces it with
/// the failure; a state that is no longer `starting` (a better, later answer)
/// is left alone, and a Pause or Stop now, which writes no `starting`, never
/// touches it.
#[test]
fn a_failed_wake_request_replaces_starting_only_while_it_is_the_state() {
    let root = temp_root("wake-fails");
    let fleet = FleetStore::open(&root).unwrap();
    let node = plain_node(&fleet);
    let id = node.to_string();
    let phase = || fleet.read(|conn| tod_store::run_state::get(conn, node)).unwrap().map(|row| (row.phase, row.reason_text));

    // The node does not run in the cloud, so every request fails at once.
    record_starting(&fleet, &id).unwrap();
    let err = wake_node_requesting(&fleet, &root, &id, REQUEST_KEEP_GOING).unwrap_err();
    assert!(format!("{err:#}").contains("does not run in the cloud"), "{err:#}");
    let (state, text) = phase().unwrap();
    assert_eq!(state, tod_store::run_state::Phase::Stopped, "failed, not starting");
    assert!(text.contains("does not run in the cloud"), "{text}");

    // A later state is not replaced by the failure of an earlier call.
    crate::run_state::record(&fleet, node, crate::run_state::runner_failed("an earlier, better answer"), "app").unwrap();
    let _ = wake_node_requesting(&fleet, &root, &id, REQUEST_FRESH_SESSION).unwrap_err();
    assert!(phase().unwrap().1.contains("an earlier, better answer"));

    // A stop request writes no `starting`, so it leaves one alone.
    record_starting(&fleet, &id).unwrap();
    for kind in [REQUEST_PAUSE, REQUEST_STOP_NOW] {
        let _ = wake_node_requesting(&fleet, &root, &id, kind).unwrap_err();
        assert_eq!(phase().unwrap().0, tod_store::run_state::Phase::Starting, "{kind}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A node whose Files location makes sandboxes from an image: `clone_url` is
/// the location's repository URL, and a node with Files on it.
fn node_on_image_location(root_name: &str, clone_url: Option<&str>) -> (FleetStore, String, std::path::PathBuf) {
    use tod_store::fleet::repos::node_files::{DevContainerSetting, SandboxFrom};
    use tod_store::fleet::{FilesPlace, FleetMutation};
    use tod_store::outline::{Capability, CreatePosition};
    let root = temp_root(root_name);
    let fleet = FleetStore::open(&root).unwrap();
    add_list(&fleet, "t");
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    let node = uuid::Uuid::new_v4();
    fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "n".into(),
        })
        .unwrap();
    fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Files] })
        .unwrap();
    let place = FilesPlace {
        id: uuid::Uuid::new_v4().to_string(),
        name: "cloud".into(),
        repo: Some("/workspace/repo".into()),
        dev_container: Some(DevContainerSetting {
            sandbox: true,
            sandbox_from: SandboxFrom::Image(String::new()),
            clone_url: clone_url.map(str::to_string),
            ..Default::default()
        }),
        ..Default::default()
    };
    let place_id = place.id.clone();
    fleet.enqueue(FleetMutation::SaveFilesPlace { place }).unwrap();
    fleet.enqueue(FleetMutation::SetNodeFilesPlace { node_id: node.to_string(), place_id: Some(place_id) }).unwrap();
    fleet.writer().flush().unwrap();
    (fleet, node.to_string(), root)
}

/// Gap 14: an image location's repository URL is the clone source, with no
/// sandbox (there is none yet) or checkout to ask.
#[test]
fn an_image_locations_clone_url_is_the_nodes_repository() {
    let (fleet, node, root) = node_on_image_location("clone-url", Some("https://github.com/acme/app"));
    let (_, url, _) = node_source(&fleet, &node).unwrap();
    assert_eq!(url, "https://github.com/acme/app");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_image_location_without_a_url_says_where_to_give_one() {
    let (fleet, node, root) = node_on_image_location("no-clone-url", None);
    let err = node_source(&fleet, &node).unwrap_err().to_string();
    assert!(err.contains("no HTTPS repository URL for the cloud run"), "{err}");
    assert!(err.contains("Locations") && err.contains("Repository to clone"), "{err}");
    assert!(!err.contains("set the Files directory to"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

mod push_urgency {
    use super::super::push_is_urgent;
    use crate::impact::OutlineView;
    use tod_store::sync::Change;
    use uuid::Uuid;

    struct Flat;
    impl OutlineView for Flat {
        fn tags(&self, _: Uuid) -> Vec<String> {
            Vec::new()
        }
        fn holder(&self, _: &str) -> Option<Uuid> {
            None
        }
        fn carried(&self, _: &str) -> Vec<Uuid> {
            Vec::new()
        }
        fn referenced(&self, _: Uuid) -> Vec<Uuid> {
            Vec::new()
        }
    }

    fn change(node: Option<Uuid>, table: &str) -> Change {
        Change { seq: 1, node_id: node, table: table.into(), key: Default::default(), before: None, after: None }
    }

    #[test]
    fn what_only_a_local_node_changed_waits_for_the_batch() {
        let (local, cloud) = (Uuid::new_v4(), Uuid::new_v4());
        let pending = [change(Some(local), "waits"), change(Some(local), "run_state"), change(Some(local), "node_obligations")];
        assert!(!push_is_urgent(&pending, &[cloud], &Flat, false));
        assert!(!push_is_urgent(&pending, &[], &Flat, false), "no node in the cloud, nobody to wake");
    }

    #[test]
    fn a_change_to_a_cloud_node_or_to_no_node_goes_at_once() {
        let (local, cloud) = (Uuid::new_v4(), Uuid::new_v4());
        assert!(push_is_urgent(&[change(Some(local), "waits"), change(Some(cloud), "decision_answers")], &[cloud], &Flat, false));
        assert!(push_is_urgent(&[change(None, "settings")], &[cloud], &Flat, false));
    }

    #[test]
    fn everything_goes_at_once_while_a_cloud_node_works() {
        let local = Uuid::new_v4();
        assert!(push_is_urgent(&[change(Some(local), "waits")], &[Uuid::new_v4()], &Flat, true));
    }
}
