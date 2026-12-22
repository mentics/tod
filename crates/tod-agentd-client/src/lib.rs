//! The resident daemon's protocol and client (`doc/agentd.md`): one daemon per data root.
//!
//! `tod`, `tod-cli`, and `tod-core` link this library to find the daemon, start it when
//! none is running, and talk to it; the `tod-agentd` crate is the daemon.
//! Nothing here depends on the app or the agent transport.
//!
//! Everything lives in `<data root>/daemon/`: `agentd.json` ([`Info`]: pid,
//! loopback port, token, build), `agentd.lock` (held by the running daemon),
//! `start.lock` (held by whoever is starting one), `agentd.log`, and the
//! copies of the executable the daemon runs from.
//!
//! The wire protocol is one JSON object per line each way, over loopback
//! TCP. Every request carries the token from `agentd.json`, which only a
//! process that can read the data root can know.

pub mod client;
pub mod remote;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tod_store::fleet::maintenance::Maintenance;
use tod_store::fleet::writer::FleetMutation;
use tod_store::interview::InterviewCommand;
use uuid::Uuid;

/// A hash of the source this build is made from.
pub const BUILD_STAMP: &str = env!("TOD_AGENTD_BUILD_STAMP");
/// When the source of this build last changed (seconds since the epoch):
/// of two different builds, the larger is newer.
pub const BUILT_AT: u64 = parse_u64(env!("TOD_AGENTD_BUILT_AT"));
/// The wire protocol's version. A change that an older client or daemon could
/// misread bumps it.
pub const PROTOCOL: u32 = 3;

const fn parse_u64(s: &str) -> u64 {
    let bytes = s.as_bytes();
    let mut n = 0u64;
    let mut i = 0;
    while i < bytes.len() {
        n = n * 10 + (bytes[i] - b'0') as u64;
        i += 1;
    }
    n
}

/// Where the daemon's files are.
#[derive(Debug, Clone)]
pub struct Paths {
    dir: PathBuf,
}

impl Paths {
    pub fn new(data_root: &Path) -> Self {
        Self { dir: data_root.join("daemon") }
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn info(&self) -> PathBuf {
        self.dir.join("agentd.json")
    }
    pub fn daemon_lock(&self) -> PathBuf {
        self.dir.join("agentd.lock")
    }
    pub fn start_lock(&self) -> PathBuf {
        self.dir.join("start.lock")
    }
    pub fn log(&self) -> PathBuf {
        self.dir.join("agentd.log")
    }
    /// The daemon's own copy of the `tod-cli` of its build, which its agents
    /// run. One path for every build (a resumed session remembers it); each
    /// daemon replaces it at start.
    pub fn cli(&self) -> PathBuf {
        self.dir.join("cli").join(format!("tod-cli{}", std::env::consts::EXE_SUFFIX))
    }
    /// The copy of the executable for `stamp` that the daemon runs from.
    pub fn executable(&self, stamp: &str) -> PathBuf {
        let name = format!("tod-agentd-{stamp}{}", std::env::consts::EXE_SUFFIX);
        self.dir.join(name)
    }
}

/// How to reach a running daemon, and which build it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub stamp: String,
    pub built_at: u64,
    pub protocol: u32,
}

impl Info {
    pub fn read(paths: &Paths) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(paths.info()).ok()?).ok()
    }
}

/// A request: the token, an id, then the command.
///
/// The id makes a retry safe. A client that lost a connection mid-request
/// cannot know whether the daemon applied the command, so it sends it again
/// under the same id, and the daemon answers with what it said the first time
/// instead of applying it twice.
#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Who are you? Answers with the daemon's [`Info`].
    Hello,
    Ping,
    /// Drain, then exit. The reply is sent first.
    Quit,
    /// `FleetStore::enqueue_as` on the daemon's writer.
    Enqueue { actor: String, mutation: FleetMutation },
    /// Commit everything queued.
    Flush,
    /// `FleetStore::interview`; the result is the response's `value`.
    Interview { actor: String, command: InterviewCommand },
    /// Undo the user's most recent change; its label is the `value`.
    UndoLast,
    /// Undo back through an entry; the labels, newest first, are the `value`.
    UndoThrough { entry_id: Uuid },
    /// Undo exactly this entry, refused unless it is the newest; its label is the `value`.
    UndoEntry { entry_id: Uuid },
    /// Redo the most recently undone change; its label (or null) is the `value`.
    RedoLast,
    /// Redo exactly this entry, refused unless it was undone most recently; its label.
    RedoEntry { entry_id: Uuid },
    /// Undo (`back`) or redo one entry, answering with a `StepOutcome`: done,
    /// or the conflict it meets (nothing changed), which the caller settles by
    /// sending the same command with a `resolution`.
    StepEntry {
        entry_id: Uuid,
        back: bool,
        #[serde(default)]
        resolution: Option<tod_store::fleet::command_log::Resolution>,
    },
    /// Put a change of the user's on the undo stack, with the inverse the
    /// caller captured (a settings file's earlier text).
    RecordUndo { entry: tod_store::fleet::command_log::CommandEntry },
    SwitchDatabase { path: PathBuf },
    /// A write outside the mutation queue.
    Maintenance { op: Maintenance },
    /// Turn this connection into a feed: after the reply, the daemon sends an
    /// [`Event`] line each time the store changes.
    Subscribe,
    /// The undo history, as the `value` (a list of `EntrySummary`).
    History,
    /// Start a node's runner, or continue its last run.
    RunnerStart {
        node: Uuid,
        renew_budget: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_at: Option<i64>,
    },
    /// Stop a node's run once the agent's turn ends.
    RunnerPause { node: Uuid },
    /// Read GitHub now, for a run waiting on it.
    RunnerPollNow { node: Uuid },
    /// Cancel the turn in flight and stop.
    RunnerStop { node: Uuid },
    /// Fetch a generated list's items again. Answered once it has started
    /// (`false` when one was running); the list's status says how it went.
    GeneratorRefresh { node: Uuid },
    /// Every node's runner state, as the `value` (a list of `RunnerState`).
    RunnerSnapshot,
    /// Send a message to a chat, new or old (`tod_core::chat::host`). Answered
    /// once it is accepted; the turn's progress comes as [`Event::Chat`]. The
    /// `value` is `true` when the agent is still replying there, and the
    /// message was queued.
    ChatSend { send: tod_store::chats::Send },
    /// Change what a chat has queued.
    ChatQueue { conversation: Uuid, op: tod_store::chats::QueueOp },
    /// Stop the reply a chat has in flight.
    ChatCancel { conversation: Uuid },
    /// Let go of a chat's agent session, so a terminal can go on with it.
    /// Refused while a reply is in flight.
    ChatRelease { conversation: Uuid },
    /// Answer the permission request `run` waits on.
    ChatRespond { conversation: Uuid, run: tod_agent::RunId, option: String },
}

/// A line the daemon pushes down a subscribed connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Something in the store changed (a commit, or a reload).
    Changed { seq: u64 },
    /// A node's runner changed; `state` is a `tod_core` `RunnerState` (this
    /// crate does not know the type). A new subscriber is first sent every
    /// node's state.
    Runner { state: serde_json::Value },
    /// A chat's turn in flight changed, or ended. A new subscriber is first
    /// sent every chat the daemon has run.
    Chat { live: tod_store::chats::Live },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<Info>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
}

impl Response {
    pub fn ok() -> Self {
        Self { ok: true, error: None, info: None, value: None }
    }
    pub fn value(value: serde_json::Value) -> Self {
        Self { value: Some(value), ..Self::ok() }
    }
    pub fn err(message: impl Into<String>) -> Self {
        Self { ok: false, error: Some(message.into()), info: None, value: None }
    }
}
