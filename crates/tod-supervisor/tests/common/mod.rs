//! Setup the supervisor's tests share: an in-process orchestrator seeded with
//! a user's database. Each test program uses its own part of it.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tod_core::autopilot::Budget;
use tod_store::fleet::FleetStore;
use tod_store::outline::{Capability, CreatePosition, OutlineMutation};
use tod_supervisor::Config;
use tod_supervisor::agent::AgentKind;
use tod_supervisor::hold::Holder;
use tod_supervisor::orchestrator::Orchestrator;
use uuid::Uuid;

pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(name: &str) -> Temp {
        let tmp = Temp(std::env::temp_dir().join(format!("tod-supervisor-{name}-{}", Uuid::new_v4())));
        std::fs::create_dir_all(&tmp.0).unwrap();
        tmp
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub struct NoHold;
impl Holder for NoHold {
    fn hold(&self, _: &str, _: u64) -> anyhow::Result<()> {
        Ok(())
    }
    fn release(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A relay stand-in: answers 200 to anything and records the request lines.
pub fn fake_relay() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream: TcpStream = stream;
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]);
            if let Some(line) = head.lines().next() {
                log.lock().unwrap().push(line.to_string());
            }
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    (url, seen)
}

/// The node's checkout at `base/workspace`, with an `origin` whose `main` it
/// branched from: a run that works on the node (once the first wake's budget
/// question no longer holds it) reads what the branch changed against it.
/// With `own_commit` the branch has work of its own, so steps one run marks
/// done are not taken for lost code by the next.
pub fn workspace_with_origin(base: &Path, own_commit: bool) {
    let name = if own_commit { "workspace-with-origin-and-work" } else { "workspace-with-origin" };
    tod_test_util::copy_of_repos(name, base, |base| {
        let origin = base.join("origin.git");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "--quiet", "--bare"]);
        let workspace = base.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        git(&workspace, &["init", "--quiet"]);
        git(&workspace, &["checkout", "--quiet", "-b", "main"]);
        std::fs::write(workspace.join("README"), "hi\n").unwrap();
        git(&workspace, &["add", "README"]);
        git(&workspace, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "init"]);
        git(&workspace, &["remote", "add", "origin", origin.to_str().unwrap()]);
        git(&workspace, &["push", "--quiet", "origin", "main"]);
        git(&workspace, &["checkout", "--quiet", "-b", "node-branch"]);
        if own_commit {
            std::fs::write(workspace.join("work"), "w\n").unwrap();
            git(&workspace, &["add", "work"]);
            git(&workspace, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "work"]);
        }
    });
}

/// An orchestrator serving from `base/orchestrator`; returns its URL.
pub fn serve(base: &Path) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tod_orchestrator::Server::new(tod_orchestrator::Config {
        base: base.join("orchestrator"),
        tod_cli: "tod-cli-not-used".into(),
        tod_cli_prefix: Vec::new(),
    })
    .unwrap();
    std::thread::spawn(move || server.serve(listener));
    url
}

/// Seeds `alice` on the orchestrator from the app database under `app`, by way
/// of the snapshot file `snap`.
pub fn seed(url: &str, app: &Path, snap: &Path) {
    tod_store::sync::snapshot(&app.join("tod.db"), snap).unwrap();
    let seeded = ureq::post(format!("{url}/users/alice/seed")).send(std::fs::read(snap).unwrap()).unwrap();
    assert_eq!(seeded.status(), 200);
}

/// The user's app database: a node in `active` with Files and a two-step plan.
/// `files` adds what a test needs of the node's Files, or of its cloud record.
pub fn app_database(root: &Path, files: impl FnOnce(&FleetStore, Uuid)) -> Uuid {
    let fleet = FleetStore::open(root).unwrap();
    fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
    let list_id = fleet.list_outline_lists().unwrap()[0].id;
    let node = Uuid::new_v4();
    fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Cloud node".into(),
        })
        .unwrap();
    fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: node,
            capabilities: vec![Capability::Spec, Capability::Files],
        })
        .unwrap();
    fleet.writer().flush().unwrap();
    files(&fleet, node);
    for n in 0..2 {
        fleet
            .enqueue_outline(OutlineMutation::CreatePlanStep {
                step_id: None,
                node_id: node,
                after_id: None,
                before: false,
                body: format!("Step {n}"),
            })
            .unwrap();
    }
    fleet.writer().flush().unwrap();
    tod_core::lifecycle::set_lifecycle(&fleet, node, "active").unwrap();
    fleet.writer().flush().unwrap();
    node
}

/// Records the app's node as running in the cloud (`app_database`'s `files`).
pub fn in_the_cloud(app: &Path, node: Uuid) {
    let conn = rusqlite::Connection::open(app.join("tod.db")).unwrap();
    tod_store::cloud_nodes::upsert(&conn, node, "node-test", "alice", 1).unwrap();
}

pub fn media() -> tod_core::media::MediaPaths {
    tod_core::media::MediaPaths::from_media_root(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("tod").join("media"),
    )
    .unwrap()
}

pub fn budget(max_sessions: u32) -> Budget {
    Budget {
        max_sessions,
        max_run_sessions: max_sessions,
        max_duration: Duration::from_secs(600),
        max_run_duration: Duration::from_secs(600),
    }
}

/// A wake of the node with a budget of one session, checked out at
/// `base/workspace`, with no relay, no push and no scheduler.
pub fn config(orchestrator: &Orchestrator, node: Uuid, base: &Path) -> Config {
    Config {
        orchestrator: orchestrator.clone(),
        node,
        workspace: base.join("workspace"),
        state_dir: base.join("supervisor"),
        agent: AgentKind::Mock,
        holder: Arc::new(NoHold),
        transcripts: None,
        media: media(),
        budget: budget(1),
        guards: Default::default(),
        poll: Duration::from_millis(20),
        push_branch: false,
        scheduler: None,
        sandbox: "node-test".into(),
    }
}
