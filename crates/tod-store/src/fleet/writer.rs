use crate::agent_launch::AgentLaunchOptions;
use crate::fleet::command_log::CommandLog;
use crate::fleet::reconnect_identity::ReconnectIdentity;
use crate::fleet::repos::agent_run::{AgentRunRepo, RUNTIME_STATUS_ACTIVE};
use crate::fleet::repos::agent_session::{AgentSessionRepo, NewAgentSession};
use crate::fleet::repos::node_agent::NodeAgentRepo;
use crate::fleet::repos::node_files::NodeFilesRepo;
use crate::fleet::repos::notification::NotificationRepo;
use crate::fleet::repos::shell::ShellRepo;
use crate::fleet::repos::task::{FleetTask, TaskRepo};
use crate::fleet::schema;
use crate::fleet::undo::{
    capture_inverse_after_delete, capture_inverse_after_restore, capture_inverse_before,
};
use crate::interview::{ACTOR_USER, InterviewCommand};
use crate::outline::OutlineMutation;
use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

/// Default debounce interval for ordinary fleet mutations.
pub const DEBOUNCE_INTERVAL: Duration = Duration::from_secs(2);

/// Fleet-state mutation enqueued to the single async writer.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum FleetMutation {
    // --- Undo: put rows or a file back (`crate::fleet::row_undo`) ---
    /// Put these rows into `table` (replacing rows with the same key) and
    /// remove those keys. Only ever an undo or redo's.
    RestoreRows {
        table: String,
        put: Vec<crate::fleet::row_undo::Row>,
        remove: Vec<crate::fleet::row_undo::Row>,
    },
    /// Write `content` to the file `path`, or remove it when `None`.
    RestoreFile {
        path: String,
        content: Option<String>,
    },
    // --- Task (debounced) ---
    UpdateTaskTitle {
        id: String,
        title: String,
    },
    UpdateTaskNotes {
        id: String,
        notes: Vec<crate::fleet::repos::task::NoteItem>,
    },
    UpdateTaskLifecycle {
        id: String,
        lifecycle: String,
    },
    UpdateTaskRepo {
        id: String,
        repo: Option<String>,
    },
    UpdateTaskBranch {
        id: String,
        branch: Option<String>,
    },
    UpdateTaskTags {
        id: String,
        tags: Vec<String>,
    },
    /// Set the node's one ticket; `None` clears it.
    UpdateTaskTicket {
        id: String,
        ticket: Option<String>,
    },
    UpdateTaskLinkedPrs {
        id: String,
        linked_prs: Vec<String>,
    },
    // --- Task (immediate) ---
    InsertTask {
        task: FleetTask,
    },
    CacheAssignedLinearIssues {
        issues: Vec<crate::linear::CollectionIssue>,
        checked_at: i64,
    },
    CacheLinearIssue(crate::linear::CollectionIssue),
    AcceptLinearIssue {
        issue_id: String,
    },
    DeleteTask {
        id: String,
    },
    // --- Files capability (immediate) ---
    /// The location the node's Files uses (`None` picks none). Branch uses
    /// `UpdateTaskBranch`.
    SetNodeFilesPlace {
        node_id: String,
        place_id: Option<String>,
    },
    /// Store a location (a new one has an empty id): validated, so a bad one
    /// fails the flush with the reason.
    SaveFilesPlace {
        place: crate::fleet::repos::files_place::FilesPlace,
    },
    /// Delete a location; every node that picked it has none afterwards.
    DeleteFilesPlace {
        id: String,
    },
    /// Record the worktree or sandbox made for a node.
    RecordFilesLocation {
        location: crate::fleet::repos::files_location::FilesLocation,
    },
    /// Forget a node's location (it was removed, or is gone).
    DeleteFilesLocation {
        node_id: String,
    },
    /// Where a node's branch was born, per repository ([`crate::branch_starts`]).
    RecordBranchStarts {
        node_id: String,
        branch: String,
        starts: std::collections::BTreeMap<String, String>,
    },
    /// A node's sandbox proxy holds the user's credentials as of `at` (ms).
    MarkFilesCredsSynced {
        node_id: String,
        at: i64,
    },
    /// Something launched from or opened a node's files location at `at` (ms).
    MarkFilesUsed {
        node_id: String,
        at: i64,
    },
    // --- Agent capability (immediate) ---
    /// Platform / model / effort for a node; `None` follows settings.
    UpsertNodeAgent {
        node_id: String,
        platform: Option<String>,
        model: Option<String>,
        effort: Option<String>,
    },
    // --- Agent runs (immediate) ---
    UpdateAgentRunReconnect {
        run_id: String,
        identity: ReconnectIdentity,
    },
    ClearAgentRunReconnect {
        run_id: String,
    },
    UpdateAgentRunRuntimeStatus {
        run_id: String,
        runtime_status: String,
    },
    CreateAgentRun {
        node_id: String,
        run_kind: Option<String>,
        /// Human-readable name, for interactive chat sessions.
        #[serde(default)]
        session_name: Option<String>,
        /// Platform / model / effort the run starts with.
        #[serde(default)]
        launch: Option<AgentLaunchOptions>,
    },
    /// Record the agent-side session id behind an interactive chat run.
    SetAgentRunSessionId {
        run_id: String,
        agent_session_id: String,
    },
    /// Cache a run's transcript once it reaches Done — see
    /// `AgentRunRepo::cache_transcript`.
    CacheAgentRunTranscript {
        run_id: String,
        transcript: String,
        #[serde(default)]
        fingerprint: Option<String>,
    },
    EndAgentRun {
        run_id: String,
    },
    /// An agent session has started (or resumed) — see
    /// `AgentSessionRepo::record`.
    RecordAgentSession(NewAgentSession),
    /// Keep a session's transcript as read from the platform's record.
    CacheAgentSessionTranscript {
        agent_session_id: String,
        platform: String,
        transcript: String,
        #[serde(default)]
        fingerprint: Option<String>,
    },
    DeleteAgentRun {
        run_id: String,
    },
    // --- Notification (immediate) ---
    CreateNotification {
        id: String,
        message: String,
        related_task_id: Option<String>,
        related_run_ids: Vec<String>,
    },
    /// Paired: blocked notification + run **blocked**.
    CreateBlockedNotification {
        id: String,
        message: String,
        related_task_id: Option<String>,
        run_id: String,
    },
    ResolveNotification {
        id: String,
    },
    // --- Shell (immediate) ---
    CreateShellSession {
        id: String,
        node_id: String,
        reconnect: Option<ReconnectIdentity>,
    },
    DismissShellSession {
        id: String,
    },
    ClearShellReconnect {
        id: String,
    },
    // --- Cloud nodes (immediate) ---
    /// The node runs in the cloud (`cloud_nodes`), in the sandbox its Files
    /// location records: the writer reads that name in the same transaction
    /// and fails when the location names none. This is the only app-side
    /// writer of the row's `sandbox` besides [`FleetMutation::RecordFilesLocation`],
    /// which keeps an existing row's copy in step.
    CloudNodeUpsert {
        node: uuid::Uuid,
        user: String,
        accepted_at: i64,
    },
    /// Whose the cloud node is (`cloud_nodes::set_ownership`).
    CloudNodeSetOwnership {
        node: uuid::Uuid,
        ownership: crate::cloud_nodes::Ownership,
    },
    /// The node no longer runs in the cloud.
    CloudNodeRemove {
        node: uuid::Uuid,
    },
    /// The node's sandbox is gone (deleted by the user, or found missing).
    CloudNodeMarkLost {
        node: uuid::Uuid,
        at: i64,
    },
    // --- Activity leases (immediate; `crate::activity`) ---
    /// Something started processing a node.
    ActivityStart {
        id: uuid::Uuid,
        node: uuid::Uuid,
        kind: String,
        owner: String,
        at: i64,
    },
    /// A gate check ran (`crate::check_runs`).
    RecordCheckRun(Box<crate::check_runs::CheckRun>),
    /// Something to show in the node's activity (`crate::node_timeline`).
    RecordTimeline(Box<crate::node_timeline::TimelineEntry>),
    /// A head a node's pull request was seen at (`crate::pr_pushes`), with
    /// the activity note an unreviewed one leaves, written together.
    RecordPrPush {
        push: Box<crate::pr_pushes::PrPush>,
        note: Option<Box<crate::node_timeline::TimelineEntry>>,
    },
    /// A quick-fix attempt started or finished (`crate::quick_fixes`).
    RecordQuickFix(Box<crate::quick_fixes::QuickFix>),
    /// A gate check's result, left out when it reads as the last one did.
    RecordGateTimeline(Box<crate::node_timeline::TimelineEntry>),
    /// A git call that was retried (`crate::git_retries`).
    RecordGitRetry(Box<crate::git_retries::GitRetry>),
    /// The processing is still alive.
    ActivityBeat {
        id: uuid::Uuid,
        at: i64,
    },
    /// The processing ended.
    ActivityEnd {
        id: uuid::Uuid,
    },
    /// The user has seen that processing was lost and moved on.
    ActivityClearLost {
        node: uuid::Uuid,
        at: i64,
    },
    /// The user changed the git identity sandboxes author commits as
    /// (`crate::git_identity`).
    SetGitIdentity {
        name: String,
        email: String,
    },
    // --- Deferrals (immediate; `crate::deferrals`) ---
    /// The user took the node off their list, until `until` (ms) or until
    /// they bring it back.
    DeferNode {
        node: uuid::Uuid,
        until: Option<i64>,
        at: i64,
    },
    /// The node is back on the user's list.
    UndeferNode {
        node: uuid::Uuid,
    },
    // --- Node problems (immediate; `crate::node_problems`) ---
    /// A background job of the node failed: recorded where the node's views show it.
    RecordNodeProblem {
        problem: crate::node_problems::NodeProblem,
    },
    /// The job succeeded (or no longer applies).
    ClearNodeProblem {
        node: uuid::Uuid,
        kind: String,
    },
    /// What a finished agent turn spent (`crate::conversation_usage`).
    RecordTurnUsage(crate::conversation_usage::TurnUsage),
    // --- Outline (tree / lists) ---
    Outline(OutlineMutation),

}

impl FleetMutation {
    pub fn is_immediate(&self) -> bool {
        if let FleetMutation::Outline(m) = self {
            return m.is_immediate();
        }
        matches!(
            self,
            FleetMutation::RestoreRows { .. }
                | FleetMutation::RestoreFile { .. }
                | FleetMutation::DeleteTask { .. }
                | FleetMutation::CacheAssignedLinearIssues { .. }
                | FleetMutation::CacheLinearIssue(_)
                | FleetMutation::AcceptLinearIssue { .. }
                | FleetMutation::SetNodeFilesPlace { .. }
                | FleetMutation::SaveFilesPlace { .. }
                | FleetMutation::DeleteFilesPlace { .. }
                | FleetMutation::RecordFilesLocation { .. }
                | FleetMutation::DeleteFilesLocation { .. }
                | FleetMutation::MarkFilesCredsSynced { .. }
                | FleetMutation::MarkFilesUsed { .. }
                | FleetMutation::RecordBranchStarts { .. }
                | FleetMutation::UpsertNodeAgent { .. }
                | FleetMutation::UpdateAgentRunReconnect { .. }
                | FleetMutation::ClearAgentRunReconnect { .. }
                | FleetMutation::UpdateAgentRunRuntimeStatus { .. }
                | FleetMutation::CreateAgentRun { .. }
                | FleetMutation::SetAgentRunSessionId { .. }
                | FleetMutation::CacheAgentRunTranscript { .. }
                | FleetMutation::RecordAgentSession(_)
                | FleetMutation::CacheAgentSessionTranscript { .. }
                | FleetMutation::EndAgentRun { .. }
                | FleetMutation::DeleteAgentRun { .. }
                | FleetMutation::CreateNotification { .. }
                | FleetMutation::CreateBlockedNotification { .. }
                | FleetMutation::ResolveNotification { .. }
                | FleetMutation::CreateShellSession { .. }
                | FleetMutation::DismissShellSession { .. }
                | FleetMutation::ClearShellReconnect { .. }
                | FleetMutation::CloudNodeUpsert { .. }
                | FleetMutation::CloudNodeSetOwnership { .. }
                | FleetMutation::CloudNodeRemove { .. }
                | FleetMutation::CloudNodeMarkLost { .. }
                | FleetMutation::ActivityStart { .. }
                | FleetMutation::ActivityBeat { .. }
                | FleetMutation::RecordCheckRun(_)
                | FleetMutation::RecordTimeline(_)
                | FleetMutation::RecordPrPush { .. }
                | FleetMutation::RecordQuickFix(_)
                | FleetMutation::RecordGateTimeline(_)
                | FleetMutation::ActivityEnd { .. }
                | FleetMutation::ActivityClearLost { .. }
                | FleetMutation::DeferNode { .. }
                | FleetMutation::UndeferNode { .. }
                | FleetMutation::SetGitIdentity { .. }
                | FleetMutation::RecordNodeProblem { .. }
                | FleetMutation::ClearNodeProblem { .. }
                | FleetMutation::RecordTurnUsage(_)
        )
    }

    fn execute_with_outcome(&self, conn: &Connection, media_root: &Path) -> Result<Option<Uuid>> {
        if let FleetMutation::Outline(mutation) = self {
            return mutation.execute(conn, media_root);
        }
        self.execute_inner(conn, media_root)?;
        Ok(None)
    }

    fn execute_inner(&self, conn: &Connection, _media_root: &Path) -> Result<()> {
        match self {
            FleetMutation::RestoreRows { table, put, remove } => {
                crate::fleet::row_undo::restore(conn, table, put, remove)?;
            }
            FleetMutation::RestoreFile { path, content } => {
                crate::fleet::row_undo::restore_file(path, content)?;
            }
            FleetMutation::UpdateTaskTitle { id, title } => {
                TaskRepo::new(conn).update_title(id, title)?;
            }
            FleetMutation::UpdateTaskNotes { id, notes } => {
                TaskRepo::new(conn).update_notes(id, notes)?;
            }
            FleetMutation::UpdateTaskLifecycle { id, lifecycle } => {
                TaskRepo::new(conn).update_lifecycle(id, lifecycle)?;
            }
            FleetMutation::UpdateTaskRepo { id, repo } => {
                TaskRepo::new(conn).update_repo(id, repo.as_deref())?;
            }
            FleetMutation::UpdateTaskBranch { id, branch } => {
                TaskRepo::new(conn).update_branch(id, branch.as_deref())?;
            }
            FleetMutation::UpdateTaskTags { id, tags } => {
                TaskRepo::new(conn).update_tags(id, tags)?;
                if let Ok(node_id) = uuid::Uuid::parse_str(id) {
                    crate::outline::repos::GeneratorRepo::new(conn)
                        .mark_field_modified(node_id, "tags")?;
                }
            }
            FleetMutation::UpdateTaskTicket { id, ticket } => {
                TaskRepo::new(conn).update_ticket(id, ticket.as_deref())?;
            }
            FleetMutation::UpdateTaskLinkedPrs { id, linked_prs } => {
                TaskRepo::new(conn).update_linked_prs(id, linked_prs)?;
            }
            FleetMutation::InsertTask { task } => {
                TaskRepo::new(conn).insert(task)?;
            }
            FleetMutation::CacheAssignedLinearIssues { issues, checked_at } => {
                crate::linear_collection::cache_assigned(conn, issues, *checked_at)?;
            }
            FleetMutation::CacheLinearIssue(issue) => {
                crate::linear_collection::cache_issue(conn, issue)?;
            }
            FleetMutation::AcceptLinearIssue { issue_id } => {
                crate::linear_collection::accept_issue(conn, issue_id)?;
            }
            FleetMutation::DeleteTask { id } => {
                TaskRepo::new(conn).delete(id)?;
            }
            FleetMutation::SetNodeFilesPlace { node_id, place_id } => {
                NodeFilesRepo::new(conn).set_place(node_id, place_id.as_deref())?;
            }
            FleetMutation::SaveFilesPlace { place } => {
                crate::fleet::repos::files_place::FilesPlaceRepo::new(conn).save(place)?;
            }
            FleetMutation::DeleteFilesPlace { id } => {
                crate::fleet::repos::files_place::FilesPlaceRepo::new(conn).delete(id)?;
            }
            FleetMutation::RecordFilesLocation { location } => {
                crate::fleet::repos::files_location::FilesLocationRepo::new(conn).upsert(location)?;
                // The location is the one record of the node's sandbox; the
                // `cloud_nodes` row (which the orchestrator reads) holds a copy
                // that follows it in the same transaction.
                if let Some(sandbox) = location.sandbox()
                    && let Ok(node) = uuid::Uuid::parse_str(&location.node_id)
                {
                    crate::cloud_nodes::set_sandbox(conn, node, sandbox)?;
                }
            }
            FleetMutation::DeleteFilesLocation { node_id } => {
                crate::fleet::repos::files_location::FilesLocationRepo::new(conn).delete(node_id)?;
            }
            FleetMutation::RecordBranchStarts { node_id, branch, starts } => {
                crate::branch_starts::record(conn, node_id, branch, starts)?;
            }
            FleetMutation::MarkFilesCredsSynced { node_id, at } => {
                crate::fleet::repos::files_location::FilesLocationRepo::new(conn).mark_creds_synced(node_id, *at)?;
            }
            FleetMutation::MarkFilesUsed { node_id, at } => {
                crate::fleet::repos::files_location::FilesLocationRepo::new(conn).mark_used(node_id, *at)?;
            }
            FleetMutation::UpsertNodeAgent {
                node_id,
                platform,
                model,
                effort,
            } => {
                NodeAgentRepo::new(conn).upsert(
                    node_id,
                    platform.as_deref(),
                    model.as_deref(),
                    effort.as_deref(),
                )?;
            }
            FleetMutation::UpdateAgentRunReconnect { run_id, identity } => {
                AgentRunRepo::new(conn).update_reconnect(run_id, *identity)?;
            }
            FleetMutation::ClearAgentRunReconnect { run_id } => {
                AgentRunRepo::new(conn).clear_reconnect(run_id)?;
            }
            FleetMutation::UpdateAgentRunRuntimeStatus {
                run_id,
                runtime_status,
            } => {
                AgentRunRepo::new(conn).update_runtime_status(run_id, runtime_status)?;
            }
            FleetMutation::CreateAgentRun {
                node_id,
                run_kind,
                session_name,
                launch,
            } => {
                let kind = run_kind.as_deref().unwrap_or("auto");
                AgentRunRepo::new(conn).create_named_run(
                    node_id,
                    RUNTIME_STATUS_ACTIVE,
                    kind,
                    session_name.as_deref(),
                    launch.as_ref(),
                )?;
            }
            FleetMutation::SetAgentRunSessionId {
                run_id,
                agent_session_id,
            } => {
                AgentRunRepo::new(conn).set_agent_session_id(run_id, agent_session_id)?;
            }
            FleetMutation::CacheAgentRunTranscript {
                run_id,
                transcript,
                fingerprint,
            } => {
                AgentRunRepo::new(conn).cache_transcript(
                    run_id,
                    transcript,
                    fingerprint.as_deref(),
                )?;
            }
            FleetMutation::RecordAgentSession(session) => {
                AgentSessionRepo::new(conn).record(session)?;
            }
            FleetMutation::CacheAgentSessionTranscript {
                agent_session_id,
                platform,
                transcript,
                fingerprint,
            } => {
                AgentSessionRepo::new(conn).cache_transcript(
                    agent_session_id,
                    platform,
                    transcript,
                    fingerprint.as_deref(),
                )?;
            }
            FleetMutation::EndAgentRun { run_id } => {
                AgentRunRepo::new(conn).end_run(run_id)?;
            }
            FleetMutation::DeleteAgentRun { run_id } => {
                AgentRunRepo::new(conn).delete_run(run_id)?;
            }
            FleetMutation::CreateNotification {
                id,
                message,
                related_task_id,
                related_run_ids,
            } => {
                NotificationRepo::new(conn).create(
                    id,
                    message,
                    related_task_id.as_deref(),
                    related_run_ids,
                )?;
            }
            FleetMutation::CreateBlockedNotification {
                id,
                message,
                related_task_id,
                run_id,
            } => {
                NotificationRepo::new(conn).create_blocked(
                    id,
                    message,
                    related_task_id.as_deref(),
                    run_id,
                )?;
            }
            FleetMutation::ResolveNotification { id } => {
                NotificationRepo::new(conn).resolve(id)?;
            }
            FleetMutation::CreateShellSession {
                id,
                node_id,
                reconnect,
            } => {
                ShellRepo::new(conn).create(id, node_id, *reconnect)?;
            }
            FleetMutation::DismissShellSession { id } => {
                ShellRepo::new(conn).dismiss(id)?;
            }
            FleetMutation::ClearShellReconnect { id } => {
                ShellRepo::new(conn).clear_reconnect(id)?;
            }
            FleetMutation::CloudNodeUpsert { node, user, accepted_at } => {
                let location =
                    crate::fleet::repos::files_location::FilesLocationRepo::new(conn).get(&node.to_string())?;
                let sandbox = location.as_ref().and_then(|l| l.sandbox()).ok_or_else(|| {
                    anyhow::anyhow!(
                        "cannot record node {node} as running in the cloud: its Files location names no sandbox"
                    )
                })?;
                crate::cloud_nodes::upsert(conn, *node, sandbox, user, *accepted_at)?;
            }
            FleetMutation::CloudNodeSetOwnership { node, ownership } => {
                crate::cloud_nodes::set_ownership(conn, *node, ownership)?;
            }
            FleetMutation::CloudNodeRemove { node } => {
                crate::cloud_nodes::remove(conn, *node)?;
            }
            FleetMutation::CloudNodeMarkLost { node, at } => {
                crate::cloud_nodes::mark_lost(conn, *node, *at)?;
            }
            FleetMutation::ActivityStart { id, node, kind, owner, at } => {
                crate::activity::ActivityRepo::new(conn).start(*id, *node, kind, owner, *at)?;
            }
            FleetMutation::RecordCheckRun(run) => {
                crate::check_runs::CheckRunRepo::new(conn).record(run)?;
            }
            FleetMutation::RecordTimeline(entry) => {
                crate::node_timeline::TimelineRepo::new(conn).record(entry)?;
            }
            FleetMutation::RecordPrPush { push, note } => {
                crate::pr_pushes::PrPushRepo::new(conn).record(push)?;
                if let Some(note) = note {
                    crate::node_timeline::TimelineRepo::new(conn).record(note)?;
                }
            }
            FleetMutation::RecordQuickFix(fix) => {
                crate::quick_fixes::upsert(conn, fix)?;
            }
            FleetMutation::RecordGateTimeline(entry) => {
                crate::node_timeline::TimelineRepo::new(conn).record_gate_if_changed(entry)?;
            }
            FleetMutation::RecordGitRetry(retry) => {
                crate::git_retries::GitRetryRepo::new(conn).record(retry)?;
            }
            FleetMutation::ActivityBeat { id, at } => {
                // A lease cleared under its owner is the owner's to notice
                // (`ActivityGuard`), not an error of the writer.
                crate::activity::ActivityRepo::new(conn).beat(*id, *at)?;
            }
            FleetMutation::ActivityEnd { id } => {
                crate::activity::ActivityRepo::new(conn).end(*id)?;
            }
            FleetMutation::ActivityClearLost { node, at } => {
                crate::activity::ActivityRepo::new(conn).clear_lost(*node, *at)?;
            }
            FleetMutation::DeferNode { node, until, at } => {
                crate::deferrals::DeferralRepo::new(conn).set(*node, *until, *at)?;
            }
            FleetMutation::SetGitIdentity { name, email } => {
                crate::git_identity::set(conn, &crate::git_identity::GitIdentity::validated(name, email)?)?;
            }
            FleetMutation::UndeferNode { node } => {
                crate::deferrals::DeferralRepo::new(conn).clear(*node)?;
            }
            FleetMutation::RecordNodeProblem { problem } => {
                crate::node_problems::NodeProblemRepo::new(conn).record(problem)?;
            }
            FleetMutation::ClearNodeProblem { node, kind } => {
                crate::node_problems::NodeProblemRepo::new(conn).clear(*node, kind)?;
            }
            FleetMutation::RecordTurnUsage(turn) => {
                crate::conversation_usage::record(conn, turn)?;
            }
            FleetMutation::Outline(_) => {}
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum FleetWriterError {
    #[error("fleet writer channel closed")]
    Closed,
    #[error("fleet mutations are blocked during storage-root migration")]
    MigrationBlocked,
    #[error(transparent)]
    Write(#[from] anyhow::Error),
}

enum WriterCommand {
    Mutation(FleetMutation),
    MutationSync {
        mutation: FleetMutation,
        actor: String,
        respond: oneshot::Sender<Result<()>>,
    },
    Interview {
        command: InterviewCommand,
        actor: String,
        respond: oneshot::Sender<Result<serde_json::Value>>,
    },
    Flush(oneshot::Sender<Result<()>>),
    Undo {
        inverses: Vec<FleetMutation>,
        reverses: Option<i64>,
        /// A redo: the mutations are recorded as the user's own new actions.
        redo: bool,
        respond: oneshot::Sender<Result<Replay>>,
    },
    SwitchDatabase {
        path: PathBuf,
        respond: oneshot::Sender<Result<()>>,
    },
    Shutdown,
}

/// Where a writer's writes go when it is not this process's own thread: the
/// resident daemon (`tod-agentd`), which owns the store. Defined here so the
/// store does not depend on the daemon crate; the daemon's client implements
/// it. Every method is one blocking request/response.
pub trait RemoteWriter: Send + Sync {
    fn enqueue(&self, actor: &str, mutation: FleetMutation) -> Result<()>;
    fn flush(&self) -> Result<()>;
    fn interview(&self, actor: &str, command: InterviewCommand) -> Result<serde_json::Value>;
    /// Undo the user's most recent undoable change; its label.
    fn undo_last(&self) -> Result<Option<String>>;
    /// Undo back through `entry_id`, labels newest-first.
    fn undo_through(&self, entry_id: Uuid) -> Result<Vec<String>>;
    /// Undo exactly `entry_id`, refused unless it is the newest change; its label.
    fn undo_entry(&self, entry_id: Uuid) -> Result<String>;
    /// Redo the most recently undone change; its label.
    fn redo_last(&self) -> Result<Option<String>>;
    /// Redo exactly `entry_id`, refused unless it was undone most recently; its label.
    fn redo_entry(&self, entry_id: Uuid) -> Result<String>;
    /// Undo (`back`) or redo `entry_id`, or the conflict it meets
    /// ([`crate::fleet::command_log::Conflict`]); with a resolution, carry it out.
    fn step_entry(
        &self,
        entry_id: Uuid,
        back: bool,
        resolution: Option<crate::fleet::command_log::Resolution>,
    ) -> Result<crate::fleet::command_log::StepOutcome>;
    /// Put a change of the user's on the undo stack with its captured inverse.
    fn record_undo(&self, entry: crate::fleet::command_log::CommandEntry) -> Result<()>;
    /// The undo stack, oldest first, then the redo stack.
    fn history(&self) -> Result<Vec<crate::fleet::command_log::EntrySummary>>;
    fn switch_database(&self, path: &Path) -> Result<()>;
    /// A write that does not go through the mutation queue
    /// ([`crate::fleet::maintenance::Maintenance`]); its result.
    fn maintenance(&self, op: crate::fleet::maintenance::Maintenance) -> Result<serde_json::Value>;
}

/// The writer thread that lives in this process.
struct LocalWriter {
    tx: mpsc::UnboundedSender<WriterCommand>,
    runtime: Arc<tokio::runtime::Runtime>,
}

enum Backend {
    Local(LocalWriter),
    Remote(Arc<dyn RemoteWriter>),
}

/// The single async writer, with debounced and immediate flush paths: a
/// thread in this process, or (for the app and `tod-cli`) a client of the
/// daemon that owns the store. The API is the same either way.
pub struct FleetWriter {
    db_path: PathBuf,
    backend: Backend,
    commit_notify: Arc<tokio::sync::Notify>,
    command_log: Arc<Mutex<CommandLog>>,
}

impl FleetWriter {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_debounce(db_path, DEBOUNCE_INTERVAL, CommandLog::shared())
    }

    pub fn open_with_debounce(
        db_path: impl AsRef<Path>,
        debounce: Duration,
        command_log: Arc<Mutex<CommandLog>>,
    ) -> Result<Self> {
        let db_path = db_path.as_ref().to_path_buf();
        let media_root = db_path
            .parent()
            .map(|p| p.join("media"))
            .unwrap_or_else(|| PathBuf::from("media"));
        let _ = std::fs::create_dir_all(&media_root);
        let conn = Arc::new(Mutex::new(schema::open_writer_connection(&db_path)?));
        let (tx, rx) = mpsc::unbounded_channel();
        let commit_notify = Arc::new(tokio::sync::Notify::new());
        let notify = commit_notify.clone();

        let runtime = Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .context("failed to create fleet writer tokio runtime")?,
        );
        let driver = runtime.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let media_for_loop = media_root.clone();
        let log_for_loop = command_log.clone();
        std::thread::spawn(move || {
            let _ = ready_tx.send(());
            driver.block_on(writer_loop(
                conn,
                media_for_loop,
                rx,
                debounce,
                notify,
                log_for_loop,
            ));
        });
        ready_rx
            .recv()
            .context("fleet writer task failed to start")?;

        Ok(Self {
            db_path,
            backend: Backend::Local(LocalWriter { tx, runtime }),
            commit_notify,
            command_log,
        })
    }

    /// A writer whose writes are made by another process. `commit_notify` is
    /// signalled by whoever hears that process's changes.
    pub fn remote(
        db_path: impl AsRef<Path>,
        remote: Arc<dyn RemoteWriter>,
        commit_notify: Arc<tokio::sync::Notify>,
    ) -> Self {
        Self {
            db_path: db_path.as_ref().to_path_buf(),
            backend: Backend::Remote(remote),
            commit_notify,
            command_log: CommandLog::shared(),
        }
    }

    /// The daemon-side writer, when this one is a client of it.
    pub fn remote_backend(&self) -> Option<&Arc<dyn RemoteWriter>> {
        match &self.backend {
            Backend::Remote(remote) => Some(remote),
            Backend::Local(_) => None,
        }
    }

    fn local(&self) -> Result<&LocalWriter, FleetWriterError> {
        match &self.backend {
            Backend::Local(local) => Ok(local),
            Backend::Remote(_) => Err(FleetWriterError::Write(anyhow::anyhow!(
                "this operation needs the store's own writer, not a client of the daemon"
            ))),
        }
    }

    pub fn command_log(&self) -> Arc<Mutex<CommandLog>> {
        self.command_log.clone()
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn enqueue(&self, mutation: FleetMutation) -> Result<(), FleetWriterError> {
        self.enqueue_as(ACTOR_USER, mutation)
    }

    /// Enqueue `mutation`, attributing its interview change-log entries to
    /// `actor`. Debounced mutations are always attributed to the user.
    pub fn enqueue_as(&self, actor: &str, mutation: FleetMutation) -> Result<(), FleetWriterError> {
        if let Backend::Remote(remote) = &self.backend {
            return Ok(remote.enqueue(actor, mutation)?);
        }
        let local = self.local()?;
        if mutation.is_immediate() {
            let (respond, rx) = oneshot::channel();
            local
                .tx
                .send(WriterCommand::MutationSync {
                    mutation,
                    actor: actor.to_string(),
                    respond,
                })
                .map_err(|_| FleetWriterError::Closed)?;
            local
                .runtime
                .block_on(rx)
                .map_err(|_| FleetWriterError::Closed)??;
            return Ok(());
        }
        local
            .tx
            .send(WriterCommand::Mutation(mutation))
            .map_err(|_| FleetWriterError::Closed)?;
        Ok(())
    }

    /// Block until all pending debounced mutations are flushed.
    pub fn flush(&self) -> Result<(), FleetWriterError> {
        if let Backend::Remote(remote) = &self.backend {
            return Ok(remote.flush()?);
        }
        let local = self.local()?;
        let (respond, rx) = oneshot::channel();
        local
            .tx
            .send(WriterCommand::Flush(respond))
            .map_err(|_| FleetWriterError::Closed)?;
        local
            .runtime
            .block_on(rx)
            .map_err(|_| FleetWriterError::Closed)??;
        Ok(())
    }

    /// Run an interview command as `actor` in one transaction and return its result.
    pub fn execute_interview(
        &self,
        actor: &str,
        command: InterviewCommand,
    ) -> Result<serde_json::Value, FleetWriterError> {
        if let Backend::Remote(remote) = &self.backend {
            return Ok(remote.interview(actor, command)?);
        }
        let local = self.local()?;
        let (respond, rx) = oneshot::channel();
        local
            .tx
            .send(WriterCommand::Interview {
                command,
                actor: actor.to_string(),
                respond,
            })
            .map_err(|_| FleetWriterError::Closed)?;
        Ok(local
            .runtime
            .block_on(rx)
            .map_err(|_| FleetWriterError::Closed)??)
    }

    /// Apply a Ctrl+Z entry's inverses in one transaction, after anything
    /// still pending. When the undone mutation recorded action `reverses`,
    /// its outline inverse is recorded as that action's reversal.
    /// Apply an undo entry's inverses as the user (the first outline one
    /// recorded as the reversal of `reverses`), returning what would put
    /// them back: a redo.
    pub fn apply_undo(
        &self,
        inverses: Vec<FleetMutation>,
        reverses: Option<i64>,
    ) -> Result<Replay, FleetWriterError> {
        self.replay(inverses, reverses, false)
    }

    /// Apply a redo entry's mutations as the user's own new actions,
    /// returning what would undo them again.
    pub fn apply_redo(&self, mutations: Vec<FleetMutation>) -> Result<Replay, FleetWriterError> {
        self.replay(mutations, None, true)
    }

    fn replay(
        &self,
        inverses: Vec<FleetMutation>,
        reverses: Option<i64>,
        redo: bool,
    ) -> Result<Replay, FleetWriterError> {
        let local = self.local()?;
        let (respond, rx) = oneshot::channel();
        local
            .tx
            .send(WriterCommand::Undo {
                inverses,
                reverses,
                redo,
                respond,
            })
            .map_err(|_| FleetWriterError::Closed)?;
        Ok(local
            .runtime
            .block_on(rx)
            .map_err(|_| FleetWriterError::Closed)??)
    }

    pub fn commit_notify(&self) -> Arc<tokio::sync::Notify> {
        self.commit_notify.clone()
    }

    /// Block until the writer task finishes processing queued work (including immediate commits).
    pub fn wait_for_idle(&self) -> Result<(), FleetWriterError> {
        self.flush()
    }

    /// Close the current database and open `path` on the writer task.
    pub fn switch_database(&self, path: impl AsRef<Path>) -> Result<(), FleetWriterError> {
        if let Backend::Remote(remote) = &self.backend {
            return Ok(remote.switch_database(path.as_ref())?);
        }
        let local = self.local()?;
        let (respond, rx) = oneshot::channel();
        local
            .tx
            .send(WriterCommand::SwitchDatabase {
                path: path.as_ref().to_path_buf(),
                respond,
            })
            .map_err(|_| FleetWriterError::Closed)?;
        local
            .runtime
            .block_on(rx)
            .map_err(|_| FleetWriterError::Closed)??;
        Ok(())
    }

    /// A cheap handle that queues one mutation without blocking and without
    /// borrowing this writer, for code with no store at hand (the git retry
    /// recorder, `crate::fleet::workdir::set_retry_sink`). It fails once the
    /// writer has shut down.
    pub fn queue_handle(&self) -> Arc<dyn Fn(FleetMutation) -> Result<(), FleetWriterError> + Send + Sync> {
        match &self.backend {
            Backend::Local(local) => {
                let tx = local.tx.clone();
                Arc::new(move |m| tx.send(WriterCommand::Mutation(m)).map_err(|_| FleetWriterError::Closed))
            }
            Backend::Remote(remote) => {
                let remote = remote.clone();
                Arc::new(move |m| Ok(remote.enqueue(ACTOR_USER, m)?))
            }
        }
    }

    pub fn shutdown(self) -> Result<()> {
        self.signal_shutdown();
        Ok(())
    }

    /// Stop the writer thread without consuming this handle (for app shutdown).
    pub fn signal_shutdown(&self) {
        // A client of the daemon leaves the daemon's writer running.
        if let Backend::Local(local) = &self.backend {
            let _ = local.tx.send(WriterCommand::Shutdown);
        }
    }

    /// Simulate abrupt process exit without flushing debounced mutations (verification only).
    #[cfg(test)]
    pub fn abandon_without_flush(self) {
        if let Backend::Local(LocalWriter { tx, runtime }) = self.backend {
            std::mem::forget(tx);
            std::mem::forget(runtime);
        }
    }
}

async fn writer_loop(
    conn: Arc<Mutex<Connection>>,
    media_root: PathBuf,
    mut rx: mpsc::UnboundedReceiver<WriterCommand>,
    debounce: Duration,
    commit_notify: Arc<tokio::sync::Notify>,
    command_log: Arc<Mutex<CommandLog>>,
) {
    let mut pending: Vec<FleetMutation> = Vec::new();
    let mut debounce_deadline: Option<tokio::time::Instant> = None;

    loop {
        let sleep = debounce_deadline.map(tokio::time::sleep_until);
        tokio::select! {
            cmd = rx.recv() => {
                match cmd {
                    Some(WriterCommand::Mutation(mutation)) => {
                        pending.push(mutation);
                        debounce_deadline = Some(tokio::time::Instant::now() + debounce);
                    }
                    Some(WriterCommand::Interview { command, actor, respond }) => {
                        let result = run_interview(&conn, &media_root, &actor, &command, &command_log);
                        let committed = result.is_ok();
                        let _ = respond.send(result);
                        if committed {
                            commit_notify.notify_waiters();
                        }
                    }
                    Some(WriterCommand::MutationSync { mutation, actor, respond }) => {
                        let result = flush_batch(
                            &conn,
                            &media_root,
                            std::slice::from_ref(&mutation),
                            &actor,
                            &command_log,
                        )
                        .map_err(Into::into);
                        let committed = result.is_ok();
                        let _ = respond.send(result);
                        if committed {
                            commit_notify.notify_waiters();
                        }
                    }
                    Some(WriterCommand::Flush(respond)) => {
                        let had_pending = !pending.is_empty();
                        let result = if had_pending {
                            let batch = std::mem::take(&mut pending);
                            debounce_deadline = None;
                            flush_batch(&conn, &media_root, &batch, ACTOR_USER, &command_log).map_err(Into::into)
                        } else {
                            Ok(())
                        };
                        let committed = result.is_ok() && had_pending;
                        let _ = respond.send(result);
                        if committed {
                            commit_notify.notify_waiters();
                        }
                    }
                    Some(WriterCommand::Undo { inverses, reverses, redo, respond }) => {
                        let batch = std::mem::take(&mut pending);
                        debounce_deadline = None;
                        let result = flush_batch(&conn, &media_root, &batch, ACTOR_USER, &command_log)
                            .and_then(|()| run_undo(&conn, &media_root, &inverses, reverses, redo));
                        let committed = result.is_ok();
                        let _ = respond.send(result);
                        if committed {
                            commit_notify.notify_waiters();
                        }
                    }
                    Some(WriterCommand::SwitchDatabase { path, respond }) => {
                        if !pending.is_empty() {
                            let batch = std::mem::take(&mut pending);
                            debounce_deadline = None;
                            if let Err(err) = flush_batch(&conn, &media_root, &batch, ACTOR_USER, &command_log) {
                                let _ = respond.send(Err(err));
                                continue;
                            }
                            commit_notify.notify_waiters();
                        }
                        let result = (|| {
                            let mut guard = conn.lock().expect("fleet writer connection mutex");
                            *guard = schema::open_writer_connection(&path)?;
                            Ok(())
                        })();
                        let ok = result.is_ok();
                        let _ = respond.send(result);
                        if ok {
                            commit_notify.notify_waiters();
                        }
                    }
                    Some(WriterCommand::Shutdown) | None => {
                        if !pending.is_empty() {
                            let _ = flush_batch(&conn, &media_root, &pending, ACTOR_USER, &command_log);
                        }
                        break;
                    }
                }
            }
            _ = async {
                if let Some(s) = sleep {
                    s.await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                if !pending.is_empty() {
                    let batch = std::mem::take(&mut pending);
                    debounce_deadline = None;
                    if let Err(err) = flush_batch(&conn, &media_root, &batch, ACTOR_USER, &command_log) {
                        tracing::error!("fleet debounced write failed: {err:#}");
                    } else {
                        commit_notify.notify_waiters();
                    }
                }
            }
        }
    }
}

/// [`flush_batch_inner`], and when the write fails, every git retry record in
/// the batch is reported lost (`crate::git_retries::record_failed`): the
/// debounced write has no caller to return the error to.
fn flush_batch(
    conn: &Arc<Mutex<Connection>>,
    media_root: &Path,
    batch: &[FleetMutation],
    actor: &str,
    command_log: &Arc<Mutex<CommandLog>>,
) -> Result<()> {
    let result = flush_batch_inner(conn, media_root, batch, actor, command_log);
    if let Err(err) = &result {
        for mutation in batch {
            if let FleetMutation::RecordGitRetry(retry) = mutation {
                crate::git_retries::record_failed(retry, &format!("the write failed: {err:#}"));
            }
        }
    }
    result
}

fn flush_batch_inner(
    conn: &Arc<Mutex<Connection>>,
    media_root: &Path,
    batch: &[FleetMutation],
    actor: &str,
    command_log: &Arc<Mutex<CommandLog>>,
) -> Result<()> {
    let guard = conn.lock().expect("fleet writer connection mutex");
    for mutation in batch {
        // A create gets its id now, so the undo entry and the action row
        // name the item the mutation makes.
        let normalized;
        let mutation = match mutation {
            FleetMutation::Outline(m) => {
                normalized = FleetMutation::Outline(crate::conversation::normalize(m.clone()));
                &normalized
            }
            other => other,
        };
        let suppressed = command_log
            .lock()
            .expect("command log mutex")
            .is_suppressed();
        let pre_undo = if suppressed {
            None
        } else {
            capture_inverse_before(&guard, mutation)?
        };
        // A write that is rows in tables is undone by what it changed.
        let tracked = match (suppressed || actor != ACTOR_USER, crate::fleet::row_undo::tracked_mutation(mutation)) {
            (false, Some(tracked)) => {
                let before = crate::fleet::row_undo::snapshot(&guard, tracked.tables)?;
                Some((tracked, before))
            }
            _ => None,
        };
        let delete_root = match mutation {
            FleetMutation::Outline(crate::outline::OutlineMutation::DeleteNode { node_id }) => {
                Some(*node_id)
            }
            _ => None,
        };
        let restore_root = match mutation {
            FleetMutation::Outline(crate::outline::OutlineMutation::RestoreNodeSubtree {
                root_node_id,
                ..
            }) => Some(*root_node_id),
            _ => None,
        };
        let tx = guard.unchecked_transaction()?;
        set_actor(&guard, actor)?;
        let applied = match mutation {
            FleetMutation::Outline(m) => {
                crate::conversation::record_direct(&guard, actor, m, media_root)?
            }
            other => crate::conversation::Applied {
                archive_id: other.execute_with_outcome(&guard, media_root)?,
                action_id: None,
            },
        };
        set_actor(&guard, ACTOR_USER)?;
        tx.commit()?;
        // Ctrl+Z undoes what the user did, never an agent's work.
        if suppressed || actor != ACTOR_USER {
            continue;
        }
        let entry = if let Some(entry) = pre_undo {
            Some(entry)
        } else if let Some((tracked, before)) = tracked {
            let after = crate::fleet::row_undo::snapshot(&guard, tracked.tables)?;
            crate::fleet::row_undo::entry(tracked, &before, &after)
        } else if let (Some(archive_id), Some(root_id)) = (applied.archive_id, delete_root) {
            capture_inverse_after_delete(&guard, archive_id, root_id)?
        } else if let Some(root_id) = restore_root {
            capture_inverse_after_restore(&guard, root_id)?
        } else {
            None
        };
        if let Some(mut entry) = entry {
            entry.action_id = applied.action_id;
            command_log.lock().expect("command log mutex").push_entry(entry);
        }
    }
    Ok(())
}

/// What applying an undo or redo entry did: the mutations that put it back
/// (`None` when one of them could not be captured, so it cannot be put back),
/// and the action row a redo recorded.
#[derive(Debug, Clone, Default)]
pub struct Replay {
    pub inverses: Option<Vec<FleetMutation>>,
    pub action_id: Option<i64>,
}

/// Apply one Ctrl+Z entry's mutations as the user, in one transaction,
/// capturing the inverse of each first (as a user's edit is captured) so the
/// step can be put back. An undo records its first outline mutation as the
/// reversal of `reverses`; a redo records its outline mutations as the user's
/// own new actions.
fn run_undo(
    conn: &Arc<Mutex<Connection>>,
    media_root: &Path,
    mutations: &[FleetMutation],
    mut reverses: Option<i64>,
    redo: bool,
) -> Result<Replay> {
    let guard = conn.lock().expect("fleet writer connection mutex");
    let tx = guard.unchecked_transaction()?;
    // The inverses of each mutation, in the order they were applied.
    let mut captured: Option<Vec<Vec<FleetMutation>>> = Some(Vec::new());
    let mut action_id = None;
    for mutation in mutations {
        // A create gets its id now, as a user's edit does in `flush_batch`.
        let normalized;
        let mutation = match mutation {
            FleetMutation::Outline(m) => {
                normalized = FleetMutation::Outline(crate::conversation::normalize(m.clone()));
                &normalized
            }
            other => other,
        };
        let pre = capture_inverse_before(&guard, mutation)?;
        let applied = match (mutation, reverses) {
            (FleetMutation::Outline(m), Some(original)) => {
                reverses = None;
                crate::conversation::record_undo(&guard, original, m, media_root)?
            }
            (FleetMutation::Outline(m), None) if redo => {
                crate::conversation::record_direct(&guard, ACTOR_USER, m, media_root)?
            }
            _ => crate::conversation::Applied {
                archive_id: mutation.execute_with_outcome(&guard, media_root)?,
                action_id: None,
            },
        };
        if redo {
            action_id = action_id.or(applied.action_id);
        }
        let entry = match (pre, mutation) {
            (Some(entry), _) => Some(entry),
            (None, FleetMutation::Outline(crate::outline::OutlineMutation::DeleteNode { node_id })) => {
                match applied.archive_id {
                    Some(archive_id) => capture_inverse_after_delete(&guard, archive_id, *node_id)?,
                    None => None,
                }
            }
            (
                None,
                FleetMutation::Outline(crate::outline::OutlineMutation::RestoreNodeSubtree {
                    root_node_id, ..
                }),
            ) => capture_inverse_after_restore(&guard, *root_node_id)?,
            _ => None,
        };
        match (entry, captured.as_mut()) {
            (Some(entry), Some(all)) => all.push(entry.inverses),
            _ => captured = None,
        }
    }
    tx.commit()?;
    // Putting the step back undoes its mutations newest first.
    let inverses = captured.map(|all| all.into_iter().rev().flatten().collect());
    Ok(Replay { inverses, action_id })
}

/// Record who is writing, for the interview change-log triggers. Always
/// reset to the user before the transaction commits.
fn set_actor(conn: &Connection, actor: &str) -> Result<()> {
    conn.execute(
        "UPDATE interview_actor SET actor = ?1 WHERE id = 1",
        [actor],
    )?;
    Ok(())
}

fn run_interview(
    conn: &Arc<Mutex<Connection>>,
    media_root: &Path,
    actor: &str,
    command: &InterviewCommand,
    command_log: &Arc<Mutex<CommandLog>>,
) -> Result<serde_json::Value> {
    if actor == ACTOR_USER
        && let InterviewCommand::Outline { mutation } = command
    {
        return run_user_outline(conn, media_root, mutation, command_log);
    }
    if actor == ACTOR_USER
        && let InterviewCommand::OutlineSteps { label, mutations } = command
    {
        return run_user_steps(conn, media_root, label, mutations, command_log);
    }
    let guard = conn.lock().expect("fleet writer connection mutex");
    // The user's own writes of rows (relationships, settings, notices, workflow
    // runs) are undone by what they changed.
    let tracked = if actor == ACTOR_USER && !command_log.lock().expect("command log mutex").is_suppressed() {
        match crate::fleet::row_undo::tracked_command(command) {
            Some(tracked) => {
                let before = crate::fleet::row_undo::snapshot(&guard, tracked.tables)?;
                Some((tracked, before))
            }
            None => None,
        }
    } else {
        None
    };
    let tx = guard.unchecked_transaction()?;
    set_actor(&guard, actor)?;
    let value = crate::interview::execute(&guard, media_root, actor, command)?;
    set_actor(&guard, ACTOR_USER)?;
    tx.commit()?;
    if let Some((tracked, before)) = tracked {
        let after = crate::fleet::row_undo::snapshot(&guard, tracked.tables)?;
        if let Some(entry) = crate::fleet::row_undo::entry(tracked, &before, &after) {
            command_log.lock().expect("command log mutex").push_entry(entry);
        }
    }
    Ok(value)
}

/// The user's own outline write through the interview path (the ZGX
/// inspector's, `tod-cli` run by a person): applied as `interview::execute`
/// applies it, and put on the undo stack as a queued write of the user's is,
/// so ⌘Z reaches it wherever it was made.
fn run_user_outline(
    conn: &Arc<Mutex<Connection>>,
    media_root: &Path,
    mutation: &OutlineMutation,
    command_log: &Arc<Mutex<CommandLog>>,
) -> Result<serde_json::Value> {
    let guard = conn.lock().expect("fleet writer connection mutex");
    let mutation = crate::conversation::normalize(mutation.clone());
    let fleet = FleetMutation::Outline(mutation.clone());
    let suppressed = command_log.lock().expect("command log mutex").is_suppressed();
    let pre = if suppressed { None } else { capture_inverse_before(&guard, &fleet)? };
    let tx = guard.unchecked_transaction()?;
    set_actor(&guard, ACTOR_USER)?;
    let applied = crate::conversation::record_direct(&guard, ACTOR_USER, &mutation, media_root)?;
    tx.commit()?;
    if suppressed {
        return Ok(serde_json::json!({}));
    }
    let entry = match (pre, &mutation) {
        (Some(entry), _) => Some(entry),
        (None, OutlineMutation::DeleteNode { node_id }) => match applied.archive_id {
            Some(archive_id) => capture_inverse_after_delete(&guard, archive_id, *node_id)?,
            None => None,
        },
        (None, OutlineMutation::RestoreNodeSubtree { root_node_id, .. }) => {
            capture_inverse_after_restore(&guard, *root_node_id)?
        }
        _ => None,
    };
    if let Some(mut entry) = entry {
        entry.action_id = applied.action_id;
        command_log.lock().expect("command log mutex").push_entry(entry);
    }
    Ok(serde_json::json!({}))
}

/// [`InterviewCommand::OutlineSteps`]: every write in one transaction, and one
/// undo entry that puts them all back, newest first.
fn run_user_steps(
    conn: &Arc<Mutex<Connection>>,
    media_root: &Path,
    label: &str,
    mutations: &[OutlineMutation],
    command_log: &Arc<Mutex<CommandLog>>,
) -> Result<serde_json::Value> {
    let guard = conn.lock().expect("fleet writer connection mutex");
    let suppressed = command_log.lock().expect("command log mutex").is_suppressed();
    let tx = guard.unchecked_transaction()?;
    set_actor(&guard, ACTOR_USER)?;
    let mut captured: Vec<crate::fleet::command_log::CommandEntry> = Vec::new();
    for mutation in mutations {
        let mutation = crate::conversation::normalize(mutation.clone());
        let pre = if suppressed {
            None
        } else {
            capture_inverse_before(&guard, &FleetMutation::Outline(mutation.clone()))?
        };
        let applied = crate::conversation::record_direct(&guard, ACTOR_USER, &mutation, media_root)?;
        if let Some(mut entry) = pre {
            entry.action_id = applied.action_id;
            captured.push(entry);
        }
    }
    tx.commit()?;
    // The last write is undone first, so the step is its reversal.
    if let Some(mut step) = captured.pop() {
        step.label = label.to_string();
        step.inverses.extend(captured.into_iter().rev().flat_map(|entry| entry.inverses));
        command_log.lock().expect("command log mutex").push_entry(step);
    }
    Ok(serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::command_log::CommandLog;
    use crate::fleet::repos::task::FleetTask;
    use rusqlite::OptionalExtension;
    use std::fs;
    use std::thread;
    use std::time::Duration;

    fn temp_writer(debounce_ms: u64) -> (std::path::PathBuf, FleetWriter) {
        let dir = tod_test_util::scratch_dir(format!("tod-fleet-writer-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tod.db");
        let writer = FleetWriter::open_with_debounce(
            &path,
            Duration::from_millis(debounce_ms),
            CommandLog::shared(),
        )
        .unwrap();
        (dir, writer)
    }

    fn task_title(conn: &Connection, id: &str) -> Option<String> {
        conn.query_row(
            "SELECT title FROM nodes WHERE id = ?1",
            [uuid_to_blob_for_id(id)],
            |row| row.get(0),
        )
        .optional()
        .unwrap()
    }

    fn uuid_to_blob_for_id(id: &str) -> Vec<u8> {
        uuid::Uuid::parse_str(id)
            .map(|u| u.as_bytes().to_vec())
            .unwrap_or_default()
    }

    #[test]
    fn immediate_mutation_persists_without_debounce() {
        let (dir, writer) = temp_writer(500);
        let id = uuid::Uuid::new_v4().to_string();
        writer
            .enqueue(FleetMutation::InsertTask {
                task: FleetTask::new(&id, "ToDelete", "to-delete"),
            })
            .unwrap();
        writer.wait_for_idle().unwrap();
        writer
            .enqueue(FleetMutation::DeleteTask { id: id.clone() })
            .unwrap();
        writer.wait_for_idle().unwrap();

        let conn = schema::open_read_connection(writer.db_path()).unwrap();
        assert_eq!(task_title(&conn, &id), None);
        writer.shutdown().unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn debounced_mutation_waits_for_flush() {
        // Far longer than any stall under a loaded test run: with 200 ms the
        // auto-flush sometimes landed before the "not yet written" check.
        // The auto-flush itself is `debounced_auto_flush_after_interval`'s.
        let (dir, writer) = temp_writer(60_000);
        let id = uuid::Uuid::new_v4().to_string();
        writer
            .enqueue(FleetMutation::InsertTask {
                task: FleetTask::new(&id, "Debounced", "debounced"),
            })
            .unwrap();

        thread::sleep(Duration::from_millis(50));
        let conn = schema::open_read_connection(writer.db_path()).unwrap();
        assert_eq!(task_title(&conn, &id), None);

        writer.flush().unwrap();
        let conn = schema::open_read_connection(writer.db_path()).unwrap();
        assert_eq!(task_title(&conn, &id).as_deref(), Some("Debounced"));

        writer
            .enqueue(FleetMutation::UpdateTaskTitle {
                id: id.clone(),
                title: "Updated".into(),
            })
            .unwrap();
        thread::sleep(Duration::from_millis(50));
        let conn = schema::open_read_connection(writer.db_path()).unwrap();
        assert_eq!(task_title(&conn, &id).as_deref(), Some("Debounced"));

        writer.flush().unwrap();
        let conn = schema::open_read_connection(writer.db_path()).unwrap();
        assert_eq!(task_title(&conn, &id).as_deref(), Some("Updated"));

        writer.shutdown().unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn debounced_auto_flush_after_interval() {
        let (dir, writer) = temp_writer(100);
        let id = uuid::Uuid::new_v4().to_string();
        writer
            .enqueue(FleetMutation::InsertTask {
                task: FleetTask::new(&id, "Auto", "auto"),
            })
            .unwrap();

        thread::sleep(Duration::from_millis(400));
        let conn = schema::open_read_connection(writer.db_path()).unwrap();
        assert_eq!(task_title(&conn, &id).as_deref(), Some("Auto"));

        writer.shutdown().unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn mutation_immediate_classification() {
        assert!(FleetMutation::DeleteTask { id: "x".into() }.is_immediate());
        assert!(FleetMutation::EndAgentRun { run_id: "r".into() }.is_immediate());
        assert!(
            !FleetMutation::UpdateTaskTitle {
                id: "x".into(),
                title: "t".into(),
            }
            .is_immediate()
        );
    }
}
