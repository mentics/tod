//! A wake end to end: an in-process orchestrator seeded with a user's
//! database, a real local git repository with a bare `origin`, a stand-in
//! relay that records hold requests, and the mock agent. The node's work
//! must show up on the orchestrator, the hold must be taken and released,
//! and a Claude session file must be mirrored.

mod common;

use common::{Temp, fake_relay, git, media, seed, serve};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tod_core::autopilot::Budget;
use tod_store::waits::{NewWait, WaitRepo};
use tod_supervisor::agent::AgentKind;
use tod_supervisor::hold::{Holder, RelayHolder};
use tod_supervisor::orchestrator::Orchestrator;
use tod_supervisor::transcripts::TranscriptStore;
use tod_supervisor::{Config, Woke, wake};
use uuid::Uuid;

/// A holder that notes whether the supervisor's local copy of the database
/// existed when each hold was taken, and passes the call on to the relay.
struct SeedWatcher {
    relay: RelayHolder,
    db: PathBuf,
    seeded_at_hold: Mutex<Vec<bool>>,
}

impl Holder for SeedWatcher {
    fn hold(&self, reason: &str, secs: u64) -> anyhow::Result<()> {
        self.seeded_at_hold.lock().unwrap().push(self.db.exists());
        self.relay.hold(reason, secs)
    }
    fn release(&self, reason: &str) -> anyhow::Result<()> {
        self.relay.release(reason)
    }
}

/// The shared node, with where its repository is on the user's machine (the
/// supervisor points its copy at its own checkout).
fn app_database(root: &Path) -> Uuid {
    common::app_database(root, |fleet, node| {
        tod_store::fleet::places::pick_matching(
            fleet,
            &node.to_string(),
            &tod_store::fleet::FilesPlace {
                repo: Some("C:/Users/someone/src/repo".into()),
                ..Default::default()
            },
        )
        .unwrap();
    })
}

#[test]
fn a_wake_runs_the_node_and_its_work_reaches_the_orchestrator() {
    let tmp = Temp::new("wake");
    let base = tmp.0.clone();

    // The orchestrator, seeded with the app's database.
    let orch_url = serve(&base);
    let app = base.join("app");
    let node = app_database(&app);
    seed(&orch_url, &app, &base.join("snap.db"));
    let orchestrator = Orchestrator::new(orch_url.clone(), "alice", node.to_string());
    let seed_seq = orchestrator.changes_after(0).unwrap().last_seq;

    // The node's checkout, with an origin to push to.
    let origin = base.join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "--bare", "--quiet"]);
    let workspace = base.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    git(&workspace, &["init", "--quiet"]);
    git(&workspace, &["checkout", "--quiet", "-b", "node-branch"]);
    std::fs::write(workspace.join("README"), "hi\n").unwrap();
    git(&workspace, &["add", "README"]);
    git(&workspace, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "-m", "init"]);
    git(&workspace, &["remote", "add", "origin", &origin.to_string_lossy()]);
    // The base the node's branch is judged against (a branch holding none of
    // the work is told from it), as a clone would have it.
    git(&workspace, &["push", "--quiet", "origin", "HEAD:refs/heads/main"]);
    git(&workspace, &["fetch", "--quiet", "origin"]);

    // A Claude session file, as Claude would have written it.
    let projects = base.join("claude-projects");
    let session = projects.join("-workspace-repo").join("0000-session.jsonl");
    std::fs::create_dir_all(session.parent().unwrap()).unwrap();
    std::fs::write(&session, "{\"type\":\"user\"}\n").unwrap();

    let (relay_url, relay_seen) = fake_relay();
    let sink: Arc<dyn TranscriptStore> = Arc::new(orchestrator.clone());
    let watcher = Arc::new(SeedWatcher {
        relay: RelayHolder::new(relay_url),
        db: base.join("supervisor").join("tod.db"),
        seeded_at_hold: Mutex::new(Vec::new()),
    });
    // Watch the orchestrator's copy while the node is worked: the app can
    // only know the supervisor is working if a heartbeat row is there.
    let remote_db = base.join("orchestrator").join("users").join("alice").join("tod.db");
    let sampling = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let sampler = {
        let (db, sampling) = (remote_db.clone(), sampling.clone());
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            while sampling.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok(conn) = rusqlite::Connection::open(&db) {
                    let _ = conn.busy_timeout(Duration::from_millis(200));
                    if let Ok(beat) = tod_store::cloud_activity::get(&conn, node)
                        && let Some(beat) = beat
                    {
                        seen.push(beat);
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            seen
        })
    };
    let woke = wake(Config {
        orchestrator: orchestrator.clone(),
        node,
        workspace: workspace.clone(),
        state_dir: base.join("supervisor"),
        agent: AgentKind::Mock,
        holder: watcher.clone(),
        transcripts: Some((projects.clone(), sink)),
        media: media(),
        budget: Budget { max_sessions: 1, max_run_sessions: 1, max_duration: Duration::from_secs(600), max_run_duration: Duration::from_secs(600) },
        guards: Default::default(),
        poll: Duration::from_millis(20),
        push_branch: true,
        scheduler: None,
        sandbox: "node-test".into(),
    })
    .unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "{woke:?}");
    sampling.store(false, std::sync::atomic::Ordering::Relaxed);
    let beats = sampler.join().unwrap();
    let working: Vec<_> = beats.iter().filter(|b| !b.is_idle()).collect();
    assert!(!working.is_empty(), "the orchestrator never saw the supervisor say it was working: {beats:?}");
    // The first word is the starting beat, sent before the copy is seeded
    // (the seed hold is taken first; seeding follows); every later one is the
    // node's state.
    assert_eq!(working[0].what, tod_store::cloud_activity::STARTING_WHAT, "{beats:?}");
    assert!(
        working.iter().all(|b| b.is_live(b.heartbeat_at) && (b.what == "active" || b.what == "starting")),
        "{beats:?}"
    );
    assert!(working.iter().any(|b| b.what == "active"), "no beat from the copy itself: {beats:?}");
    // And it ended: a finished run must not look like a live one. The row is
    // kept, as idle, so a wake between two syncs is still heard.
    let conn = rusqlite::Connection::open(&remote_db).unwrap();
    let last = tod_store::cloud_activity::get(&conn, node).unwrap().expect("the run left no activity row");
    assert!(last.is_idle() && !last.is_live(last.heartbeat_at), "the heartbeat outlived the run: {last:?}");
    // The wake ended on its budget (one session): the reason is left in the
    // row for the app, and says what the user can do about it.
    let reason = last.stopped.as_deref().expect("a wake that ended on its budget left no reason");
    assert!(reason.contains("budget is spent") && reason.contains("Keep going"), "{reason}");
    // The same end as the node's run state, which reaches the orchestrator
    // with it: stopped on the budget, resumable by the user.
    let state = tod_store::run_state::get(&conn, node).unwrap().expect("the run left no run state");
    assert_eq!(state.phase, tod_store::run_state::Phase::Stopped, "{state:?}");
    assert_eq!(state.reason_kind, tod_core::run_state::kind::BUDGET, "{state:?}");
    assert_eq!(state.resumable_by, tod_store::run_state::RESUMABLE_BY_YOU);
    assert!(state.reason_text.contains("budget is spent") && state.reason_text.contains("Keep going"), "{state:?}");
    assert!(state.writer.starts_with("supervisor"), "{state:?}");
    drop(conn);

    // The supervisor's own writes (the implementation conversation, its
    // turns) and the mock agent's (plan steps) are on the orchestrator, in
    // the feed the app pulls.
    let feed: tod_supervisor::orchestrator::Feed = ureq::get(format!("{orch_url}/users/alice/changes?after={seed_seq}"))
        .header(tod_store::sync::CLIENT_HEADER, "app-test")
        .call()
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    let tables: Vec<&str> = feed.changes.iter().map(|c| c.table.as_str()).collect();
    // The supervisor never gets its own changes back.
    assert!(orchestrator.changes_after(seed_seq).unwrap().changes.is_empty());
    assert!(tables.contains(&"conversations"), "{tables:?}");
    assert!(tables.contains(&"conversation_turns"), "{tables:?}");
    assert!(tables.contains(&"node_plan_steps"), "{tables:?}");
    // Its local Files rewrite never leaves the sandbox.
    assert!(!tables.contains(&"node_files") && !tables.contains(&"node_fields"), "{tables:?}");

    // Held from before it seeded its copy (seeding can outlast the relay's
    // poke hold), released at the end.
    assert_eq!(watcher.seeded_at_hold.lock().unwrap().first(), Some(&false));
    let seen = relay_seen.lock().unwrap().clone();
    assert!(seen.first().is_some_and(|l| l.starts_with("POST /hold?reason=supervisor&secs=120 ")), "{seen:?}");
    assert!(seen.last().is_some_and(|l| l.starts_with("POST /release?reason=supervisor ")), "{seen:?}");

    // The session file was mirrored.
    assert_eq!(orchestrator.fetch_transcript("-workspace-repo__0000-session").unwrap(), b"{\"type\":\"user\"}\n");

    // The branch was pushed.
    assert_eq!(git(&origin, &["rev-parse", "node-branch"]), git(&workspace, &["rev-parse", "HEAD"]));

    // A second wake reuses the copy (no reseed) and picks up the app's
    // changes made meanwhile.
    let woke = wake(Config {
        orchestrator: orchestrator.clone(),
        node,
        workspace: workspace.clone(),
        state_dir: base.join("supervisor"),
        agent: AgentKind::Mock,
        holder: Arc::new(RelayHolder::new(fake_relay().0)),
        transcripts: None,
        media: media(),
        budget: Budget { max_sessions: 1, max_run_sessions: 1, max_duration: Duration::from_secs(600), max_run_duration: Duration::from_secs(600) },
        guards: Default::default(),
        poll: Duration::from_millis(20),
        push_branch: false,
        scheduler: None,
        sandbox: "node-test".into(),
    })
    .unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "{woke:?}");

    // Waits recorded on the orchestrator (as `tod-cli wait` there would): a
    // timer a minute out, and a check that is due and fails.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let (timer, poll) = {
        let conn = rusqlite::Connection::open(&remote_db).unwrap();
        conn.busy_timeout(Duration::from_secs(10)).unwrap();
        let repo = WaitRepo::new(&conn);
        let timer = repo.create(node, &NewWait::until(now + 60_000)).unwrap();
        let mut check = NewWait::check("exit 1", 3600, now);
        check.due_at = now - 1;
        let poll = repo.create(node, &check).unwrap();
        (timer, poll)
    };
    let scheduler = Arc::new(FakeScheduler::default());
    let (relay_url, relay_seen) = fake_relay();
    let woke = wake(Config {
        orchestrator: orchestrator.clone(),
        node,
        workspace: workspace.clone(),
        state_dir: base.join("supervisor"),
        agent: AgentKind::Mock,
        holder: Arc::new(RelayHolder::new(relay_url)),
        transcripts: None,
        media: media(),
        budget: Budget { max_sessions: 1, max_run_sessions: 1, max_duration: Duration::from_secs(600), max_run_duration: Duration::from_secs(600) },
        guards: Default::default(),
        poll: Duration::from_millis(20),
        push_branch: false,
        scheduler: Some(scheduler.clone()),
        sandbox: "node-test".into(),
    })
    .unwrap();
    assert!(matches!(woke, Woke::StillWaiting(_)), "{woke:?}");
    // Held while it looked, released before going back to sleep.
    let seen = relay_seen.lock().unwrap().clone();
    assert!(seen.first().is_some_and(|l| l.starts_with("POST /hold?reason=supervisor&secs=120 ")), "{seen:?}");
    assert!(seen.last().is_some_and(|l| l.starts_with("POST /release?reason=supervisor ")), "{seen:?}");
    // Woken for the soonest: the timer, not the check pushed an hour out.
    assert_eq!(*scheduler.calls.lock().unwrap(), vec![(timer.id, "node-test".to_string(), timer.due_at)]);
    // The failed check moved on, and that reached the orchestrator.
    let conn = rusqlite::Connection::open(&remote_db).unwrap();
    let moved = WaitRepo::new(&conn).get(poll.id).unwrap().unwrap();
    assert_eq!(moved.state, "pending");
    assert!(moved.due_at >= now + 3_600_000, "{moved:?}");
    assert!(scheduler.cancels.lock().unwrap().is_empty());
    // The wake that found nothing due says so, so an app waiting to hear
    // from the supervisor it started is answered rather than left to time out.
    let beat = tod_store::cloud_activity::get(&conn, node).unwrap().expect("an idle beat reached the orchestrator");
    assert!(beat.is_idle(), "{beat:?}");
    drop(conn);

    // The timer is satisfied some other way (as a webhook would), so the
    // check is now the soonest: its wake replaces the timer's, which is
    // cancelled rather than left to poke later.
    {
        let conn = rusqlite::Connection::open(&remote_db).unwrap();
        conn.busy_timeout(Duration::from_secs(10)).unwrap();
        WaitRepo::new(&conn).set_state(timer.id, "satisfied").unwrap();
    }
    let woke = wake(Config {
        orchestrator: orchestrator.clone(),
        node,
        workspace: workspace.clone(),
        state_dir: base.join("supervisor"),
        agent: AgentKind::Mock,
        holder: Arc::new(RelayHolder::new(fake_relay().0)),
        transcripts: None,
        media: media(),
        budget: Budget { max_sessions: 1, max_run_sessions: 1, max_duration: Duration::from_secs(600), max_run_duration: Duration::from_secs(600) },
        guards: Default::default(),
        poll: Duration::from_millis(20),
        push_branch: false,
        scheduler: Some(scheduler.clone()),
        sandbox: "node-test".into(),
    })
    .unwrap();
    assert!(matches!(woke, Woke::StillWaiting(_)), "{woke:?}");
    assert_eq!(scheduler.calls.lock().unwrap().last().map(|c| c.0), Some(poll.id));
    assert_eq!(*scheduler.cancels.lock().unwrap(), vec![timer.id]);

    // Nothing left to wait on: the node works, and first drops the check's
    // wake, which it no longer needs.
    {
        let conn = rusqlite::Connection::open(&remote_db).unwrap();
        conn.busy_timeout(Duration::from_secs(10)).unwrap();
        WaitRepo::new(&conn).set_state(poll.id, "satisfied").unwrap();
    }
    let woke = wake(Config {
        orchestrator: orchestrator.clone(),
        node,
        workspace: workspace.clone(),
        state_dir: base.join("supervisor"),
        agent: AgentKind::Mock,
        holder: Arc::new(RelayHolder::new(fake_relay().0)),
        transcripts: None,
        media: media(),
        budget: Budget { max_sessions: 1, max_run_sessions: 1, max_duration: Duration::from_secs(600), max_run_duration: Duration::from_secs(600) },
        guards: Default::default(),
        poll: Duration::from_millis(20),
        push_branch: false,
        scheduler: Some(scheduler.clone()),
        sandbox: "node-test".into(),
    })
    .unwrap();
    assert!(matches!(woke, Woke::Ran(_)), "{woke:?}");
    // The check's wake was replaced by a retry wake (under the node's id) before
    // the work began, and the orderly end cleared that: no wake is left.
    assert_eq!(scheduler.calls.lock().unwrap().last().map(|c| c.0), Some(node));
    assert_eq!(*scheduler.cancels.lock().unwrap(), vec![timer.id, poll.id, node]);
}

#[derive(Default)]
struct FakeScheduler {
    calls: Mutex<Vec<(Uuid, String, i64)>>,
    cancels: Mutex<Vec<Uuid>>,
}

impl tod_core::scheduler::Scheduler for FakeScheduler {
    fn schedule(&self, id: Uuid, sandbox: &str, at_ms: i64) -> anyhow::Result<()> {
        self.calls.lock().unwrap().push((id, sandbox.to_string(), at_ms));
        Ok(())
    }
    fn cancel(&self, id: Uuid) -> anyhow::Result<()> {
        self.cancels.lock().unwrap().push(id);
        Ok(())
    }
}

/// A node whose checkout has a submodule `kb` on a shared branch holding a
/// commit of its own: the push at a boundary cannot take it, and says which
/// repository. A user's stop then wins over that failing boundary push.
#[test]
fn a_failing_boundary_push_fails_the_run_and_a_users_stop_does_not_hide_it() {
    let tmp = Temp::new("pushfail");
    let base = tmp.0.clone();
    let orch_url = serve(&base);
    let app = base.join("app");
    let node = app_database(&app);
    seed(&orch_url, &app, &base.join("snap.db"));
    let orchestrator = Orchestrator::new(orch_url, "alice", node.to_string());

    let id = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "protocol.file.allow=always"];
    let g = |dir: &Path, args: &[&str]| {
        let mut all = id.to_vec();
        all.extend_from_slice(args);
        git(dir, &all)
    };
    let (kb_origin, origin) = (base.join("kb.git"), base.join("origin.git"));
    for r in [&kb_origin, &origin] {
        std::fs::create_dir_all(r).unwrap();
        git(r, &["init", "--bare", "--quiet", "-b", "main"]);
    }
    let seed = base.join("seed");
    g(&base, &["clone", "-q", &kb_origin.to_string_lossy(), &seed.to_string_lossy()]);
    std::fs::write(seed.join("a"), "a").unwrap();
    g(&seed, &["add", "."]);
    g(&seed, &["commit", "-qm", "kb"]);
    g(&seed, &["push", "-q", "origin", "HEAD:main"]);
    let workspace = base.join("workspace");
    g(&base, &["clone", "-q", &origin.to_string_lossy(), &workspace.to_string_lossy()]);
    g(&workspace, &["submodule", "add", "-q", &kb_origin.to_string_lossy(), "kb"]);
    g(&workspace, &["commit", "-qm", "ws"]);
    g(&workspace, &["push", "-q", "origin", "HEAD:main"]);
    g(&workspace, &["checkout", "-q", "-b", "node-branch"]);
    let kb = workspace.join("kb");
    g(&kb, &["checkout", "-q", "-b", "shared/other"]);
    std::fs::write(kb.join("work"), "w").unwrap();
    g(&kb, &["add", "."]);
    g(&kb, &["commit", "-qm", "work on another branch"]);

    let state_dir = base.join("supervisor");
    let run = || {
        wake(Config {
            orchestrator: orchestrator.clone(),
            node,
            workspace: workspace.clone(),
            state_dir: state_dir.clone(),
            agent: AgentKind::Mock,
            holder: Arc::new(RelayHolder::new(fake_relay().0)),
            transcripts: None,
            media: media(),
            budget: Budget { max_sessions: 1, max_run_sessions: 1, max_duration: Duration::from_secs(600), max_run_duration: Duration::from_secs(600) },
            guards: Default::default(),
            poll: Duration::from_millis(20),
            push_branch: true,
            scheduler: None,
            sandbox: "node-test".into(),
        })
    };

    // Scenario: a push that fails at a boundary fails the run.
    let err = run().expect_err("boundary push: the run carried on past a push that failed");
    let text = format!("{err:#}");
    assert!(text.contains("submodule kb") && text.contains("shared/other"), "boundary push: {text}");

    // Scenario: the user's stop. It is honored at the boundary (not a failure
    // of the boundary push); the push at the end of the run then fails it,
    // naming the repository.
    let marker = state_dir.join(tod_core::autopilot::STOP_NOW_REQUEST_FILE);
    std::fs::write(&marker, "").unwrap();
    let err = run().expect_err("user's stop: the exit push hid its failure");
    let text = format!("{err:#}");
    assert!(text.contains("when the run ended") && text.contains("submodule kb"), "user's stop: {text}");
}
