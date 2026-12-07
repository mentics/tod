//! A due wake on a GitHub wait is answered by the orchestrator: still
//! waiting moves the wake to the next look and pokes nothing; a release
//! that names the pull request pokes the node's sandbox.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tod_core::pr_readiness::{PrFeed, set_feed_override};
use tod_orchestrator::http::Request;
use tod_orchestrator::notify::NoSink;
use tod_orchestrator::wakes::{Poker, Wake, now_ms};
use tod_orchestrator::{Config, Server};
use tod_store::fleet::FleetStore;
use tod_store::github::{NodePr, PrMerge, PrSnapshot, Release};
use tod_store::outline::{Capability, CreatePosition, OutlineMutation};
use tod_store::waits::{NewWait, WaitRepo};
use uuid::Uuid;

#[derive(Default)]
struct FakePoker(Arc<Mutex<Vec<String>>>);

impl Poker for FakePoker {
    fn poke(&self, wake: &Wake) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(wake.sandbox.clone());
        Ok(())
    }
}

/// GitHub as the product-ingest pull request stands: merged, with the notes
/// of the one release (if any).
struct Github(Mutex<Option<String>>);

impl PrFeed for Github {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, _: &NodePr) -> Result<PrSnapshot, String> {
        Err("not read here".into())
    }
    fn merge(&self, _: &NodePr) -> Result<PrMerge, String> {
        Ok(PrMerge { title: "Add ingest".into(), merged: true, merged_at: Some("2026-03-01T00:00:00Z".into()), merge_commit_sha: None })
    }
    fn releases(&self, _: &NodePr, _merge: &PrMerge) -> Result<Vec<Release>, String> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|body| Release {
                tag: "v1".into(),
                name: None,
                body: body.clone(),
                url: "https://github.com/joel-cofactr/product-ingest/releases/tag/v1".into(),
                published_at: Some("2026-03-02T00:00:00Z".into()),
            })
            .collect())
    }
}

struct Rig {
    base: PathBuf,
    fleet: FleetStore,
    node: Uuid,
    wait: Uuid,
    poked: Arc<Mutex<Vec<String>>>,
    server: Arc<Server>,
    remote: PathBuf,
}

fn rig(lifecycle: &str, spec: &str) -> Rig {
    let base: PathBuf = tod_test_util::scratch_dir(format!("tod-orch-gate-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&base).unwrap();
    let app = base.join("app");
    let fleet = FleetStore::open(&app).unwrap();
    fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
    fleet.writer().flush().unwrap();
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    let node = Uuid::new_v4();
    fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Merged".into(),
        })
        .unwrap();
    fleet.enqueue_outline(OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Ticket] }).unwrap();
    fleet.writer().flush().unwrap();
    fleet
        .enqueue(tod_store::fleet::FleetMutation::UpdateTaskLinkedPrs {
            id: node.to_string(),
            linked_prs: vec!["https://github.com/joel-cofactr/product-ingest/pull/1".into()],
        })
        .unwrap();
    fleet.writer().flush().unwrap();
    let _ = fleet.reload_if_stale();
    tod_core::lifecycle::set_lifecycle(&fleet, node, lifecycle).unwrap();
    let wait = {
        let conn = rusqlite::Connection::open(app.join("tod.db")).unwrap();
        tod_store::cloud_nodes::upsert(&conn, node, "node-x", "alice", 1).unwrap();
        WaitRepo::new(&conn).create(node, &NewWait::event(spec, 0)).unwrap().id
    };
    let _ = fleet.reload_if_stale();

    let poked = Arc::new(Mutex::new(Vec::new()));
    let orch = base.join("orchestrator");
    let server = Server::with_sink(
        Config { base: orch.clone(), tod_cli: "unused".into(), tod_cli_prefix: Vec::new() },
        Box::new(FakePoker(poked.clone())),
        Box::new(NoSink),
    )
    .unwrap();
    let snap = base.join("snap.db");
    tod_store::sync::snapshot(&app.join("tod.db"), &snap).unwrap();
    let seeded = server.handle(&Request {
        method: "POST".into(),
        path: "/users/alice/seed".into(),
        query: String::new(),
        headers: Vec::new(),
        body: std::fs::read(&snap).unwrap(),
    });
    assert_eq!(seeded.status, 200, "{}", String::from_utf8_lossy(&seeded.body));
    let remote = orch.join("users").join("alice").join("tod.db");

    Rig { base, fleet, node, wait, poked, server, remote }
}

#[test]
fn the_orchestrator_looks_at_github_for_a_due_wait_and_wakes_the_sandbox_only_for_work() {
    let Rig { base, fleet, node, wait, poked, server, remote } = rig("merged", "github:release:published");
    let github = Arc::new(Github(Mutex::new(None)));
    set_feed_override(Some(github.clone()));
    server
        .wakes()
        .put(Wake { id: wait.to_string(), user: "alice".into(), node: node.to_string(), sandbox: "node-x".into(), at: 0 })
        .unwrap();

    // Merged, no release yet: nothing is poked, the wake moves to the next look
    // under the new wait's id, and that wait is the one pending.
    server.wakes().fire_due(now_ms());
    assert!(poked.lock().unwrap().is_empty(), "the sandbox stays asleep");
    let rows = server.wakes().list();
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].id, wait.to_string());
    assert!(rows[0].at > now_ms());
    let conn = rusqlite::Connection::open(&remote).unwrap();
    let pending = WaitRepo::new(&conn).list_pending_for_node(node).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id.to_string(), rows[0].id);
    assert_eq!(pending[0].match_spec, "github:release:published");
    drop(conn);

    // A release naming it, and the next look is due: the node is poked.
    *github.0.lock().unwrap() = Some("* Add ingest by @joel in #1".into());
    server.wakes().fire_due(i64::MAX / 2);
    assert_eq!(*poked.lock().unwrap(), ["node-x"]);
    let conn = rusqlite::Connection::open(&remote).unwrap();
    assert!(WaitRepo::new(&conn).list_pending_for_node(node).unwrap().is_empty(), "the wait is cleared");

    set_feed_override(None);
    drop(fleet);
    let _ = std::fs::remove_dir_all(&base);
}

/// A pull request that waits only for a person's review: the gate absorbs the
/// `pr_review` wait, moving the wake to the next look at the review cadence
/// and leaving the sandbox asleep. Work for the agent still pokes it.
struct Review(Mutex<&'static str>);

impl PrFeed for Review {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, _: &NodePr) -> Result<PrSnapshot, String> {
        let checks = *self.0.lock().unwrap();
        Ok(PrSnapshot {
            status: tod_store::github::PrStatus {
                mergeable: Some(true),
                mergeable_state: Some("blocked".into()),
                behind_by: Some(0),
                checks: Some(checks.into()),
                head_sha: Some("abc".into()),
                open: true,
                ..Default::default()
            },
            threads: Vec::new(),
            comments: Vec::new(),
            reviews: Vec::new(),
        })
    }
    fn merge(&self, _: &NodePr) -> Result<PrMerge, String> {
        Err("not read here".into())
    }
    fn releases(&self, _: &NodePr, _merge: &PrMerge) -> Result<Vec<Release>, String> {
        Ok(Vec::new())
    }
}

#[test]
fn a_pr_review_wait_for_a_person_does_not_wake_the_sandbox() {
    let Rig { base, fleet, node, wait, poked, server, remote } = rig("pr_review", "github:pr:1:review");
    let feed = Arc::new(Review(Mutex::new("success")));
    set_feed_override(Some(feed.clone()));
    server
        .wakes()
        .put(Wake { id: wait.to_string(), user: "alice".into(), node: node.to_string(), sandbox: "node-x".into(), at: 0 })
        .unwrap();

    server.wakes().fire_due(now_ms());
    assert!(poked.lock().unwrap().is_empty(), "a review nobody has done yet is not a reason to wake the sandbox");
    let rows = server.wakes().list();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].at > now_ms(), "the wake moved to the next look");
    let conn = rusqlite::Connection::open(&remote).unwrap();
    let pending = WaitRepo::new(&conn).list_pending_for_node(node).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].match_spec, "github:pr:1:review");
    assert_eq!(pending[0].id.to_string(), rows[0].id);
    drop(conn);

    // Now a check fails: that is the agent's work, so the sandbox is woken.
    *feed.0.lock().unwrap() = "failure";
    server.wakes().fire_due(i64::MAX / 2);
    assert_eq!(*poked.lock().unwrap(), ["node-x"]);

    set_feed_override(None);
    drop(fleet);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_wait_from_a_stay_the_node_has_left_is_ended_not_poked() {
    let Rig { base, fleet, node, wait, poked, server, remote } = rig("pr_review", "github:pr:1:review");
    // The wait claims a stay that is not the node's current one (the node
    // went back and forward again, and this copy never saw it end).
    {
        let conn = rusqlite::Connection::open(&remote).unwrap();
        conn.execute("UPDATE waits SET stay = stay - 1000", []).unwrap();
    }
    set_feed_override(Some(Arc::new(Review(Mutex::new("success")))));
    server
        .wakes()
        .put(Wake { id: wait.to_string(), user: "alice".into(), node: node.to_string(), sandbox: "node-x".into(), at: 0 })
        .unwrap();
    server.wakes().fire_due(now_ms());
    assert!(poked.lock().unwrap().is_empty());
    assert!(server.wakes().list().is_empty(), "the wake is dropped");
    let conn = rusqlite::Connection::open(&remote).unwrap();
    assert!(WaitRepo::new(&conn).list_pending_for_node(node).unwrap().is_empty());
    set_feed_override(None);
    drop(fleet);
    let _ = std::fs::remove_dir_all(&base);
}

/// A pull request as a webhook finds it: the snapshot and the jobs rerun.
struct Hook(Mutex<PrSnapshot>, Mutex<Vec<i64>>);

impl PrFeed for Hook {
    fn viewer_login(&self) -> Result<String, String> {
        Ok("tod-test-user".to_string())
    }
    fn snapshot(&self, _: &NodePr) -> Result<PrSnapshot, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn merge(&self, _: &NodePr) -> Result<PrMerge, String> {
        Err("not read here".into())
    }
    fn releases(&self, _: &NodePr, _merge: &PrMerge) -> Result<Vec<Release>, String> {
        Ok(Vec::new())
    }
    fn rerun_job(&self, _: &NodePr, job_id: i64) -> Result<(), String> {
        self.1.lock().unwrap().push(job_id);
        Ok(())
    }
}

fn hook_snapshot(checks: &str, failing: &[&str], infra: Vec<tod_store::github::InfraFailure>, running: bool) -> PrSnapshot {
    PrSnapshot {
        status: tod_store::github::PrStatus {
            mergeable: Some(true),
            mergeable_state: Some("blocked".into()),
            behind_by: Some(0),
            checks: Some(checks.into()),
            failing_checks: failing.iter().map(|c| c.to_string()).collect(),
            infra_failures: infra,
            failed_jobs: Vec::new(),
            checks_running: running,
            head_sha: Some("abc".into()),
            open: true,
            ..Default::default()
        },
        threads: Vec::new(),
        comments: Vec::new(),
        reviews: Vec::new(),
    }
}

/// The webhook's wake (`event-<node>`) goes through the same gate as a due
/// wait: a cancelled job is rerun by the orchestrator and the sandbox sleeps;
/// checks still running wait; the agent is woken once, for real work.
#[test]
fn a_webhook_for_a_cancelled_job_or_running_checks_wakes_no_sandbox_but_real_work_does() {
    let Rig { base, fleet, node, wait: _, poked, server, remote: _ } = rig("pr_review", "github:pr:1:review");
    let cancelled = tod_store::github::InfraFailure { check: "slow".into(), job_id: 7, kind: "cancelled".into() };
    let feed = Arc::new(Hook(Mutex::new(hook_snapshot("failure", &["slow"], vec![cancelled], false)), Mutex::new(Vec::new())));
    set_feed_override(Some(feed.clone()));
    let wake = || Wake { id: format!("event-{node}"), user: "alice".into(), node: node.to_string(), sandbox: "node-x".into(), at: 0 };

    // Cancelled only: rerun through the API, no poke.
    server.wakes().deliver_gated(wake());
    server.wakes().fire_due(now_ms() + 1000);
    assert!(poked.lock().unwrap().is_empty(), "a cancelled job wakes no sandbox");
    assert_eq!(*feed.1.lock().unwrap(), vec![7], "tod reran it itself");

    // A real failure while another check runs: waits, no poke.
    *feed.0.lock().unwrap() = hook_snapshot("failure", &["lint"], Vec::new(), true);
    server.wakes().deliver_gated(wake());
    server.wakes().fire_due(now_ms() + 1000);
    assert!(poked.lock().unwrap().is_empty(), "running checks are waited for");

    // The run ended: one poke, for the failure.
    *feed.0.lock().unwrap() = hook_snapshot("failure", &["lint"], Vec::new(), false);
    server.wakes().deliver_gated(wake());
    server.wakes().fire_due(now_ms() + 1000);
    assert_eq!(*poked.lock().unwrap(), ["node-x"]);
    assert_eq!(*feed.1.lock().unwrap(), vec![7], "nothing more was rerun");

    set_feed_override(None);
    drop(fleet);
    let _ = std::fs::remove_dir_all(&base);
}
