use super::acp_host::{
    AcpHost, container_agent_bin, spawn_acp_in_container,
    spawn_acp_process,
};
use super::provider::{
    AgentProvider, AgentRunHandle, AgentRunKind, AgentRunState, PermissionOption,
    PermissionRequest, PromptImage, RunId, SessionObserver, SessionPurpose, SessionStarted,
    SessionTurn,
};
use crate::agent_launch::{AgentLaunchOptions, effort_for_acp};
use crate::devcontainer::AgentEnvironment;
use crate::agent_traffic::{
    SharedAgentTrafficLog, TrafficDirection, TrafficTag,
};
use crate::ReplyPart;
use crate::process_tree::AgentProcess;
use crate::reply::{self, SharedReplyParts};
use crate::usage::AcpUsage;
use crate::util::normalize_absolute;
use crate::util::path_is_under;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The longest in-flight activity label, in characters.
const ACTIVITY_MAX_CHARS: usize = 120;

const AUTH_TIMEOUT: Duration = Duration::from_secs(120);
/// Idle bound on a prompt turn — reset by every notification the agent sends
/// (tool calls, permission requests, message chunks), so a turn only times
/// out once the agent goes silent for this long, not after this long overall.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(300);
/// Idle time after which a conversation's agent process is released. The
/// agent-side session survives, so the next message resumes it.
const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long to wait for Claude Code to start a new session's log before naming
/// it. The log appears once the first prompt reaches the agent.
const SESSION_LOG_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug)]
enum WorkerMessage {
    Completed(Result<String>),
}

/// A permission request awaiting the user's decision, and how to deliver it
/// back to the blocked `AcpClient` thread.
struct PendingPermission {
    request: PermissionRequest,
    reply: Sender<String>,
}

type PendingPermissionSlot = Arc<Mutex<Option<PendingPermission>>>;

struct ActiveRun {
    kind: AgentRunKind,
    state: AgentRunState,
    child: Arc<Mutex<Option<AgentProcess>>>,
    cancelled: Arc<AtomicBool>,
    /// Latest human-readable activity reported by the agent, shared with the
    /// `AcpClient` driving this run.
    activity: Arc<Mutex<Option<String>>>,
    /// Set by the `AcpClient` while it is blocked on `session/request_permission`.
    pending_permission: PendingPermissionSlot,
    /// Agent-side session id, set once `session/new` returns it. Fleet-agent
    /// runs (`start_fleet_agent`) are one-shot processes with no `conversations`
    /// entry, so this is their only way to expose the id a caller needs to
    /// persist for later resume — see `fleet_run_session_id`.
    session_id: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<()>>,
    receiver: Receiver<WorkerMessage>,
}

/// How a conversation process attaches to its agent-side session.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionStart {
    New,
    Resume(String),
}

#[derive(Debug)]
enum ConversationCommand {
    Turn {
        run_id: RunId,
        blocks: Vec<String>,
        /// Sent just before the last block, the message.
        images: Vec<PromptImage>,
        /// Name for the agent-side session, if this turn creates one.
        title: String,
        reply: Sender<WorkerMessage>,
    },
    Shutdown,
}

/// Everything a conversation worker needs to (re)connect its process.
#[derive(Clone)]
struct ConversationSpec {
    host: AcpHost,
    agent_bin: Option<PathBuf>,
    cwd: PathBuf,
    model: String,
    effort: String,
    write_roots: Arc<Vec<PathBuf>>,
    traffic_log: Option<SharedAgentTrafficLog>,
    env: Arc<Vec<(String, String)>>,
    purpose: SessionPurpose,
    tag: TrafficTag,
    session_observer: Option<SessionObserver>,
    environment: AgentEnvironment,
}

/// What a conversation's agent reported spending, shared with the provider.
type SharedAcpUsage = Arc<Mutex<AcpUsage>>;

/// A long-lived conversation: a worker thread owning at most one agent process.
struct LiveConversation {
    cmd_tx: Sender<ConversationCommand>,
    child: Arc<Mutex<Option<AgentProcess>>>,
    cancelled: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    session_id: Arc<Mutex<Option<String>>>,
    /// Latest human-readable activity reported by the agent for the turn in
    /// progress, if any.
    activity: Arc<Mutex<Option<String>>>,
    /// Set while the current turn is blocked on `session/request_permission`.
    pending_permission: PendingPermissionSlot,
    /// Characters that entered this conversation's context (see
    /// [`AgentProvider::session_context_chars`]).
    context_chars: Arc<AtomicU64>,
    /// The parts of the latest turn (see
    /// [`AgentProvider::session_reply_parts`]).
    reply_parts: SharedReplyParts,
    /// What the agent reported spending (see
    /// [`AgentProvider::session_token_usage`]).
    usage: SharedAcpUsage,
    catalog: Arc<Mutex<Option<AcpSessionCatalog>>>,
}

impl LiveConversation {
    fn spawn(spec: ConversationSpec, resume_session_id: Option<String>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let worker = ConversationWorker {
            spec,
            child: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(AtomicBool::new(false)),
            closed: Arc::new(AtomicBool::new(false)),
            session_id: Arc::new(Mutex::new(resume_session_id)),
            activity: Arc::new(Mutex::new(None)),
            pending_permission: Arc::new(Mutex::new(None)),
            context_chars: Arc::new(AtomicU64::new(0)),
            reply_parts: SharedReplyParts::default(),
            usage: SharedAcpUsage::default(),
            catalog: Arc::new(Mutex::new(None)),
        };
        let conversation = Self {
            cmd_tx,
            child: worker.child.clone(),
            cancelled: worker.cancelled.clone(),
            closed: worker.closed.clone(),
            session_id: worker.session_id.clone(),
            activity: worker.activity.clone(),
            pending_permission: worker.pending_permission.clone(),
            context_chars: worker.context_chars.clone(),
            reply_parts: worker.reply_parts.clone(),
            usage: worker.usage.clone(),
            catalog: worker.catalog.clone(),
        };
        thread::spawn(move || worker.run(cmd_rx));
        conversation
    }

    fn session_id(&self) -> Option<String> {
        self.session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Stop the worker; it releases the process on its way out. A turn in
    /// progress is cancelled rather than waited for.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
        let _ = self.cmd_tx.send(ConversationCommand::Shutdown);
    }
}

/// How long to wait before each new try of a turn whose agent was lost before
/// it replied (a relay restart takes a few seconds): two tries.
const LOST_RETRY_WAITS: &[Duration] = &[Duration::from_secs(3), Duration::from_secs(8)];

struct ConversationWorker {
    spec: ConversationSpec,
    child: Arc<Mutex<Option<AgentProcess>>>,
    cancelled: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    session_id: Arc<Mutex<Option<String>>>,
    activity: Arc<Mutex<Option<String>>>,
    pending_permission: PendingPermissionSlot,
    context_chars: Arc<AtomicU64>,
    reply_parts: SharedReplyParts,
    usage: SharedAcpUsage,
    catalog: Arc<Mutex<Option<AcpSessionCatalog>>>,
}

impl ConversationWorker {
    fn run(self, commands: Receiver<ConversationCommand>) {
        let mut live: Option<PersistentAcpSession> = None;
        loop {
            let command = match commands.recv_timeout(SESSION_IDLE_TIMEOUT) {
                Ok(command) => command,
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(session) = live.take() {
                        tracing::info!(
                            event = "agent",
                            action = "acp_session_idle",
                            session_id = %session.session_id,
                            "releasing idle agent process; the session stays resumable"
                        );
                        session.shutdown(self.child.clone());
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let ConversationCommand::Turn {
                run_id,
                blocks,
                images,
                title,
                reply,
            } = command
            else {
                break;
            };
            if self.closed.load(Ordering::SeqCst) {
                let _ = reply.send(WorkerMessage::Completed(Err(anyhow::anyhow!(
                    "agent session closed"
                ))));
                break;
            }
            self.cancelled.store(false, Ordering::SeqCst);
            let mut result = self.turn(&mut live, run_id, &blocks, &images, &title);
            // An agent lost before it produced anything for this turn (its
            // sandbox's relay restarted, a process died on start) has done
            // nothing to repeat: start another, resuming the session, and send
            // the turn again, so the user never sees it. Once it has produced
            // output, repeating the turn could repeat what it did.
            for wait in LOST_RETRY_WAITS {
                let lost_early = matches!(&result, Err(err) if err.downcast_ref::<AgentLost>().is_some())
                    && self.reply_parts.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
                    && !self.cancelled.load(Ordering::SeqCst)
                    && !self.closed.load(Ordering::SeqCst);
                if !lost_early {
                    break;
                }
                tracing::warn!(
                    event = "agent",
                    action = "acp_agent_lost_retry",
                    wait_secs = wait.as_secs(),
                    "the agent was lost before replying; starting another and sending the turn again"
                );
                if let Some(session) = live.take() {
                    session.shutdown(self.child.clone());
                }
                thread::sleep(*wait);
                result = self.turn(&mut live, run_id, &blocks, &images, &title);
            }
            if result.is_err() {
                // A failed or cancelled turn can leave the process mid-reply;
                // the next message starts clean by resuming the session.
                if let Some(session) = live.take() {
                    session.shutdown(self.child.clone());
                }
            }
            let _ = reply.send(WorkerMessage::Completed(result));
        }
        if let Some(session) = live.take() {
            session.shutdown(self.child.clone());
        }
    }

    fn current_session_id(&self) -> Option<String> {
        self.session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn turn(
        &self,
        live: &mut Option<PersistentAcpSession>,
        run_id: RunId,
        blocks: &[String],
        images: &[PromptImage],
        title: &str,
    ) -> Result<String> {
        *self.activity.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self
            .pending_permission
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        let mut created = false;
        if live.is_none() {
            let start = match self.current_session_id() {
                Some(id) => SessionStart::Resume(id),
                None => SessionStart::New,
            };
            let spec = &self.spec;
            let session = PersistentAcpSession::connect(
                spec.host,
                spec.agent_bin.as_deref(),
                &spec.cwd,
                &spec.model,
                &spec.effort,
                self.child.clone(),
                self.cancelled.clone(),
                self.activity.clone(),
                self.pending_permission.clone(),
                &spec.write_roots,
                &start,
                spec.traffic_log.clone(),
                spec.tag.clone(),
                spec.purpose.run_kind(),
                &spec.env,
                &spec.environment,
                Some(self.context_chars.clone()),
                Some(self.reply_parts.clone()),
                Some(self.usage.clone()),
            )?;
            *self.catalog.lock().unwrap_or_else(|e| e.into_inner()) = session.catalog.clone();
            *self.session_id.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(session.session_id.clone());
            report_session(
                spec.session_observer.as_ref(),
                spec.host,
                &session.session_id,
                &spec.tag.id,
                title,
                &session.cwd,
            );
            *live = Some(session);
            created = start == SessionStart::New;
        }
        let live = live.as_mut().expect("connected above");
        // A container's session log is not on this machine to name.
        let name = (created && !live.in_container).then_some((self.spec.host, title));
        live.prompt_blocks(blocks, images, run_id, name)
    }
}

/// ACP agent backend (Cursor, Claude, …).
pub struct CursorAcpProvider {
    host: AcpHost,
    /// The agent to run; `None` finds it again for every launch, so one
    /// installed while the app runs is used on the next.
    agent_bin: Option<PathBuf>,
    /// Extra directories the agent may write to, supplied by the caller.
    /// This crate does not resolve the data root itself.
    extra_write_roots: Arc<Vec<PathBuf>>,
    runs: HashMap<RunId, ActiveRun>,
    /// Where each run's traffic is filed.
    fleet_run_context: HashMap<RunId, TrafficTag>,
    /// Long-lived conversations by caller key (see [`SessionTurn`]).
    conversations: HashMap<String, LiveConversation>,
    traffic_log: Option<SharedAgentTrafficLog>,
    session_observer: Option<SessionObserver>,
}

impl CursorAcpProvider {
    /// Grant the agent write access to additional roots (e.g. the tod data
    /// root). Resolving those paths is the caller's job - this crate does not
    /// discover them.
    pub fn with_write_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.extra_write_roots = Arc::new(roots);
        self
    }

    /// The provider for `host`, finding its agent at each launch: a launch
    /// with none installed fails with what to install.
    pub fn for_host(host: AcpHost) -> Self {
        Self {
            host,
            agent_bin: None,
            extra_write_roots: Arc::new(Vec::new()),
            runs: HashMap::new(),
            fleet_run_context: HashMap::new(),
            conversations: HashMap::new(),
            traffic_log: None,
            session_observer: None,
        }
    }

    pub fn with_traffic_log(mut self, traffic_log: SharedAgentTrafficLog) -> Self {
        self.traffic_log = Some(traffic_log);
        self
    }

    fn run_id_string(id: RunId) -> String {
        format!("{id:?}")
    }

    fn log_traffic(
        &self,
        kind: AgentRunKind,
        run_id: RunId,
        direction: TrafficDirection,
        content: &str,
    ) {
        let Some(log) = &self.traffic_log else {
            return;
        };
        let tag = self.fleet_run_context.get(&run_id).cloned().unwrap_or_else(|| {
            TrafficTag::new(Self::run_id_string(run_id), "", kind.traffic_label())
        });
        tag.record(log, kind.traffic_category(), direction, content);
    }

    /// The agent to run, found now when the provider was not given one.
    fn agent_bin(&self, environment: &AgentEnvironment) -> Result<Option<PathBuf>> {
        if !matches!(environment, AgentEnvironment::Host)
            || (self.host == AcpHost::OpenAi && self.agent_bin.is_none())
        {
            return Ok(None);
        }
        self.agent_bin.clone().map_or_else(|| self.host.resolve_bin().map(Some), |bin| Ok(Some(bin)))
    }

    pub fn with_agent_bin(host: AcpHost, agent_bin: PathBuf) -> Self {
        Self {
            host,
            agent_bin: Some(agent_bin),
            extra_write_roots: Arc::new(Vec::new()),
            runs: HashMap::new(),
            fleet_run_context: HashMap::new(),
            conversations: HashMap::new(),
            traffic_log: None,
            session_observer: None,
        }
    }

    fn spawn_run(
        &mut self,
        kind: AgentRunKind,
        owner_id: &str,
        cwd: PathBuf,
        prompt: String,
        model: String,
        effort: String,
        session_title: String,
        environment: AgentEnvironment,
    ) -> Result<AgentRunHandle> {
        let id = RunId::new();
        let (tx, rx) = mpsc::channel();
        let agent_bin = self.agent_bin(&environment)?;
        let host = self.host;
        let child_slot: Arc<Mutex<Option<AgentProcess>>> = Arc::new(Mutex::new(None));
        let cancelled = Arc::new(AtomicBool::new(false));
        let activity: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let pending_permission: PendingPermissionSlot = Arc::new(Mutex::new(None));
        let child_for_worker = child_slot.clone();
        let cancelled_for_worker = cancelled.clone();
        let activity_for_worker = activity.clone();
        let pending_permission_for_worker = pending_permission.clone();

        tracing::info!(
            event = "agent",
            action = "acp_spawn",
            run_id = ?id,
            ?kind,
            host = host.label(),
            agent_bin = ?agent_bin,
            cwd = %cwd.display(),
            model = %model,
            effort = %effort,
            prompt_chars = prompt.len(),
            "starting ACP run"
        );

        let tag = TrafficTag::new(owner_id, &session_title, kind.traffic_label());
        self.fleet_run_context.insert(id, tag.clone());
        self.log_traffic(kind, id, TrafficDirection::Request, &prompt);

        let traffic_log = self.traffic_log.clone();
        let write_roots = self.extra_write_roots.clone();
        let session_id_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let session_id_for_worker = session_id_slot.clone();
        let session_observer = self.session_observer.clone();
        let worker = thread::spawn(move || {
            let result = run_acp_session(
                host,
                agent_bin.as_deref(),
                &cwd,
                &model,
                &effort,
                &prompt,
                child_for_worker,
                cancelled_for_worker,
                activity_for_worker,
                pending_permission_for_worker,
                session_id_for_worker,
                traffic_log,
                tag,
                id,
                kind,
                &write_roots,
                &session_title,
                session_observer.as_ref(),
                &environment,
            );
            match &result {
                Ok(text) => tracing::info!(
                    event = "agent",
                    action = "acp_completed",
                    host = host.label(),
                    assistant_chars = text.len(),
                    "ACP run completed successfully"
                ),
                Err(err) => tracing::error!(
                    event = "agent",
                    action = "acp_failed",
                    host = host.label(),
                    error = %err,
                    "ACP run failed"
                ),
            }
            let _ = tx.send(WorkerMessage::Completed(result));
        });

        self.runs.insert(
            id,
            ActiveRun {
                kind,
                state: AgentRunState::InFlight(None),
                child: child_slot,
                cancelled,
                activity,
                pending_permission,
                session_id: session_id_slot,
                worker: Some(worker),
                receiver: rx,
            },
        );

        Ok(AgentRunHandle { id })
    }
}

impl Drop for CursorAcpProvider {
    fn drop(&mut self) {
        // Workers release their processes as they exit, but the app may exit
        // first; do not leave agent processes behind.
        for (_, conversation) in self.conversations.drain() {
            conversation.close();
            let child = conversation
                .child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(mut child) = child {
                child.kill_tree();
            }
        }
    }
}

impl Default for CursorAcpProvider {
    fn default() -> Self {
        Self::for_host(AcpHost::Cursor)
    }
}

impl AgentProvider for CursorAcpProvider {

    fn start_fleet_agent(
        &mut self,
        owner_id: &str,
        cwd: PathBuf,
        prompt: String,
        options: AgentLaunchOptions,
        session_title: String,
        environment: AgentEnvironment,
    ) -> Result<AgentRunHandle> {
        validate_environment(self.host, &environment)?;
        self.spawn_run(
            AgentRunKind::FleetAgent,
            owner_id,
            cwd,
            prompt,
            options.model,
            options.effort,
            session_title,
            environment,
        )
    }

    fn send_session_turn(&mut self, turn: SessionTurn) -> Result<AgentRunHandle> {
        validate_environment(self.host, &turn.environment)?;
        let blocks = turn.prompt_blocks();
        let SessionTurn {
            key,
            images,
            title,
            cwd,
            options,
            resume_session_id,
            purpose,
            env,
            environment,
            ..
        } = turn;
        // Keyed by the session, not its owner: one owner can hold several.
        let tag = TrafficTag::new(key.clone(), &title, purpose.run_kind().traffic_label());
        let spec = ConversationSpec {
            host: self.host,
            agent_bin: self.agent_bin(&environment)?,
            cwd,
            model: options.model,
            effort: options.effort,
            write_roots: self.extra_write_roots.clone(),
            traffic_log: self.traffic_log.clone(),
            env: Arc::new(env),
            purpose,
            tag: tag.clone(),
            session_observer: self.session_observer.clone(),
            environment,
        };

        let id = RunId::new();
        let (reply, receiver) = mpsc::channel();
        // The traffic log names each image rather than carrying its bytes.
        let logged = blocks
            .iter()
            .cloned()
            .chain(images.iter().map(image_placeholder))
            .collect::<Vec<_>>()
            .join("\n\n");
        let command = ConversationCommand::Turn {
            run_id: id,
            blocks: blocks.clone(),
            images,
            title,
            reply,
        };
        let conversation = self
            .conversations
            .entry(key.clone())
            .or_insert_with(|| LiveConversation::spawn(spec.clone(), resume_session_id.clone()));
        // The worker clears them when it starts the turn; until then a poll
        // would report the previous turn's parts as this one's.
        conversation
            .reply_parts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        if let Err(mpsc::SendError(command)) = conversation.cmd_tx.send(command) {
            // The worker is gone: start another, resuming the session it reached.
            let resume = conversation.session_id().or(resume_session_id);
            let fresh = LiveConversation::spawn(spec, resume);
            fresh
                .cmd_tx
                .send(command)
                .map_err(|_| anyhow::anyhow!("agent session worker unavailable"))?;
            self.conversations.insert(key.clone(), fresh);
        }

        self.fleet_run_context.insert(id, tag);
        self.log_traffic(
            purpose.run_kind(),
            id,
            TrafficDirection::Request,
            &logged,
        );
        let conversation = &self.conversations[&key];
        self.runs.insert(
            id,
            ActiveRun {
                kind: purpose.run_kind(),
                state: AgentRunState::InFlight(None),
                child: conversation.child.clone(),
                cancelled: conversation.cancelled.clone(),
                activity: conversation.activity.clone(),
                pending_permission: conversation.pending_permission.clone(),
                // Chat-turn callers read the session id via `session_id(key)`
                // (the `conversations` map), not this slot — it's only
                // populated for one-shot fleet-agent runs.
                session_id: Arc::new(Mutex::new(None)),
                worker: None,
                receiver,
            },
        );
        Ok(AgentRunHandle { id })
    }

    fn session_id(&self, key: &str) -> Option<String> {
        self.conversations
            .get(key)
            .and_then(LiveConversation::session_id)
    }

    fn fleet_run_session_id(&self, id: RunId) -> Option<String> {
        self.runs.get(&id).and_then(|run| {
            run.session_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    }


    fn session_context_chars(&self, key: &str) -> Option<u64> {
        self.conversations
            .get(key)
            .map(|conversation| conversation.context_chars.load(Ordering::Relaxed))
    }

    fn session_catalog(&self, key: &str) -> Option<AcpSessionCatalog> {
        self.conversations.get(key).and_then(|conversation|
            conversation.catalog.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn session_token_usage(&self, key: &str) -> Option<crate::TokenUsage> {
        self.conversations.get(key).and_then(|conversation| {
            conversation
                .usage
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .usage()
        })
    }

    fn session_reply_parts(&self, key: &str) -> Option<Vec<ReplyPart>> {
        self.conversations.get(key).map(|conversation| {
            conversation
                .reply_parts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        })
    }

    fn close_session(&mut self, key: &str) {
        if let Some(conversation) = self.conversations.remove(key) {
            conversation.close();
        }
    }

    fn poll_run(&mut self, id: RunId) -> Option<AgentRunState> {
        let mut completed: Option<(AgentRunKind, String)> = None;
        if let Some(run) = self.runs.get_mut(&id) {
            if matches!(run.state, AgentRunState::InFlight(_)) {
                if let Ok(WorkerMessage::Completed(result)) = run.receiver.try_recv() {
                    let logged = match &result {
                        Ok(text) => text.clone(),
                        Err(err) => format!("ERROR: {err}"),
                    };
                    completed = Some((run.kind, logged));
                    run.state = match result {
                        Ok(text) => AgentRunState::Success(Some(text)),
                        Err(err) => AgentRunState::Failure(err.to_string()),
                    };
                }
            }
            let state = match &run.state {
                AgentRunState::InFlight(_) => {
                    let pending = run
                        .pending_permission
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .map(|p| p.request.clone());
                    match pending {
                        Some(request) => AgentRunState::NeedsPermission(request),
                        None => AgentRunState::InFlight(
                            run.activity
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone(),
                        ),
                    }
                }
                other => other.clone(),
            };
            if let Some((kind, logged)) = completed {
                self.log_traffic(kind, id, TrafficDirection::Response, &logged);
                if !matches!(state, AgentRunState::InFlight(_)) {
                    self.fleet_run_context.remove(&id);
                }
            }
            return Some(state);
        }
        None
    }

    fn respond_to_permission(&mut self, id: RunId, option_id: &str) -> Result<()> {
        let run = self
            .runs
            .get(&id)
            .context("no run with a pending permission request")?;
        let pending = run
            .pending_permission
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .context("run has no pending permission request")?;
        pending
            .reply
            .send(option_id.to_string())
            .map_err(|_| anyhow::anyhow!("agent no longer waiting on this permission request"))
    }

    fn cancel_run(&mut self, id: RunId) -> Result<()> {
        if let Some(mut run) = self.runs.remove(&id) {
            run.cancelled.store(true, Ordering::SeqCst);
            if let Ok(mut guard) = run.child.lock() {
                if let Some(mut child) = guard.take() {
                    child.kill_tree();
                }
            }
            if let Some(worker) = run.worker.take() {
                let _ = worker.join();
            }
            self.fleet_run_context.remove(&id);
        }
        Ok(())
    }

    fn set_session_observer(&mut self, observer: SessionObserver) {
        self.session_observer = Some(observer);
    }

}

fn auth_method_from_initialize(init_result: &Value, host: AcpHost) -> Option<String> {
    // Claude's adapter relies on the `claude` CLI's own login.
    if matches!(host, AcpHost::Claude | AcpHost::OpenAi | AcpHost::Google) {
        return None;
    }
    let methods = init_result.get("authMethods")?.as_array()?;
    if methods.is_empty() {
        return None;
    }
    let preferred = host.auth_method_id();
    if let Some(found) = methods
        .iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str))
        .find(|id| *id == preferred)
    {
        return Some(found.to_string());
    }
    methods
        .first()
        .and_then(|m| m.get("id").and_then(Value::as_str))
        .map(str::to_string)
}

fn run_acp_authenticate(
    session: &mut AcpClient,
    host: AcpHost,
    init_result: &Value,
) -> Result<()> {
    let Some(method_id) = auth_method_from_initialize(init_result, host) else {
        tracing::debug!(
            event = "agent",
            action = "acp_authenticate_skip",
            host = host.label(),
            "skipping ACP authenticate (adapter uses existing CLI login)"
        );
        return Ok(());
    };
    tracing::debug!(
        event = "agent",
        action = "acp_authenticate",
        host = host.label(),
        method_id,
        "ACP authenticate"
    );
    session.send_request("authenticate", json!({ "methodId": method_id }))?;
    session.await_response(AUTH_TIMEOUT)?;
    Ok(())
}

/// The ACP request that reattaches to an existing session, preferring
/// `session/resume` (no history replay) over `session/load`.
fn resume_method(init_result: &Value) -> Option<&'static str> {
    let capabilities = init_result.get("agentCapabilities")?;
    if capabilities
        .pointer("/sessionCapabilities/resume")
        .is_some_and(Value::is_object)
    {
        return Some("session/resume");
    }
    capabilities
        .get("loadSession")
        .and_then(Value::as_bool)
        .filter(|loads| *loads)
        .map(|_| "session/load")
}

/// Give the agent-side session a human-readable name.
///
/// ACP has no rename request. Claude Code's `/rename` only runs in interactive
/// sessions — headless ones, which the ACP adapter drives, drop it — so for
/// Claude this records the title the way `/rename` does: a `custom-title` entry
/// in the session log, which `claude --resume` and the adapter's session list
/// read. Cursor names sessions itself and exposes no way to override it.
fn name_session(host: AcpHost, session_id: &str, title: &str) {
    if title.trim().is_empty() {
        return;
    }
    match host {
        AcpHost::Claude => {
            let result = claude_config_dir()
                .context("no home directory for Claude Code session logs")
                .and_then(|dir| {
                    append_claude_custom_title(&dir, session_id, title, SESSION_LOG_WAIT)
                });
            match result {
                Ok(()) => tracing::info!(
                    event = "agent",
                    action = "acp_session_named",
                    session_id,
                    title,
                    "named Claude session"
                ),
                Err(err) => tracing::warn!(
                    event = "agent",
                    action = "acp_session_name_failed",
                    session_id,
                    error = %err,
                    "could not name Claude session"
                ),
            }
        }
        AcpHost::Cursor | AcpHost::OpenAi | AcpHost::Google => tracing::debug!(
            event = "agent",
            action = "acp_session_name_skipped",
            session_id,
            "Cursor names its own sessions"
        ),
    }
}

/// [`name_session`] without holding up the turn: Claude Code starts the
/// session log as the prompt arrives, so naming waits on it alongside the turn
/// instead of after it.
fn name_session_in_background(host: AcpHost, session_id: String, title: String) {
    if title.trim().is_empty() {
        return;
    }
    thread::spawn(move || name_session(host, &session_id, &title));
}

use crate::run_state::{claude_config_dir, find_claude_session_log};

fn append_claude_custom_title(
    config_dir: &Path,
    session_id: &str,
    title: &str,
    wait: Duration,
) -> Result<()> {
    // The log is written as the first turn streams; give a just-finished turn
    // a moment to land.
    let deadline = std::time::Instant::now() + wait;
    let path = loop {
        if let Some(path) = find_claude_session_log(config_dir, session_id) {
            break path;
        }
        if std::time::Instant::now() >= deadline {
            bail!(
                "session log {session_id}.jsonl not found under {}",
                config_dir.display()
            );
        }
        thread::sleep(Duration::from_millis(200));
    };
    let record = json!({ "type": "custom-title", "customTitle": title, "sessionId": session_id });
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    // One write, so the line cannot interleave with Claude Code's own appends.
    log.write_all(format!("{record}\n").as_bytes())?;
    Ok(())
}

/// How many of the agent's last stderr lines are kept to say why it stopped.
const STDERR_TAIL_LINES: usize = 5;

/// The agent's last few stderr lines: what a lost agent said on its way out
/// (for a cloud sandbox, the bridge's own reason).
type StderrTail = Arc<Mutex<Vec<String>>>;

/// The agent process ended or its connection dropped while tod was waiting
/// for it: not what it was asked, so not an answer. A turn that lost its agent
/// before the agent produced anything is run again (see
/// `ConversationWorker::run`); otherwise this is what the user is told.
#[derive(Debug)]
pub struct AgentLost {
    /// The agent's last stderr lines, if it said anything.
    pub said: Option<String>,
    /// Whether the agent was in a cloud sandbox or dev container.
    pub remote: bool,
    /// Why it died, found by looking where it ran
    /// ([`crate::exit_diagnosis`]): an out-of-memory kill, say.
    pub diagnosis: Option<String>,
}

impl std::fmt::Display for AgentLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let said = self.said.as_deref().map(|s| format!(" ({s})")).unwrap_or_default();
        let said = match &self.diagnosis {
            Some(why) => format!("{said} [{why}]"),
            None => said,
        };
        if self.remote {
            write!(
                f,
                "The agent stopped unexpectedly{said}. Its sandbox or container may have restarted, for example while \
                 tod updated it. What to do: send your message again; the conversation continues where it was"
            )
        } else {
            write!(
                f,
                "The agent process stopped unexpectedly{said}. What to do: send your message again; the conversation \
                 continues where it was"
            )
        }
    }
}

impl std::error::Error for AgentLost {}

/// Drain the ACP child's stderr into the same traffic log used for its
/// JSON-RPC stdio, so process-level errors (e.g. the ACP bridge's own
/// "Internal error" diagnostics) end up somewhere other than an inherited
/// terminal the user may not be watching.
fn spawn_stderr_logger(
    stderr: std::process::ChildStderr,
    traffic_log: Option<SharedAgentTrafficLog>,
    tag: TrafficTag,
    kind: AgentRunKind,
    tail: StderrTail,
) {
    thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            {
                let mut tail = tail.lock().unwrap_or_else(|e| e.into_inner());
                if tail.len() >= STDERR_TAIL_LINES {
                    tail.remove(0);
                }
                tail.push(line.clone());
            }
            match &traffic_log {
                Some(log) => tag.record(
                    log,
                    kind.traffic_category(),
                    TrafficDirection::Response,
                    format!("ACP stderr\n{line}"),
                ),
                None => tracing::warn!(event = "agent", action = "acp_stderr", %line, "ACP stderr"),
            }
        }
    });
}

fn run_acp_session(
    host: AcpHost,
    agent_bin: Option<&Path>,
    cwd: &Path,
    model: &str,
    effort: &str,
    prompt: &str,
    child_slot: Arc<Mutex<Option<AgentProcess>>>,
    cancelled: Arc<AtomicBool>,
    activity: Arc<Mutex<Option<String>>>,
    pending_permission: PendingPermissionSlot,
    session_id_out: Arc<Mutex<Option<String>>>,
    traffic_log: Option<SharedAgentTrafficLog>,
    tag: TrafficTag,
    run_id: RunId,
    kind: AgentRunKind,
    extra_write_roots: &[PathBuf],
    session_title: &str,
    session_observer: Option<&SessionObserver>,
    environment: &AgentEnvironment,
) -> Result<String> {
    let SpawnedAgent {
        mut child,
        cwd,
        write_roots,
        in_container,
    } = spawn_agent(host, agent_bin, cwd, environment, &[], extra_write_roots)?;
    let cwd = cwd.as_path();
    let stdin = child.stdin.take().context("agent stdin unavailable")?;
    let stdout = child.stdout.take().context("agent stdout unavailable")?;
    let stderr = child.stderr.take().context("agent stderr unavailable")?;
    let stderr_tail = StderrTail::default();
    spawn_stderr_logger(stderr, traffic_log.clone(), tag.clone(), kind, stderr_tail.clone());
    {
        let mut guard = child_slot.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(child);
    }

    let (request_tx, request_rx) = mpsc::channel::<AcpRequest>();
    let reader_handle = thread::spawn(move || read_stdout_lines(stdout, request_tx));

    let mut session = AcpClient {
        stdin,
        next_id: 1,
        request_rx,
        assistant_text: String::new(),
        cancelled: cancelled.clone(),
        traffic_log,
        tag,
        run_id,
        kind,
        write_roots,
        host,
        activity,
        pending_permission,
        context_chars: None,
        reply_parts: None,
        usage: None,
        sign_in_hint: sign_in_hint(host, environment),
        stderr_tail,
        remote: !matches!(environment, AgentEnvironment::Host),
        environment: environment.clone(),
        started: std::time::Instant::now(),
    };

    let client_name = host.client_name();

    let result = (|| -> Result<String> {
        if cancelled.load(Ordering::SeqCst) {
            bail!("ACP run cancelled");
        }
        tracing::debug!(
            event = "agent",
            action = "acp_initialize",
            host = host.label(),
            "ACP initialize"
        );
        session.send_request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                },
                "clientInfo": { "name": client_name, "version": "0.1.0" }
            }),
        )?;
        let init_result = session.await_response(AUTH_TIMEOUT)?;

        if cancelled.load(Ordering::SeqCst) {
            bail!("ACP run cancelled");
        }
        run_acp_authenticate(&mut session, host, &init_result)?;

        if cancelled.load(Ordering::SeqCst) {
            bail!("ACP run cancelled");
        }
        tracing::debug!(
            event = "agent",
            action = "acp_session_new",
            cwd = %cwd.display(),
            "ACP session/new"
        );
        session.send_request("session/new", json!({ "cwd": cwd, "mcpServers": [] }))?;
        let session_result = session.await_response(AUTH_TIMEOUT)?;
        let session_id = session_result
            .get("sessionId")
            .and_then(Value::as_str)
            .context("session/new missing sessionId")?;

        *session_id_out.lock().unwrap_or_else(|e| e.into_inner()) = Some(session_id.to_string());
        report_session(
            session_observer,
            host,
            session_id,
            &session.tag.id,
            session_title,
            cwd,
        );

        apply_session_config_options(&mut session, session_id, &session_result, model, effort)?;
        apply_permission_mode(&mut session, host, session_id, &session_result)?;

        if cancelled.load(Ordering::SeqCst) {
            bail!("ACP run cancelled");
        }
        tracing::info!(
            event = "agent",
            action = "acp_prompt",
            session_id,
            prompt_chars = prompt.len(),
            "ACP session/prompt"
        );
        session.send_request(
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": prompt }]
            }),
        )?;
        if !in_container {
            name_session_in_background(host, session_id.to_string(), session_title.to_string());
        }
        session.await_response(PROMPT_TIMEOUT)?;
        Ok(session.assistant_text)
    })();

    if let Ok(mut guard) = child_slot.lock() {
        if let Some(mut child) = guard.take() {
            child.kill_tree();
        }
    }
    let _ = reader_handle.join();

    if cancelled.load(Ordering::SeqCst) {
        bail!("ACP run cancelled");
    }
    result
}

/// Tell `observer` about a session the agent has just given an id.
fn report_session(
    observer: Option<&SessionObserver>,
    host: AcpHost,
    agent_session_id: &str,
    key: &str,
    title: &str,
    cwd: &Path,
) {
    if let Some(observer) = observer {
        observer(SessionStarted {
            platform: host.platform(),
            agent_session_id: agent_session_id.to_string(),
            key: key.to_string(),
            title: title.to_string(),
            cwd: cwd.to_path_buf(),
        });
    }
}

struct AcpClient {
    stdin: std::process::ChildStdin,
    next_id: i64,
    request_rx: Receiver<AcpRequest>,
    assistant_text: String,
    cancelled: Arc<AtomicBool>,
    traffic_log: Option<SharedAgentTrafficLog>,
    tag: TrafficTag,
    /// The run a permission request is reported against.
    run_id: RunId,
    kind: AgentRunKind,
    write_roots: Vec<PathBuf>,
    host: AcpHost,
    /// Short human-readable description of what the agent is doing right now,
    /// shared with the run's `poll_run` caller so a UI can show live status.
    activity: Arc<Mutex<Option<String>>>,
    /// Set while this client is blocked waiting on the user's decision for a
    /// `session/request_permission` call.
    pending_permission: PendingPermissionSlot,
    /// Running count of characters entering the session's context, when the
    /// caller tracks it.
    context_chars: Option<Arc<AtomicU64>>,
    /// The current turn's reply, part by part, when the caller keeps it.
    reply_parts: Option<SharedReplyParts>,
    /// What the agent reports spending, when the caller keeps it.
    usage: Option<SharedAcpUsage>,
    /// What to tell the user when the agent says it is not signed in.
    sign_in_hint: String,
    /// The agent's last stderr lines, for [`AgentLost`].
    stderr_tail: StderrTail,
    /// Whether the agent runs in a sandbox or container, for [`AgentLost`].
    remote: bool,
    /// Where the agent runs, so a lost agent can be looked into.
    environment: AgentEnvironment,
    /// When the agent was started, to tell a kill of it from an earlier one.
    started: std::time::Instant,
}

impl AcpClient {
    fn count_context(&self, chars: usize) {
        if let Some(counter) = &self.context_chars {
            counter.fetch_add(chars as u64, Ordering::Relaxed);
        }
    }

    fn log_raw(&self, direction: TrafficDirection, content: &str) {
        let Some(log) = &self.traffic_log else {
            return;
        };
        self.tag
            .record(log, self.kind.traffic_category(), direction, content);
    }

    fn update_usage(&self, update: impl FnOnce(&mut AcpUsage)) {
        if let Some(usage) = &self.usage {
            update(&mut usage.lock().unwrap_or_else(|e| e.into_inner()));
        }
    }

    fn update_reply(&self, update: impl FnOnce(&mut Vec<ReplyPart>)) {
        if let Some(parts) = &self.reply_parts {
            update(&mut parts.lock().unwrap_or_else(|e| e.into_inner()));
        }
    }

    /// Forget the reply so far: a new turn starts, or a replay ended.
    fn clear_reply(&mut self) {
        self.assistant_text.clear();
        self.update_reply(Vec::clear);
    }

    /// The activity shows in a one-line status bar, and tool titles can be
    /// whole shell commands, so it is kept to one short line here.
    fn set_activity(&self, activity: Option<String>) {
        let activity =
            activity.map(|text| crate::util::one_line_summary(&text, ACTIVITY_MAX_CHARS));
        *self.activity.lock().unwrap_or_else(|e| e.into_inner()) = activity;
    }

    /// Publish a permission request for `poll_run` to surface, then block
    /// this thread until [`AgentProvider::respond_to_permission`] answers it
    /// (or the run is cancelled). Runs on the same background thread that
    /// drives the whole turn, so blocking here just pauses that turn.
    fn ask_user_for_permission(&self, title: &str, options: &[Value]) -> Result<String> {
        let options: Vec<PermissionOption> = options
            .iter()
            .filter_map(|option| {
                let id = option.get("optionId").and_then(Value::as_str)?.to_string();
                let label = option
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_string();
                let kind = option.get("kind").and_then(Value::as_str).unwrap_or_default().to_string();
                Some(PermissionOption { id, label, kind })
            })
            .collect();
        let request = PermissionRequest {
            run: self.run_id,
            title: title.to_string(),
            options,
        };
        let (reply, response_rx) = mpsc::channel();
        *self
            .pending_permission
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(PendingPermission { request, reply });

        let result = loop {
            if self.cancelled.load(Ordering::SeqCst) {
                break Err(anyhow::anyhow!("ACP run cancelled"));
            }
            match response_rx.recv_timeout(Duration::from_millis(200)) {
                Ok(option_id) => break Ok(option_id),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break Err(anyhow::anyhow!("permission response channel dropped"));
                }
            }
        };

        *self
            .pending_permission
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        result
    }

    /// The agent is gone: [`AgentLost`], with what it last said.
    fn lost(&self) -> AgentLost {
        // The logger thread may not have read the last line yet.
        thread::sleep(Duration::from_millis(200));
        let said = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner()).last().cloned();
        AgentLost { said, remote: self.remote, diagnosis: self.diagnose_exit() }
    }

    /// Why the agent died, looked up where it ran (one bounded probe).
    fn diagnose_exit(&self) -> Option<String> {
        crate::exit_diagnosis::probe(&self.environment, Some(self.started.elapsed()))
    }

    fn send_request(&mut self, method: &str, params: Value) -> Result<i64> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.log_raw(
            TrafficDirection::Request,
            &format!("ACP → {method}\n{message}"),
        );
        if let Err(err) = writeln!(self.stdin, "{message}").and_then(|()| self.stdin.flush()) {
            return Err(match err.kind() {
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset => self.lost().into(),
                _ => anyhow::Error::new(err).context("write to the agent"),
            });
        }
        Ok(id)
    }

    /// Wait for the response to the last request, applying `idle_timeout` as
    /// an *idle* bound rather than a bound on the whole call: any inbound
    /// notification (a tool call, a permission request, a message chunk — the
    /// agent doing visible work) pushes the deadline back out. A turn with
    /// heavy tool use can run indefinitely as long as it keeps reporting
    /// activity; it only times out once the agent goes silent for the full
    /// `idle_timeout`.
    fn await_response(&mut self, idle_timeout: Duration) -> Result<Value> {
        let mut deadline = std::time::Instant::now() + idle_timeout;
        loop {
            if self.cancelled.load(Ordering::SeqCst) {
                bail!("ACP run cancelled");
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                bail!("ACP request timed out");
            }
            match self
                .request_rx
                .recv_timeout(remaining.min(Duration::from_millis(100)))
            {
                Ok(AcpRequest::Response { _id: _, result }) => {
                    self.log_raw(
                        TrafficDirection::Response,
                        &format!(
                            "ACP ←\n{}",
                            serde_json::to_string_pretty(&result)
                                .unwrap_or_else(|_| result.to_string())
                        ),
                    );
                    return Ok(result);
                }
                Ok(AcpRequest::ResponseError { message, error }) => {
                    self.log_raw(
                        TrafficDirection::Response,
                        &format!(
                            "ACP ← error\n{}",
                            serde_json::to_string_pretty(&error)
                                .unwrap_or_else(|_| error.to_string())
                        ),
                    );
                    let code = error.get("code").and_then(Value::as_i64);
                    let data = error.get("data");
                    if is_auth_required(code, &message) {
                        bail!("{} (ACP: {message})", self.sign_in_hint);
                    }
                    // The bridge reporting that the agent process died: say why,
                    // after the bridge's own words.
                    let why = if is_agent_exit(&message) {
                        self.diagnose_exit().map(|why| format!(" [{why}]")).unwrap_or_default()
                    } else {
                        String::new()
                    };
                    match (code, data) {
                        (Some(code), Some(data)) => {
                            bail!("ACP error {code}: {message} ({data}){why}")
                        }
                        (Some(code), None) => bail!("ACP error {code}: {message}{why}"),
                        (None, Some(data)) => bail!("ACP error: {message} ({data}){why}"),
                        (None, None) => bail!("ACP error: {message}{why}"),
                    }
                }
                Ok(AcpRequest::Notification { method, params }) => {
                    self.handle_notification(&method, params)?;
                    deadline = std::time::Instant::now() + idle_timeout;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(self.lost().into());
                }
            }
        }
    }

    fn handle_notification(&mut self, method: &str, params: Value) -> Result<()> {
        match method {
            "session/update" => {
                if let Some(update) = params.get("update") {
                    let kind = update
                        .get("sessionUpdate")
                        .and_then(Value::as_str)
                        .unwrap_or("?");
                    if kind == "agent_message_chunk" {
                        if let Some(text) = update
                            .get("content")
                            .and_then(|c| c.get("text"))
                            .and_then(Value::as_str)
                        {
                            self.assistant_text.push_str(text);
                            self.update_reply(|parts| reply::push_text(parts, false, text));
                        }
                        self.set_activity(Some("Writing reply…".to_string()));
                    } else if kind == "agent_thought_chunk" {
                        if let Some(text) = update
                            .get("content")
                            .and_then(|c| c.get("text"))
                            .and_then(Value::as_str)
                        {
                            self.update_reply(|parts| reply::push_text(parts, true, text));
                        }
                        self.set_activity(Some("Thinking…".to_string()));
                    } else if kind == "usage_update" {
                        self.update_usage(|usage| usage.apply_update(update));
                    } else if kind == "config_option_update" {
                        let (model, effort) = reported_config(update.get("configOptions"));
                        self.update_usage(|usage| usage.set_config(model, effort));
                    } else if kind == "tool_call" || kind == "tool_call_update" {
                        let title = update.get("title").and_then(Value::as_str).unwrap_or("");
                        let status = update.get("status").and_then(Value::as_str).unwrap_or("");
                        let call_id = update
                            .get("toolCallId")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        self.update_reply(|parts| reply::push_tool(parts, call_id, title, status));
                        // Tool input and output stay in the agent's context.
                        let tool_chars: usize = ["content", "rawInput", "rawOutput"]
                            .iter()
                            .filter_map(|field| update.get(*field))
                            .map(|value| value.to_string().chars().count())
                            .sum();
                        self.count_context(tool_chars);
                        self.set_activity(Some(if title.is_empty() {
                            "Running a tool…".to_string()
                        } else {
                            format!("Running: {title}")
                        }));
                        tracing::debug!(
                            event = "agent",
                            action = "acp_tool",
                            kind,
                            title,
                            status,
                            "ACP tool update"
                        );
                    }
                }
            }
            "session/request_permission" => {
                let response_id = params
                    .get("_response_id")
                    .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)));
                let options = params
                    .get("options")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let option_id = pick_allow_option_id(&options).unwrap_or("allow-once");
                let tool_title_owned = permission_title(params.get("toolCall"));
                let tool_title = tool_title_owned.as_str();
                self.set_activity(Some(if tool_title.is_empty() {
                    "Requesting permission…".to_string()
                } else {
                    format!("Requesting permission: {tool_title}")
                }));
                let allowed = !matches!(self.host, AcpHost::OpenAi | AcpHost::Google) && tool_path_allowed(tool_title, &self.write_roots);
                if allowed {
                    tracing::info!(
                        event = "agent",
                        action = "acp_permission",
                        ?response_id,
                        option_id,
                        tool_title,
                        "auto-approving ACP permission"
                    );
                    if let Some(id) = response_id {
                        respond(
                            &mut self.stdin,
                            id,
                            json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
                        )?;
                    } else {
                        tracing::warn!(
                            event = "agent",
                            action = "acp_permission_no_id",
                            "permission request missing response id — cannot approve"
                        );
                    }
                } else {
                    let Some(id) = response_id else {
                        tracing::warn!(
                            event = "agent",
                            action = "acp_permission_no_id",
                            "permission request missing response id — cannot ask the user"
                        );
                        return Ok(());
                    };
                    let chosen = self.ask_user_for_permission(tool_title, &options)?;
                    tracing::info!(
                        event = "agent",
                        action = "acp_permission_answered",
                        response_id = id,
                        option_id = %chosen,
                        tool_title,
                        "user answered ACP permission request"
                    );
                    respond(
                        &mut self.stdin,
                        id,
                        json!({ "outcome": { "outcome": "selected", "optionId": chosen } }),
                    )?;
                }
            }
            "cursor/ask_question" => {
                if let Some(id) = params.get("_response_id").and_then(Value::as_i64) {
                    tracing::debug!(
                        event = "agent",
                        action = "acp_skip_question",
                        id,
                        "skipping cursor/ask_question"
                    );
                    respond(
                        &mut self.stdin,
                        id,
                        json!({ "outcome": { "outcome": "skipped", "reason": "tod interview ui" } }),
                    )?;
                }
            }
            "cursor/create_plan" => {
                if let Some(id) = params.get("_response_id").and_then(Value::as_i64) {
                    respond(
                        &mut self.stdin,
                        id,
                        json!({ "outcome": { "outcome": "accepted" } }),
                    )?;
                }
            }
            other => {
                tracing::debug!(
                    event = "agent",
                    action = "acp_notification",
                    method = other,
                    "ACP notification"
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
enum AcpRequest {
    Response { _id: i64, result: Value },
    ResponseError { message: String, error: Value },
    Notification { method: String, params: Value },
}

fn read_stdout_lines(stdout: std::process::ChildStdout, tx: Sender<AcpRequest>) {
    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(Result::ok) {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };

        if let (Some(id), Some(result)) = (value.get("id"), value.get("result")) {
            let _ = tx.send(AcpRequest::Response {
                _id: id.as_i64().unwrap_or_default(),
                result: result.clone(),
            });
            continue;
        }

        if let (Some(id), Some(error)) = (value.get("id"), value.get("error")) {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown ACP error")
                .to_string();
            let _ = tx.send(AcpRequest::ResponseError {
                message: message.clone(),
                error: error.clone(),
            });
            // Also satisfy await_response for request/response pairs.
            let _ = tx.send(AcpRequest::Response {
                _id: id.as_i64().unwrap_or_default(),
                result: json!({}),
            });
            continue;
        }

        if let Some(method) = value.get("method").and_then(Value::as_str) {
            let mut params = value.get("params").cloned().unwrap_or(json!({}));
            if let Some(id) = value.get("id") {
                if let Some(obj) = params.as_object_mut() {
                    // Preserve numeric id as i64 when possible (ACP often uses id: 0).
                    let normalized = id
                        .as_i64()
                        .or_else(|| id.as_u64().and_then(|n| i64::try_from(n).ok()))
                        .map(Value::from)
                        .unwrap_or_else(|| id.clone());
                    obj.insert("_response_id".to_string(), normalized);
                }
            }
            let _ = tx.send(AcpRequest::Notification {
                method: method.to_string(),
                params,
            });
        }
    }
}

fn respond(stdin: &mut std::process::ChildStdin, id: i64, result: Value) -> Result<()> {
    let message = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    writeln!(stdin, "{message}")?;
    stdin.flush()?;
    Ok(())
}

/// An agent process as one connection starts it.
struct SpawnedAgent {
    child: AgentProcess,
    /// The session's working directory as the agent sees it.
    cwd: PathBuf,
    write_roots: Vec<PathBuf>,
    in_container: bool,
}

/// Start the ACP agent where `environment` says. In a dev container the
/// working directory and write roots are the container's paths, and the host's
/// `extra_write_roots` (the data root) mean nothing there.
fn validate_environment(host: AcpHost, environment: &AgentEnvironment) -> Result<()> {
    if host == AcpHost::Google && !matches!(environment, AgentEnvironment::Host) {
        anyhow::bail!("{} ACP is supported only on this machine; remote environments are not supported", host.label());
    }
    Ok(())
}

fn spawn_agent(
    host: AcpHost,
    agent_bin: Option<&Path>,
    cwd: &Path,
    environment: &AgentEnvironment,
    env: &[(String, String)],
    extra_write_roots: &[PathBuf],
) -> Result<SpawnedAgent> {
    validate_environment(host, environment)?;
    match environment {
        AgentEnvironment::Host => {
            // The first Codex run can install npm packages. Resolve it on
            // the worker, outside the shared agent's lock.
            let managed;
            let bin = match agent_bin {
                Some(bin) => bin,
                None if host == AcpHost::OpenAi => {
                    managed = host.resolve_bin()?;
                    &managed
                }
                None => bail!("local ACP binary was not resolved"),
            };
            Ok(SpawnedAgent {
                child: spawn_acp_process(host, bin, env)?,
                cwd: cwd.to_path_buf(),
                write_roots: acp_write_roots(cwd, extra_write_roots),
                in_container: false,
            })
        }
        AgentEnvironment::DevContainer(launch) => {
            let container = crate::devcontainer::prepare(launch)?;
            if host == AcpHost::OpenAi {
                // A restarted container loses ~/.codex: give it this machine's sign-in.
                crate::devcontainer::ensure_codex_login(&container)?;
            }
            let bin = container_agent_bin(host, &container)?;
            tracing::info!(
                event = "agent",
                action = "acp_spawn_container",
                host = host.label(),
                container = %container.name,
                user = ?container.user,
                cwd = %container.cwd,
                agent_bin = %bin,
                "starting ACP agent in dev container"
            );
            let child = spawn_acp_in_container(host, &container, &bin, env)?;
            Ok(SpawnedAgent {
                child,
                cwd: PathBuf::from(&container.cwd),
                write_roots: vec![PathBuf::from(&container.cwd)],
                in_container: true,
            })
        }
        AgentEnvironment::Sandbox(launch) => {
            let bin = crate::acp_host::sandbox_agent_bin(host, launch)?;
            tracing::info!(
                event = "agent",
                action = "acp_spawn_sandbox",
                host = host.label(),
                sandbox = %launch.sandbox,
                cwd = %launch.directory,
                agent_bin = %bin,
                "starting ACP agent in cloud sandbox"
            );
            let child = crate::acp_host::spawn_acp_in_sandbox(host, launch, &bin, env)?;
            Ok(SpawnedAgent {
                child,
                cwd: PathBuf::from(&launch.directory),
                write_roots: vec![PathBuf::from(&launch.directory)],
                in_container: true,
            })
        }
    }
}

/// Whether an ACP error message says the agent process itself died (the
/// Claude bridge: "The Claude Agent process exited unexpectedly").
fn is_agent_exit(message: &str) -> bool {
    message.to_ascii_lowercase().contains("process exited")
}

/// ACP's `auth_required` error: the agent CLI where it runs is not signed in.
const ACP_AUTH_REQUIRED: i64 = -32000;

fn is_auth_required(code: Option<i64>, message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    // -32000 is also the start of JSON-RPC's generic server-error range, so
    // the code alone is not taken as a sign-in problem.
    message.contains("authentication required")
        || (code == Some(ACP_AUTH_REQUIRED) && message.contains("auth"))
}

/// What the user does when `host`'s agent in `environment` is not signed in:
/// sign in to its CLI there, which the adapter then uses.
fn sign_in_hint(host: AcpHost, environment: &AgentEnvironment) -> String {
    let (who, sign_in) = match host {
        AcpHost::Claude => ("Claude Code", "run `claude` and sign in with `/login`".into()),
        AcpHost::Cursor => ("Cursor Agent", "run `cursor-agent login`".into()),
        AcpHost::OpenAi if matches!(environment, AgentEnvironment::Host) => {
            ("Codex", format!("run `{}`", crate::codex_adapter::login_command(false)))
        }
        AcpHost::OpenAi => (
            "Codex",
            format!(
                "run `codex login --device-auth` (or `{}` if `codex` is outside PATH)",
                crate::codex_adapter::login_command(true)
            ),
        ),
        AcpHost::Google => ("Gemini CLI", "run `gemini` and sign in".into()),
    };
    match environment {
        AgentEnvironment::Host => format!(
            "{who} is not signed in on this machine. In a terminal, {sign_in}, then send again."
        ),
        AgentEnvironment::DevContainer(launch) => format!(
            "{who} is not signed in inside dev container `{}`. Open a shell there (the node's \
            Files section, Open shell), {sign_in}, then send again.",
            launch.container
        ),
        AgentEnvironment::Sandbox(launch) => format!(
            "{who} is not signed in inside cloud sandbox `{0}`. Open a shell there (the node's \
            Files section, Open shell, or `tod-sandbox shell {0}`), {sign_in}, then send again.",
            launch.sandbox
        ),
    }
}

fn acp_write_roots(cwd: &Path, extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for candidate in extra {
        if let Ok(root) = normalize_absolute(candidate) {
            if !roots.iter().any(|existing| existing == &root) {
                roots.push(root);
            }
        }
    }
    if let Ok(root) = normalize_absolute(cwd) {
        if !roots.iter().any(|existing| existing == &root) {
            roots.push(root);
        }
    }
    roots
}

/// What the user is shown for a permission request: the tool call's title, or
/// when the agent sent none (a blank title once reached the user as "asks
/// permission to: ``", which nobody can judge), the tool's name and its input.
/// Never blank: a call that says nothing at all is described as such.
fn permission_title(tool_call: Option<&Value>) -> String {
    let field = |name: &str| {
        tool_call
            .and_then(|t| t.get(name))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if let Some(title) = field("title") {
        return title.to_string();
    }
    let tool_name = tool_call
        .and_then(|t| t.get("_meta"))
        .and_then(|m| m.get("claudeCode"))
        .and_then(|c| c.get("toolName"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let name = tool_name.or_else(|| field("kind")).unwrap_or("unknown tool");
    let input = tool_call
        .and_then(|t| t.get("rawInput"))
        .filter(|v| !v.is_null() && v.as_object().map_or(true, |o| !o.is_empty()))
        .map(Value::to_string);
    match input {
        Some(input) => format!("{name} {input}"),
        None => format!("{name} (the agent gave no title or input)"),
    }
}

fn extract_tool_path(tool_title: &str) -> Option<PathBuf> {
    let trimmed = tool_title.trim();
    let rest = trimmed
        .strip_prefix("Write ")
        .or_else(|| trimmed.strip_prefix("Edit "))
        .or_else(|| trimmed.strip_prefix("Delete "))
        .or_else(|| {
            trimmed
                .strip_prefix("Delete `")
                .and_then(|s| s.strip_suffix('`'))
        })
        .or_else(|| {
            trimmed
                .strip_prefix("Edit `")
                .and_then(|s| s.strip_suffix('`'))
        })
        .or_else(|| {
            trimmed
                .strip_prefix("Write `")
                .and_then(|s| s.strip_suffix('`'))
        })?;
    Some(PathBuf::from(rest.trim().trim_matches('`')))
}

fn tool_path_allowed(tool_title: &str, write_roots: &[PathBuf]) -> bool {
    let Some(path) = extract_tool_path(tool_title) else {
        return true;
    };
    write_roots
        .iter()
        .any(|root| path_is_under(root, &path) || posix_path_is_under(root, &path))
}

/// [`path_is_under`] for a dev container's paths, which are POSIX paths this
/// machine may not be able to resolve (on Windows they are not even absolute).
fn posix_path_is_under(root: &Path, path: &Path) -> bool {
    let (root, path) = (root.to_string_lossy(), path.to_string_lossy());
    if !root.starts_with('/') || !path.starts_with('/') {
        return false;
    }
    if path.split('/').any(|part| part == "..") {
        return false;
    }
    let root = root.trim_end_matches('/');
    path == root || path.starts_with(&format!("{root}/")) || root.is_empty()
}

fn pick_allow_option_id(options: &[Value]) -> Option<&str> {
    let ids: Vec<&str> = options
        .iter()
        .filter_map(|o| o.get("optionId").and_then(Value::as_str))
        .collect();
    ids.iter()
        .copied()
        .find(|id| *id == "allow-always")
        .or_else(|| ids.iter().copied().find(|id| *id == "allow-once"))
        .or_else(|| {
            ids.iter()
                .copied()
                .find(|id| id.to_ascii_lowercase().contains("allow"))
        })
}

/// Choices and capabilities advertised when an ACP session connects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpSessionCatalog {
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    pub accepts_images: bool,
    pub can_resume: bool,
}

/// Extract capabilities from initialize and choices from session/new or session/load.
pub fn acp_session_catalog(init: &Value, result: &Value) -> AcpSessionCatalog {
    let choices = |option: Option<Value>| -> Vec<String> {
        option.and_then(|v| v.get("options").and_then(Value::as_array).cloned())
            .unwrap_or_default().iter().filter_map(|v| v.get("value").and_then(Value::as_str))
            .map(str::to_string).collect()
    };
    let config = result.get("configOptions");
    let mut models = choices(pick_model_option(config));
    if models.is_empty() {
        models = result.pointer("/models/availableModels").and_then(Value::as_array).cloned()
            .unwrap_or_default().iter().filter_map(|m| m.get("modelId").and_then(Value::as_str))
            .map(str::to_string).collect();
    }
    AcpSessionCatalog {
        models, efforts: choices(pick_effort_option(config)),
        accepts_images: init.pointer("/agentCapabilities/promptCapabilities/image").and_then(Value::as_bool).unwrap_or(false),
        can_resume: resume_method(init).is_some(),
    }
}

fn pick_model_option(config_options: Option<&Value>) -> Option<Value> {
    let options = config_options?.as_array()?;
    options
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
        .or_else(|| {
            options
                .iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some("model"))
        })
        .cloned()
}

fn pick_effort_option(config_options: Option<&Value>) -> Option<Value> {
    let options = config_options?.as_array()?;
    options
        .iter()
        .find(|o| {
            matches!(
                o.get("category").and_then(Value::as_str),
                Some("effort") | Some("thinking") | Some("thought_level")
            )
        })
        .or_else(|| {
            options.iter().find(|o| {
                o.get("id")
                    .and_then(Value::as_str)
                    .map(|id| {
                        let lower = id.to_ascii_lowercase();
                        lower.contains("effort") || lower.contains("thinking")
                    })
                    .unwrap_or(false)
            })
        })
        .cloned()
}

fn has_config_option_value(option: &Value, value_id: &str) -> bool {
    option
        .get("options")
        .and_then(Value::as_array)
        .is_some_and(|options| {
            options
                .iter()
                .any(|o| o.get("value").and_then(Value::as_str) == Some(value_id))
        })
}

/// The value `option` offers as `value`, as the agent names it:
/// `sonnet (Sonnet 5)` when its description leads with a model's name, the
/// option's own name when it differs from the value, else the value.
fn config_value_label(option: &Value, value: &str) -> String {
    let offered = option
        .get("options")
        .and_then(Value::as_array)
        .and_then(|options| {
            options
                .iter()
                .find(|o| o.get("value").and_then(Value::as_str) == Some(value))
        });
    let text = |key: &str| {
        offered
            .and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
    };
    // Claude's adapter describes a model as "Sonnet 5 · Best for everyday
    // tasks", and its Default as the model it resolves to.
    let described = text("description")
        .map(|d| d.split(" · ").next().unwrap_or(d).trim())
        .filter(|d| !d.is_empty() && d.len() <= 40);
    match (described, text("name")) {
        (Some(model), _) if !model.eq_ignore_ascii_case(value) => format!("{value} ({model})"),
        (_, Some(name)) if !name.eq_ignore_ascii_case(value) => format!("{value} ({name})"),
        _ => value.to_string(),
    }
}

/// The model and effort `config_options` say the session runs.
fn reported_config(config_options: Option<&Value>) -> (Option<String>, Option<String>) {
    let current = |option: Option<Value>| {
        let option = option?;
        let value = option.get("currentValue").and_then(Value::as_str)?;
        Some(config_value_label(&option, value))
    };
    (
        current(pick_model_option(config_options)),
        current(pick_effort_option(config_options)),
    )
}

/// Set one config option to `wanted`, when the agent offers it and does not
/// already run it. Returns the config options the agent answers with, when
/// it answers with them.
fn set_config_option(
    session: &mut AcpClient,
    session_id: &str,
    option: &Value,
    wanted: &str,
    what: &str,
) -> Result<Option<Value>> {
    let current = option.get("currentValue").and_then(Value::as_str);
    if !has_config_option_value(option, wanted) {
        let offered: Vec<&str> = option
            .get("options")
            .and_then(Value::as_array)
            .map(|options| {
                options
                    .iter()
                    .filter_map(|o| o.get("value").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        tracing::warn!(
            event = "agent",
            action = "acp_config_not_offered",
            what,
            wanted,
            current = current.unwrap_or(""),
            offered = %offered.join(", "),
            "the agent does not offer the {what} asked for; it keeps its own"
        );
        return Ok(None);
    }
    if current == Some(wanted) {
        return Ok(None);
    }
    tracing::debug!(
        event = "agent",
        action = "acp_set_config_option",
        what,
        target = wanted,
        "ACP session/set_config_option"
    );
    session.send_request(
        "session/set_config_option",
        json!({
            "sessionId": session_id,
            "configId": option.get("id").cloned().unwrap_or(json!(what)),
            "value": wanted
        }),
    )?;
    let response = session.await_response(AUTH_TIMEOUT)?;
    Ok(response.get("configOptions").cloned())
}

/// A Cursor model id without the settings Cursor writes after it in brackets.
pub fn cursor_model_name(id: &str) -> &str {
    id.split('[').next().unwrap_or(id)
}

/// The model a launch on `host` runs: a tier (`tier:sonnet`) becomes the
/// newest model of that tier in the catalog the agent returned from
/// `session/new`; anything else must be an explicit model id. Never `auto`:
/// a tier the catalog lacks is an error naming it and what was offered.
fn resolve_launch_model(host: AcpHost, model: &str, catalog: &AcpSessionCatalog) -> Result<String> {
    let model = model.trim();
    anyhow::ensure!(
        !model.is_empty() && !model.eq_ignore_ascii_case("auto"),
        "{} needs an explicit model or tier; `{model}` is not one (tod never launches it on `auto`)",
        host.label()
    );
    let Some(tier) = crate::agent_launch::ModelTier::from_token(model) else {
        // Cursor lists each model with its settings in brackets
        // (`grok-4.7[context=256k,reasoning_effort=high,fast=true]`) and takes
        // only that whole id, so a plain name is looked up in its list. One it
        // does not list is an error: Cursor would go on with whatever model
        // the user last picked in it.
        if host != AcpHost::Cursor || catalog.models.is_empty() || catalog.models.iter().any(|id| id == model) {
            return Ok(model.to_string());
        }
        return match catalog.models.iter().find(|id| cursor_model_name(id) == cursor_model_name(model)) {
            Some(found) => Ok(found.clone()),
            None => anyhow::bail!(
                "{} does not offer model `{model}` for this session (it offers: {})",
                host.label(),
                catalog.models.iter().map(|id| cursor_model_name(id)).collect::<Vec<_>>().join(", ")
            ),
        };
    };
    match tier.newest_in(&catalog.models) {
        Some(found) => Ok(found.to_string()),
        None => anyhow::bail!(
            "{} does not offer model `{}` for this session: its catalog has no {} model (it offers: {})",
            host.label(),
            tier.token(),
            tier.name(),
            if catalog.models.is_empty() { "no models listed".to_string() } else { catalog.models.join(", ") }
        ),
    }
}

/// Put the session on `model` and `effort`, through its config options, or
/// for an agent that predates them, its `models` (`session/set_model`); then
/// note what the agent says it runs, for the view to show beside what was
/// asked for.
fn apply_session_config_options(
    session: &mut AcpClient,
    session_id: &str,
    session_result: &Value,
    model: &str,
    effort: &str,
) -> Result<()> {
    let mut config_options = session_result.get("configOptions").cloned();

    let resolved;
    let mut model = model;
    if session.host != AcpHost::Claude {
        let catalog = acp_session_catalog(&Value::Null, session_result);
        resolved = resolve_launch_model(session.host, model, &catalog)?;
        model = &resolved;
        anyhow::ensure!(
            effort_for_acp(effort).is_some(),
            "{} needs an explicit effort; `{effort}` is not one (tod never launches it on `auto`)",
            session.host.label()
        );
        if matches!(session.host, AcpHost::OpenAi | AcpHost::Google) {
            anyhow::ensure!(catalog.models.iter().any(|m| m == model), "{} does not offer model `{model}` for this session (it offers: {})", session.host.label(), if catalog.models.is_empty() { "no models listed".to_string() } else { catalog.models.join(", ") });
            if let Some(value) = effort_for_acp(effort) { anyhow::ensure!(catalog.efforts.iter().any(|e| e == value), "{} does not offer effort `{value}` for this session", session.host.label()); }
        }
    }

    if let Some(model_option) = pick_model_option(config_options.as_ref()) {
        match set_config_option(session, session_id, &model_option, model, "model")? {
            Some(updated) => config_options = Some(updated),
            // Set without the options coming back: the agent runs it now.
            None if has_config_option_value(&model_option, model) => {
                let id = model_option.get("id").and_then(Value::as_str).unwrap_or("model");
                config_options = config_options.map(|options| with_current(options, id, model));
            }
            None => {}
        }
    } else if let Some(models) = session_result.get("models") {
        apply_legacy_model(session, session_id, models, model)?;
    }

    if let Some(effort_value) = effort_for_acp(effort) {
        if let Some(effort_option) = pick_effort_option(config_options.as_ref()) {
            match set_config_option(session, session_id, &effort_option, effort_value, "effort")? {
                Some(updated) => config_options = Some(updated),
                None if has_config_option_value(&effort_option, effort_value) => {
                    let id = effort_option.get("id").and_then(Value::as_str).unwrap_or("effort");
                    config_options =
                        config_options.map(|options| with_current(options, id, effort_value));
                }
                None => {}
            }
        }
    }

    let (reported_model, reported_effort) = reported_config(config_options.as_ref());
    if reported_model.is_some() || reported_effort.is_some() {
        session.update_usage(|usage| usage.set_config(reported_model, reported_effort));
    }
    Ok(())
}

/// `options` with the option `id` showing `value` as current.
fn with_current(mut options: Value, id: &str, value: &str) -> Value {
    if let Some(list) = options.as_array_mut() {
        for option in list {
            if option.get("id").and_then(Value::as_str) == Some(id) {
                option["currentValue"] = json!(value);
            }
        }
    }
    options
}

/// An agent without config options (adapters that predate them)
/// offers its models as `models { availableModels, currentModelId }`, set
/// with `session/set_model`.
fn apply_legacy_model(
    session: &mut AcpClient,
    session_id: &str,
    models: &Value,
    model: &str,
) -> Result<()> {
    let available = models
        .get("availableModels")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let offered = |id: &str| {
        available
            .iter()
            .find(|m| m.get("modelId").and_then(Value::as_str) == Some(id))
            .cloned()
    };
    let mut current = models
        .get("currentModelId")
        .and_then(Value::as_str)
        .map(str::to_string);
    if offered(model).is_none() {
        tracing::warn!(
            event = "agent",
            action = "acp_config_not_offered",
            what = "model",
            wanted = model,
            current = current.as_deref().unwrap_or(""),
            "the agent does not offer the model asked for; it keeps its own"
        );
    } else if current.as_deref() != Some(model) {
        tracing::debug!(
            event = "agent",
            action = "acp_set_model",
            target = model,
            "ACP session/set_model"
        );
        session.send_request(
            "session/set_model",
            json!({ "sessionId": session_id, "modelId": model }),
        )?;
        session.await_response(AUTH_TIMEOUT)?;
        current = Some(model.to_string());
    }
    if let Some(current) = current {
        let label = match offered(&current) {
            Some(offer) => {
                let as_option = json!({ "options": [{
                    "value": current,
                    "name": offer.get("name").cloned().unwrap_or(Value::Null),
                    "description": offer.get("description").cloned().unwrap_or(Value::Null),
                }] });
                config_value_label(&as_option, &current)
            }
            None => current,
        };
        session.update_usage(|usage| usage.set_config(Some(label), None));
    }
    Ok(())
}

/// Claude permission modes to run in, most preferred first: Claude Code's
/// `auto`, else `acceptEdits` for adapters that predate it. The adapter
/// otherwise starts every session in `default`, which stops to ask before
/// each edit.
const CLAUDE_PERMISSION_MODES: &[&str] = &["auto", "acceptEdits"];

/// The first of `preferred` among the modes `result` (a `session/new`,
/// `session/load`, or `session/resume` response) offers, and how to set it:
/// `Some(Some(config_id))` through `session/set_config_option`, `Some(None)`
/// through `session/set_mode`. `None` when it offers none of them, or already
/// runs in the first one it offers.
fn pick_permission_mode(result: &Value, preferred: &[&str]) -> Option<(String, Option<Value>)> {
    let mode_option = result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|options| {
            options
                .iter()
                .find(|o| o.get("category").and_then(Value::as_str) == Some("mode"))
        });
    if let Some(option) = mode_option {
        let target = preferred
            .iter()
            .find(|mode| has_config_option_value(option, mode))?;
        if option.get("currentValue").and_then(Value::as_str) == Some(target) {
            return None;
        }
        let id = option.get("id").cloned().unwrap_or(json!("mode"));
        return Some((target.to_string(), Some(id)));
    }
    let modes = result.get("modes")?;
    let available = modes.get("availableModes")?.as_array()?;
    let target = preferred.iter().find(|mode| {
        available
            .iter()
            .any(|m| m.get("id").and_then(Value::as_str) == Some(mode))
    })?;
    if modes.get("currentModeId").and_then(Value::as_str) == Some(target) {
        return None;
    }
    Some((target.to_string(), None))
}

/// Put a Claude session in [`CLAUDE_PERMISSION_MODES`]' first offered mode.
/// Other hosts keep their own mode.
fn apply_permission_mode(
    session: &mut AcpClient,
    host: AcpHost,
    session_id: &str,
    result: &Value,
) -> Result<()> {
    if host != AcpHost::Claude {
        return Ok(());
    }
    // A test knob: `TOD_ACP_PERMISSION_MODE=default` keeps the adapter's own
    // mode (it asks before each edit), so a permission request can be forced.
    let forced = std::env::var("TOD_ACP_PERMISSION_MODE").ok();
    let preferred: Vec<&str> = match forced.as_deref() {
        Some(mode) if !mode.is_empty() => vec![mode],
        _ => CLAUDE_PERMISSION_MODES.to_vec(),
    };
    let Some((mode, config_id)) = pick_permission_mode(result, &preferred) else {
        let modes = result.get("modes").map(Value::to_string).unwrap_or_default();
        tracing::debug!(
            event = "agent",
            action = "acp_permission_mode_kept",
            session_id,
            modes = %modes,
            "Claude session keeps its permission mode"
        );
        return Ok(());
    };
    tracing::info!(
        event = "agent",
        action = "acp_set_permission_mode",
        session_id,
        mode = %mode,
        "ACP set permission mode"
    );
    match config_id {
        Some(config_id) => session.send_request(
            "session/set_config_option",
            json!({ "sessionId": session_id, "configId": config_id, "value": mode }),
        )?,
        None => session.send_request(
            "session/set_mode",
            json!({ "sessionId": session_id, "modeId": mode }),
        )?,
    };
    session.await_response(AUTH_TIMEOUT)?;
    Ok(())
}

struct PersistentAcpSession {
    client: AcpClient,
    session_id: String,
    /// The session's working directory as the agent sees it.
    cwd: PathBuf,
    in_container: bool,
    /// Whether the agent said it takes image content in a prompt.
    accepts_images: bool,
    catalog: Option<AcpSessionCatalog>,
    _reader_handle: JoinHandle<()>,
}

impl PersistentAcpSession {
    fn connect(
        host: AcpHost,
        agent_bin: Option<&Path>,
        cwd: &Path,
        model: &str,
        effort: &str,
        child_slot: Arc<Mutex<Option<AgentProcess>>>,
        cancelled: Arc<AtomicBool>,
        activity: Arc<Mutex<Option<String>>>,
        pending_permission: PendingPermissionSlot,
        extra_write_roots: &[PathBuf],
        start: &SessionStart,
        traffic_log: Option<SharedAgentTrafficLog>,
        tag: TrafficTag,
        kind: AgentRunKind,
        env: &[(String, String)],
        environment: &AgentEnvironment,
        context_chars: Option<Arc<AtomicU64>>,
        reply_parts: Option<SharedReplyParts>,
        usage: Option<SharedAcpUsage>,
    ) -> Result<Self> {
        let SpawnedAgent {
            mut child,
            cwd,
            write_roots,
            in_container,
        } = spawn_agent(host, agent_bin, cwd, environment, env, extra_write_roots)?;
        let stdin = child.stdin.take().context("agent stdin unavailable")?;
        let stdout = child.stdout.take().context("agent stdout unavailable")?;
        let stderr = child.stderr.take().context("agent stderr unavailable")?;
        let stderr_tail = StderrTail::default();
        spawn_stderr_logger(stderr, traffic_log.clone(), tag.clone(), kind, stderr_tail.clone());
        {
            let mut guard = child_slot.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(child);
        }

        let (request_tx, request_rx) = mpsc::channel::<AcpRequest>();
        let reader_handle = thread::spawn(move || read_stdout_lines(stdout, request_tx));

        let mut client = AcpClient {
            stdin,
            next_id: 1,
            request_rx,
            assistant_text: String::new(),
            cancelled: cancelled.clone(),
            traffic_log,
            tag,
            run_id: RunId::new(),
            kind,
            write_roots,
            host,
            activity,
            pending_permission,
            context_chars,
            reply_parts,
            usage,
            sign_in_hint: sign_in_hint(host, environment),
            stderr_tail,
            remote: !matches!(environment, AgentEnvironment::Host),
            environment: environment.clone(),
            started: std::time::Instant::now(),
        };

        let client_name = host.client_name();

        if cancelled.load(Ordering::SeqCst) {
            bail!("ACP run cancelled");
        }
        client.send_request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                },
                "clientInfo": { "name": client_name, "version": "0.1.0" }
            }),
        )?;
        let init_result = client.await_response(AUTH_TIMEOUT)?;
        let accepts_images = init_result
            .pointer("/agentCapabilities/promptCapabilities/image")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if cancelled.load(Ordering::SeqCst) {
            bail!("ACP run cancelled");
        }
        run_acp_authenticate(&mut client, host, &init_result)?;

        if cancelled.load(Ordering::SeqCst) {
            bail!("ACP run cancelled");
        }
        let (session_id, session_result) = match start {
            SessionStart::New => {
                client.send_request("session/new", json!({ "cwd": cwd, "mcpServers": [] }))?;
                let result = client.await_response(AUTH_TIMEOUT)?;
                let session_id = result
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .context("session/new missing sessionId")?
                    .to_string();
                (session_id, result)
            }
            SessionStart::Resume(session_id) => {
                let method = resume_method(&init_result).with_context(|| {
                    format!("{} cannot resume session {session_id}", host.label())
                })?;
                tracing::info!(
                    event = "agent",
                    action = "acp_session_resume",
                    method,
                    session_id = %session_id,
                    "resuming ACP session"
                );
                client.send_request(
                    method,
                    json!({ "sessionId": session_id, "cwd": cwd, "mcpServers": [] }),
                )?;
                let result = client.await_response(AUTH_TIMEOUT)?;
                // `session/load` replays the history as message updates; none of
                // it is a reply to anything this process sends.
                client.clear_reply();
                (session_id.clone(), result)
            }
        };

        let catalog = acp_session_catalog(&init_result, &session_result);
        apply_session_config_options(&mut client, &session_id, &session_result, model, effort)?;
        apply_permission_mode(&mut client, host, &session_id, &session_result)?;

        Ok(Self {
            client,
            session_id,
            cwd,
            in_container,
            accepts_images,
            catalog: Some(catalog),
            _reader_handle: reader_handle,
        })
    }

    /// Send one turn made of several text blocks, in order, with `images`
    /// just before the last one (the message), naming the session as the
    /// turn starts when `name` is given.
    fn prompt_blocks(
        &mut self,
        blocks: &[String],
        images: &[PromptImage],
        run_id: RunId,
        name: Option<(AcpHost, &str)>,
    ) -> Result<String> {
        if !images.is_empty() && !self.accepts_images {
            bail!("this agent does not accept images; send the message without them");
        }
        self.client.clear_reply();
        self.client.run_id = run_id;
        let content = prompt_content(blocks, images);
        self.client.count_context(
            blocks.iter().map(|text| text.chars().count()).sum::<usize>() + images.len() * IMAGE_CONTEXT_CHARS,
        );
        self.client.send_request(
            "session/prompt",
            json!({ "sessionId": self.session_id, "prompt": content }),
        )?;
        if let Some((host, title)) = name {
            name_session_in_background(host, self.session_id.clone(), title.to_string());
        }
        let response = self.client.await_response(PROMPT_TIMEOUT)?;
        if let Some(usage) = response.get("usage") {
            self.client.update_usage(|kept| kept.apply_turn(usage));
        }
        self.client.count_context(self.client.assistant_text.chars().count());
        Ok(self.client.assistant_text.clone())
    }

    fn shutdown(self, child_slot: Arc<Mutex<Option<AgentProcess>>>) {
        if let Ok(mut guard) = child_slot.lock() {
            if let Some(mut child) = guard.take() {
                child.kill_tree();
            }
        }
        let _ = self._reader_handle.join();
    }
}

/// What an image adds to a session's context, in the characters the rest of
/// the estimate counts: about the 1,600 tokens a full-size image costs.
const IMAGE_CONTEXT_CHARS: usize = 6_400;

/// A `session/prompt`'s content: each text block in order, with the images
/// just before the last (the message). An empty message is left out, so an
/// image can be sent on its own.
fn prompt_content(blocks: &[String], images: &[PromptImage]) -> Vec<Value> {
    use base64::Engine as _;
    let text = |text: &String| json!({ "type": "text", "text": text });
    let (message, context) = match blocks.split_last() {
        Some((message, context)) => (Some(message), context),
        None => (None, blocks),
    };
    context
        .iter()
        .map(text)
        .chain(images.iter().map(|image| {
            json!({
                "type": "image",
                "mimeType": image.mime_type,
                "data": base64::engine::general_purpose::STANDARD.encode(&image.data),
            })
        }))
        .chain(
            message
                .filter(|message| images.is_empty() || !message.trim().is_empty())
                .map(text),
        )
        .collect()
}

/// How an image is shown where its bytes are not: the traffic log.
fn image_placeholder(image: &PromptImage) -> String {
    format!("[image: {}, {} bytes]", image.mime_type, image.data.len())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_permission_without_a_title_is_described_by_tool_and_input() {
        use super::permission_title;
        use serde_json::json;
        assert_eq!(permission_title(Some(&json!({"title": " Edit a.rs "}))), "Edit a.rs");
        let blank = json!({"title": "", "kind": "execute", "rawInput": {"command": "ls"}});
        assert_eq!(permission_title(Some(&blank)), r#"execute {"command":"ls"}"#);
        let named = json!({"title": "  ", "_meta": {"claudeCode": {"toolName": "Bash"}}, "rawInput": {"command": "ls"}});
        assert_eq!(permission_title(Some(&named)), r#"Bash {"command":"ls"}"#);
        assert!(!permission_title(Some(&json!({"title": ""}))).trim().is_empty());
        assert!(!permission_title(None).trim().is_empty());
    }

    #[test]
    fn images_go_between_the_context_and_the_message() {
        use super::{PromptImage, prompt_content};
        let image = PromptImage {
            mime_type: "image/png".into(),
            data: vec![1, 2, 3],
        };
        let blocks = vec!["CONTEXT".to_string(), "look".to_string()];
        let content = prompt_content(&blocks, std::slice::from_ref(&image));
        let kinds: Vec<&str> = content.iter().map(|c| c["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["text", "image", "text"]);
        assert_eq!(content[1]["mimeType"], "image/png");
        assert_eq!(content[1]["data"], "AQID");
        assert_eq!(content[2]["text"], "look");

        // An image sent with no text is the whole message.
        let content = prompt_content(&["".to_string()], std::slice::from_ref(&image));
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["type"], "image");
        // Without images, the message goes as it is.
        assert_eq!(prompt_content(&["".to_string()], &[]).len(), 1);
    }

    #[test]
    fn an_unsigned_in_agent_says_where_to_sign_in() {
        use super::{AcpHost, AgentEnvironment, is_auth_required, sign_in_hint};
        assert!(is_auth_required(Some(-32000), "Authentication required"));
        assert!(!is_auth_required(Some(-32000), "Internal error"));
        assert!(!is_auth_required(Some(-32603), "session not found"));

        let host = sign_in_hint(AcpHost::Claude, &AgentEnvironment::Host);
        assert!(host.contains("on this machine") && host.contains("/login"), "{host}");
        let sandbox_env = AgentEnvironment::Sandbox(crate::sandbox::SandboxLaunch {
            launcher: "tod-sandbox".into(),
            data_root: "root".into(),
            sandbox: "vm1".into(),
            directory: "/work".into(),
            env: Vec::new(),
            cli_relay: Vec::new(),
        });
        let sandbox = sign_in_hint(AcpHost::Claude, &sandbox_env);
        assert!(
            sandbox.contains("cloud sandbox `vm1`") && sandbox.contains("tod-sandbox shell vm1"),
            "{sandbox}"
        );
        let cursor = sign_in_hint(AcpHost::Cursor, &AgentEnvironment::Host);
        assert!(cursor.contains("cursor-agent login"), "{cursor}");

        let desktop = sign_in_hint(AcpHost::OpenAi, &AgentEnvironment::Host);
        assert!(desktop.contains(" login`") && !desktop.contains("--device-auth"), "{desktop}");
        let container_env = AgentEnvironment::DevContainer(crate::devcontainer::DevContainerLaunch {
            container: "workspace-dev-app-1".into(),
            host_dir: "/work".into(),
            directory: None,
            env: Vec::new(),
            path_prepend: Vec::new(),
            files: Vec::new(),
        });
        for env in [&container_env, &sandbox_env] {
            let hint = sign_in_hint(AcpHost::OpenAi, env);
            assert!(hint.contains("`codex login --device-auth`"), "{hint}");
            assert!(hint.contains("/.bin/codex\" login --device-auth`"), "{hint}");
        }
    }

    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn skips_authenticate_for_claudes_adapter() {
        let init = json!({
            "authMethods": [{ "id": "claude_login", "name": "Claude login" }]
        });
        assert!(auth_method_from_initialize(&init, AcpHost::Claude).is_none());

        let cursor_init = json!({
            "authMethods": [{ "id": "cursor_login", "name": "Cursor login" }]
        });
        assert_eq!(
            auth_method_from_initialize(&cursor_init, AcpHost::Cursor)
            .as_deref(),
            Some("cursor_login")
        );
    }

    #[test]
    fn resume_prefers_session_resume_over_load() {
        let claude = json!({
            "agentCapabilities": {
                "loadSession": true,
                "sessionCapabilities": { "resume": {}, "list": {} }
            }
        });
        assert_eq!(resume_method(&claude), Some("session/resume"));
        let cursor = json!({
            "agentCapabilities": { "loadSession": true, "sessionCapabilities": { "list": {} } }
        });
        assert_eq!(resume_method(&cursor), Some("session/load"));
        let neither = json!({ "agentCapabilities": { "loadSession": false } });
        assert_eq!(resume_method(&neither), None);
    }

    fn scratch_dir(label: &str) -> PathBuf {
        let dir = tod_test_util::scratch_dir(format!("tod-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        dir
    }

    fn session_with_modes(current: &str, ids: &[&str]) -> Value {
        json!({
            "sessionId": "s1",
            "modes": {
                "currentModeId": current,
                "availableModes": ids.iter().map(|id| json!({ "id": id, "name": id })).collect::<Vec<_>>(),
            }
        })
    }

    #[test]
    fn permission_mode_prefers_auto_then_accept_edits() {
        let with_auto = session_with_modes("default", &["default", "acceptEdits", "auto"]);
        assert_eq!(
            pick_permission_mode(&with_auto, CLAUDE_PERMISSION_MODES),
            Some(("auto".to_string(), None))
        );
        let without_auto = session_with_modes("default", &["default", "acceptEdits", "plan"]);
        assert_eq!(
            pick_permission_mode(&without_auto, CLAUDE_PERMISSION_MODES),
            Some(("acceptEdits".to_string(), None))
        );
        let already = session_with_modes("auto", &["default", "auto"]);
        assert_eq!(pick_permission_mode(&already, CLAUDE_PERMISSION_MODES), None);
        let neither = session_with_modes("default", &["default", "plan"]);
        assert_eq!(pick_permission_mode(&neither, CLAUDE_PERMISSION_MODES), None);
        assert_eq!(pick_permission_mode(&json!({}), CLAUDE_PERMISSION_MODES), None);
    }

    #[test]
    fn permission_mode_uses_a_mode_config_option_when_offered() {
        let result = json!({
            "configOptions": [{
                "id": "permission",
                "category": "mode",
                "currentValue": "default",
                "options": [{ "value": "default" }, { "value": "auto" }],
            }]
        });
        assert_eq!(
            pick_permission_mode(&result, CLAUDE_PERMISSION_MODES),
            Some(("auto".to_string(), Some(json!("permission"))))
        );
    }

    #[test]
    fn claude_session_title_is_appended_to_the_session_log() {
        let config_dir = scratch_dir("claude-title");
        let project = config_dir.join("projects").join("C--work-repo");
        std::fs::create_dir_all(&project).unwrap();
        let log = project.join("abc-123.jsonl");
        std::fs::write(&log, concat!(r#"{"type":"user"}"#, "\n")).unwrap();

        append_claude_custom_title(&config_dir, "abc-123", "Obligations · Demo", Duration::ZERO)
            .unwrap();

        let records: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[1],
            json!({ "type": "custom-title", "customTitle": "Obligations · Demo", "sessionId": "abc-123" })
        );
        let _ = std::fs::remove_dir_all(&config_dir);
    }

    #[test]
    fn naming_a_session_without_a_log_fails() {
        let config_dir = scratch_dir("claude-title-missing");
        assert!(append_claude_custom_title(&config_dir, "nope", "Title", Duration::ZERO).is_err());
        let _ = std::fs::remove_dir_all(&config_dir);
    }

    /// Scripted ACP agent: answers each prompt with the text blocks it got, and
    /// records every request next to itself.
    const FAKE_ACP_AGENT: &str = r##"
import json, os, sys

LOG = os.path.join(os.path.dirname(os.path.abspath(__file__)), "requests.jsonl")

def send(message):
    print(json.dumps(message), flush=True)

while True:
    line = sys.stdin.readline()
    if not line:
        break
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    if method is None or "id" not in message:
        continue
    params = message.get("params", {})
    with open(LOG, "a") as log:
        print(json.dumps({"method": method, "params": params}), file=log)
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True, "sessionCapabilities": {"resume": {}}}, "authMethods": []}
    elif method == "session/new":
        result = {"sessionId": "fake-session-1", "configOptions": [{"id": "model", "category": "model", "currentValue": "fake-4-luna", "options": [{"value": "fake-4-luna"}, {"value": "fake-5-terra"}, {"value": "fake-5.1-terra"}, {"value": "fake-5-sol"}]}, {"id": "effort", "category": "effort", "currentValue": "medium", "options": [{"value": "low"}, {"value": "medium"}, {"value": "high"}]}]}
    elif method == "session/prompt":
        texts = [block.get("text", "") for block in params.get("prompt", [])]
        update = {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "reply to: " + " | ".join(texts)}}
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": params.get("sessionId"), "update": update}})
        result = {"stopReason": "end_turn"}
    else:
        result = {}
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})
"##;

    fn python_available() -> bool {
        Command::new("python")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn wait_for_reply(provider: &mut CursorAcpProvider, id: RunId) -> String {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            match provider.poll_run(id) {
                Some(AgentRunState::Success(text)) => return text.unwrap_or_default(),
                Some(AgentRunState::Failure(err)) => panic!("turn failed: {err}"),
                _ => thread::sleep(Duration::from_millis(20)),
            }
        }
        panic!("timed out waiting for run {id:?}");
    }

    #[test]
    fn new_hosts_exchange_turns_with_fake_acp() {
        if !python_available() { return; }
        for (host, platform) in [(AcpHost::OpenAi, crate::AgentPlatform::OpenAi), (AcpHost::Google, crate::AgentPlatform::Google)] {
            let dir = scratch_dir("fake-new-acp");
            let bin = dir.join("fake.py");
            std::fs::write(&bin, FAKE_ACP_AGENT).unwrap();
            let mut provider = CursorAcpProvider::with_agent_bin(host, bin);
            let run = provider.send_session_turn(SessionTurn { key: "chat".into(), owner_id: "test".into(), title: String::new(), cwd: dir, options: crate::AgentLaunchOptions::for_platform(platform), resume_session_id: None, opening: None, message: "hello".into(), images: vec![], purpose: crate::provider::SessionPurpose::Chat, env: vec![], environment: AgentEnvironment::Host }).unwrap();
            assert_eq!(wait_for_reply(&mut provider, run.id), "reply to: hello");
            assert_eq!(provider.session_id("chat").as_deref(), Some("fake-session-1"));
        }
    }

    #[test]
    fn session_catalog_reports_actual_adapter_choices() {
        if !python_available() { return; }
        let dir = scratch_dir("fake-session-catalog");
        let bin = dir.join("fake.py");
        let script = FAKE_ACP_AGENT.replace(
            "result = {\"sessionId\": \"fake-session-1\", \"configOptions\": [{\"id\": \"model\", \"category\": \"model\", \"currentValue\": \"fake-4-luna\", \"options\": [{\"value\": \"fake-4-luna\"}, {\"value\": \"fake-5-terra\"}, {\"value\": \"fake-5.1-terra\"}, {\"value\": \"fake-5-sol\"}]}, {\"id\": \"effort\", \"category\": \"effort\", \"currentValue\": \"medium\", \"options\": [{\"value\": \"low\"}, {\"value\": \"medium\"}, {\"value\": \"high\"}]}]}",
            "result = {\"sessionId\": \"fake-session-1\", \"configOptions\": [{\"id\": \"model\", \"category\": \"model\", \"options\": [{\"value\": \"adapter-model\"}]}, {\"id\": \"effort\", \"category\": \"effort\", \"options\": [{\"value\": \"high\"}]}]}"
        );
        std::fs::write(&bin, script).unwrap();
        let mut provider = CursorAcpProvider::with_agent_bin(AcpHost::OpenAi, bin);
        assert_eq!(provider.session_catalog("chat"), None);
        let run = provider.send_session_turn(SessionTurn { key: "chat".into(), owner_id: "test".into(), title: String::new(), cwd: dir, options: crate::AgentLaunchOptions::from_settings(crate::AgentPlatform::OpenAi, "adapter-model", "high"), resume_session_id: None, opening: None, message: "hello".into(), images: vec![], purpose: crate::provider::SessionPurpose::Chat, env: vec![], environment: AgentEnvironment::Host }).unwrap();
        assert_eq!(wait_for_reply(&mut provider, run.id), "reply to: hello");
        assert_eq!(provider.session_catalog("chat"), Some(AcpSessionCatalog { models: vec!["adapter-model".into()], efforts: vec!["high".into()], accepts_images: false, can_resume: true }));
        provider.close_session("chat");
        assert_eq!(provider.session_catalog("chat"), None);
    }

    #[test]
    fn new_hosts_ask_user_before_approving_tool_calls() {
        if !python_available() { return; }
        for (host, platform) in [(AcpHost::OpenAi, crate::AgentPlatform::OpenAi), (AcpHost::Google, crate::AgentPlatform::Google)] {
            let dir = scratch_dir("fake-new-permission");
            let bin = dir.join("fake.py");
            let script = FAKE_ACP_AGENT.replace("    elif method == \"session/prompt\":", "    elif method == \"session/prompt\":\n        send({\"jsonrpc\": \"2.0\", \"id\": 999, \"method\": \"session/request_permission\", \"params\": {\"toolCall\": {\"title\": \"Run shell\"}, \"options\": [{\"optionId\": \"allow-once\", \"name\": \"Allow\", \"kind\": \"allow_once\"}]}})\n        answer = json.loads(sys.stdin.readline())\n        assert answer[\"result\"][\"outcome\"][\"optionId\"] == \"allow-once\"");
            std::fs::write(&bin, script).unwrap();
            let mut provider = CursorAcpProvider::with_agent_bin(host, bin);
            let run = provider.send_session_turn(SessionTurn { key: "permission".into(), owner_id: "test".into(), title: String::new(), cwd: dir, options: crate::AgentLaunchOptions::for_platform(platform), resume_session_id: None, opening: None, message: "hello".into(), images: vec![], purpose: crate::provider::SessionPurpose::Chat, env: vec![], environment: AgentEnvironment::Host }).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                match provider.poll_run(run.id) {
                    Some(AgentRunState::NeedsPermission(_)) => break,
                    Some(AgentRunState::Failure(e)) => panic!("{e}"),
                    Some(AgentRunState::Success(_)) => panic!("tool was approved without asking"),
                    _ => { assert!(std::time::Instant::now() < deadline); thread::sleep(Duration::from_millis(20)); }
                }
            }
            provider.respond_to_permission(run.id, "allow-once").unwrap();
            assert_eq!(wait_for_reply(&mut provider, run.id), "reply to: hello");
        }
    }

    #[test]
    fn new_hosts_reject_unadvertised_model() {
        if !python_available() { return; }
        let dir = scratch_dir("fake-unsupported-model");
        let bin = dir.join("fake.py");
        std::fs::write(&bin, FAKE_ACP_AGENT).unwrap();
        let mut provider = CursorAcpProvider::with_agent_bin(AcpHost::OpenAi, bin);
        let run = provider.send_session_turn(SessionTurn { key: "model".into(), owner_id: "test".into(), title: String::new(), cwd: dir, options: crate::AgentLaunchOptions::from_settings(crate::AgentPlatform::OpenAi, "missing-model", "medium"), resume_session_id: None, opening: None, message: "hello".into(), images: vec![], purpose: crate::provider::SessionPurpose::Chat, env: vec![], environment: AgentEnvironment::Host }).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match provider.poll_run(run.id) {
                Some(AgentRunState::Failure(e)) => { assert!(e.contains("does not offer model `missing-model`"), "{e}"); break; }
                Some(AgentRunState::Success(_)) => panic!("unsupported model was accepted"),
                _ => { assert!(std::time::Instant::now() < deadline); thread::sleep(Duration::from_millis(20)); }
            }
        }
    }

    fn failure_of(options: crate::AgentLaunchOptions) -> String {
        let dir = scratch_dir("fake-launch-failure");
        let bin = dir.join("fake.py");
        std::fs::write(&bin, FAKE_ACP_AGENT).unwrap();
        let mut provider = CursorAcpProvider::with_agent_bin(AcpHost::OpenAi, bin);
        let run = provider.send_session_turn(SessionTurn { key: "fail".into(), owner_id: "test".into(), title: String::new(), cwd: dir, options, resume_session_id: None, opening: None, message: "hello".into(), images: vec![], purpose: crate::provider::SessionPurpose::Chat, env: vec![], environment: AgentEnvironment::Host }).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match provider.poll_run(run.id) {
                Some(AgentRunState::Failure(e)) => return e,
                Some(AgentRunState::Success(_)) => panic!("the launch was accepted"),
                _ => { assert!(std::time::Instant::now() < deadline); thread::sleep(Duration::from_millis(20)); }
            }
        }
    }

    #[test]
    fn a_tier_resolves_to_the_newest_model_in_the_session_catalog() {
        if !python_available() { return; }
        let dir = scratch_dir("fake-tier-model");
        let bin = dir.join("fake.py");
        std::fs::write(&bin, FAKE_ACP_AGENT).unwrap();
        let mut provider = CursorAcpProvider::with_agent_bin(AcpHost::OpenAi, bin);
        let run = provider.send_session_turn(SessionTurn { key: "tier".into(), owner_id: "test".into(), title: String::new(), cwd: dir.clone(), options: crate::AgentLaunchOptions::from_settings(crate::AgentPlatform::OpenAi, "tier:sonnet", "high"), resume_session_id: None, opening: None, message: "hello".into(), images: vec![], purpose: crate::provider::SessionPurpose::Chat, env: vec![], environment: AgentEnvironment::Host }).unwrap();
        assert_eq!(wait_for_reply(&mut provider, run.id), "reply to: hello");
        let log = std::fs::read_to_string(dir.join("requests.jsonl")).unwrap();
        assert!(log.contains("\"value\": \"fake-5.1-terra\""), "{log}");
        assert!(!log.contains("\"value\": \"fake-5-terra\""), "{log}");
    }

    #[test]
    fn a_cursor_model_is_found_by_its_plain_name() {
        let catalog = AcpSessionCatalog {
            models: vec!["grok-4.7[context=256k,reasoning_effort=high,fast=true]".into(), "composer-2.5[fast=true]".into()],
            ..Default::default()
        };
        let resolve = |model: &str| resolve_launch_model(AcpHost::Cursor, model, &catalog);
        assert_eq!(resolve("grok-4.7").unwrap(), "grok-4.7[context=256k,reasoning_effort=high,fast=true]");
        assert_eq!(resolve("composer-2.5[fast=true]").unwrap(), "composer-2.5[fast=true]");
        let error = resolve("grok-9").unwrap_err().to_string();
        assert!(error.contains("does not offer model `grok-9`") && error.contains("grok-4.7, composer-2.5"), "{error}");
    }

    #[test]
    fn a_tier_the_catalog_lacks_is_an_error_naming_it_and_what_was_offered() {
        if !python_available() { return; }
        let error = failure_of(crate::AgentLaunchOptions::from_settings(crate::AgentPlatform::OpenAi, "tier:fable", "medium"));
        assert!(error.contains("does not offer model `tier:fable`"), "{error}");
        assert!(error.contains("no fable model"), "{error}");
        assert!(error.contains("fake-5.1-terra"), "{error}");
    }

    #[test]
    fn auto_is_never_accepted_for_the_new_hosts() {
        if !python_available() { return; }
        let model = failure_of(crate::AgentLaunchOptions::from_settings(crate::AgentPlatform::OpenAi, "auto", "medium"));
        assert!(model.contains("needs an explicit model"), "{model}");
        let effort = failure_of(crate::AgentLaunchOptions::from_settings(crate::AgentPlatform::OpenAi, "tier:sonnet", "auto"));
        assert!(effort.contains("needs an explicit effort"), "{effort}");
    }

    #[test]
    fn codex_uses_remote_binaries_and_gemini_requires_the_host() {
        let environment = AgentEnvironment::DevContainer(crate::devcontainer::DevContainerLaunch { container: "test".into(), host_dir: PathBuf::from("/tmp"), directory: None, env: vec![], path_prepend: vec![], files: vec![] });
        let codex = CursorAcpProvider::for_host(AcpHost::OpenAi);
        assert!(validate_environment(AcpHost::OpenAi, &environment).is_ok());
        assert_eq!(codex.agent_bin(&environment).unwrap(), None);
        assert!(validate_environment(AcpHost::Google, &environment).is_err());
    }

    #[test]
    fn advertised_catalog_reads_config_and_legacy_models() {
        let catalog = acp_session_catalog(&Value::Null, &json!({"configOptions": [{"id":"model", "category":"model", "options":[{"value":"m1"}]}, {"id":"reasoning_effort", "options":[{"value":"high"}]}]}));
        assert_eq!(catalog.models, ["m1"]);
        assert_eq!(catalog.efforts, ["high"]);
        let legacy = acp_session_catalog(&Value::Null, &json!({"models":{"availableModels":[{"modelId":"m2"}]}}));
        assert_eq!(legacy.models, ["m2"]);
    }

    /// The first launch dies on its first request (as an agent does when its
    /// sandbox's relay restarts); later ones are [`FAKE_ACP_AGENT`].
    #[test]
    fn a_turn_whose_agent_is_lost_before_replying_is_run_again() {
        use crate::agent_launch::AgentLaunchOptions;
        use crate::platform::AgentPlatform;

        if !python_available() {
            eprintln!("skipping: python is not available to run the fake ACP agent");
            return;
        }
        let dir = scratch_dir("fake-acp-lost");
        let agent_bin = dir.join("fake-claude-agent-acp.py");
        let script = format!(
            "import os, sys\n\
             MARK = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'died')\n\
             if not os.path.exists(MARK):\n\
             \topen(MARK, 'w').close()\n\
             \tsys.stdin.readline()\n\
             \tprint('the agent is no longer running in the sandbox', file=sys.stderr, flush=True)\n\
             \tsys.exit(1)\n{FAKE_ACP_AGENT}"
        );
        std::fs::write(&agent_bin, script).unwrap();
        let mut provider = CursorAcpProvider::with_agent_bin(AcpHost::Claude, agent_bin);
        let handle = provider
            .send_session_turn(SessionTurn {
                key: "run-lost".into(),
                owner_id: "config".into(),
                title: String::new(),
                cwd: dir.clone(),
                options: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
                resume_session_id: None,
                opening: None,
                message: "hello".into(),
                images: Vec::new(),
                purpose: crate::provider::SessionPurpose::Chat,
                env: Vec::new(),
                environment: AgentEnvironment::Host,
            })
            .unwrap();
        assert_eq!(wait_for_reply(&mut provider, handle.id), "reply to: hello");
        assert!(dir.join("died").exists());
    }

    #[test]
    fn a_lost_agent_says_what_to_do() {
        let host = AgentLost { said: Some("relay restarted".into()), remote: false, diagnosis: None };
        let text = host.to_string();
        assert!(text.contains("relay restarted") && text.contains("What to do: send your message again"), "{text}");
        let remote = AgentLost { said: None, remote: true, diagnosis: None }.to_string();
        assert!(remote.contains("sandbox or container may have restarted"), "{remote}");
        let oom = AgentLost {
            said: Some("bridge closed".into()),
            remote: true,
            diagnosis: Some("the agent was killed: the machine ran out of memory".into()),
        }
        .to_string();
        assert!(oom.contains("(bridge closed) [the agent was killed: the machine ran out of memory]"), "{oom}");
    }

    #[test]
    fn the_bridges_agent_exit_error_is_recognised() {
        assert!(is_agent_exit("Internal error: The Claude Agent process exited unexpectedly. Please start a new session."));
        assert!(!is_agent_exit("Internal error: session not found"));
    }

    #[test]
    fn conversation_sends_opening_once_and_resumes_after_close() {
        use crate::agent_launch::AgentLaunchOptions;
        use crate::platform::AgentPlatform;
        use crate::provider::SessionOpening;

        if !python_available() {
            eprintln!("skipping: python is not available to run the fake ACP agent");
            return;
        }
        let dir = scratch_dir("fake-acp");
        // The name marks it as a standalone adapter: no `acp` subcommand, no login.
        let agent_bin = dir.join("fake-claude-agent-acp.py");
        std::fs::write(&agent_bin, FAKE_ACP_AGENT).unwrap();
        let traffic = crate::agent_traffic::shared_log();
        let mut provider = CursorAcpProvider::with_agent_bin(AcpHost::Claude, agent_bin)
            .with_traffic_log(traffic.clone());
        let turn =
            |opening: Option<SessionOpening>, resume: Option<String>, message: &str| SessionTurn {
                key: "run-1".into(),
                owner_id: "config".into(),
                // An empty title skips naming, which would touch the real ~/.claude.
                title: String::new(),
                cwd: dir.clone(),
                options: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
                resume_session_id: resume,
                opening,
                message: message.into(),
                images: Vec::new(),
                purpose: crate::provider::SessionPurpose::Chat,
                env: Vec::new(),
                environment: AgentEnvironment::Host,
            };
        let opening = SessionOpening {
            context: Some("CONTEXT".into()),
        };

        let first = provider
            .send_session_turn(turn(Some(opening), None, "first"))
            .unwrap();
        assert_eq!(
            wait_for_reply(&mut provider, first.id),
            "reply to: CONTEXT | first"
        );
        let second = provider
            .send_session_turn(turn(None, None, "second"))
            .unwrap();
        assert_eq!(wait_for_reply(&mut provider, second.id), "reply to: second");
        let session_id = provider.session_id("run-1").expect("session id");
        assert_eq!(session_id, "fake-session-1");

        provider.close_session("run-1");
        let third = provider
            .send_session_turn(turn(None, Some(session_id.clone()), "third"))
            .unwrap();
        assert_eq!(wait_for_reply(&mut provider, third.id), "reply to: third");

        let requests: Vec<Value> = std::fs::read_to_string(dir.join("requests.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let methods: Vec<&str> = requests
            .iter()
            .filter_map(|request| request.get("method").and_then(Value::as_str))
            .collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "session/new",
                "session/prompt",
                "session/prompt",
                "initialize",
                "session/resume",
                "session/prompt",
            ]
        );
        assert_eq!(
            requests[5].pointer("/params/sessionId"),
            Some(&json!(session_id))
        );

        // Every turn, process, and protocol message of the session is one
        // transcript, keyed by the session.
        drop(provider);
        let summaries = traffic.lock().unwrap().agent_summaries();
        let ids: Vec<&str> = summaries.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["run-1"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Answers every prompt with where it runs: its working directory, user,
    /// and `TOD_PROBE` from its environment.
    const CONTAINER_FAKE_ACP_AGENT: &str = r##"#!/usr/bin/env python3
import json, os, sys, getpass

def send(message):
    print(json.dumps(message), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    if method is None or "id" not in message:
        continue
    params = message.get("params", {})
    if method == "initialize":
        result = {"protocolVersion": 1, "agentCapabilities": {}, "authMethods": []}
    elif method == "session/new":
        result = {"sessionId": "container-session", "cwdParam": params.get("cwd")}
    elif method == "session/prompt":
        text = "cwd=%s param=%s user=%s probe=%s" % (
            os.getcwd(), CWD[0], getpass.getuser(), os.environ.get("TOD_PROBE"))
        update = {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": params.get("sessionId"), "update": update}})
        result = {"stopReason": "end_turn"}
    else:
        result = {}
    if method == "session/new":
        CWD = [params.get("cwd")]
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})
"##;

    /// Runs an agent in a real dev container. Needs Docker and a running
    /// container with python3 that mounts a host directory:
    /// `TOD_TEST_DEV_CONTAINER=<name> TOD_TEST_DEV_CONTAINER_HOST_DIR=<mounted host dir>`.
    #[test]
    fn a_conversation_runs_in_a_dev_container() {
        use crate::agent_launch::AgentLaunchOptions;
        use crate::devcontainer::{ContainerFile, DevContainerLaunch};
        use crate::platform::AgentPlatform;

        let (Ok(container), Ok(host_dir)) = (
            std::env::var("TOD_TEST_DEV_CONTAINER"),
            std::env::var("TOD_TEST_DEV_CONTAINER_HOST_DIR"),
        ) else {
            eprintln!("skipping: TOD_TEST_DEV_CONTAINER is not set");
            return;
        };
        let host_dir = PathBuf::from(host_dir);
        let info = crate::devcontainer::inspect(&container).unwrap();
        let expected_cwd = info.map_host_path(&host_dir).expect("host dir is mounted");
        let launch = DevContainerLaunch {
            container: container.clone(),
            host_dir: host_dir.clone(),
            directory: None,
            env: vec![("TOD_PROBE".into(), "from-host".into())],
            path_prepend: vec!["/tmp/tod-test-bin".into()],
            files: vec![ContainerFile {
                path: "/tmp/tod-test-bin/claude-agent-acp".into(),
                contents: CONTAINER_FAKE_ACP_AGENT.into(),
                executable: true,
            }],
        };
        // The host binary is never run: the container's own is found on its PATH.
        let mut provider =
            CursorAcpProvider::with_agent_bin(AcpHost::Claude, PathBuf::from("unused"));
        let run = provider
            .send_session_turn(SessionTurn {
                key: "container-1".into(),
                owner_id: "config".into(),
                title: "named but not on this machine".into(),
                cwd: host_dir,
                options: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
                resume_session_id: None,
                opening: None,
                message: "hi".into(),
                images: Vec::new(),
                purpose: crate::provider::SessionPurpose::Chat,
                env: vec![("PATH".into(), r"C:\host\only".into())],
                environment: AgentEnvironment::DevContainer(launch),
            })
            .unwrap();
        let reply = wait_for_reply(&mut provider, run.id);
        let user = info.remote_user.clone().unwrap_or_else(|| "root".into());
        assert_eq!(
            reply,
            format!("cwd={expected_cwd} param={expected_cwd} user={user} probe=from-host")
        );
        assert_eq!(provider.session_id("container-1").as_deref(), Some("container-session"));
    }

    #[test]
    fn container_paths_are_write_roots_on_any_host() {
        let roots = [PathBuf::from("/workspaces/app")];
        assert!(tool_path_allowed("Edit `/workspaces/app/src/main.rs`", &roots));
        assert!(!tool_path_allowed("Edit `/workspaces/other/x`", &roots));
        assert!(!tool_path_allowed("Edit `/workspaces/app/../other/x`", &roots));
        assert!(!tool_path_allowed("Write /workspaces/application/x", &roots));
    }

    #[test]
    fn pick_effort_option_matches_category_and_id() {
        let by_category = json!([
            { "id": "model", "category": "model", "currentValue": "auto" },
            {
                "id": "reasoning",
                "category": "effort",
                "currentValue": "medium",
                "options": [{ "value": "low" }, { "value": "high" }]
            }
        ]);
        let effort = pick_effort_option(Some(&by_category)).expect("effort option");
        assert_eq!(
            effort.get("category").and_then(Value::as_str),
            Some("effort")
        );

        let by_id = json!([{ "id": "thinking-level", "currentValue": "low" }]);
        let thinking = pick_effort_option(Some(&by_id)).expect("thinking id");
        assert_eq!(
            thinking.get("id").and_then(Value::as_str),
            Some("thinking-level")
        );

        assert!(pick_effort_option(Some(&json!([]))).is_none());
    }

    /// The shape `claude-agent-acp` answers `session/new` with.
    #[test]
    fn reported_config_names_the_model_the_agent_runs() {
        let options = json!([
            { "id": "mode", "category": "mode", "currentValue": "default" },
            {
                "id": "model", "category": "model", "currentValue": "sonnet",
                "options": [
                    { "value": "default", "name": "Default (recommended)", "description": "Opus 5.5" },
                    { "value": "sonnet", "name": "Sonnet", "description": "Sonnet 5 · Best for everyday tasks" },
                    { "value": "haiku", "name": "haiku" }
                ]
            },
            {
                "id": "effort", "category": "thought_level", "currentValue": "medium",
                "options": [{ "value": "default", "name": "Default" }, { "value": "medium", "name": "Medium" }]
            }
        ]);
        let (model, effort) = reported_config(Some(&options));
        assert_eq!(model.as_deref(), Some("sonnet (Sonnet 5)"));
        assert_eq!(effort.as_deref(), Some("medium"));

        let model_option = pick_model_option(Some(&options)).unwrap();
        assert_eq!(config_value_label(&model_option, "default"), "default (Opus 5.5)");
        assert_eq!(config_value_label(&model_option, "haiku"), "haiku");
        assert_eq!(config_value_label(&model_option, "gone"), "gone");

        let set = with_current(options, "model", "haiku");
        assert_eq!(reported_config(Some(&set)).0.as_deref(), Some("haiku"));
    }
}
