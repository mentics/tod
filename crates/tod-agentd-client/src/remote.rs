//! A client of the daemon as a store's writer: the app and `tod-cli` open
//! their `FleetStore` through [`open_store`], and every write it makes is a
//! request to the daemon that owns the database (`doc/agentd.md`, "One
//! writer"). Reads stay on the process's own read-only connection.

use crate::client::{self, ConnectionLost, Connection};
use crate::{Command, Event, Paths};
use anyhow::{Context, Result, anyhow};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tod_store::fleet::maintenance::Maintenance;
use tod_store::fleet::store::FleetStore;
use tod_store::fleet::writer::{FleetMutation, RemoteWriter};
use tod_store::interview::InterviewCommand;
use uuid::Uuid;

/// The daemon as a [`RemoteWriter`]. One request at a time; a connection
/// that fails is replaced (starting a daemon if none runs) and the request
/// sent again under its id, which the daemon answers rather than re-applies.
pub struct DaemonWriter {
    data_root: PathBuf,
    /// The `tod-agentd` to start when none is running; `None` never starts one
    /// (a container or sandbox, whose daemon is the host's).
    executable: Option<PathBuf>,
    connection: Mutex<Option<Connection>>,
}

impl DaemonWriter {
    pub fn new(data_root: &Path, executable: Option<PathBuf>) -> Self {
        Self { data_root: data_root.to_path_buf(), executable, connection: Mutex::new(None) }
    }

    fn reconnect(&self) -> Result<Connection> {
        let paths = Paths::new(&self.data_root);
        if let Some(connection) = client::connect(&paths) {
            return Ok(connection);
        }
        let executable = self
            .executable
            .as_deref()
            .ok_or_else(|| anyhow!("tod-agentd is not running for {}", self.data_root.display()))?;
        match client::ensure_running(&self.data_root, executable) {
            Ok(_) => {}
            // A newer daemon is still a daemon.
            Err(err) if err.downcast_ref::<client::DaemonNewer>().is_some() => {}
            Err(err) => return Err(err),
        }
        client::connect(&paths).ok_or_else(|| anyhow!("tod-agentd did not answer"))
    }

    fn call(&self, command: Command) -> Result<crate::Response> {
        let id = Uuid::new_v4();
        let mut slot = self.connection.lock().expect("daemon connection mutex");
        let mut last = None;
        for _ in 0..3 {
            if slot.is_none() {
                match self.reconnect() {
                    Ok(connection) => *slot = Some(connection),
                    Err(err) => {
                        last = Some(err);
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }
                }
            }
            let connection = slot.as_mut().expect("just connected");
            match connection.request_with_id(Some(id), command.clone()) {
                Ok(response) => return Ok(response),
                Err(err) if err.downcast_ref::<ConnectionLost>().is_some() => {
                    // Whether the daemon got it is unknown; the id makes
                    // sending it again safe.
                    *slot = None;
                    last = Some(err);
                }
                Err(err) => return Err(err),
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("tod-agentd did not answer")))
    }
}

impl RemoteWriter for DaemonWriter {
    fn enqueue(&self, actor: &str, mutation: FleetMutation) -> Result<()> {
        self.call(Command::Enqueue { actor: actor.to_string(), mutation })?;
        Ok(())
    }

    fn flush(&self) -> Result<()> {
        self.call(Command::Flush)?;
        Ok(())
    }

    fn interview(&self, actor: &str, command: InterviewCommand) -> Result<serde_json::Value> {
        let response = self.call(Command::Interview { actor: actor.to_string(), command })?;
        Ok(response.value.unwrap_or(serde_json::Value::Null))
    }

    fn undo_last(&self) -> Result<Option<String>> {
        let response = self.call(Command::UndoLast)?;
        Ok(response.value.and_then(|v| v.as_str().map(str::to_string)))
    }

    fn undo_through(&self, entry_id: Uuid) -> Result<Vec<String>> {
        let response = self.call(Command::UndoThrough { entry_id })?;
        Ok(serde_json::from_value(response.value.unwrap_or_default()).unwrap_or_default())
    }

    fn undo_entry(&self, entry_id: Uuid) -> Result<String> {
        let response = self.call(Command::UndoEntry { entry_id })?;
        label_of(response.value, "undo")
    }

    fn redo_last(&self) -> Result<Option<String>> {
        let response = self.call(Command::RedoLast)?;
        serde_json::from_value(response.value.unwrap_or_default())
            .context("tod-agentd's answer to a redo was not a label")
    }

    fn redo_entry(&self, entry_id: Uuid) -> Result<String> {
        let response = self.call(Command::RedoEntry { entry_id })?;
        label_of(response.value, "redo")
    }

    fn step_entry(
        &self,
        entry_id: Uuid,
        back: bool,
        resolution: Option<tod_store::fleet::command_log::Resolution>,
    ) -> Result<tod_store::fleet::command_log::StepOutcome> {
        let response = self.call(Command::StepEntry { entry_id, back, resolution })?;
        serde_json::from_value(response.value.unwrap_or_default()).context("tod-agentd's answer to an undo was not understood")
    }

    fn record_undo(&self, entry: tod_store::fleet::command_log::CommandEntry) -> Result<()> {
        self.call(Command::RecordUndo { entry })?;
        Ok(())
    }

    fn history(&self) -> Result<Vec<tod_store::fleet::command_log::EntrySummary>> {
        let response = self.call(Command::History)?;
        serde_json::from_value(response.value.unwrap_or_default())
            .context("tod-agentd's undo history could not be read")
    }

    fn switch_database(&self, path: &Path) -> Result<()> {
        self.call(Command::SwitchDatabase { path: path.to_path_buf() })?;
        Ok(())
    }

    fn maintenance(&self, op: Maintenance) -> Result<serde_json::Value> {
        let response = self.call(Command::Maintenance { op })?;
        Ok(response.value.unwrap_or(serde_json::Value::Null))
    }
}

impl DaemonWriter {
    pub fn runner_start(&self, node: Uuid, renew_budget: bool) -> Result<()> {
        self.start_runner(node, renew_budget, None)
    }

    pub fn start_runner(&self, node: Uuid, renew_budget: bool, resume_at: Option<i64>) -> Result<()> {
        self.call(Command::RunnerStart { node, renew_budget, resume_at })?;
        Ok(())
    }

    pub fn runner_pause(&self, node: Uuid) -> Result<()> {
        self.call(Command::RunnerPause { node })?;
        Ok(())
    }

    pub fn runner_poll_now(&self, node: Uuid) -> Result<()> {
        self.call(Command::RunnerPollNow { node })?;
        Ok(())
    }

    /// Start refreshing a generated list; see [`Command::GeneratorRefresh`].
    pub fn generator_refresh(&self, node: Uuid) -> Result<()> {
        self.call(Command::GeneratorRefresh { node })?;
        Ok(())
    }

    pub fn runner_stop(&self, node: Uuid) -> Result<()> {
        self.call(Command::RunnerStop { node })?;
        Ok(())
    }

    /// Send a message to a chat; see [`Command::ChatSend`].
    /// `true` when it was queued behind a reply still running.
    pub fn chat_send(&self, send: tod_store::chats::Send) -> Result<bool> {
        let response = self.call(Command::ChatSend { send })?;
        response.value.and_then(|value| value.as_bool()).ok_or_else(|| anyhow::anyhow!("tod-agentd did not say whether the message was queued"))
    }

    /// Change what a chat has queued.
    pub fn chat_queue(&self, conversation: Uuid, op: tod_store::chats::QueueOp) -> Result<()> {
        self.call(Command::ChatQueue { conversation, op })?;
        Ok(())
    }

    /// Stop the reply a chat has in flight.
    pub fn chat_cancel(&self, conversation: Uuid) -> Result<()> {
        self.call(Command::ChatCancel { conversation })?;
        Ok(())
    }

    /// Let go of a chat's agent session, for a terminal to go on with.
    pub fn chat_release(&self, conversation: Uuid) -> Result<()> {
        self.call(Command::ChatRelease { conversation })?;
        Ok(())
    }

    /// Answer a permission request a chat's agent waits on.
    pub fn chat_respond(&self, conversation: Uuid, run: tod_agent::RunId, option: String) -> Result<()> {
        self.call(Command::ChatRespond { conversation, run, option })?;
        Ok(())
    }

    /// Every node's runner state, as the daemon's JSON.
    pub fn runner_snapshot(&self) -> Result<serde_json::Value> {
        let response = self.call(Command::RunnerSnapshot)?;
        Ok(response.value.unwrap_or(serde_json::Value::Null))
    }
}

#[derive(Default)]
struct Hub {
    subscribers: Vec<std::sync::mpsc::Sender<Event>>,
    /// The latest runner event per node, replayed to a new subscriber: the
    /// daemon sends every node's state once when the feed connects, which may
    /// be before anything listens.
    latest: std::collections::HashMap<String, Event>,
    /// The latest event per chat, replayed the same way.
    chats: std::collections::HashMap<Uuid, tod_store::chats::Live>,
}

fn hub() -> &'static Mutex<Hub> {
    static HUB: std::sync::OnceLock<Mutex<Hub>> = std::sync::OnceLock::new();
    HUB.get_or_init(Default::default)
}

/// The daemon's runner events (`Event::Runner`), as [`follow_changes`] sees
/// them: every node's latest state first, then each change.
pub fn events() -> std::sync::mpsc::Receiver<Event> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut hub = hub().lock().expect("event hub");
    for event in hub.latest.values() {
        let _ = tx.send(event.clone());
    }
    for live in hub.chats.values() {
        let _ = tx.send(Event::Chat { live: live.clone() });
    }
    hub.subscribers.push(tx);
    rx
}

/// The daemon that ran them is gone, and their agents with it: no chat is
/// replying until a daemon says so again.
fn chats_ended() {
    let mut hub = hub().lock().expect("event hub");
    let ended: Vec<Event> = hub
        .chats
        .values_mut()
        .filter(|live| live.running)
        .map(|live| {
            live.running = false;
            live.activity = None;
            live.parts.clear();
            live.permission = None;
            Event::Chat { live: live.clone() }
        })
        .collect();
    for event in ended {
        hub.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    }
}

fn broadcast(event: &Event) {
    let mut hub = hub().lock().expect("event hub");
    if let Event::Runner { state } = event {
        if let Some(node) = state.get("node").and_then(|n| n.as_str()) {
            hub.latest.insert(node.to_string(), event.clone());
        }
    }
    if let Event::Chat { live } = event {
        hub.chats.insert(live.conversation, live.clone());
    }
    hub.subscribers.retain(|tx| tx.send(event.clone()).is_ok());
}

/// Call `notify` each time the daemon says the store changed, and once after
/// every reconnect (a change may have been missed while it was down). Ends
/// when `notify` is dropped. It never starts a daemon: only a write does.
pub fn follow_changes(data_root: &Path, notify: &Arc<tokio::sync::Notify>) -> Result<()> {
    follow_changes_with(data_root, notify, None, None)
}

/// Whether this process's change feed reaches its daemon. While it does not,
/// nothing the daemon does (the cloud's sync among it) reaches this process,
/// so what it shows is as of `since`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedState {
    Connected,
    /// The feed lost the daemon at `since` (ms since the epoch) and has not
    /// got it back; `error` is why the latest attempt failed.
    Down { since_ms: i64, error: String },
}

fn feeds() -> &'static Mutex<std::collections::HashMap<PathBuf, FeedState>> {
    static FEEDS: std::sync::OnceLock<Mutex<std::collections::HashMap<PathBuf, FeedState>>> =
        std::sync::OnceLock::new();
    FEEDS.get_or_init(Default::default)
}

/// Every data root whose change feed is down in this process, with its
/// state. An app has one root; empty when its daemon is reachable.
pub fn feeds_down() -> Vec<(PathBuf, FeedState)> {
    let feeds = feeds().lock().unwrap_or_else(|e| e.into_inner());
    feeds.iter().filter(|(_, s)| matches!(s, FeedState::Down { .. })).map(|(r, s)| (r.clone(), s.clone())).collect()
}

fn note_connected(root: &Path) {
    let mut feeds = feeds().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(FeedState::Down { since_ms, .. }) = feeds.insert(root.to_path_buf(), FeedState::Connected) {
        let secs = (now_ms() - since_ms) / 1000;
        tracing::info!("tod-agentd for {} answers again after {secs}s", root.display());
    }
}

fn note_down(root: &Path, error: &anyhow::Error) {
    let error = format!("{error:#}");
    let mut feeds = feeds().lock().unwrap_or_else(|e| e.into_inner());
    match feeds.get_mut(root) {
        Some(FeedState::Down { error: last, .. }) => {
            if *last != error {
                tracing::error!("tod-agentd for {} is still down: {error}", root.display());
                *last = error;
            }
        }
        _ => {
            tracing::error!(
                "tod-agentd for {} is down, so nothing syncs (the cloud's changes among it): {error}",
                root.display()
            );
            feeds.insert(root.to_path_buf(), FeedState::Down { since_ms: now_ms(), error });
        }
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// How long the feed waits after losing the daemon before it looks again, at
/// first; each failed look doubles it, up to [`RETRY_MAX`].
const RETRY_MIN: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(10);

/// [`follow_changes`] that also mirrors the daemon's undo history into
/// `history` before each notification, and, given `executable`, starts the
/// daemon again when it is gone. The app's feed does: the daemon is what
/// syncs the cloud, so without one the app would show the last of it as if
/// it were current. Every outage is logged and kept for [`feeds_down`].
pub fn follow_changes_with(
    data_root: &Path,
    notify: &Arc<tokio::sync::Notify>,
    history: Option<Arc<Mutex<tod_store::fleet::command_log::CommandLog>>>,
    executable: Option<PathBuf>,
) -> Result<()> {
    let root = data_root.to_path_buf();
    let writer = DaemonWriter::new(data_root, executable);
    // Reads the undo history and never starts a daemon: only the loop below
    // does, so a start that fails is an outage noted at once, not a history
    // read that tries three times first.
    let history_reader = DaemonWriter::new(data_root, None);
    let notify = Arc::downgrade(notify);
    std::thread::Builder::new()
        .name("tod-agentd-follow".into())
        .spawn(move || {
            let mut wait = RETRY_MIN;
            loop {
                // Nothing to follow for: never start a daemon for no one.
                if notify.strong_count() == 0 {
                    return;
                }
                let subscribed = writer
                    .reconnect()
                    .and_then(|mut connection| connection.request(Command::Subscribe).map(|_| connection));
                match subscribed {
                    Ok(mut connection) => {
                        note_connected(&root);
                        wait = RETRY_MIN;
                        // The undo stacks as they are now, not only after the next change.
                        mirror_history(&history_reader, history.as_ref());
                        while let Some(event) = connection.next_event() {
                            match event {
                                Event::Changed { .. } => {
                                    mirror_history(&history_reader, history.as_ref());
                                    let Some(notify) = notify.upgrade() else { return };
                                    notify.notify_waiters();
                                }
                                event @ (Event::Runner { .. } | Event::Chat { .. }) => broadcast(&event),
                            }
                        }
                        chats_ended();
                    }
                    Err(err) => {
                        note_down(&root, &err);
                        wait = (wait * 2).min(RETRY_MAX);
                    }
                }
                // Gone: look again shortly, and tell the store to re-read.
                std::thread::sleep(wait);
                let Some(notify) = notify.upgrade() else { return };
                notify.notify_waiters();
            }
        })
        .context("start the change feed")?;
    Ok(())
}

/// Open the store as a client of the daemon for `data_root`, starting the
/// daemon (or replacing an older one) when `executable` is given.
pub fn open_store(data_root: &Path, executable: Option<&Path>) -> Result<FleetStore> {
    if let Some(executable) = executable {
        match client::ensure_running(data_root, executable) {
            Ok(_) => {}
            Err(err) if err.downcast_ref::<client::DaemonNewer>().is_some() => {}
            Err(err) => return Err(err),
        }
    }
    let notify = Arc::new(tokio::sync::Notify::new());
    let writer = Arc::new(DaemonWriter::new(data_root, executable.map(Path::to_path_buf)));
    let store = FleetStore::open_client(data_root, writer, notify.clone()).map_err(|err| anyhow!("{err}"))?;
    follow_changes_with(data_root, &notify, Some(store.command_log()), executable.map(Path::to_path_buf))?;
    Ok(store)
}

/// The label an undo or redo of one entry answers with.
fn label_of(value: Option<serde_json::Value>, what: &str) -> Result<String> {
    value
        .and_then(|value| value.as_str().map(str::to_string))
        .ok_or_else(|| anyhow!("tod-agentd's answer to an {what} named no change"))
}

/// Copy the daemon's undo and redo stacks into a client's log. A failure to
/// read them is said on stderr: the copy then stays as it was, and the next
/// change reads it again.
fn mirror_history(writer: &DaemonWriter, log: Option<&Arc<Mutex<tod_store::fleet::command_log::CommandLog>>>) {
    let Some(log) = log else { return };
    match writer.history() {
        Ok(summaries) => log.lock().expect("command log mutex").replace_with_summaries(summaries),
        Err(err) => eprintln!("tod: could not read tod-agentd's undo history: {err:#}"),
    }
}
