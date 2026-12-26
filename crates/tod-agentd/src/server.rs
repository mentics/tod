//! The daemon process: take the lock, open the store, publish [`Info`], serve
//! requests until `quit`, then drain and remove the info file.

use tod_agentd_client::{Command, Event, Info, PROTOCOL, Paths, Request, Response};
use anyhow::{Context, Result};
use fs2::FileExt;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crate::lifetime;
use crate::pinned_cli;
use crate::runners::Runners;
use tod_agent::AgentBackend;
use tod_core::autopilot::local::RunnerState;
use tod_store::fleet::FleetLaunchError;
use tod_store::fleet::store::FleetStore;
use uuid::Uuid;

/// Which build the daemon says it is. The environment overrides exist so a
/// test can run two "builds" from one binary.
fn identity() -> (String, u64) {
    let build = tod_core::build_info::get();
    let stamp = std::env::var("TOD_AGENTD_TEST_STAMP").unwrap_or_else(|_| build.agentd_stamp.clone());
    let built_at = std::env::var("TOD_AGENTD_TEST_BUILT_AT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(build.built_at);
    (stamp, built_at)
}

/// How many answered requests are remembered, so that a retry is answered
/// instead of applied twice (`Request::id`).
const REMEMBERED: usize = 512;

/// What every connection shares.
struct Shared {
    info: Info,
    store: Arc<FleetStore>,
    runners: Runners,
    /// The chats people hold (`crate::chats`).
    chats: tod_core::chat::host::ChatHost,
    /// The refreshes of generated lists (`crate::generators`).
    generators: tod_core::generator_refresh::Refreshes,
    quit: AtomicBool,
    /// Bumped on every change the store announces.
    seq: AtomicU64,
    answered: Mutex<VecDeque<(Uuid, Response)>>,
    /// Connections open now, and when one last was (the idle exit,
    /// `lifetime::should_exit`).
    clients: AtomicUsize,
    last_client: Mutex<Instant>,
}

/// Run the daemon for `data_root` until told to quit. `Ok(false)` when
/// another daemon already holds the data root (this one exits quietly).
pub(crate) fn mining_only() -> bool {
    std::env::var("TOD_AGENTD_MINING_ONLY").is_ok_and(|value| value == "1")
}

pub fn run(data_root: &Path) -> Result<bool> {
    // The runs it hosts make a node's sandbox through `tod-store`'s one creator.
    tod_core::cloud_sync::register_sandbox_host();
    spawn_golden_check(data_root)?;
    // This process has no log directory: its tracing goes to stderr, which
    // the starter files in `agentd.log`.
    tod_core::logging::init_stderr();
    let paths = Paths::new(data_root);
    std::fs::create_dir_all(paths.dir()).with_context(|| format!("create {}", paths.dir().display()))?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.daemon_lock())?;
    if lock.try_lock_exclusive().is_err() && !replace_older(data_root, &paths, &lock)? {
        return Ok(false);
    }

    // This daemon's own log now, and nobody else's: it holds the lock.
    limit_log(&paths);

    // The store comes before the port: a client that can connect can write.
    // It takes its own lock before any migration.
    let store = Arc::new(open_store(data_root, store_lock_wait()?)?);

    // The user's undo and redo stacks survive this daemon restarting: loaded
    // now, saved after each change (`command_log::persist`).
    tod_store::fleet::command_log::persist::start(&store.command_log(), store.paths().db())
        .map_err(|err| anyhow::anyhow!("keep the undo stack at {}: {err:#}", data_root.display()))?;

    // Before anything can start an agent. Only the holder of the daemon lock
    // gets here, so nobody else replaces the copy.
    match pinned_cli::pin(&tod_store::fleet::cli_relay::installed_tod_cli(), &paths.cli(), &tod_core::build_info::get().agentd_stamp) {
        Ok(true) => tod_store::fleet::cli_relay::pin_tod_cli(paths.cli()),
        Ok(false) => {}
        // Agents run the installed one, which refuses with what to rebuild
        // while it is of another build, and works once it is rebuilt.
        Err(err) => tracing::error!("tod-agentd: could not keep a tod-cli of this build for its agents: {err:#}"),
    }

    // Everything that finds the data root on its own (the runs' settings, the
    // sandbox helpers) finds this one.
    tod_store::paths::set_data_root(data_root.to_path_buf());
    tod_store::fleet::sandbox::set_data_root(data_root);
    tod_agent::claude_adapter::set_local_dir(tod_store::install::claude_adapter_dir());
    tod_agent::codex_adapter::set_local_dir(tod_store::install::codex_adapter_dir());
    let mock = std::env::var("TOD_AGENTD_AGENT").is_ok_and(|v| v.eq_ignore_ascii_case("mock"));
    let backend = if mock {
        AgentBackend::Mock
    } else {
        let paths = tod_core::interview::TodPaths::at(data_root);
        let settings = tod_core::interview::TodSettings::load(&paths).unwrap_or_default();
        AgentBackend::from_platform(settings.platform_for(tod_store::AgentRole::Default))
    };
    let agent = backend.create(tod_agent::agent_traffic::shared_log());
    tod_core::run_transcript::record_sessions(
        agent.lock().unwrap_or_else(|e| e.into_inner()).as_mut(),
        store.clone(),
    );
    // No run has been resumed yet, so a turn still waiting on its agent was
    // cut off when the last daemon stopped.
    if let Err(err) = store.interview(
        tod_store::interview::ACTOR_USER,
        tod_store::interview::InterviewCommand::CloseInterruptedConversationTurns {
            host: tod_store::conversation::TurnHost::Daemon,
            body: "Interrupted: tod-agentd stopped before the agent replied".to_string(),
        },
    ) {
        tracing::error!("tod-agentd: closing the interrupted conversation turns failed: {err:#}");
    }
    let chats = crate::chats::start(&store, &agent, data_root);
    let generators = crate::generators::start(&store);
    let runners = Runners::new(store.clone(), agent);

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let (stamp, built_at) = identity();
    runners.set_build_time_ms(i64::try_from(built_at).unwrap_or(i64::MAX).saturating_mul(1000));
    let info = Info {
        pid: std::process::id(),
        port: listener.local_addr()?.port(),
        token: uuid::Uuid::new_v4().simple().to_string(),
        stamp,
        built_at,
        protocol: PROTOCOL,
    };
    // Written whole and then renamed, so a client never reads half of it.
    let tmp = paths.dir().join("agentd.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&info)?)?;
    std::fs::rename(&tmp, paths.info())?;
    eprintln!("tod-agentd {} pid {} listening on {}", info.stamp, info.pid, info.port);

    let port = info.port;
    let shared = Arc::new(Shared {
        info,
        store,
        runners,
        chats,
        generators,
        quit: AtomicBool::new(false),
        seq: AtomicU64::new(0),
        answered: Mutex::new(VecDeque::new()),
        clients: AtomicUsize::new(0),
        last_client: Mutex::new(Instant::now()),
    });
    // Clients can write now, which a mock agent's own writes need.
    if mock {
        tod_core::interview::mock::install_mock_interview_handler(data_root.to_path_buf());
    }
    shared.runners.resume_saved();
    if !mining_only() {
        // Failures many nodes share are one incident here, not one per node
        // (`doc/lifecycle/incidents.md`); a cloud supervisor never parks.
        tod_core::incident::set_enabled(true);
        // The cloud: the outbox and the lost-sandbox check, and the orchestrator's
        // notifications. One process holds them, whoever has the app open.
        tod_core::cloud_sync::sync_on_start(shared.store.clone());
        tod_core::cloud_notify::start(shared.store.clone());
        watch_done_sandboxes(shared.clone());
        if !mock {
            watch_billing(shared.clone(), data_root.to_path_buf());
            update_claude_adapter();
        }
        tod_core::db_broker::start(shared.store.clone());
        tod_core::run_transcript::spawn_capture(shared.store.clone(), report_transcript_format);
    }
    // Old build copies go (this one is running from `daemon/`, not removed).
    let running = std::env::current_exe().ok();
    lifetime::prune_builds(paths.dir(), running.as_deref(), lifetime::KEEP_BUILDS);
    watch_lifetime(shared.clone(), data_root.to_path_buf(), port);
    for stream in listener.incoming() {
        if shared.quit.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let shared = shared.clone();
        shared.clients.fetch_add(1, Ordering::SeqCst);
        std::thread::Builder::new()
            .name("tod-agentd-client".into())
            .spawn(move || {
                serve(stream, &shared);
                *shared.last_client.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                shared.clients.fetch_sub(1, Ordering::SeqCst);
                if shared.quit.load(Ordering::SeqCst) {
                    // Wake the accept loop so it sees the flag.
                    let _ = TcpStream::connect(("127.0.0.1", port));
                }
            })?;
    }

    // Runs stop at their next boundary first (they write as they end).
    // The chats' replies get the same time to end, at the same time.
    std::thread::scope(|scope| {
        scope.spawn(|| shared.chats.drain(crate::runners::DRAIN_PATIENCE));
        scope.spawn(|| shared.generators.drain(crate::runners::DRAIN_PATIENCE));
        shared.runners.drain();
    });
    // Drain: commit what is queued before the info file goes, so the next
    // daemon starts from everything this one accepted.
    if let Err(err) = shared.store.flush_on_quit() {
        eprintln!("tod-agentd: flush on quit failed: {err:#}");
    }
    // The undo stack's last change is saved before the daemon is gone.
    if let Err(err) = tod_store::fleet::command_log::persist::save_now(&shared.store.command_log(), shared.store.paths().db()) {
        eprintln!("tod-agentd: could not save the undo stack on quit: {err:#}");
    }
    let _ = std::fs::remove_file(paths.info());
    let stamp = shared.info.stamp.clone();
    drop(shared);
    drop(lock);
    eprintln!("tod-agentd {stamp} stopped");
    Ok(true)
}

/// A platform's transcript format has changed: an error in the log, since the
/// reader has to be brought up to date.
fn report_transcript_format(notice: tod_core::run_transcript::FormatNotice) {
    let problems = notice.problems.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ");
    tracing::error!(
        "{}'s transcript format has changed: {problems}. Transcripts were read as far as possible; the reader needs updating.",
        notice.platform.label()
    );
}

/// How long a starting daemon waits for the store's lock. Under the 60s its
/// starter waits for it to answer.
const STORE_LOCK_WAIT: Duration = Duration::from_secs(30);

/// Milliseconds instead of [`STORE_LOCK_WAIT`], for a test of a daemon that
/// never gets the lock.
const TEST_STORE_WAIT_ENV: &str = "TOD_AGENTD_TEST_STORE_WAIT_MS";

fn store_lock_wait() -> Result<Duration> {
    match std::env::var(TEST_STORE_WAIT_ENV) {
        Ok(ms) => Ok(Duration::from_millis(ms.parse().with_context(|| format!("{TEST_STORE_WAIT_ENV}={ms}"))?)),
        Err(_) => Ok(STORE_LOCK_WAIT),
    }
}

/// Opens the store, waiting up to `wait` while another process holds its lock.
/// A `tod-cli` the old daemon ran (or a person's) holds it while it writes and
/// can outlive that daemon, so right after a restart the lock is often briefly
/// taken. Still held after `wait`, the error names the holder.
fn open_store(data_root: &Path, wait: Duration) -> Result<FleetStore> {
    let deadline = Instant::now() + wait;
    let mut said = false;
    loop {
        match FleetStore::open(data_root) {
            Err(err @ FleetLaunchError::StorageInUse { .. }) if Instant::now() < deadline => {
                if !said {
                    said = true;
                    eprintln!("tod-agentd: waiting for the store: {err}");
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            result => {
                return result.map_err(|err| anyhow::anyhow!("open the store at {}: {err}", data_root.display()));
            }
        }
    }
}

/// Another daemon holds the data root. When it is an older build than this
/// one, asks it to drain and quit, and takes the lock once it has. `false`
/// when it is the same build or newer (this one exits quietly), or answers
/// no more and holds the lock regardless.
fn replace_older(data_root: &Path, paths: &Paths, lock: &std::fs::File) -> Result<bool> {
    let (_, built_at) = identity();
    let Some(other) = tod_agentd_client::Info::read(paths) else { return Ok(false) };
    if other.built_at >= built_at {
        return Ok(false);
    }
    eprintln!("tod-agentd: pid {} is an older build ({} < {built_at}); asking it to quit", other.pid, other.built_at);
    tod_agentd_client::client::quit(data_root).context("ask the older daemon to quit")?;
    // `quit` returns when its lock is free or another daemon serves.
    Ok(lock.try_lock_exclusive().is_ok())
}

/// How long after start the first pass waits (the start's sync pulls first),
/// and how often a pass runs after that.
const RETIRE_FIRST_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
const RETIRE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
/// The quick looks after a poke, while the sandbox falls asleep.
const RETIRE_FOLLOW_UP: std::time::Duration = std::time::Duration::from_secs(15);

/// Deletes the sandbox of every node that is in its final phase and whose
/// "Delete sandbox" setting is on ([`tod_core::sandbox_retire`]): once shortly
/// after start, which catches up a node that reached `done` while the daemon
/// was down, and then every minute, which covers a node that gets there while
/// it runs and is also the retry of a delete that failed temporarily (a
/// permanent failure is not retried; see `sandbox_retire`). A thread of its
/// own: it blocks on the network.
fn watch_done_sandboxes(shared: Arc<Shared>) {
    let spawned = std::thread::Builder::new().name("tod-agentd-retire".into()).spawn(move || {
        std::thread::sleep(RETIRE_FIRST_AFTER);
        let mut follow_ups = 0u8;
        while !shared.quit.load(Ordering::SeqCst) {
            retire_pass(&shared.store);
            // Every minute, and at once (after a short settle) when a run
            // ends or a sync brings news: an idle node's sandbox goes then.
            // A sandbox only goes once it is asleep (about 15 s after its
            // last activity), so a poke is followed by two quick looks.
            let wait = if follow_ups > 0 { RETIRE_FOLLOW_UP } else { RETIRE_EVERY };
            follow_ups = follow_ups.saturating_sub(1);
            if tod_core::sandbox_retire::wait_for_poke(wait, std::time::Duration::from_secs(3)) {
                follow_ups = 2;
            }
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("tod-agentd: the done-sandbox check did not start: {err}");
    }
}

/// Bring tod's own install of Claude's ACP adapter up to date, when there is
/// one: nothing else uses it, so nobody is asked. A failure is in the log; the
/// installed version goes on working.
fn update_claude_adapter() {
    std::thread::spawn(|| match tod_agent::claude_adapter::update_local_if_stale() {
        Ok(Some(installed)) => {
            tracing::info!("tod-agentd: updated tod's Claude adapter to {}", installed.version.as_deref().unwrap_or("an unknown version"));
        }
        Ok(None) => {}
        Err(err) => tracing::error!("tod-agentd: updating tod's Claude adapter failed: {err:#}"),
    });
}

/// Samples Blaxel's month-to-date cost every five minutes and alerts when its
/// rate passes a threshold ([`tod_core::billing_watch`]). A failure to read
/// it is an error in the log too (once an hour while it repeats), never
/// silence: a watch that cannot see is not a watch.
fn watch_billing(shared: Arc<Shared>, root: std::path::PathBuf) {
    use tod_core::billing_watch as bw;
    let spawned = std::thread::Builder::new().name("tod-agentd-billing".into()).spawn(move || {
        let mut last_failure: Option<std::time::Instant> = None;
        while !shared.quit.load(Ordering::SeqCst) {
            let result = bw::Thresholds::load(&root).and_then(|t| bw::sample(&root, t));
            match result {
                Ok(reading) => {
                    last_failure = None;
                    if let Some(r) = reading.rates {
                        tracing::info!(
                            "billing watch: ${:.2} this month; ${:.0}/month over five minutes, ${:.0}/month smoothed",
                            reading.total, r.immediate, r.smoothed
                        );
                    }
                    // The time of the last alert is on disk, so a restart does
                    // not alert again at once for a rate that stays over.
                    if !reading.over.is_empty() && bw::alert_due(&root) {
                        if let Err(err) = bw::record_alert(&root) {
                            tracing::error!("billing watch: could not record the alert: {err:#}");
                        }
                        let mut message = reading.over.join("; ");
                        let others = bw::running_other_daemons();
                        if !others.is_empty() {
                            message.push_str(&format!(". Other tod-agentd daemons running: {}", others.join(", ")));
                            tracing::warn!("billing watch: other tod-agentd daemons running: {}", others.join(", "));
                        }
                        bw::notify(&message);
                    }
                }
                Err(err) => {
                    if last_failure.is_none_or(|t| t.elapsed() >= bw::REALERT_AFTER) {
                        last_failure = Some(std::time::Instant::now());
                        let message = format!("The Blaxel spend watch failed: {err:#}");
                        tod_core::logging::buffer::record(
                            tod_core::logging::buffer::Level3::Error,
                            tod_core::logging::buffer::LogSource::App,
                            message,
                        );
                    }
                }
            }
            std::thread::sleep(bw::SAMPLE_EVERY);
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("tod-agentd: the billing watch did not start: {err}");
    }
}

/// One pass: [`tod_core::sandbox_retire::retire_due`], which deletes through
/// `lost::retire_node_sandbox`, the task panel's delete without the user's "no sandbox until Start" flag. A pass
/// that cannot even read the store is loud, never skipped.
fn retire_pass(store: &tod_store::fleet::FleetStore) {
    // Requests a finished node still holds (an older build, a late sync) are
    // closed on the same minute.
    match tod_core::run_state::close_done_nodes(store) {
        Ok(nodes) if !nodes.is_empty() => {
            tracing::info!("tod-agentd: closed the open requests of {} done node(s)", nodes.len());
        }
        Ok(_) => {}
        Err(err) => {
            let message = format!("Closing the open requests of done nodes failed: {err:#}");
            tod_core::logging::buffer::record(
                tod_core::logging::buffer::Level3::Error,
                tod_core::logging::buffer::LogSource::App,
                message,
            );
        }
    }
    if let Err(err) = tod_core::worktree_release::release_due(store) {
        let message = format!("Giving back the Treehouse worktrees of parked nodes failed: {err:#}");
        tod_core::logging::buffer::record(
            tod_core::logging::buffer::Level3::Error,
            tod_core::logging::buffer::LogSource::App,
            message,
        );
    }
    if let Err(err) = tod_core::sandbox_retire::retire_due(store) {
        let message = format!("Checking which done nodes' sandboxes to delete failed: {err:#}");
        tod_core::logging::buffer::record(
            tod_core::logging::buffer::Level3::Error,
            tod_core::logging::buffer::LogSource::App,
            message,
        );
    }
}

fn limit_log(paths: &Paths) {
    if let Err(err) = crate::log_file::keep_within_limit(&paths.log()) {
        tracing::warn!("tod-agentd: could not roll {}: {err}", paths.log().display());
    }
}

/// Keeps the log within its size, and ends the daemon when [`lifetime::should_exit`] says to, checked every
/// minute. The reason is logged at info.
fn watch_lifetime(shared: Arc<Shared>, root: std::path::PathBuf, port: u16) {
    let idle = lifetime::idle_limit();
    let polls_broker = tod_core::db_broker::declares_access(&root);
    let spawned = std::thread::Builder::new().name("tod-agentd-lifetime".into()).spawn(move || loop {
        std::thread::sleep(lifetime::CHECK_EVERY);
        if shared.quit.load(Ordering::SeqCst) {
            return;
        }
        let root_exists = root.exists();
        limit_log(&Paths::new(&root));
        let has_work = root_exists
            && (shared.chats.has_work() || shared.generators.has_work() || shared.runners.has_active_or_scheduled_work().unwrap_or_else(|err| {
                tracing::warn!("tod-agentd: cannot check scheduled work before idle exit: {err:#}");
                true
            }));
        // A connection that is open now is a client now.
        let last = if shared.clients.load(Ordering::SeqCst) > 0 {
            Instant::now()
        } else {
            *shared.last_client.lock().unwrap_or_else(|e| e.into_inner())
        };
        // Re-read: a database or service may have been declared since the daemon started.
        let polls = polls_broker || tod_core::db_broker::declares_access(&root);
        let stale = std::env::current_exe().ok().and_then(|exe| {
            let program = std::env::var_os("TOD_PROGRAM_DIR").map(std::path::PathBuf::from);
            lifetime::stale_reason(Paths::new(&root).dir(), &exe, program.as_deref())
        });
        if let Some(reason) = lifetime::should_exit(Instant::now(), last, has_work, polls, root_exists, stale.as_deref(), idle) {
            tracing::info!("tod-agentd: exiting: {reason}");
            shared.quit.store(true, Ordering::SeqCst);
            // Wake the accept loop so it sees the flag.
            let _ = TcpStream::connect(("127.0.0.1", port));
            return;
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("tod-agentd: the lifetime check did not start: {err}");
    }
}

fn serve(stream: TcpStream, shared: &Shared) {
    let _ = stream.set_nodelay(true);
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut writer = stream;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let (response, subscribe) = match serde_json::from_str::<Request>(&line) {
            Err(err) => (Response::err(format!("bad request: {err}")), false),
            Ok(request) if request.token != shared.info.token => (Response::err("bad token"), false),
            Ok(request) => answer(shared, request),
        };
        if send(&mut writer, &response).is_err() {
            return;
        }
        if subscribe {
            feed(&mut writer, shared);
            return;
        }
        if shared.quit.load(Ordering::SeqCst) {
            return;
        }
    }
}

pub(crate) fn send<T: serde::Serialize>(writer: &mut TcpStream, value: &T) -> std::io::Result<()> {
    let mut text = serde_json::to_string(value).unwrap_or_else(|_| "{\"ok\":false}".into());
    text.push('\n');
    writer.write_all(text.as_bytes())?;
    writer.flush()
}

/// The response, and whether the connection becomes a feed.
fn answer(shared: &Shared, request: Request) -> (Response, bool) {
    if matches!(request.command, Command::Subscribe) {
        return (Response::ok(), true);
    }
    if let Some(id) = request.id {
        let answered = shared.answered.lock().expect("answered mutex");
        if let Some((_, response)) = answered.iter().find(|(seen, _)| *seen == id) {
            return (response.clone(), false);
        }
    }
    let response = execute(shared, request.command);
    if let Some(id) = request.id {
        let mut answered = shared.answered.lock().expect("answered mutex");
        answered.push_back((id, response.clone()));
        if answered.len() > REMEMBERED {
            answered.pop_front();
        }
    }
    (response, false)
}

fn execute(shared: &Shared, command: Command) -> Response {
    let store = &shared.store;
    let failed = |err: &dyn std::fmt::Display| Response::err(err.to_string());
    match command {
        Command::Hello => Response { info: Some(shared.info.clone()), ..Response::ok() },
        Command::Ping => Response::ok(),
        Command::Quit => {
            shared.quit.store(true, Ordering::SeqCst);
            Response::ok()
        }
        Command::Enqueue { actor, mutation } => match store.writer().enqueue_as(&actor, mutation) {
            Ok(()) => Response::ok(),
            Err(err) => failed(&err),
        },
        Command::Flush => match store.writer().flush() {
            Ok(()) => Response::ok(),
            Err(err) => failed(&err),
        },
        Command::Interview { actor, command } => match store.interview(&actor, command) {
            Ok(value) => Response::value(value),
            Err(err) => failed(&err),
        },
        Command::UndoLast => match store.undo_last() {
            Ok(label) => Response::value(serde_json::json!(label)),
            Err(err) => failed(&err),
        },
        Command::UndoThrough { entry_id } => match store.undo_through(entry_id) {
            Ok(labels) => Response::value(serde_json::json!(labels)),
            Err(err) => failed(&err),
        },
        Command::UndoEntry { entry_id } => match store.undo_entry(entry_id) {
            Ok(label) => Response::value(serde_json::json!(label)),
            Err(err) => failed(&err),
        },
        Command::RedoLast => match store.redo_last() {
            Ok(label) => Response::value(serde_json::json!(label)),
            Err(err) => failed(&err),
        },
        Command::RedoEntry { entry_id } => match store.redo_entry(entry_id) {
            Ok(label) => Response::value(serde_json::json!(label)),
            Err(err) => failed(&err),
        },
        Command::StepEntry { entry_id, back, resolution } => match store.step_entry(entry_id, back, resolution) {
            Ok(outcome) => Response::value(serde_json::to_value(outcome).unwrap_or_default()),
            Err(err) => failed(&err),
        },
        Command::RecordUndo { entry } => match store.record_undo(entry) {
            Ok(()) => Response::ok(),
            Err(err) => failed(&err),
        },
        Command::SwitchDatabase { path } => match store.writer().switch_database(path) {
            Ok(()) => Response::ok(),
            Err(err) => failed(&err),
        },
        Command::Maintenance { op } => match op.apply(store) {
            Ok(value) => Response::value(value),
            Err(err) => failed(&format!("{err:#}")),
        },
        Command::Subscribe => Response::ok(),
        Command::History => {
            let summaries = store.command_log().lock().expect("command log mutex").summaries();
            Response::value(serde_json::to_value(summaries).unwrap_or_default())
        }
        Command::RunnerStart { node, renew_budget, resume_at } => match shared.runners.start_requested(node, renew_budget, resume_at) {
            Ok(()) => Response::ok(),
            Err(err) => failed(&format!("{err:#}")),
        },
        Command::RunnerPause { node } => match shared.runners.pause(node) {
            Ok(()) => Response::ok(),
            Err(err) => failed(&format!("{err:#}")),
        },
        Command::RunnerPollNow { node } => {
            shared.runners.poll_now(node);
            Response::ok()
        }
        Command::RunnerStop { node } => match shared.runners.stop_now(node) {
            Ok(()) => Response::ok(),
            Err(err) => failed(&format!("{err:#}")),
        },
        Command::GeneratorRefresh { node } => crate::generators::refresh(&shared.generators, node),
        Command::RunnerSnapshot => {
            let states: Vec<RunnerState> = shared.runners.snapshot();
            Response::value(serde_json::to_value(states).unwrap_or_default())
        }
        Command::ChatSend { send } => match shared.chats.send(send) {
            Ok(queued) => Response::value(queued.into()),
            Err(error) => Response::err(format!("{error:#}")),
        },
        Command::ChatQueue { conversation, op } => crate::chats::answer(shared.chats.queue(conversation, op)),
        Command::ChatCancel { conversation } => crate::chats::answer(shared.chats.cancel(conversation)),
        Command::ChatRelease { conversation } => crate::chats::answer(shared.chats.release(conversation)),
        Command::ChatRespond { conversation, run, option } => {
            crate::chats::answer(shared.chats.respond(conversation, run, &option))
        }
    }
}

/// Send an [`Event`] each time the store changes, and each time a runner's
/// state does, until the client goes away or the daemon quits.
fn feed(writer: &mut TcpStream, shared: &Shared) {
    let Ok(second) = writer.try_clone() else { return };
    let out = Arc::new(Mutex::new(second));
    // Every node's runner state now, then each change.
    let runner_events = shared.runners.subscribe();
    {
        let out = out.clone();
        let _ = std::thread::Builder::new().name("tod-agentd-runner-feed".into()).spawn(move || {
            while let Ok(event) = runner_events.recv() {
                if send(&mut *out.lock().expect("feed stream"), &event).is_err() {
                    return;
                }
            }
        });
    }
    crate::chats::feed(shared.chats.subscribe(), out.clone());
    let mut changes = shared.store.subscribe_changes();
    // A client that subscribes has missed what came before: tell it now.
    let mut seq = shared.seq.fetch_add(1, Ordering::SeqCst) + 1;
    loop {
        if send(&mut *out.lock().expect("feed stream"), &Event::Changed { seq }).is_err() {
            return;
        }
        match changes.blocking_recv() {
            Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
        if shared.quit.load(Ordering::SeqCst) {
            return;
        }
        seq = shared.seq.fetch_add(1, Ordering::SeqCst) + 1;
    }
}

/// How often the daemon checks that each repository's tod golden is current.
const GOLDEN_CHECK_EVERY: Duration = Duration::from_secs(10 * 60);

/// Keeps each repository's tod golden current in the background, so a node
/// made later forks it at once instead of refreshing it first: every ten
/// minutes, [`tod_core::cloud_sync::golden::ensure_all_current`] refreshes one
/// only when this build's stamp is newer or the workspace's golden it was
/// forked from has been replaced. A data root with no Blaxel account has
/// nothing to check; any other failure is logged, and tried again next time.
fn spawn_golden_check(data_root: &Path) -> Result<()> {
    let root = data_root.to_path_buf();
    std::thread::Builder::new().name("tod-agentd-golden".into()).spawn(move || {
        loop {
            let result = (|| -> Result<()> {
                let mut sandboxes = tod_store::fleet::sandbox::Sandboxes::load(&root)?;
                if sandboxes.config.blaxel.as_ref().is_none_or(|a| a.goldens.is_empty()) {
                    return Ok(());
                }
                let bx = sandboxes.blaxel()?;
                tod_core::cloud_sync::golden::ensure_all_current(&mut sandboxes, &bx, &mut |m| tracing::info!("golden: {m}"))
            })();
            if let Err(err) = result {
                tracing::error!("the background golden check failed: {err:#}");
            }
            std::thread::sleep(GOLDEN_CHECK_EVERY);
        }
    })
    .context("start the background golden check thread")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_starting_daemon_waits_for_a_store_lock_that_is_let_go() {
        let root = tod_test_util::scratch_dir("agentd-store-wait");
        let held = tod_store::fleet::lock::FleetLock::try_acquire(&root).unwrap();
        let err = super::open_store(&root, std::time::Duration::ZERO).err().expect("held");
        assert!(err.to_string().contains("another tod instance"), "{err}");
        let holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            drop(held);
        });
        super::open_store(&root, std::time::Duration::from_secs(20)).unwrap();
        holder.join().unwrap();
    }

}
