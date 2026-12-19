//! Public facade wiring writer, projection, lock, launch, migration, and runtime hooks.

use crate::agent_traffic::SharedAgentTrafficLog;
use crate::fleet::command_log::{CommandEntry, CommandLog, Resolution, StepOutcome};
use crate::fleet::launch::{FleetLaunch, FleetLaunchError, UpgradeBackup};
use crate::fleet::lock::{FleetLock, FleetLockError};
use crate::fleet::migration::{
    FleetMigrationError, HeldWrites, HeldWritesApplyResult, MigrationMode, StorageMigration,
    recover_incomplete_storage_migration,
};
use crate::fleet::node_actions::{
    ResolvedAgent, ResolvedFiles, capability_sources_for_list, resolve_agent_for_node,
    resolve_files_for_node,
};
use crate::fleet::notices::FleetNoticeHooks;
use crate::fleet::paths::FleetPaths;
use crate::fleet::projection::FleetProjection;
use crate::fleet::reattach;
use crate::fleet::repos::agent_run::{AgentRun, AgentRunRepo, RUNTIME_STATUS_ACTIVE};
use crate::fleet::repos::agent_session::{AgentSession, AgentSessionRepo};
use crate::fleet::repos::shell::{ShellRepo, ShellSession};
use crate::fleet::repos::task::{FleetTask, TaskRepo};
use crate::fleet::runtime::{GuestLivenessCheck, NoopGuestLiveness};
use crate::fleet::writer::{FleetMutation, FleetWriter, FleetWriterError};
use crate::outline::OutlineMutation;
use crate::outline::PlanStep;
use crate::outline::repos::gate::{GateCriterion, GateRepo, NodeGateEvaluation};
use crate::outline::repos::node::NodeRepo;
use crate::outline::repos::obligations::{NodeObligation, ObligationCounts, ObligationRepo};
use crate::outline::repos::plan_steps::PlanStepRepo;
use crate::outline::repos::{
    GeneratorConfig, GeneratorRepo, ListRepo, ManagedNodeLink, tree::TreeLoader,
};
use crate::outline::types::Capability;
use crate::outline::types::{FlatNodeRow, OutlineList};
use anyhow::Result;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// App-held handle for fleet persistence (writer + projection + lock + runtime state).
pub struct FleetStore {
    paths: FleetPaths,
    /// Held by the store that owns the database: the daemon, or a process
    /// with no daemon. A client of the daemon holds none.
    _lock: Option<FleetLock>,
    writer: FleetWriter,
    command_log: Arc<Mutex<crate::fleet::command_log::CommandLog>>,
    projection: Arc<Mutex<FleetProjection>>,
    change_tx: broadcast::Sender<()>,
    notices: FleetNoticeHooks,
    migration: Option<StorageMigration>,
    traffic_log: Option<SharedAgentTrafficLog>,
    background_shutdown: Arc<AtomicBool>,
    /// Maintenance the open skipped (a vacuum refused for lack of disk), each with its full message.
    maintenance_refusals: Vec<String>,
}

impl Drop for FleetStore {
    fn drop(&mut self) {
        self.background_shutdown.store(true, Ordering::Relaxed);
        if let Err(err) = self.flush_on_quit() {
            tracing::error!("fleet flush on quit failed: {err:#}");
        }
        self.writer.signal_shutdown();
        self.writer.commit_notify().notify_waiters();
    }
}

/// Counts the git calls this process retries through `writer`
/// (`crate::git_retries`). Queueing never blocks the git call. A record that
/// cannot be queued, or that the writer later fails to write
/// (`crate::git_retries::record_failed`), leaves the git call alone, whose
/// outcome stands on its own; it is counted, logged, and put on the node as a
/// problem its views show.
fn install_git_retry_sink(writer: &FleetWriter) {
    let queue = writer.queue_handle();
    let problem_queue = queue.clone();
    crate::git_retries::set_failure_hook(Arc::new(move |retry, why| {
        let Some(node) = retry.node_id else { return };
        let message = format!("tod could not count the retries of git {} in {}: {why}", retry.op, retry.workdir);
        // The one write that is allowed to fail unreported: it is the report
        // of a failed write, which `record_failed` has already counted and
        // logged, and the same queue that failed may fail again.
        let _ = problem_queue(FleetMutation::RecordNodeProblem {
            problem: crate::node_problems::NodeProblem::new(
                node,
                crate::node_problems::KIND_GIT_RETRY_RECORD,
                message,
                crate::outline::uuid_blob::now_ms(),
            ),
        });
    }));
    tod_sandbox::git_retry::set_sink(Arc::new(move |retried| {
        let retry = crate::git_retries::GitRetry::from_retried(retried);
        if let Err(e) = queue(FleetMutation::RecordGitRetry(Box::new(retry.clone()))) {
            crate::git_retries::record_failed(&retry, &format!("it could not be queued: {e}"));
        }
        Ok(())
    }));
}

impl FleetStore {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, FleetLaunchError> {
        Self::open_with_guest_liveness(root, &NoopGuestLiveness)
    }

    /// Open the fleet store and run launch-time reattach with the given guest-liveness implementation.
    ///
    /// Reattach walks every agent/shell with a recorded reconnect identity and checks whether its
    /// process is still alive, which can involve OS process-liveness probes per row. That's cheap
    /// when the fleet is small but is unbounded work in the general case, so callers that need the
    /// window on screen as fast as possible (the GUI) should use [`Self::open_without_reattach`]
    /// and call [`Self::run_launch_hooks`] afterward on a background thread instead.
    pub fn open_with_guest_liveness(
        root: impl AsRef<Path>,
        guest: &dyn GuestLivenessCheck,
    ) -> Result<Self, FleetLaunchError> {
        let store = Self::open_without_reattach(root)?;
        store.run_launch_hooks(guest)?;
        Ok(store)
    }

    /// [`Self::open`] for a replica the apps seed again (the cloud
    /// orchestrator's per-user databases): a format upgrade makes no
    /// pre-upgrade backup of it ([`UpgradeBackup::Replica`]).
    pub fn open_replica(root: impl AsRef<Path>) -> Result<Self, FleetLaunchError> {
        let store = Self::open_inner(root, true, UpgradeBackup::Replica)?;
        store.run_launch_hooks(&NoopGuestLiveness)?;
        Ok(store)
    }

    /// Open the fleet store without running launch-time reattach or the legacy-interview
    /// migration check. The store is immediately usable (reads/writes work normally); the caller
    /// is responsible for calling [`Self::run_launch_hooks`] at some point afterward so stale
    /// agent/shell runtime status eventually gets reconciled.
    pub fn open_without_reattach(root: impl AsRef<Path>) -> Result<Self, FleetLaunchError> {
        Self::open_inner(root, true, UpgradeBackup::Required)
    }

    /// Open without the thread that reloads the read projection after each
    /// commit. For tests that only write and read the database directly: the
    /// reload rebuilds the whole projection every time, which dominates them.
    #[cfg(test)]
    pub(crate) fn open_without_reload(root: impl AsRef<Path>) -> Result<Self, FleetLaunchError> {
        let store = Self::open_inner(root, false, UpgradeBackup::Required)?;
        store.run_launch_hooks(&NoopGuestLiveness)?;
        Ok(store)
    }

    fn open_inner(root: impl AsRef<Path>, reload: bool, backup: UpgradeBackup) -> Result<Self, FleetLaunchError> {
        Self::open_inner_with(root, reload, backup, &|p| fs2::available_space(p))
    }

    /// [`Self::open_inner`] with the free-space reading given (tests simulate a short disk).
    fn open_inner_with(
        root: impl AsRef<Path>,
        reload: bool,
        backup: UpgradeBackup,
        available: &dyn Fn(&Path) -> std::io::Result<u64>,
    ) -> Result<Self, FleetLaunchError> {
        let paths = FleetPaths::new(root)?;
        // The lock comes first: recovery and migrations write, and only the
        // one store that owns the database may.
        let lock = FleetLock::try_acquire(paths.root()).map_err(map_lock_error)?;
        recover_incomplete_storage_migration(&paths).map_err(FleetLaunchError::Other)?;
        FleetLaunch::prepare_with(&paths, backup)?;
        // Rows deleted earlier (a pruned sync outbox) left the file large;
        // this owner has the database to itself until the writer opens it.
        // A disk with no room for the vacuum's copy skips it: the store must
        // still open on a low disk. The refusal is logged in full and kept
        // (`maintenance_refusals`); a vacuum that ran and failed still fails the open.
        let mut maintenance_refusals = Vec::new();
        match crate::fleet::schema::reclaim_free_space_with(
            paths.db(),
            crate::fleet::schema::RECLAIM_THRESHOLD_BYTES,
            available,
        ) {
            Ok(_) => {}
            Err(err) => match err.downcast_ref::<crate::fleet::schema::VacuumRefused>() {
                Some(refused) => {
                    tracing::error!("{refused}");
                    maintenance_refusals.push(refused.to_string());
                }
                None => return Err(FleetLaunchError::Other(err)),
            },
        }
        // One app per data root: its cloud sandboxes are this root's.
        crate::fleet::sandbox::set_data_root(paths.root());
        let command_log = CommandLog::shared();
        let writer = FleetWriter::open_with_debounce(
            paths.db(),
            crate::fleet::writer::DEBOUNCE_INTERVAL,
            command_log.clone(),
        )
        .map_err(FleetLaunchError::Other)?;
        let projection = Arc::new(Mutex::new(
            FleetProjection::open(paths.db()).map_err(FleetLaunchError::Other)?,
        ));
        let change_tx = projection.lock().expect("fleet projection mutex").change_sender();
        let background_shutdown = Arc::new(AtomicBool::new(false));
        install_git_retry_sink(&writer);
        if reload {
            crate::fleet::projection::spawn_commit_reloader(
                projection.clone(),
                writer.commit_notify(),
                background_shutdown.clone(),
            );
        }

        Ok(Self {
            paths,
            _lock: Some(lock),
            writer,
            command_log,
            projection,
            change_tx,
            notices: FleetNoticeHooks::new(),
            migration: None,
            traffic_log: None,
            background_shutdown,
            maintenance_refusals,
        })
    }

    /// Maintenance this open skipped, each with its full message (a vacuum
    /// refused for lack of disk). Empty when nothing was skipped.
    pub fn maintenance_refusals(&self) -> &[String] {
        &self.maintenance_refusals
    }

    /// Open the store as a client of the daemon that owns it: reads come from
    /// this process's read-only projection, writes go to `remote`, and
    /// `commit_notify` is signalled when the daemon reports a change. Takes no
    /// lock and runs no migration; the daemon did both.
    pub fn open_client(
        root: impl AsRef<Path>,
        remote: Arc<dyn crate::fleet::writer::RemoteWriter>,
        commit_notify: Arc<tokio::sync::Notify>,
    ) -> Result<Self, FleetLaunchError> {
        let paths = FleetPaths::new(root)?;
        crate::fleet::sandbox::set_data_root(paths.root());
        let writer = FleetWriter::remote(paths.db(), remote, commit_notify.clone());
        let projection = Arc::new(Mutex::new(
            FleetProjection::open(paths.db()).map_err(FleetLaunchError::Other)?,
        ));
        let change_tx = projection.lock().expect("fleet projection mutex").change_sender();
        let background_shutdown = Arc::new(AtomicBool::new(false));
        install_git_retry_sink(&writer);
        crate::fleet::projection::spawn_commit_reloader(
            projection.clone(),
            commit_notify,
            background_shutdown.clone(),
        );
        Ok(Self {
            paths,
            _lock: None,
            command_log: writer.command_log(),
            writer,
            projection,
            change_tx,
            notices: FleetNoticeHooks::new(),
            migration: None,
            traffic_log: None,
            background_shutdown,
            maintenance_refusals: Vec::new(),
        })
    }

    /// Whether the daemon owns this store's database.
    pub fn is_client(&self) -> bool {
        self.writer.remote_backend().is_some()
    }

    /// Run launch-time reattach (stale agent/shell liveness reconciliation). Safe to call from a background thread after the store
    /// is already in use — it only enqueues writes through the normal writer and reloads the
    /// projection, both of which are already safe for concurrent readers.
    pub fn run_launch_hooks(&self, guest: &dyn GuestLivenessCheck) -> Result<(), FleetLaunchError> {
        // The daemon reconciled runtime state when it opened the store.
        if self.is_client() {
            return Ok(());
        }
        self.run_reattach(guest)?;
        Ok(())
    }

    fn run_reattach(&self, guest: &dyn GuestLivenessCheck) -> Result<(), FleetLaunchError> {
        let projection = self.projection.lock().expect("fleet projection mutex");
        let conn = projection.connection();
        reattach::reattach_on_launch(&conn, &self.writer, guest, reconnect_identity::verify)
            .map_err(FleetLaunchError::Other)?;
        reattach::clear_missing_worktrees(&conn, &self.writer, &self.notices)
            .map_err(FleetLaunchError::Other)?;
        drop(conn);
        drop(projection);
        self.projection
            .lock()
            .expect("fleet projection mutex")
            .reload()
            .map_err(FleetLaunchError::Other)?;
        Ok(())
    }

    pub fn paths(&self) -> &FleetPaths {
        &self.paths
    }

    pub fn writer(&self) -> &FleetWriter {
        &self.writer
    }

    pub fn command_log(&self) -> Arc<Mutex<CommandLog>> {
        self.command_log.clone()
    }

    /// Undo the most recent command-log entry.
    pub fn undo_last(&self) -> Result<Option<String>, FleetWriterError> {
        if let Some(remote) = self.writer.remote_backend() {
            let label = remote.undo_last()?;
            self.mirror_history(remote)?;
            return Ok(label);
        }
        let newest = self.command_log.lock().expect("command log mutex").entries().last().map(|e| e.id);
        if let Some(id) = newest
            && let Some(effects) = self.external_effects_of(id)?
        {
            return Err(FleetWriterError::Write(anyhow::anyhow!(
                "That undo cannot reverse what the run already did outside tod. {}. Undo it from a window that can ask.",
                effects.join(". ")
            )));
        }
        let entry = self
            .command_log
            .lock()
            .expect("command log mutex")
            .pop_last();
        let Some(entry) = entry else {
            return Ok(None);
        };
        let label = entry.label.clone();
        self.apply_undo_entry(entry, None)?;
        Ok(Some(label))
    }

    /// Undo back through `entry_id` (inclusive), returning labels undone newest-first.
    pub fn undo_through(&self, entry_id: uuid::Uuid) -> Result<Vec<String>, FleetWriterError> {
        if let Some(remote) = self.writer.remote_backend() {
            let labels = remote.undo_through(entry_id)?;
            self.mirror_history(remote)?;
            return Ok(labels);
        }
        let entries = self
            .command_log
            .lock()
            .expect("command log mutex")
            .pop_through(entry_id);
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let labels: Vec<String> = entries.iter().map(|e| e.label.clone()).collect();
        let mut entries = entries.into_iter();
        while let Some(entry) = entries.next() {
            if let Err(error) = self.apply_undo_entry(entry, None) {
                // What was not reached is still done: put it back, oldest first.
                let mut log = self.command_log.lock().expect("command log mutex");
                for rest in entries.rev() {
                    log.restore(rest);
                }
                return Err(error);
            }
        }
        Ok(labels)
    }

    /// Undo exactly `entry_id`, which must be the newest change on the undo
    /// stack: anything done after it (in another window, or by `tod-cli`) is
    /// named and has to be undone first. Its label. A caller that can ask the
    /// user uses [`Self::step_entry`], which reports that as a conflict.
    pub fn undo_entry(&self, entry_id: uuid::Uuid) -> Result<String, FleetWriterError> {
        self.step_plain(entry_id, true)
    }

    /// Redo the most recently undone change. Its label, or `None` when
    /// nothing is undone.
    pub fn redo_last(&self) -> Result<Option<String>, FleetWriterError> {
        if let Some(remote) = self.writer.remote_backend() {
            let label = remote.redo_last()?;
            self.mirror_history(remote)?;
            return Ok(label);
        }
        let popped = self.command_log.lock().expect("command log mutex").pop_undone();
        let Some(undone) = popped else {
            return Ok(None);
        };
        let label = undone.entry.label.clone();
        self.apply_redo_entry(undone, None)?;
        Ok(Some(label))
    }

    /// Redo exactly `entry_id`, which must be the most recently undone
    /// change. Its label.
    pub fn redo_entry(&self, entry_id: uuid::Uuid) -> Result<String, FleetWriterError> {
        self.step_plain(entry_id, false)
    }

    fn step_plain(&self, entry_id: uuid::Uuid, back: bool) -> Result<String, FleetWriterError> {
        match self.step_entry(entry_id, back, None)? {
            StepOutcome::Done(label) => Ok(label),
            StepOutcome::Conflict(conflict) => Err(FleetWriterError::Write(anyhow::anyhow!(
                "That change cannot be {} yet: {}",
                if back { "undone" } else { "redone" },
                conflict.reason
            ))),
        }
    }

    /// Undo (`back`) or redo exactly `entry_id`. When something was done since
    /// (or its inverse no longer applies) nothing is changed and the conflict
    /// comes back, to be settled with a [`Resolution`]; with one given, it is
    /// carried out (REQ-UNDO-01, "ask per conflict").
    pub fn step_entry(
        &self,
        entry_id: uuid::Uuid,
        back: bool,
        resolution: Option<Resolution>,
    ) -> Result<StepOutcome, FleetWriterError> {
        if let Some(remote) = self.writer.remote_backend() {
            let outcome = remote.step_entry(entry_id, back, resolution)?;
            self.mirror_history(remote)?;
            return Ok(outcome);
        }
        let gone = || FleetWriterError::Write(anyhow::anyhow!("That change is no longer on the stack."));
        // Whether the entry is where it can be done without a question.
        let conflict = {
            let log = self.command_log.lock().expect("command log mutex");
            let present = if back { log.entry(entry_id).is_some() } else { log.undone_entry(entry_id).is_some() };
            if !present {
                return Err(gone());
            }
            log.order_conflict(entry_id, back)
        };
        // An undo of a workflow run that already did something outside the
        // database says so and asks before restoring its rows.
        if back && resolution.is_none() && conflict.is_none() && let Some(effects) = self.external_effects_of(entry_id)? {
            let log = self.command_log.lock().expect("command log mutex");
            let entry = log.entry(entry_id).ok_or_else(gone)?;
            return Ok(StepOutcome::Conflict(log.external_conflict(entry, &effects)));
        }
        match (conflict, resolution) {
            (Some(conflict), None) => Ok(StepOutcome::Conflict(conflict)),
            (_, Some(Resolution::KeepTheirs)) => {
                let mut log = self.command_log.lock().expect("command log mutex");
                let label = if back {
                    log.take(entry_id).map(|(_, e)| e.label)
                } else {
                    log.take_undone(entry_id).map(|(_, u)| u.entry.label)
                };
                let label = label.ok_or_else(gone)?;
                Ok(StepOutcome::Done(format!("Skipped \"{label}\"; what is there now stays")))
            }
            (conflict, Some(Resolution::Both)) if conflict.is_some() => {
                let mut labels = Vec::new();
                if back {
                    labels = self.undo_through(entry_id)?;
                } else {
                    // The ones undone after it are redone first, newest undo first.
                    loop {
                        let popped = self.command_log.lock().expect("command log mutex").pop_undone().ok_or_else(gone)?;
                        let done = popped.entry.id == entry_id;
                        labels.push(popped.entry.label.clone());
                        self.apply_redo_entry(popped, None)?;
                        if done {
                            break;
                        }
                    }
                }
                Ok(StepOutcome::Done(labels.join(", ")))
            }
            (_, resolution) => {
                // In order, or taken out of order ("take mine").
                debug_assert!(resolution.is_none() || resolution == Some(Resolution::TakeMine) || resolution == Some(Resolution::Both));
                if back {
                    let (pos, entry) = self.command_log.lock().expect("command log mutex").take(entry_id).ok_or_else(gone)?;
                    let label = entry.label.clone();
                    match self.apply_undo_entry(entry.clone(), Some(pos)) {
                        Ok(()) => Ok(StepOutcome::Done(label)),
                        Err(error) if resolution.is_none() => {
                            let log = self.command_log.lock().expect("command log mutex");
                            Ok(StepOutcome::Conflict(log.apply_conflict(&entry, true, format!("{error}"))))
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    let (pos, undone) = self.command_log.lock().expect("command log mutex").take_undone(entry_id).ok_or_else(gone)?;
                    let entry = undone.entry.clone();
                    let label = entry.label.clone();
                    match self.apply_redo_entry(undone, Some(pos)) {
                        Ok(()) => Ok(StepOutcome::Done(label)),
                        Err(error) if resolution.is_none() => {
                            let log = self.command_log.lock().expect("command log mutex");
                            Ok(StepOutcome::Conflict(log.apply_conflict(&entry, false, format!("{error}"))))
                        }
                        Err(error) => Err(error),
                    }
                }
            }
        }
    }

    /// What the workflow run an undo entry restores already did outside the
    /// database (`workflow_run::external_effects`); `None` for any other
    /// entry, or a run that did nothing outside.
    fn external_effects_of(&self, entry_id: uuid::Uuid) -> Result<Option<Vec<String>>, FleetWriterError> {
        let run = {
            let log = self.command_log.lock().expect("command log mutex");
            match log.entry(entry_id).and_then(|e| e.place()) {
                Some(target) if target.kind == "workflow_run" => target.id,
                _ => return Ok(None),
            }
        };
        let run: uuid::Uuid = run.parse().map_err(|e| FleetWriterError::Write(anyhow::anyhow!("a workflow undo names the run {run:?}: {e}")))?;
        let effects = self.read(|conn| crate::workflow_run::external_effects(conn, run)).map_err(FleetWriterError::Write)?;
        Ok((!effects.is_empty()).then_some(effects))
    }

    /// Put a change the user made on the undo stack with the inverse the
    /// caller captured (a settings file's earlier text, say). The daemon does
    /// this for the writes it makes itself.
    pub fn record_undo(&self, entry: CommandEntry) -> Result<(), FleetWriterError> {
        if let Some(remote) = self.writer.remote_backend() {
            remote.record_undo(entry)?;
            return self.mirror_history(remote);
        }
        self.command_log.lock().expect("command log mutex").push_entry(entry);
        Ok(())
    }

    /// A client's copy of the daemon's undo and redo stacks, read again after
    /// it changed them.
    fn mirror_history(&self, remote: &Arc<dyn crate::fleet::writer::RemoteWriter>) -> Result<(), FleetWriterError> {
        let summaries = remote.history()?;
        self.command_log
            .lock()
            .expect("command log mutex")
            .replace_with_summaries(summaries);
        Ok(())
    }

    /// Apply a popped undo entry and move it to the redo stack. When it
    /// fails nothing was changed, and it goes back on the undo stack.
    fn apply_undo_entry(
        &self,
        entry: crate::fleet::command_log::CommandEntry,
        at: Option<usize>,
    ) -> Result<(), FleetWriterError> {
        self.command_log
            .lock()
            .expect("command log mutex")
            .set_suppressed(true);
        let applied = self
            .writer
            .apply_undo(entry.inverses.clone(), entry.action_id);
        let mut log = self.command_log.lock().expect("command log mutex");
        log.set_suppressed(false);
        match applied {
            Ok(replay) => log.push_undone(entry, replay.inverses, crate::outline::uuid_blob::now_ms()),
            Err(error) => {
                match at {
                    Some(pos) => log.restore_at(pos, entry),
                    None => log.restore(entry),
                }
                return Err(error);
            }
        }
        drop(log);
        self.reload_after_undo()
    }

    /// Apply a popped redo entry and move it back to the undo stack. When it
    /// fails nothing was changed, and it goes back on the redo stack.
    fn apply_redo_entry(
        &self,
        undone: crate::fleet::command_log::UndoneEntry,
        at: Option<usize>,
    ) -> Result<(), FleetWriterError> {
        self.command_log
            .lock()
            .expect("command log mutex")
            .set_suppressed(true);
        let applied = self.writer.apply_redo(undone.entry.inverses.clone());
        let mut log = self.command_log.lock().expect("command log mutex");
        log.set_suppressed(false);
        match applied {
            Ok(replay) => log.push_redone(undone.entry, replay.inverses, replay.action_id),
            Err(error) => {
                match at {
                    Some(pos) => log.restore_undone_at(pos, undone),
                    None => log.restore_undone(undone),
                }
                return Err(error);
            }
        }
        drop(log);
        self.reload_after_undo()
    }

    fn reload_after_undo(&self) -> Result<(), FleetWriterError> {
        self.projection
            .lock()
            .expect("fleet projection mutex")
            .reload()
            .map_err(|e| FleetWriterError::Write(e))?;
        Ok(())
    }

    pub fn projection(&self) -> Arc<Mutex<FleetProjection>> {
        self.projection.clone()
    }

    pub fn notices(&self) -> &FleetNoticeHooks {
        &self.notices
    }

    pub fn set_traffic_log(&mut self, traffic_log: SharedAgentTrafficLog) {
        self.traffic_log = Some(traffic_log);
    }

    /// Subscribe to coarse fleet-changed notifications (writer commit or external reload).
    pub fn subscribe_changes(&self) -> broadcast::Receiver<()> {
        self.projection
            .lock()
            .expect("fleet projection mutex")
            .subscribe()
    }

    /// Deletes every `journey_changes` row through `through_id`
    /// (`crate::journey_changes::prune_through`), once the journey
    /// change-feed thread has recorded it. A plain maintenance write on its
    /// own short-lived connection, like `backup_database` — it does not need
    /// the debounced `FleetMutation` queue.
    pub fn prune_journey_changes_through(&self, through_id: i64) -> Result<()> {
        if let Some(remote) = self.writer.remote_backend() {
            let op = crate::fleet::maintenance::Maintenance::PruneJourneyChanges { through_id };
            remote.maintenance(op)?;
            return Ok(());
        }
        let conn = rusqlite::Connection::open(self.writer.db_path())?;
        crate::journey_changes::prune_through(&conn, through_id)
    }

    /// Queues a just-built bundle for submission (`crate::journey_submissions`).
    /// A plain maintenance write on its own short-lived connection, like
    /// `prune_journey_changes_through` — the queue is outside the
    /// `OutlineMutation`/`FleetMutation` invariants, so it does not need the
    /// debounced writer queue. The caller (e.g. `submit_report`) is
    /// responsible for also recording the corresponding journey
    /// `Event::Submission`, since `tod-store` cannot depend on `tod-core`.
    pub fn queue_journey_submission(
        &self,
        bundle_id: uuid::Uuid,
        node_id: Option<uuid::Uuid>,
        seq: i64,
        reason: &str,
    ) -> Result<crate::journey_submissions::SubmissionEntry> {
        if let Some(remote) = self.writer.remote_backend() {
            let op = crate::fleet::maintenance::Maintenance::QueueJourneySubmission {
                bundle_id,
                node_id,
                seq,
                reason: reason.to_string(),
            };
            return Ok(serde_json::from_value(remote.maintenance(op)?)?);
        }
        let conn = rusqlite::Connection::open(self.writer.db_path())?;
        let entry = crate::journey_submissions::JourneySubmissionRepo::new(&conn)
            .insert_queued(bundle_id, node_id, seq, reason)?;
        // This write bypasses the writer, so nothing else announces it; the
        // submission worker would otherwise sleep until its fallback poll.
        // Not through the projection: callers may already hold its lock.
        let _ = self.change_tx.send(());
        Ok(entry)
    }

    /// Moves a queued submission's status (`crate::journey_submissions`).
    pub fn set_journey_submission_status(
        &self,
        bundle_id: uuid::Uuid,
        status: &str,
    ) -> Result<()> {
        if let Some(remote) = self.writer.remote_backend() {
            let op = crate::fleet::maintenance::Maintenance::SetJourneySubmissionStatus {
                bundle_id,
                status: status.to_string(),
            };
            remote.maintenance(op)?;
            return Ok(());
        }
        let conn = rusqlite::Connection::open(self.writer.db_path())?;
        crate::journey_submissions::JourneySubmissionRepo::new(&conn).set_status(bundle_id, status)
    }

    /// Every still-`queued` milestone entry for `node_id`
    /// (`crate::journey_submissions::JourneySubmissionRepo::queued_milestones_for_node`).
    /// Used by the change-feed thread to find entries a just-recorded
    /// milestone for the same node supersedes.
    pub fn queued_milestones_for_node(
        &self,
        node_id: uuid::Uuid,
    ) -> Result<Vec<crate::journey_submissions::SubmissionEntry>> {
        let conn = rusqlite::Connection::open(self.writer.db_path())?;
        crate::journey_submissions::JourneySubmissionRepo::new(&conn).queued_milestones_for_node(node_id)
    }

    /// Every `journey_submissions` entry with `status`
    /// (`crate::journey_submissions::JourneySubmissionRepo::list_by_status`).
    /// Used by the submission worker to find entries due to send or resend.
    pub fn list_journey_submissions_by_status(
        &self,
        status: &str,
    ) -> Result<Vec<crate::journey_submissions::SubmissionEntry>> {
        let conn = rusqlite::Connection::open(self.writer.db_path())?;
        crate::journey_submissions::JourneySubmissionRepo::new(&conn).list_by_status(status)
    }

    /// Looks up one `journey_submissions` entry by bundle id.
    pub fn get_journey_submission(
        &self,
        bundle_id: uuid::Uuid,
    ) -> Result<Option<crate::journey_submissions::SubmissionEntry>> {
        let conn = rusqlite::Connection::open(self.writer.db_path())?;
        crate::journey_submissions::JourneySubmissionRepo::new(&conn).get_by_bundle(bundle_id)
    }

    /// Enqueue a fleet mutation for the async writer.
    pub fn enqueue(&self, mutation: FleetMutation) -> Result<(), FleetWriterError> {
        if self.migration.is_some() {
            return Err(FleetWriterError::MigrationBlocked);
        }
        self.writer.enqueue(mutation)
    }

    /// List all tasks from the read-only projection.
    pub fn list_tasks(&self) -> Result<Vec<FleetTask>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        let conn = guard.connection();
        TaskRepo::new(&conn).list().map_err(Into::into)
    }

    /// Load one task by node id from the read-only projection.
    pub fn get_task(&self, id: &str) -> Result<Option<FleetTask>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        let conn = guard.connection();
        TaskRepo::new(&conn).get(id).map_err(Into::into)
    }

    /// Load any outline node by id (including plain text nodes without Agent capability).
    pub fn get_node(&self, id: &str) -> Result<Option<FleetTask>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        let conn = guard.connection();
        TaskRepo::new(&conn).get_node(id).map_err(Into::into)
    }

    /// Gate criteria for one forward transition, paired with this node's most
    /// recent evaluation of each (`None` when never evaluated).
    pub fn gate_criteria_for_transition(
        &self,
        node_id: uuid::Uuid,
        from_state: &str,
        to_state: &str,
    ) -> Result<Vec<(GateCriterion, Option<NodeGateEvaluation>)>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        let conn = guard.connection();
        GateRepo::new(&conn)
            .list_evaluations_for_transition(node_id, from_state, to_state)
            .map_err(Into::into)
    }

    /// Files capability values for a node (its own, or the nearest ancestor's).
    pub fn resolve_files_for_node(&self, node_id: &str) -> Result<Option<ResolvedFiles>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        resolve_files_for_node(&guard.connection(), node_id)
    }

    /// Agent capability values for a node (its own, or the nearest ancestor's).
    pub fn resolve_agent_for_node(&self, node_id: &str) -> Result<Option<ResolvedAgent>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        resolve_agent_for_node(&guard.connection(), node_id)
    }

    /// For every node in `list_id`, the node whose `cap` it resolves to —
    /// itself, or the nearest ancestor with the capability. Nodes that resolve
    /// to nothing are absent. The list-scoped form of
    /// [`Self::resolve_agent_for_node`] / [`Self::resolve_files_for_node`] for
    /// callers that only need to know whether a capability resolves.
    pub fn capability_sources_for_list(
        &self,
        list_id: uuid::Uuid,
        cap: Capability,
    ) -> Result<HashMap<uuid::Uuid, uuid::Uuid>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        capability_sources_for_list(&guard.connection(), list_id, cap)
    }

    /// Live agent run counts keyed by node for one outline list.
    pub fn live_run_counts_for_list(
        &self,
        list_id: uuid::Uuid,
    ) -> Result<HashMap<uuid::Uuid, usize>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .live_counts_for_list(list_id)
            .map_err(Into::into)
    }

    /// Shell sessions keyed by node for one outline list.
    pub fn shells_for_list(
        &self,
        list_id: uuid::Uuid,
    ) -> Result<HashMap<uuid::Uuid, Vec<ShellSession>>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        ShellRepo::new(&guard.connection())
            .list_for_list(list_id)
            .map_err(Into::into)
    }

    /// Where an agent or terminal from `node_id` that runs in `cwd` runs: in
    /// the dev container when `cwd` is inside one, or when the node's
    /// repository is mounted into one and `cwd` is its directory; else this
    /// machine. Starts the `tod-cli` relay for a container.
    pub fn agent_environment(
        &self,
        node_id: &str,
        cwd: &crate::fleet::Workdir,
    ) -> Result<tod_agent::AgentEnvironment> {
        let files = self.resolve_files_for_node(node_id)?;
        crate::fleet::dev_container::environment_for(files.as_ref(), cwd, self.paths().root())
    }

    /// The node's ready Files directory, else the data root — where agent
    /// turns that don't need a workspace (chat, interview, gate checks) run.
    pub fn files_dir_or_data_root(&self, node_id: &str) -> crate::fleet::Workdir {
        self.resolve_files_for_node(node_id)
            .ok()
            .flatten()
            .and_then(|files| files.ready_directory())
            .unwrap_or_else(|| crate::fleet::Workdir::host(self.paths().root()))
    }

    /// Checks whether it is safe to disable `cap` on `node_id`. Returns
    /// `Some(reason)` to block the disable.
    ///
    /// - Agent: blocked while an agent launched from this node is still running.
    /// - Files: blocked while a shell launched from this node is open, or while
    ///   any node has a worktree or sandbox made from its settings (remove
    ///   them first).
    pub fn capability_disable_blocker(
        &self,
        node_id: &str,
        cap: Capability,
    ) -> Result<Option<String>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        let node_id = uuid::Uuid::parse_str(node_id)?;
        crate::outline::repos::NodeRepo::new(&guard.connection()).disable_blocker(node_id, cap)
    }

    /// Why `node_id`'s own worktree or sandbox can't be removed yet: its
    /// shells or agents still running.
    pub fn location_blocker(&self, node_id: &str) -> Result<Option<String>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        let conn = guard.connection();
        let shells = ShellRepo::new(&conn)
            .list_all()?
            .into_iter()
            .filter(|shell| shell.node_id == node_id && shell.reconnect.is_some())
            .count();
        let agents = AgentRunRepo::new(&conn)
            .list_unended()?
            .into_iter()
            .filter(|run| {
                run.node_id == node_id
                    && (run.reconnect.is_some() || run.runtime_status == RUNTIME_STATUS_ACTIVE)
            })
            .count();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let node_uuid = uuid::Uuid::parse_str(node_id)?;
        // A runner (a live local lease of kind `run`, or the cloud
        // supervisor's live heartbeat) must not have its place removed from
        // under it.
        let runs = crate::activity::ActivityRepo::new(&conn)
            .list_for_nodes(&[node_uuid])?
            .into_iter()
            .filter(|lease| lease.kind == crate::activity::KIND_RUN && lease.is_live(now_ms))
            .count();
        let cloud_runs = usize::from(
            crate::cloud_activity::get(&conn, node_uuid)?.is_some_and(|beat| beat.is_live(now_ms)),
        );
        let running = [(shells, "shell(s)"), (agents, "agent(s)"), (runs + cloud_runs, "runner(s)")]
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, label)| format!("{count} {label}"))
            .collect::<Vec<_>>();
        if running.is_empty() {
            return Ok(None);
        }
        Ok(Some(format!("{} still running in it. Close them first.", running.join(" and "))))
    }

    /// Shell sessions launched from a node.
    pub fn list_shells_for_node(&self, node_id: &str) -> Result<Vec<ShellSession>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        ShellRepo::new(&guard.connection())
            .list_for_node(node_id)
            .map_err(Into::into)
    }

    /// Every shell session, across all nodes.
    pub fn list_all_shells(&self) -> Result<Vec<ShellSession>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        ShellRepo::new(&guard.connection())
            .list_all()
            .map_err(Into::into)
    }

    pub fn get_shell(&self, id: &str) -> Result<Option<ShellSession>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        ShellRepo::new(&guard.connection())
            .find(id)
            .map_err(Into::into)
    }

    /// Agent runs launched from a node, newest first.
    pub fn list_runs_for_node(&self, node_id: &str) -> Result<Vec<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .list_for_node(node_id)
            .map_err(Into::into)
    }

    /// Interactive chat sessions for a node, newest first.
    pub fn list_interactive_sessions_for_node(&self, node_id: &str) -> Result<Vec<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .list_interactive_for_node(node_id)
            .map_err(Into::into)
    }

    /// Implementation sessions (launched from the lifecycle panel's Active
    /// "Implement" button) for a node, newest first.
    pub fn list_implementation_sessions_for_node(&self, node_id: &str) -> Result<Vec<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .list_implementation_for_node(node_id)
            .map_err(Into::into)
    }

    /// The live implementation-kind run for a node, if any — backs the
    /// lifecycle panel's one-at-a-time Implement lock.
    pub fn live_implementation_session_for_node(&self, node_id: &str) -> Result<Option<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .has_live_implementation_run(node_id)
            .map_err(Into::into)
    }

    /// A single agent run by id.
    pub fn get_run(&self, id: &str) -> Result<Option<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .get(id)
            .map_err(Into::into)
    }

    /// Terminal-launched CLI agent runs for a node, newest first.
    pub fn list_terminal_agent_runs_for_node(&self, node_id: &str) -> Result<Vec<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .list_terminal_for_node(node_id)
            .map_err(Into::into)
    }

    /// Autonomous (auto) agent runs for a node, newest first.
    pub fn list_auto_runs_for_node(&self, node_id: &str) -> Result<Vec<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .list_auto_for_node(node_id)
            .map_err(Into::into)
    }

    /// Every agent run that hasn't ended, across all nodes.
    pub fn list_unended_runs(&self) -> Result<Vec<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .list_unended()
            .map_err(Into::into)
    }

    /// Every recorded agent session, newest first.
    pub fn list_agent_sessions(&self) -> Result<Vec<AgentSession>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentSessionRepo::new(&guard.connection()).list()
    }

    /// [`Self::list_agent_sessions`] without their stored transcripts.
    pub fn list_agent_sessions_without_transcripts(&self) -> Result<Vec<AgentSession>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentSessionRepo::new(&guard.connection()).list_without_transcripts()
    }

    pub fn get_agent_session(&self, agent_session_id: &str) -> Result<Option<AgentSession>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentSessionRepo::new(&guard.connection()).get(agent_session_id)
    }

    /// Every agent run across all nodes, newest first.
    pub fn list_all_runs(&self) -> Result<Vec<AgentRun>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        AgentRunRepo::new(&guard.connection())
            .list_all()
            .map_err(Into::into)
    }

    /// List all outline lists.
    pub fn list_outline_lists(&self) -> Result<Vec<OutlineList>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        ListRepo::new(&guard.connection())
            .list_all()
            .map_err(Into::into)
    }

    /// Flatten visible tree rows for a list.
    pub fn flatten_outline(&self, list_id: uuid::Uuid) -> Result<Vec<FlatNodeRow>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        TreeLoader::new(&guard.connection())
            .flatten_visible(list_id)
            .map_err(Into::into)
    }

    /// Like `flatten_outline`, but also the nodes under collapsed parents.
    pub fn flatten_outline_all(&self, list_id: uuid::Uuid) -> Result<Vec<FlatNodeRow>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        TreeLoader::new(&guard.connection())
            .flatten_all(list_id)
            .map_err(Into::into)
    }

    /// Generator configuration for a node, if it has one.
    pub fn get_generator_config(&self, node_id: uuid::Uuid) -> Result<Option<GeneratorConfig>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        GeneratorRepo::new(&guard.connection())
            .get_config(node_id)
            .map_err(Into::into)
    }

    /// Managed-node data-source link for a node, if it has one.
    /// Whether the node is owned by its generator. A pasted copy keeps its
    /// link to the external item but is not managed.
    pub fn is_managed_node(&self, node_id: uuid::Uuid) -> Result<bool> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        GeneratorRepo::new(&guard.connection())
            .is_managed(node_id)
            .map_err(Into::into)
    }

    pub fn get_managed_link(&self, node_id: uuid::Uuid) -> Result<Option<ManagedNodeLink>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        GeneratorRepo::new(&guard.connection())
            .get_link(node_id)
            .map_err(Into::into)
    }

    /// Whether a node has at least one outline child.
    pub fn node_has_children(&self, node_id: uuid::Uuid) -> Result<bool> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        let conn = guard.connection();
        let has_children: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM outline_entries WHERE parent_id = ?1)",
            rusqlite::params![crate::outline::uuid_to_blob(node_id)],
            |row| row.get(0),
        )?;
        Ok(has_children)
    }

    /// Direct (non-inherited) obligation rows for a node.
    pub fn list_obligations_for_node(&self, node_id: uuid::Uuid) -> Result<Vec<NodeObligation>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        ObligationRepo::new(&guard.connection())
            .list_for_node(node_id)
            .map_err(Into::into)
    }

    /// A single obligation by id.
    pub fn get_obligation(&self, obligation_id: uuid::Uuid) -> Result<Option<NodeObligation>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        ObligationRepo::new(&guard.connection())
            .get(obligation_id)
            .map_err(Into::into)
    }

    /// Plan steps for a node, in display order.
    pub fn list_plan_steps_for_node(&self, node_id: uuid::Uuid) -> Result<Vec<PlanStep>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        PlanStepRepo::new(&guard.connection())
            .list_for_node(node_id)
            .map_err(Into::into)
    }

    /// A plan step's dependency ids (steps it depends on).
    pub fn list_plan_step_dependencies(&self, step_id: uuid::Uuid) -> Result<Vec<uuid::Uuid>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        PlanStepRepo::new(&guard.connection())
            .list_dependencies(step_id)
            .map_err(Into::into)
    }

    /// The obligation ids a plan step satisfies.
    pub fn list_plan_step_obligations(&self, step_id: uuid::Uuid) -> Result<Vec<uuid::Uuid>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        PlanStepRepo::new(&guard.connection())
            .list_obligations(step_id)
            .map_err(Into::into)
    }

    /// Direct requirement/constraint counts keyed by node for one outline list.
    pub fn obligation_counts_for_list(
        &self,
        list_id: uuid::Uuid,
    ) -> Result<HashMap<uuid::Uuid, ObligationCounts>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        ObligationRepo::new(&guard.connection())
            .counts_for_list(list_id)
            .map_err(Into::into)
    }

    /// Pending incoming-change entry count for every node that has any
    /// (`doc/conversation/incoming-changes.md` §6). One query for all nodes.
    pub fn incoming_counts(&self) -> Result<HashMap<uuid::Uuid, usize>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        crate::incoming::IncomingRepo::new(&guard.connection()).counts()
    }

    /// A node's pending incoming changes, netted per item.
    pub fn incoming_net_pending(
        &self,
        node_id: uuid::Uuid,
    ) -> Result<Vec<crate::incoming::PendingChange>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        crate::incoming::IncomingRepo::new(&guard.connection()).net_pending(node_id)
    }

    /// Enabled capabilities for a node.
    pub fn list_node_capabilities(&self, node_id: uuid::Uuid) -> Result<Vec<Capability>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        NodeRepo::new(&guard.connection())
            .list_capabilities(node_id)
            .map_err(Into::into)
    }

    /// Extra content for a node (e.g. `details`, `summary`).
    pub fn get_extra_content(
        &self,
        node_id: uuid::Uuid,
        content_type: &str,
    ) -> Result<Option<String>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        NodeRepo::new(&guard.connection())
            .get_extra_content(node_id, content_type)
            .map_err(Into::into)
    }

    /// The node's generated summary and whether it is stale.
    pub fn get_summary(&self, node_id: uuid::Uuid) -> Result<Option<crate::outline::NodeSummary>> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        NodeRepo::new(&guard.connection())
            .get_summary(node_id)
            .map_err(Into::into)
    }

    /// Build JSON archive payload before disabling a capability.
    /// Enqueue an outline mutation.
    pub fn enqueue_outline(&self, mutation: OutlineMutation) -> Result<(), FleetWriterError> {
        self.enqueue(FleetMutation::Outline(mutation))
    }

    /// Enqueue an outline mutation attributed to `actor` in the interview
    /// change log (see [`FleetWriter::enqueue_as`]).
    pub fn enqueue_outline_as(
        &self,
        actor: &str,
        mutation: OutlineMutation,
    ) -> Result<(), FleetWriterError> {
        if self.migration.is_some() {
            return Err(FleetWriterError::MigrationBlocked);
        }
        self.writer
            .enqueue_as(actor, FleetMutation::Outline(mutation))
    }

    /// Run an interview command as `actor` and return its JSON result.
    pub fn interview(
        &self,
        actor: &str,
        command: crate::interview::InterviewCommand,
    ) -> Result<serde_json::Value, FleetWriterError> {
        if self.migration.is_some() {
            return Err(FleetWriterError::MigrationBlocked);
        }
        self.writer.execute_interview(actor, command)
    }

    /// Read through the projection connection, which sees every committed write.
    pub fn read<R>(&self, f: impl FnOnce(&rusqlite::Connection) -> Result<R>) -> Result<R> {
        let guard = self.projection.lock().expect("fleet projection mutex");
        let conn = guard.connection();
        f(&conn)
    }

    /// Read through a connection of its own, not the projection's, for a read
    /// that may wait on something slow (a gate check that reads GitHub):
    /// [`Self::read`] holds the projection lock for the whole closure, and
    /// every other reader, the UI thread among them, would wait behind it.
    pub fn read_detached<R>(&self, f: impl FnOnce(&rusqlite::Connection) -> Result<R>) -> Result<R> {
        let conn = crate::fleet::schema::open_read_connection(self.paths.db())?;
        f(&conn)
    }

    /// Reload projection if the on-disk store changed externally.
    pub fn reload_if_stale(&self) -> Result<bool> {
        self.projection
            .lock()
            .expect("fleet projection mutex")
            .reload_if_stale()
            .map_err(Into::into)
    }

    /// Flush debounced writes before application exit.
    pub fn flush_on_quit(&self) -> Result<(), FleetWriterError> {
        self.writer.flush()
    }

    /// Whether a storage-root migration is currently in progress.
    pub fn migration_in_progress(&self) -> bool {
        self.migration.is_some()
    }

    /// Begin copy/move/create-new storage-root migration after flushing pending writes.
    pub fn begin_storage_migration(
        &mut self,
        destination_root: impl AsRef<Path>,
        mode: MigrationMode,
        any_agent_running: bool,
    ) -> Result<(), FleetMigrationError> {
        if self.migration.is_some() {
            return Err(FleetMigrationError::AlreadyInProgress);
        }
        let migration = StorageMigration::begin(
            &self.paths,
            destination_root,
            mode,
            &self.writer,
            any_agent_running,
        )?;
        self.migration = Some(migration);
        Ok(())
    }

    /// Cancel an in-progress storage-root migration and roll back destination artifacts.
    pub fn cancel_storage_migration(&mut self) -> Result<(), FleetMigrationError> {
        let migration = self
            .migration
            .take()
            .ok_or(FleetMigrationError::NotInProgress)?;
        self.paths = migration.cancel()?;
        Ok(())
    }

    /// Finish an in-progress migration, hand off the writer, and apply held writes.
    pub fn finish_storage_migration(&mut self) -> Result<(), FleetMigrationError> {
        let migration = self
            .migration
            .take()
            .ok_or(FleetMigrationError::NotInProgress)?;
        let mut projection_path = self.paths.db().to_path_buf();
        self.paths = migration.finish(&self.writer, &mut projection_path)?;
        self.projection
            .lock()
            .expect("fleet projection mutex")
            .reopen(projection_path)?;
        Ok(())
    }

    /// One-shot storage-root migration helper used by settings flows.
    pub fn migrate_storage_root(
        &mut self,
        destination_root: impl AsRef<Path>,
        mode: MigrationMode,
    ) -> Result<(), FleetMigrationError> {
        self.begin_storage_migration(destination_root, mode, false)?;
        self.finish_storage_migration()
    }

    /// Append a held write during an in-progress copy/move migration.
    pub fn append_held_write(&self, mutation: FleetMutation) -> Result<(), FleetMigrationError> {
        let migration = self
            .migration
            .as_ref()
            .ok_or(FleetMigrationError::NotInProgress)?;
        migration.held_writes().append(&mutation)?;
        Ok(())
    }

    /// Apply any held-write sidecar at the active storage root.
    pub fn apply_held_writes(
        &self,
        fail_on_first: Option<usize>,
    ) -> Result<HeldWritesApplyResult, FleetMigrationError> {
        let held = HeldWrites::new(self.paths.held_writes());
        Ok(held.apply(&self.writer, fail_on_first)?)
    }

    /// Seed fixture tasks when the store has no agent-capable nodes (dev UX).
    pub fn seed_tasks_if_empty(&self, tasks: &[FleetTask]) -> Result<()> {
        if self
            .projection
            .lock()
            .expect("fleet projection mutex")
            .metadata()
            .task_count
            > 0
        {
            return Ok(());
        }
        for task in tasks {
            self.enqueue(FleetMutation::InsertTask { task: task.clone() })?;
        }
        self.writer.flush()?;
        self.projection
            .lock()
            .expect("fleet projection mutex")
            .reload()?;
        Ok(())
    }
}

use crate::fleet::reconnect_identity;

fn map_lock_error(err: FleetLockError) -> FleetLaunchError {
    match err {
        FleetLockError::InUse { path, holder } => FleetLaunchError::StorageInUse { path, holder },
        FleetLockError::Other(e) => FleetLaunchError::Other(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::migration::MigrationMode;
    use crate::fleet::repos::task::FleetTask;
    use crate::fleet::writer::FleetWriterError;
    use std::fs;
    use std::time::Duration;

    #[test]
    fn open_on_a_short_disk_skips_the_vacuum_and_records_the_refusal() {
        let root = tod_test_util::scratch_dir(format!("tod-fleet-short-disk-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        drop(FleetStore::open(&root).unwrap());
        // Leave more free pages than the vacuum threshold.
        let db = root.join("tod.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE junk (id INTEGER PRIMARY KEY, v BLOB);").unwrap();
        for _ in 0..70 {
            conn.execute("INSERT INTO junk (v) VALUES (zeroblob(1000000))", []).unwrap();
        }
        conn.execute_batch("DROP TABLE junk;").unwrap();
        drop(conn);
        let before = fs::metadata(&db).unwrap().len();
        let store = FleetStore::open_inner_with(&root, false, UpgradeBackup::Required, &|_| Ok(1000)).unwrap();
        let refusals = store.maintenance_refusals();
        assert_eq!(refusals.len(), 1, "{refusals:?}");
        assert!(refusals[0].contains("1000 bytes free") && refusals[0].contains("bytes needed"), "{}", refusals[0]);
        drop(store);
        assert!(fs::metadata(&db).unwrap().len() >= before, "must not have vacuumed");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn flush_on_quit_commits_debounced_writes() {
        let root =
            tod_test_util::scratch_dir(format!("tod-fleet-store-quit-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let store = FleetStore::open(&root).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        store
            .enqueue(FleetMutation::InsertTask {
                task: FleetTask::new(&id, "Quit flush", "quit-flush"),
            })
            .unwrap();
        store.flush_on_quit().unwrap();
        let tasks = store.list_tasks().unwrap();
        assert!(tasks.iter().any(|t| t.id == id));
        drop(store);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn enqueue_blocked_during_storage_migration() {
        let source =
            tod_test_util::scratch_dir(format!("tod-fleet-mig-block-{}", uuid::Uuid::new_v4()));
        let dest =
            tod_test_util::scratch_dir(format!("tod-fleet-mig-block-d-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let mut store = FleetStore::open(&source).unwrap();
        store
            .begin_storage_migration(&dest, MigrationMode::Copy, false)
            .unwrap();
        let err = store
            .enqueue(FleetMutation::InsertTask {
                task: FleetTask::new("t1", "Blocked", "blocked"),
            })
            .unwrap_err();
        assert!(matches!(err, FleetWriterError::MigrationBlocked));
        store.cancel_storage_migration().unwrap();
        drop(store);
        let _ = fs::remove_dir_all(source);
        let _ = fs::remove_dir_all(dest);
    }

    #[test]
    fn queueing_a_journey_submission_notifies_subscribers() {
        let root =
            tod_test_util::scratch_dir(format!("tod-fleet-store-queue-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let store = FleetStore::open(&root).unwrap();
        let mut rx = store.subscribe_changes();
        store
            .queue_journey_submission(uuid::Uuid::new_v4(), None, 1, "report")
            .unwrap();
        assert!(rx.try_recv().is_ok());
        drop(store);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn subscribe_and_list_tasks_round_trip() {
        let root =
            tod_test_util::scratch_dir(format!("tod-fleet-store-list-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let store = FleetStore::open(&root).unwrap();
        let mut rx = store.subscribe_changes();
        let id = uuid::Uuid::new_v4().to_string();
        store
            .enqueue(FleetMutation::InsertTask {
                task: FleetTask::new(&id, "Listed", "listed"),
            })
            .unwrap();
        store.writer().flush().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        store.projection.lock().unwrap().reload().unwrap();
        let tasks = store.list_tasks().unwrap();
        assert!(tasks.iter().any(|t| t.id == id));
        let _ = rx.try_recv();
        drop(store);
        let _ = fs::remove_dir_all(root);
    }
}

