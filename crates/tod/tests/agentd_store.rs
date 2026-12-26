//! The store through the daemon: writes made by a client land in the one
//! database the daemon owns, and the client sees them.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tod_agentd_client::{client, remote};
use tod_store::fleet::repos::task::FleetTask;
use tod_store::fleet::writer::FleetMutation;

/// The daemon, which serves only programs of its own build: this test says it is one.
fn exe() -> PathBuf {
    tod_build_stamp::install();
    PathBuf::from(env!("CARGO_BIN_EXE_tod-agentd"))
}

fn root(name: &str) -> PathBuf {
    let dir = tod_test_util::scratch_dir(format!("tod-agentd-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// [`root`] with its database already made (a copy under nextest), so the
/// daemon does not spend seconds of CPU on every migration first.
/// `a_client_writes_through_the_daemon_and_reads_it_back` has it make its own.
fn root_with_db(name: &str) -> PathBuf {
    let dir = root(name);
    drop(tod_store::fleet::schema::open_writer_connection(&dir.join("tod.db")).unwrap());
    dir
}

fn stop(root: &Path) {
    let _ = client::quit(root);
    let _ = std::fs::remove_dir_all(root);
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    // Generous: on a loaded machine, starting a daemon alone takes most of 20 s.
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if ready() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn a_client_writes_through_the_daemon_and_reads_it_back() {
    let root = root("roundtrip");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    assert!(store.is_client());

    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue(FleetMutation::InsertTask { task: FleetTask::new(&id, "Through the daemon", "through") })
        .unwrap();
    store.writer().flush().unwrap();

    // The daemon announces the commit; the client's projection follows.
    wait_for("the task to appear in the client's projection", || {
        store.list_tasks().map(|tasks| tasks.iter().any(|t| t.id == id)).unwrap_or(false)
    });

    // Another client sees the same store.
    let other = remote::open_store(&root, Some(&exe())).unwrap();
    wait_for("a second client to see it", || {
        other.list_tasks().map(|tasks| tasks.iter().any(|t| t.id == id)).unwrap_or(false)
    });
    drop(other);
    drop(store);
    stop(&root);
}

#[test]
fn undo_goes_through_the_daemon() {
    let root = root_with_db("undo");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue(FleetMutation::InsertTask { task: FleetTask::new(&id, "Undone", "undone") })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue(FleetMutation::UpdateTaskTitle { id: id.clone(), title: "Renamed".into() })
        .unwrap();
    store.writer().flush().unwrap();
    let label = store.undo_last().unwrap();
    assert!(label.is_some(), "the rename is the user's, so it can be undone");
    wait_for("the title to go back", || {
        store
            .list_tasks()
            .map(|tasks| tasks.iter().any(|t| t.id == id && t.title == "Undone"))
            .unwrap_or(false)
    });
    drop(store);
    stop(&root);
}

#[test]
fn redo_and_undo_of_one_entry_go_through_the_daemon_and_the_client_sees_both_stacks() {
    let root = root_with_db("redo");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue(FleetMutation::InsertTask { task: FleetTask::new(&id, "First", "first") })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue(FleetMutation::UpdateTaskTitle { id: id.clone(), title: "Before".into() })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue(FleetMutation::UpdateTaskTitle { id: id.clone(), title: "After".into() })
        .unwrap();
    store.writer().flush().unwrap();
    let title = |store: &tod_store::fleet::FleetStore| {
        store.list_tasks().unwrap().into_iter().find(|t| t.id == id).map(|t| t.title)
    };
    let newest = || store.command_log().lock().unwrap().summaries();
    wait_for("the client to mirror both changes", || newest().len() == 2);
    let rename = newest()[1].clone();
    let first = newest()[0].id;

    // Only the newest can be undone by id, and the refusal says why.
    let refused = store.undo_entry(first).unwrap_err().to_string();
    assert!(refused.contains("came after it"), "{refused}");

    store.undo_entry(rename.id).unwrap();
    wait_for("the title to go back", || title(&store).as_deref() == Some("Before"));
    let mirrored = newest();
    assert_eq!(mirrored.last().map(|s| (s.id, s.undone_at.is_some())), Some((rename.id, true)), "{mirrored:?}");

    store.redo_entry(rename.id).unwrap();
    wait_for("the title to come back", || title(&store).as_deref() == Some("After"));
    assert!(newest().iter().all(|s| s.undone_at.is_none()), "nothing left to redo");
    assert_eq!(store.redo_last().unwrap(), None);
    drop(store);
    stop(&root);
}

#[test]
fn an_agent_actor_is_not_undoable() {
    let root = root_with_db("actor");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue(FleetMutation::InsertTask { task: FleetTask::new(&id, "Agent's", "agents") })
        .unwrap();
    store.writer().flush().unwrap();
    // Start from a clean undo log: the user's own insert is undoable.
    while store.undo_last().unwrap().is_some() {}
    let agent = "conversation:00000000-0000-0000-0000-000000000001";
    store
        .writer()
        .enqueue_as(agent, FleetMutation::UpdateTaskLifecycle { id: id.clone(), lifecycle: "design".into() })
        .unwrap();
    assert_eq!(store.undo_last().unwrap(), None, "Ctrl+Z does not undo an agent");
    drop(store);
    stop(&root);
}

#[test]
fn a_restarted_daemon_is_found_again() {
    let root = root_with_db("restart");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    assert!(client::quit(&root).unwrap());
    // The next write finds the daemon gone and starts another.
    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue(FleetMutation::InsertTask { task: FleetTask::new(&id, "After restart", "after") })
        .unwrap();
    store.writer().flush().unwrap();
    wait_for("the task after a restart", || {
        store.list_tasks().map(|tasks| tasks.iter().any(|t| t.id == id)).unwrap_or(false)
    });
    drop(store);
    stop(&root);
}

#[test]
fn the_daemon_hosts_runners_and_pushes_their_state() {
    let root = root_with_db("runners");
    // SAFETY: set before any thread of this test reads them; the daemon the
    // test starts inherits them.
    unsafe {
        std::env::set_var("TOD_AGENTD_AGENT", "mock");
        std::env::set_var("TOD_MEDIA_ROOT", concat!(env!("CARGO_MANIFEST_DIR"), "/media"));
    }
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    let events = remote::events();
    let writer = remote::DaemonWriter::new(&root, Some(exe()));

    // No runs yet.
    let snapshot = writer.runner_snapshot().unwrap();
    assert_eq!(snapshot.as_array().map(Vec::len), Some(0), "{snapshot}");

    // A run for a node that does not exist is refused or ends at once; either
    // way the daemon answers and reports the node's state.
    let node = uuid::Uuid::new_v4();
    let _ = writer.runner_start(node, false);
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = false;
    while Instant::now() < deadline {
        if let Ok(tod_agentd_client::Event::Runner { state }) = events.recv_timeout(Duration::from_millis(200)) {
            if state["node"] == node.to_string() {
                seen = true;
                break;
            }
        }
    }
    let snapshot = writer.runner_snapshot().unwrap();
    assert!(seen || snapshot.to_string().contains(&node.to_string()), "no state for the node: {snapshot}");
    drop(store);
    stop(&root);
}

#[test]
fn a_client_mirrors_the_daemons_undo_history() {
    let root = root_with_db("history");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    store
        .enqueue(FleetMutation::InsertTask { task: FleetTask::new(&id, "History", "history") })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue(FleetMutation::UpdateTaskTitle { id: id.clone(), title: "Renamed".into() })
        .unwrap();
    store.writer().flush().unwrap();
    let log = store.command_log();
    wait_for("the history to be mirrored", || !log.lock().unwrap().entries().is_empty());
    let entry = log.lock().unwrap().entries().last().cloned().unwrap();
    // Undoing by that entry goes through the daemon, and the mirror follows.
    store.undo_through(entry.id).unwrap();
    wait_for("the entry to leave the mirror", || {
        !log.lock().unwrap().entries().iter().any(|e| e.id == entry.id)
    });
    drop(store);
    stop(&root);
}

#[test]
fn the_change_feed_starts_a_stopped_daemon_again() {
    let root = root_with_db("feed-restart");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    assert!(client::quit(&root).unwrap());
    // No write: the feed alone brings it back.
    wait_for("the feed to start the daemon again", || {
        client::connect(&tod_agentd_client::Paths::new(&root)).is_some()
    });
    drop(store);
    stop(&root);
}

#[test]
fn a_daemon_that_cannot_start_is_reported_with_who_holds_the_store() {
    // SAFETY: the test's own process (nextest), and before it has other threads.
    // The daemon waits this long for the lock instead of half a minute.
    unsafe { std::env::set_var("TOD_AGENTD_TEST_STORE_WAIT_MS", "1000") };
    let root = root_with_db("feed-blocked");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    // Take the store's lock the moment the daemon lets it go (the feed may
    // win the race and start it again first: then stop it again).
    let mut held = None;
    wait_for("the store's lock from a stopped daemon", || {
        assert!(client::quit(&root).unwrap() || client::connect(&tod_agentd_client::Paths::new(&root)).is_none());
        held = tod_store::fleet::lock::FleetLock::try_acquire(&root).ok();
        held.is_some()
    });
    let held = held.expect("took the store's lock from a stopped daemon");
    let down = || {
        remote::feeds_down().into_iter().find_map(|(r, s)| match s {
            remote::FeedState::Down { error, .. } if r == root => Some(error),
            _ => None,
        })
    };
    wait_for("the feed to report the daemon down", || down().is_some_and(|e| e.contains("held by pid")));
    let error = down().unwrap();
    assert!(error.contains("exited at start"), "{error}");
    assert!(error.contains(&format!("pid {}", std::process::id())), "{error}");
    // Let go: the feed starts it and the outage ends.
    drop(held);
    wait_for("the daemon to come back", || {
        client::connect(&tod_agentd_client::Paths::new(&root)).is_some() && down().is_none()
    });
    drop(store);
    stop(&root);
}

struct MockDaemon(std::process::Child, PathBuf);

impl Drop for MockDaemon {
    fn drop(&mut self) {
        let _ = client::quit(&self.1);
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn mock_daemon(root: &Path) -> MockDaemon {
    mock_daemon_with_mining_mode(root, false)
}

fn mock_daemon_with_mining_mode(root: &Path, mining_only: bool) -> MockDaemon {
    let media = Path::new(env!("CARGO_MANIFEST_DIR")).join("media");
    let daemon = MockDaemon(std::process::Command::new(exe())
        .arg("--data-root").arg(root)
        .env("TOD_AGENTD_AGENT", "mock").env("TOD_MEDIA_ROOT", media)
        .env("TOD_AGENTD_MINING_ONLY", if mining_only { "1" } else { "0" })
        .spawn().unwrap(), root.to_path_buf());
    let paths = tod_agentd_client::Paths::new(root);
    wait_for("the mock daemon", || client::connect(&paths).is_some());
    daemon
}

#[test]
fn mock_daemon_attributes_two_review_rounds_after_the_task_can_move_on() {
    use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
    use tod_store::fleet::schema;
    use tod_store::lessons::{self, NewLesson};
    use tod_store::outline::{OutlineMutation, repos::NodeRepo};
    use uuid::Uuid;

    let root = root_with_db("attribution");
    let db = root.join("tod.db");
    let node = Uuid::new_v4();
    let rounds = {
        let conn = schema::open_writer_connection(&db).unwrap();
        let nodes = NodeRepo::new(&conn);
        nodes.create_with_id(node, "mock-attribution", "Mock attribution task").unwrap();
        nodes.set_lifecycle(node, "review").unwrap();
        (1..=2).map(|round| {
            let review = ConversationRepo::new(&conn).create(Focus::Node(node), ProtocolKind::Review, None, None, None).unwrap();
            let _ = lessons::record(&conn, &NewLesson {
                node_id: node, source: lessons::SOURCE_REVIEW.into(), conversation_id: Some(review.id),
                category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(), summary: format!("Finding from round {round}"),
                ..Default::default()
            }).unwrap();
            review.id
        }).collect::<Vec<_>>()
    };

    let _daemon = mock_daemon(&root);
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    let conn = schema::open_read_connection(&db).unwrap();
    assert!(tod_store::attribution::pending_rounds(&conn).unwrap().is_empty());
    for state in ["pr_draft", "done"] {
        store.enqueue_outline(OutlineMutation::SetLifecycle { node_id: node, state: state.into() }).unwrap();
        store.writer().flush().unwrap();
    }
    assert_eq!(NodeRepo::new(&conn).get_lifecycle(node).unwrap().as_deref(), Some("done"));

    wait_for("both review rounds to be attributed", || {
        rounds.iter().all(|round| lessons::needs_attribution(&conn, node, *round).unwrap().is_empty())
    });
    let sessions = ConversationRepo::new(&conn).conversations_for_focus(Focus::Node(node)).unwrap();
    assert_eq!(sessions.iter().filter(|s| s.protocol == ProtocolKind::Attribution).count(), 2);
    for round in rounds {
        let batches = tod_store::attribution::round_batches(&conn, node, round).unwrap();
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].0.lessons.len(), 1);
        let lesson = lessons::get(&conn, batches[0].0.lessons[0]).unwrap().unwrap();
        assert_eq!(lesson.attribution.origin_phase.as_deref(), Some("active"));
        assert_eq!(lesson.attribution.cause.as_deref(), Some("missing_rule"));
    }
    assert_eq!(NodeRepo::new(&conn).get_lifecycle(node).unwrap().as_deref(), Some("done"));
}

#[test]
fn the_mock_daily_efficiency_pass_reads_logged_turns_and_groups_repeated_lookups() {
    use serde_json::json;
    use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
    use tod_store::efficiency_reads::{self, DAY_MS};
    use tod_store::fleet::{FleetStore, schema};
    use tod_store::interview::{ACTOR_USER, InterviewCommand};
    use tod_store::outline::repos::NodeRepo;
    use tod_store::session_profiles::Observation;
    use uuid::Uuid;

    let root = root_with_db("efficiency");
    let db = root.join("tod.db");
    let today = tod_store::outline::now_ms().div_euclid(DAY_MS) * DAY_MS;
    let day = today - DAY_MS;
    let mut settings = tod_store::TodSettings::default();
    settings.process_review.efficiency.sample_percent = 100;
    settings.save(&tod_store::TodPaths::at(&root)).unwrap();
    let sources = {
        let conn = schema::open_writer_connection(&db).unwrap();
        let nodes = NodeRepo::new(&conn);
        let repo = ConversationRepo::new(&conn);
        (0..3).map(|index| {
            let node = Uuid::new_v4();
            nodes.create_with_id(node, &format!("efficiency-task-{index}"), "Efficiency case").unwrap();
            nodes.set_lifecycle(node, "done").unwrap();
            let source = repo.create(Focus::Node(node), ProtocolKind::Review, Some("claude"), None, None).unwrap().id;
            let session = Uuid::new_v4().to_string();
            repo.set_agent_session(source, Some(&session), None).unwrap();
            let dir = root.join("sandbox-sessions").join(node.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            let rows = [
                json!({"type":"user", "timestamp":"2026-01-01T00:00:00Z", "message":{"role":"user","content":"Review this change."}}),
                json!({"type":"assistant", "timestamp":"2026-01-01T00:00:01Z",
                    "message":{"id":"native-response","role":"assistant","model":"claude-haiku-5-5",
                        "usage":{"input_tokens":50,"output_tokens":25},
                        "content":[{"type":"tool_use","id":"tool-1","name":"Read","input":{"file_path":"src/shared.rs"}}]}}),
                json!({"type":"user", "timestamp":"2026-01-01T00:00:02Z",
                    "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tool-1","content":"fixture documentation"}]}}),
            ];
            std::fs::write(dir.join(format!("fixture__{session}.jsonl")), rows.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")).unwrap();
            (source, session)
        }).collect::<Vec<_>>()
    };
    {
        let fleet = FleetStore::open(&root).unwrap();
        for (source, session) in &sources {
            fleet.interview(ACTOR_USER, InterviewCommand::RecordSessionProfile {
                observation: Observation {
                    conversation: *source, session: Some(session.clone()), ended_at: day + 3_000, profiled_at: day + 4_000,
                    profile: None, problems: vec!["waiting for transcript collection".into()], lookups: Vec::new(),
                },
            }).unwrap();
        }
    }

    let _daemon = mock_daemon(&root);
    let conn = schema::open_read_connection(&db).unwrap();
    wait_for("the closed mock efficiency day", || efficiency_reads::pass(&conn, day).unwrap().is_some_and(|pass| pass.completed));
    let pass = efficiency_reads::pass(&conn, day).unwrap().unwrap();
    assert_eq!(pass.read.len(), 3, "{pass:?}");
    assert!(pass.unread.is_empty(), "{pass:?}");
    let lessons = tod_store::lessons::list(&conn, None, Some("efficiency")).unwrap();
    assert_eq!(lessons.len(), 4);
    let derived = lessons.iter().find(|lesson| lesson.attribution.cause.as_deref() == Some("avoidable_research")).unwrap();
    let cases = tod_store::efficiency::cases(&conn, derived.id).unwrap();
    assert_eq!(cases.len(), 3);
    assert!(derived.attribution.cost_tokens.is_some_and(|tokens| tokens > 0));
    assert_eq!(lessons.iter().filter(|lesson| lesson.attribution.cost_tokens == Some(75)).count(), 3);
    let mut binary = exe().with_file_name("tod-cli");
    binary.set_extension(std::env::consts::EXE_EXTENSION);
    if binary.is_file() {
        let output = std::process::Command::new(binary)
            .arg("--data-root").arg(&root).args(["lessons", "list", "--source", "efficiency"])
            .output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let listed = String::from_utf8_lossy(&output.stdout);
        assert!(listed.contains("estimated tool-text tokens") && listed.contains("75 recorded tokens"), "{listed}");
    }
}

#[test]
fn mock_process_review_opens_with_ranked_patterns_and_keeps_the_cases() {
    use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
    use tod_store::fleet::{FilesPlace, FleetStore, schema};
    use tod_store::lessons::{self, Attribution, NewLesson};
    use tod_store::outline::{Capability, CreatePosition, OutlineMutation};
    use tod_store::settings::TodSettings;
    use uuid::Uuid;

    let root = root_with_db("ranked-review");
    let db = root.join("tod.db");
    let checkout = root.join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let initialized = std::process::Command::new("git").args(["init", "-q", "-b", "main"])
        .current_dir(&checkout).status().unwrap();
    assert!(initialized.success());
    let committed = std::process::Command::new("git")
        .args(["-c", "user.name=Tod Test", "-c", "user.email=tod@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "Base"])
        .current_dir(&checkout).status().unwrap();
    assert!(committed.success());
    let mut settings = TodSettings::default();
    settings.process_review.parent = Some("review-parent".into());
    settings.process_review.every_hours = 1;
    settings.process_review.min_nodes = 1;
    settings.save_to_path(&root.join("tod.yml")).unwrap();
    let (first, second) = {
        let store = FleetStore::open(&root).unwrap();
        store.enqueue_outline(OutlineMutation::CreateList { slug: "work".into(), title: "Work".into() }).unwrap();
        store.writer().flush().unwrap();
        let list = store.list_outline_lists().unwrap()[0].id;
        let parent = Uuid::new_v4();
        let task = Uuid::new_v4();
        for (id, title) in [(parent, "Review parent"), (task, "Pattern cases")] {
            store.enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(id), list_id: list, parent_id: None, anchor_id: None,
                position: CreatePosition::Below, title: title.into(),
            }).unwrap();
        }
        store.enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: parent, capabilities: vec![Capability::Files],
        }).unwrap();
        let place = FilesPlace { id: Uuid::new_v4().to_string(), name: "Review checkout".into(),
            repo: Some(checkout.display().to_string()), ..Default::default() };
        let id = place.id.clone();
        store.enqueue(FleetMutation::SaveFilesPlace { place }).unwrap();
        store.enqueue(FleetMutation::SetNodeFilesPlace { node_id: parent.to_string(), place_id: Some(id) }).unwrap();
        store.writer().flush().unwrap();
        drop(store);

        let conn = schema::open_writer_connection(&db).unwrap();
        let save = |target: &str, summary: &str, tokens: u64| {
            let case = lessons::record(&conn, &NewLesson {
                node_id: task, target: target.into(), summary: summary.into(), source: lessons::SOURCE_REVIEW.into(),
                category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                attribution: Attribution { cause: Some("missing_rule".into()), cost_tokens: Some(tokens), ..Default::default() },
                ..Default::default()
            }).unwrap();
            let at = tod_store::outline::now_ms() - 2 * 3_600_000;
            conn.execute("UPDATE improvement_lessons SET created_at = ?2 WHERE id = ?1",
                (case.id.as_bytes().to_vec(), at)).unwrap();
            case.id
        };
        (save("src/costly.rs", "Costly case evidence", 20_000), save("src/smaller.rs", "Smaller case evidence", 8_000))
    };

    let _daemon = mock_daemon(&root);
    let conn = schema::open_read_connection(&db).unwrap();
    let run = || -> Option<Uuid> {
        let bytes: Vec<u8> = conn.query_row("SELECT node_id FROM improvement_review_runs LIMIT 1", [], |row| row.get(0)).ok()?;
        Some(Uuid::from_slice(&bytes).unwrap())
    };
    wait_for("the ranked process-review node", || run().is_some());
    let run = run().unwrap();
    remote::DaemonWriter::new(&root, Some(exe())).runner_start(run, false).unwrap();
    let conversations = ConversationRepo::new(&conn);
    let review = || conversations.latest_for_focus_with_protocol(Focus::Node(run), ProtocolKind::ProcessReview).unwrap();
    let opening = || review().and_then(|conversation| conversations.opening_context(conversation.id).unwrap());
    wait_for("the ranked process-review opening", || opening().is_some());
    let opening = opening().unwrap();
    assert!(opening.find("src/costly.rs").unwrap() < opening.find("src/smaller.rs").unwrap(), "{opening}");
    assert!(opening.contains("Costly case evidence") && opening.contains("Smaller case evidence"), "{opening}");
    assert!(opening.contains("Guidance budget") && opening.contains("16000 for either review"), "{opening}");
    let review_id = review().unwrap().id;
    wait_for("the mock process-review reply", || conversations.turns(review_id).unwrap().iter().any(|turn| {
        turn.role == tod_store::conversation::TurnRole::Agent
    }));
    let selected = tod_store::patterns::selection(&conn, run).unwrap().unwrap();
    for (case, expected) in [(first, &selected.ranked[0]), (second, &selected.ranked[1])] {
        assert_eq!(lessons::get(&conn, case).unwrap().unwrap().pattern_id, Some(expected.id));
    }
    let cli = exe().with_file_name("tod-cli");
    if cli.is_file() {
        let cli_json = |args: &[&str]| -> serde_json::Value {
            let output = std::process::Command::new(&cli).arg("--data-root").arg(&root).arg("--json")
                .arg("improve").args(args).output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            serde_json::from_slice(&output.stdout).unwrap()
        };
        let listed = cli_json(&["patterns", "--status", "open", "--target", "src/costly.rs"]);
        assert_eq!(listed.as_array().unwrap().len(), 1);
        let shown = cli_json(&["pattern", "show", &selected.ranked[0].id.to_string()]);
        assert_eq!(shown["history"][0]["lesson"]["id"], first.to_string());
    }
}

#[test]
fn mock_mining_daemon_runs_the_saved_scope_and_preview_writes_nothing() {
    use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
    use tod_store::{fleet::schema, improvement_runs, outline::repos::NodeRepo};
    use uuid::Uuid;

    let root = root_with_db("mine-scope");
    let db = root.join("tod.db");
    let selected = Uuid::new_v4();
    let other = Uuid::new_v4();
    {
        let conn = schema::open_writer_connection(&db).unwrap();
        let at = 1796205600000i64; // 2026-12-02 10:00 UTC
        for (node, title) in [(selected, "selected"), (other, "other")] {
            NodeRepo::new(&conn).create_with_id(node, title, title).unwrap();
            let source = ConversationRepo::new(&conn).create(Focus::Node(node), ProtocolKind::Review, None, None, None).unwrap();
            conn.execute("UPDATE conversations SET created_at = ?2, updated_at = ?2 WHERE id = ?1",
                (source.id.as_bytes().to_vec(), at)).unwrap();
        }
    }
    let cli = exe().with_file_name("tod-cli");
    if !cli.is_file() {
        return;
    }
    let mine = |args: &[&str]| {
        let output = std::process::Command::new(&cli).arg("--data-root").arg(&root).arg("--json")
            .args(["improve", "mine"]).args(args).env_remove("TOD_INTERVIEW_ACTOR").output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let flags = ["--from", "2026-12-01", "--to", "2026-12-04", "--node", "selected", "--passes", "mechanical,patterns"];
    let before = std::fs::read(&db).unwrap();
    let preview = mine(&[flags.as_slice(), &["--dry-run"]].concat());
    assert_eq!(preview["request"]["scope"]["nodes"][0], selected.to_string());
    assert_eq!(std::fs::read(&db).unwrap(), before);
    let conn = schema::open_read_connection(&db).unwrap();
    assert!(improvement_runs::list(&conn).unwrap().is_empty());
    let _daemon = mock_daemon_with_mining_mode(&root, true);
    let queued = mine(&flags);
    let id: Uuid = serde_json::from_value(queued["id"].clone()).unwrap();
    wait_for("the saved mining scope to complete", || improvement_runs::get(&conn, id).unwrap().is_some_and(|run| run.state == "complete"));
    let report = mine(&["status", &id.to_string()]);
    assert_eq!(report["reports"]["mechanical"]["new"], 1);
    let other_profiles: i64 = conn.query_row(
        "SELECT COUNT(*) FROM session_profiles WHERE node_id = ?1",
        [other.as_bytes().to_vec()], |row| row.get(0),
    ).unwrap();
    assert_eq!(other_profiles, 0);
    let again = mine(&[flags.as_slice(), &["--dry-run"]].concat());
    assert_eq!(again["prior"], id.to_string());
    assert_eq!(again["previously_recorded"]["mechanical"], 1);
}

#[test]
fn the_undo_stack_survives_a_daemon_restart_and_a_conflict_is_asked_over_the_protocol() {
    use tod_store::fleet::command_log::{Resolution, StepOutcome};
    let root = root_with_db("undo-restart");
    let store = remote::open_store(&root, Some(&exe())).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    store.enqueue(FleetMutation::InsertTask { task: FleetTask::new(&id, "First", "first") }).unwrap();
    store.writer().flush().unwrap();
    for title in ["Before", "After"] {
        store.enqueue(FleetMutation::UpdateTaskTitle { id: id.clone(), title: title.into() }).unwrap();
        store.writer().flush().unwrap();
    }
    let log = store.command_log();
    wait_for("the client to mirror both changes", || log.lock().unwrap().summaries().len() == 2);
    let first = log.lock().unwrap().summaries()[0].id;

    // An older change meets the newer one: the daemon reports it, changes nothing.
    let StepOutcome::Conflict(conflict) = store.step_entry(first, true, None).unwrap() else { panic!("a conflict") };
    assert_eq!(conflict.since.len(), 1);
    assert_eq!(log.lock().unwrap().summaries().len(), 2, "asking changed nothing");
    drop(store);

    // The daemon goes away and comes back: the stack is still there.
    assert!(client::quit(&root).unwrap());
    let again = remote::open_store(&root, Some(&exe())).unwrap();
    let log = again.command_log();
    wait_for("the stack to be loaded after the restart", || log.lock().unwrap().summaries().len() == 2);
    let ids: Vec<_> = log.lock().unwrap().summaries().into_iter().map(|s| s.id).collect();
    assert_eq!(ids[0], first, "the same entries");
    // And it still works: take mine undoes the older one anyway.
    let StepOutcome::Done(_) = again.step_entry(first, true, Some(Resolution::TakeMine)).unwrap() else { panic!("done") };
    drop(again);
    stop(&root);
}
