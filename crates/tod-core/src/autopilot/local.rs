//! The autopilot run by the app on this machine: a task's runner when it
//! does not run in the cloud.
//!
//! [`LocalRun::start`] runs [`Autopilot`] on a thread of its own (it blocks
//! for as long as the agents work, hours at a time), through the app's
//! shared agent, which is locked for one provider call at a time
//! ([`SharedAgentAccess`]) so the app's own conversations keep going beside
//! it. It reports what it is doing as [`LocalEvent`]s and is paused or
//! stopped through [`LocalRun::pause`] and [`LocalRun::stop_now`]; both take
//! effect through the autopilot's [`StepHook`], so they never interrupt a
//! write.
//!
//! Everything a run knows is in the store and the autopilot's saved state,
//! so a run the app was closed on is simply started again: it reopens the
//! conversation that was in progress.

use super::{Autopilot, AutopilotState, Boundary, Budget, Outcome, PushRetrier, StepHook, Turn};
use crate::conversation::driver::{ConversationConfig, ConversationStatus, SharedAgentAccess};
use anyhow::{Context, Result};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::thread::JoinHandle;
use tod_agent::SharedAgent;
use tod_store::conversation::ProtocolKind;
use tod_store::fleet::FleetStore;
use tod_store::resume_activity;
use uuid::Uuid;

/// Who a local run names as the writer of its run state.
const WRITER: &str = "local";

/// The reason a run the user paused stopped with.
pub const PAUSED: &str = "paused";
/// The reason a run the user stopped mid-turn stopped with.
pub const STOPPED: &str = "stopped";
/// The reason a run stopped with when its daemon was replaced by a newer one.
/// Never saved as the run's outcome: the next daemon continues it, as it does
/// a run cut off (see [`Request::Handover`]).
pub const HANDOVER: &str = "handover";
/// The start of the reason a run stopped with when the app itself failed
/// (the store, the process docs), not the node's work.
pub const FAILED_PREFIX: &str = "failed: ";

/// Whether `outcome` is one the user asked for (Pause, Stop now).
pub fn stopped_by_user(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Stopped { reason } if reason == PAUSED || reason == STOPPED)
}

/// Whether the daemon handed this run over for its replacement to continue.
pub fn handed_over(outcome: &Outcome) -> bool {
    matches!(outcome, Outcome::Stopped { reason } if reason == HANDOVER)
}

/// What the user asked of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Run = 0,
    /// Stop at the next boundary: once the agent's turn ends.
    Pause = 1,
    /// Cancel the turn in flight and stop.
    StopNow = 2,
    /// The daemon hosting the run is being replaced: stop at the next
    /// boundary and leave the run unfinished (no outcome saved) for the next
    /// daemon to continue. Never the user's stop: it is only asked of a run
    /// nobody has paused or stopped ([`LocalRun::hand_over`]).
    Handover = 3,
    /// [`Request::Handover`], cancelling the turn in flight.
    HandoverNow = 4,
}

impl Request {
    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Pause,
            2 => Self::StopNow,
            3 => Self::Handover,
            4 => Self::HandoverNow,
            _ => Self::Run,
        }
    }
}

/// How often streamed parts alone are reported: they change with every token.
const PARTS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// What the run is doing right now.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Live {
    /// The conversation's protocol; `None` between conversations.
    pub protocol: Option<ProtocolKind>,
    pub conversation_id: Option<Uuid>,
    /// The turn in flight, with its streamed parts (sent at most every
    /// [`PARTS_INTERVAL`] while only they change).
    pub status: ConversationStatus,
    /// While the run waits on GitHub and polls it: when it reads it next
    /// (ms since the epoch).
    pub next_poll_ms: Option<i64>,
}

/// One node's runner as the host of its runs reports it: what the app shows
/// and what it is pushed when it changes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RunnerState {
    pub node: Uuid,
    /// A run is in progress.
    pub running: bool,
    /// A pause or stop was asked for and the run has not ended yet.
    pub pausing: bool,
    /// When the run in progress started (ms since the epoch).
    pub since: i64,
    pub live: Live,
    /// How the last run ended.
    pub outcome: Option<Outcome>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalEvent {
    Live(Live),
    /// The run ended. `Err` is a failure of the app itself; it is also saved
    /// as the run's outcome ([`FAILED_PREFIX`]) so it is not started again
    /// on the next launch.
    Finished(Result<Outcome, String>),
}

/// A run on its own thread.
pub struct LocalRun {
    node: Uuid,
    request: Arc<AtomicU8>,
    /// Set by [`Self::poll_now`]; the run clears it when it reads GitHub.
    poll: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LocalRun {
    /// Start (or continue) `node`'s run. With `renew_budget` the run gets a
    /// fresh budget first ([`Autopilot::renew_budget`]); with `user_go_on` (the user asked, not a timer or a restart) a stop at a round limit starts a fresh set of rounds ([`Autopilot::user_go_on`]). `on_event` is called
    /// on the run's thread.
    pub fn start(
        fleet: Arc<FleetStore>,
        agent: SharedAgent,
        config: ConversationConfig,
        node: Uuid,
        budget: Budget,
        renew_budget: bool,
        user_go_on: bool,
        on_event: impl FnMut(LocalEvent) + Send + 'static,
    ) -> Result<Self> {
        Self::start_requested(fleet, agent, config, node, budget, renew_budget, user_go_on, None, on_event)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_requested(
        fleet: Arc<FleetStore>,
        agent: SharedAgent,
        config: ConversationConfig,
        node: Uuid,
        budget: Budget,
        renew_budget: bool,
        user_go_on: bool,
        resume_at: Option<i64>,
        on_event: impl FnMut(LocalEvent) + Send + 'static,
    ) -> Result<Self> {
        Self::start_with(fleet, agent, config, node, budget, renew_budget, user_go_on, None, resume_at, on_event)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_with(
        fleet: Arc<FleetStore>,
        agent: SharedAgent,
        config: ConversationConfig,
        node: Uuid,
        budget: Budget,
        renew_budget: bool,
        user_go_on: bool,
        poll: Option<std::time::Duration>,
        resume_at: Option<i64>,
        mut on_event: impl FnMut(LocalEvent) + Send + 'static,
    ) -> Result<Self> {
        let request = Arc::new(AtomicU8::new(Request::Run as u8));
        // Starting the node is starting its ticket.
        crate::linear_sync::push(&fleet, node, crate::linear_sync::Milestone::Started);
        let data_root = config.data_root.clone();
        let hook_request = request.clone();
        let poll_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hook_poll = poll_flag.clone();
        let feed_override = crate::pr_readiness::feed_override();
        let thread = std::thread::Builder::new()
            .name(format!("autopilot-{node}"))
            .spawn(move || {
                let _resume = resume_at.map(|at| resume_activity::start(fleet.clone(), node, at));
                // The run reads GitHub as the thread that started it does.
                crate::pr_readiness::set_feed_override(feed_override);
                let mut hook = Hook::new(node, fleet.clone(), hook_request, hook_poll, &mut on_event);
                let result = (|| -> Result<Outcome> {
                    resume_activity::measure("Restore runner state", || hook.resume(&fleet))?;
                    let mut pilot = resume_activity::measure("Load the saved run", || Autopilot::new(config, node, budget))?;
                    if let Some(poll) = poll {
                        pilot = pilot.with_poll_interval(poll);
                    }
                    if renew_budget {
                        pilot.renew_budget()?;
                    } else if user_go_on {
                        pilot.user_go_on(&fleet)?;
                    }
                    let quota = pilot.state().quota_after_push.as_ref().filter(|wait| {
                        !user_go_on && !renew_budget && wait.acp_quota_due_at().is_some_and(|at| at > super::state::now_ms())
                    });
                    let outcome = if let Some(wait) = quota.cloned() {
                        let outcome = retry_push_during_quota(&fleet, &mut hook, wait)?;
                        if outcome.acp_quota_due_at().is_some() {
                            pilot.state.quota_after_push = None;
                        }
                        pilot.finish(outcome)?
                    } else {
                        let outcome = pilot.run_with(&fleet, &mut SharedAgentAccess(&agent), &mut hook);
                        // Before the run stops for a wait, a request, or the end.
                        // A failure is recorded on the node, never only logged
                        // (`push_at_run_end`); a boundary push that already failed
                        // in this run is not asked again, so one outage is one
                        // attempt on the node's wait, not two.
                        match outcome {
                            Ok(outcome) => push_at_run_end(&fleet, &data_root, node, outcome, hook.push_failed)?,
                            Err(err) => {
                                // The run's own error is the one shown; a push
                                // that could not even be recorded is said beside it.
                                let pushed = if hook.push_failed {
                                    Ok(None)
                                } else {
                                    match super::holds_change(&fleet, node) {
                                        Ok(true) => Ok(None),
                                        Ok(false) => push_branch_as(&fleet, node, PushRetrier::NextPush),
                                        Err(err) => Err(err),
                                    }
                                };
                                return Err(match pushed {
                                    Err(push) => err.context(format!("(and the branch push could not be recorded: {push:#})")),
                                    Ok(_) => err,
                                });
                            }
                        }
                    };
                    // A transient push failure at a step boundary stopped the
                    // run only to hand it back to the runner: it ends as a
                    // wait that the daemon resumes when it is due.
                    let outcome = push_retry_as_wait(&data_root, node, outcome, hook.push_retry.take())?;
                    let outcome = match &outcome {
                        Outcome::Stopped { reason } if reason.starts_with(FAILED_PREFIX) => {
                            match park_on_environment(&fleet, &data_root, node, reason)? {
                                Some(parked) => parked,
                                None => outcome,
                            }
                        }
                        _ => outcome,
                    };
                    // End the working lease before publishing the final state.
                    hook.let_go();
                    if handed_over(&outcome) {
                        // The checkpoint already lets the next daemon
                        // continue. Say so on a handover that finished here.
                        crate::run_state::record(
                            &fleet,
                            node,
                            crate::run_state::sending_now("handing over to the next tod-agentd; it continues by itself"),
                            WRITER,
                        )?;
                        return Ok(outcome);
                    }
                    crate::run_state::record(
                        &fleet,
                        node,
                        crate::run_state::for_outcome(&outcome, crate::run_state::Words::local()),
                        WRITER,
                    )?;
                    Ok(outcome)
                })();
                // A run that failed because this machine's Docker, container or
                // Treehouse is down waits for it with the others.
                let result = result.or_else(|err| match park_on_environment(&fleet, &data_root, node, &format!("{err:#}")) {
                    Ok(Some(parked)) => {
                        hook.let_go();
                        crate::run_state::record(
                            &fleet,
                            node,
                            crate::run_state::for_outcome(&parked, crate::run_state::Words::local()),
                            WRITER,
                        )?;
                        Ok(parked)
                    }
                    Ok(None) => Err(err),
                    Err(park) => Err(err.context(format!("(and it could not be parked: {park:#})"))),
                });
                let outcome = match &result {
                    Ok(Outcome::Done) => "Finished",
                    Ok(Outcome::NeedsHuman { .. }) => "Needs your input",
                    Ok(Outcome::BudgetExhausted { .. }) => "Budget exhausted",
                    Ok(Outcome::Stopped { .. }) => "Stopped",
                    Ok(Outcome::Waiting { .. }) => "Waiting",
                    Err(_) => "Failed",
                };
                resume_activity::complete(outcome, result.is_err());
                let result = result.map_err(|err| {
                    hook.let_go();
                    let error = format!("{err:#}");
                    tracing::warn!(%node, %error, "autopilot failed");
                    // Saved, so the next launch does not start it again.
                    if let Ok(mut state) = AutopilotState::load(&data_root, node) {
                        state.outcome = Some(Outcome::Stopped {
                            reason: format!("{FAILED_PREFIX}{error}"),
                        });
                        let _ = state.save(&data_root, node);
                    }
                    // A run that failed leaves that as its state too. If even
                    // that cannot be recorded the error says so beside the failure.
                    match crate::run_state::record(&fleet, node, crate::run_state::runner_failed(&error), WRITER) {
                        Ok(_) => error,
                        Err(record) => format!("{error} (and the run state could not be recorded: {record:#})"),
                    }
                });
                drop(hook);
                on_event(LocalEvent::Finished(result));
            })?;
        Ok(Self {
            node,
            request,
            poll: poll_flag,
            thread: Some(thread),
        })
    }

    pub fn node(&self) -> Uuid {
        self.node
    }

    /// Stop once the agent's turn ends.
    pub fn pause(&self) {
        // A user's pause also takes over a handover that has not ended the run.
        for from in [Request::Run, Request::Handover] {
            if self
                .request
                .compare_exchange(from as u8, Request::Pause as u8, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return;
            }
        }
    }

    /// The daemon is being replaced: stop at the next boundary without
    /// finishing, so the next daemon continues the run. A pause or stop the
    /// user already asked for is kept (it ends the run as the user's).
    pub fn hand_over(&self) {
        let _ = self.request.compare_exchange(
            Request::Run as u8,
            Request::Handover as u8,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }

    /// [`Self::hand_over`], cancelling the turn in flight.
    pub fn hand_over_now(&self) {
        for from in [Request::Run, Request::Handover] {
            if self
                .request
                .compare_exchange(from as u8, Request::HandoverNow as u8, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return;
            }
        }
    }

    /// Read GitHub now instead of waiting for the next scheduled poll. Does
    /// nothing unless the run is waiting on GitHub.
    pub fn poll_now(&self) {
        self.poll.store(true, Ordering::SeqCst);
    }

    /// Cancel the turn in flight and stop.
    pub fn stop_now(&self) {
        self.request.store(Request::StopNow as u8, Ordering::SeqCst);
    }

    pub fn requested(&self) -> Request {
        Request::from_u8(self.request.load(Ordering::SeqCst))
    }

    /// The run's thread has ended.
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Wait for the thread (tests).
    pub fn join(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(crate) struct Hook<'a, F: FnMut(LocalEvent)> {
    node: Uuid,
    fleet: Arc<FleetStore>,
    /// The run's proof that it is working (`tod_store::activity`): held while
    /// it works, let go while it waits on something outside. It is what
    /// `tod_core::next_actor` calls `Working`, and all of it.
    lease: Option<tod_store::activity::ActivityGuard>,
    /// The lease a quiet re-check takes when it does not end soon
    /// ([`LateLease`]).
    late: Option<LateLease>,
    /// Why the lease could not be taken; the run stops with it at its next
    /// boundary, since work that cannot prove it is running must not claim to.
    lease_error: Option<String>,
    /// Why the run state could not be recorded (`tod_store::run_state`); the
    /// run stops with it at its next boundary rather than leave the node
    /// saying something else.
    state_error: Option<String>,
    request: Arc<AtomicU8>,
    poll: Arc<std::sync::atomic::AtomicBool>,
    on_event: &'a mut F,
    /// The last [`Live`] reported, so an unchanged one is not sent again.
    last: Option<Live>,
    last_at: Option<std::time::Instant>,
    /// The run is waiting on something outside (`StepHook::waiting`), so
    /// reaching a step boundary does not show it as idle.
    waiting: bool,
    /// The run was resumed while the node's run state says it waits on
    /// something outside, and has done no work yet: the re-check of an overdue
    /// wait. The `waiting` row stays as it is (every flip to `working` is a
    /// change to watchers, and the push look can take minutes) until the run
    /// does work an agent or a push needs ([`Hook::begin_work`]).
    quiet: bool,
    /// What the run would have said while `quiet`.
    pending_say: Option<String>,
    /// A step boundary's push failed in a way asking again may fix: what to
    /// say and when to try again. The run stops with [`PUSH_RETRY`] and ends
    /// as this wait.
    pub(crate) push_retry: Option<(String, i64)>,
    /// A step boundary's push failed in this run (whatever came of it): the
    /// push at the run's end is not asked again, which would count one outage
    /// twice with no backoff between.
    pub(crate) push_failed: bool,
}

impl<'a, F: FnMut(LocalEvent)> Hook<'a, F> {
    pub(crate) fn new(
        node: Uuid,
        fleet: Arc<FleetStore>,
        request: Arc<AtomicU8>,
        poll: Arc<std::sync::atomic::AtomicBool>,
        on_event: &'a mut F,
    ) -> Self {
        Hook {
            node,
            fleet,
            lease: None,
            late: None,
            lease_error: None,
            state_error: None,
            request,
            poll,
            on_event,
            last: None,
            last_at: None,
            waiting: false,
            quiet: false,
            pending_say: None,
            push_retry: None,
            push_failed: false,
        }
    }
}

impl<F: FnMut(LocalEvent)> Hook<'_, F> {
    fn report(&mut self, live: Live) {
        let Some(last) = &self.last else {
            return self.send(live);
        };
        if *last == live {
            return;
        }
        // Only the streamed parts moved: not every token.
        let parts_only = {
            let mut probe = live.clone();
            probe.status.parts = last.status.parts.clone();
            probe == *last
        };
        let recent = self.last_at.is_some_and(|at| at.elapsed() < PARTS_INTERVAL);
        if !(parts_only && recent) {
            self.send(live);
        }
    }

    fn send(&mut self, live: Live) {
        self.last_at = Some(std::time::Instant::now());
        self.last = Some(live.clone());
        (self.on_event)(LocalEvent::Live(live));
    }

    fn requested(&self) -> Request {
        Request::from_u8(self.request.load(Ordering::SeqCst))
    }

    /// Let go of every lease the run holds.
    fn let_go(&mut self) {
        self.late = None;
        self.lease = None;
    }

    /// Hold the run's lease if it is not held.
    fn hold(&mut self) {
        if self.lease.is_some() {
            return;
        }
        let owner = crate::next_actor::this_process();
        match tod_store::activity::ActivityGuard::start(
            &self.fleet,
            self.node,
            tod_store::activity::KIND_RUN,
            &owner,
        ) {
            Ok(guard) => {
                self.lease = Some(guard);
                self.late = None;
            }
            Err(err) => self.lease_error = Some(format!("{err:#}")),
        }
    }
}

/// How long a quiet re-check may go without saying it works.
const QUIET_FOR: std::time::Duration = std::time::Duration::from_secs(2 * 60);

/// The run lease of a quiet re-check ([`Hook::quiet`]) that takes long:
/// without it the node read as "nothing is looking at it", and told the user
/// so, while the run was looking.
pub(crate) struct LateLease {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LateLease {
    pub(crate) fn start(fleet: Arc<FleetStore>, node: Uuid, after: std::time::Duration) -> Result<Self> {
        use std::sync::mpsc::RecvTimeoutError::Timeout;
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::Builder::new().name("late-lease".into()).spawn(move || {
            if stopped.recv_timeout(after) != Err(Timeout) {
                return;
            }
            let owner = crate::next_actor::this_process();
            match tod_store::activity::ActivityGuard::start(&fleet, node, tod_store::activity::KIND_RUN, &owner) {
                // Held until the sender is dropped, which is the only way out.
                Ok(_held) => while stopped.recv().is_ok() {},
                Err(err) => tracing::error!(%node, "a long re-check could not say it is running: {err:#}"),
            }
        })?;
        Ok(Self { stop: Some(stop), thread: Some(thread) })
    }
}

impl Drop for LateLease {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("a re-check's lease thread panicked");
        }
    }
}

/// Why a run stopped to retry a push that failed for a reason asking again
/// may fix; it ends as [`Outcome::Waiting`] (`Hook::push_retry`).
pub(crate) const PUSH_RETRY: &str = "push-retry";

/// Push the node's own branch, so finished work is on the remote and the next
/// machine has it. `Ok(None)` when it is there (or the node has no checkout of
/// its own). A failure is recorded on the node (`branch_push_failed`: counted
/// and shown by `next_actor`, with the repository and git's own words) and
/// comes back as how the run must end: waiting to retry, for a failure asking
/// again may fix, else stopped failed.
///
/// What blocks: every failure of an attempted push, because the work it
/// leaves behind exists only on this machine, and the steps after it, Reset
/// environment, Migrate and the sandbox delete all refuse or lose it. What
/// does not: a push with nothing to send is never attempted, a node with no
/// checkout of its own has none, and the push at the run's end, where nothing
/// is left to block, is recorded without changing the outcome.
#[cfg(test)]
pub(crate) fn push_branch(fleet: &FleetStore, node: Uuid) -> Result<Option<Outcome>> {
    push_branch_as(fleet, node, PushRetrier::Run)
}

fn push_branch_as(fleet: &FleetStore, node: Uuid, retrier: PushRetrier) -> Result<Option<Outcome>> {
    push_branch_notifying(fleet, node, retrier, false, || {})
}

fn push_branch_notifying(
    fleet: &FleetStore,
    node: Uuid,
    retrier: PushRetrier,
    agent_turn_follows: bool,
    on_push: impl FnOnce(),
) -> Result<Option<Outcome>> {
    if tod_store::replay_guard::active() {
        return Ok(None);
    }
    // The one local place every runner push goes through: commits tod's records
    // do not cover are not pushed (nor is origin's branch merged in to push
    // them), whoever asked (gap 163). The callers' own `holds_change` look
    // comes first; this is the guard for one that forgets it.
    if super::holds_change(fleet, node)? {
        tracing::info!(%node, "the branch holds commits tod has not reviewed: not pushed until the review clears them");
        return Ok(None);
    }
    match tod_store::fleet::provision::push_node_branch_notifying(fleet, &node.to_string(), on_push) {
        Ok(pushed) => {
            super::branch_push_ok(fleet, node)?;
            if let Some(branch) = pushed {
                tracing::debug!(%node, %branch, "pushed the branch");
            }
            Ok(None)
        }
        // Uncommitted files git will not merge over (gap 176): at a step boundary
        // an agent turn follows, and its opening and continuations name the files
        // (`conversation::implement`), so the run goes on rather than stop on
        // something only a commit or a discard clears; resuming would fail at the
        // same boundary before any turn. With no turn to follow (the run's end),
        // it is the stop below, which names the files and the repository.
        Err(err) if agent_turn_follows && tod_store::fleet::provision::uncommitted_blocker(&err).is_some() => {
            super::note_uncommitted_block(fleet, node, &crate::lifecycle::current_state(fleet, node)?, err)?;
            Ok(None)
        }
        Err(err) => {
            let error = format!("{err:#}");
            tracing::warn!(%node, "pushing the branch: {error}");
            super::branch_push_failed(fleet, node, &error, retrier).map(Some)
        }
    }
}

/// A run that stopped with [`PUSH_RETRY`] ends as the wait its failed push
/// recorded (`retry`: what to say, and when to try again), saved as the run's
/// own so the daemon resumes it when due. Any other outcome is unchanged.
pub(crate) fn push_retry_as_wait(
    data_root: &std::path::Path,
    node: Uuid,
    outcome: Outcome,
    retry: Option<(String, i64)>,
) -> Result<Outcome> {
    match (&outcome, retry) {
        (Outcome::Stopped { reason }, Some((what, due_at_ms))) if reason == PUSH_RETRY => {
            let waiting = Outcome::Waiting { what, due_at_ms };
            save_outcome(data_root, node, &waiting)?;
            Ok(waiting)
        }
        _ => Ok(outcome),
    }
}

/// The wait a run ends as when `error` says something this machine provides is
/// down (`crate::incident::environment`), saved as the run's own.
fn park_on_environment(
    fleet: &FleetStore,
    data_root: &std::path::Path,
    node: Uuid,
    error: &str,
) -> Result<Option<Outcome>> {
    let parked = crate::incident::environment::park(fleet, node, "running the task", error)?;
    if let Some(outcome) = &parked {
        save_outcome(data_root, node, outcome)?;
    }
    Ok(parked)
}

/// Saves `outcome` as the run's own, so the daemon (which reads the saved run)
/// and `next_actor` see how it ended.
fn save_outcome(data_root: &std::path::Path, node: Uuid, outcome: &Outcome) -> Result<()> {
    let mut state = AutopilotState::load(data_root, node)?;
    state.outcome = Some(outcome.clone());
    state.save(data_root, node)
}

/// The push when a run ends with `outcome`, which the run's own end does not
/// change except in one case. The failure is always recorded on the node
/// (`branch_push_failed`), and a failure the branch's own state refuses
/// (a refusal, the last attempt) leaves the outcome alone: the node is the
/// user's by its failed `git:push` wait.
///
/// A transient failure needs somebody to try again, and a wait nobody retries
/// goes past due and reads as "You: nothing is looking at it":
/// - the run ends `Done` or `Waiting`, which the daemon resumes (a waiting run
///   at its time, and a resumed run pushes again): the run ends as a wait on
///   the push, at the earlier of the two times, with the next attempt counted;
/// - any other end (a request, a pause, a stop, a budget) is not resumed by
///   itself, so the failure is recorded as a plain error with no retry time
///   (`PushRetrier::NextPush`), and the push of the next step, when the run
///   goes on, clears or counts it.
///
/// `boundary_push_failed`: a step boundary's push failed in this run, and was
/// already counted and backed off; it is not pushed again here.
pub(crate) fn push_at_run_end(
    fleet: &FleetStore,
    data_root: &std::path::Path,
    node: Uuid,
    outcome: Outcome,
    boundary_push_failed: bool,
) -> Result<Outcome> {
    // A change held for tod's review stays off the pull request
    // (`super::holds_change`); the checkout keeps it, and a worktree with
    // unpushed commits is never released.
    if boundary_push_failed || super::holds_change(fleet, node)? {
        return Ok(outcome);
    }
    let resumed = matches!(outcome, Outcome::Done | Outcome::Waiting { .. });
    let retrier = if resumed { PushRetrier::Run } else { PushRetrier::NextPush };
    match push_branch_as(fleet, node, retrier)? {
        Some(Outcome::Waiting { what, due_at_ms }) => {
            let push_due_at_ms = due_at_ms;
            let due_at_ms = match &outcome {
                Outcome::Waiting { due_at_ms: own, .. } => due_at_ms.min(*own),
                _ => due_at_ms,
            };
            let waiting = Outcome::Waiting { what, due_at_ms };
            let mut state = AutopilotState::load(data_root, node)?;
            if let Some(quota_due_at_ms) = outcome.acp_quota_due_at() {
                tracing::info!(%node, push_due_at_ms, quota_due_at_ms, "branch retry scheduled during an agent quota wait");
                state.quota_after_push = Some(outcome);
            }
            state.outcome = Some(waiting.clone());
            state.workflow_wait = None;
            state.save(data_root, node)?;
            Ok(waiting)
        }
        _ => Ok(outcome),
    }
}

/// An earlier branch wake can push and update the retry count. Only the
/// quota wake (or an explicit Resume) can get back to an agent turn.
fn retry_push_during_quota(
    fleet: &FleetStore,
    hook: &mut Hook<'_, impl FnMut(LocalEvent)>,
    quota: Outcome,
) -> Result<Outcome> {
    let stopped = match hook.at(fleet, Boundary::Wait)? {
        Some(reason) => Some(reason),
        None => hook.at(fleet, Boundary::Step)?,
    };
    match stopped {
        Some(reason) if reason == PUSH_RETRY => {
            let (what, due_at_ms) = hook.push_retry.take().context("the failed branch push has no retry time")?;
            let quota_at = quota.acp_quota_due_at().context("the saved quota wait has no deadline")?;
            Ok(Outcome::Waiting { what, due_at_ms: due_at_ms.min(quota_at) })
        }
        Some(reason) => Ok(Outcome::Stopped { reason }),
        None => Ok(quota),
    }
}

impl<F: FnMut(LocalEvent)> Hook<'_, F> {
    /// The run starts: it is working, unless the node's row says it waits on
    /// something outside, in which case it re-checks quietly until it has
    /// work (gap 79).
    pub(crate) fn resume(&mut self, fleet: &FleetStore) -> Result<()> {
        let node = self.node;
        let row = fleet.read(|conn| Ok(tod_store::run_state::get(conn, node)?))?;
        if row.is_some_and(|r| r.reason_kind == crate::run_state::kind::WAITING_OUTSIDE) {
            self.quiet = true;
            self.late = Some(LateLease::start(self.fleet.clone(), node, QUIET_FOR)?);
            return Ok(());
        }
        crate::run_state::record(fleet, node, crate::run_state::working("running on this machine"), WRITER)?;
        Ok(())
    }

    /// Real work starts (a push the remote needs, an agent turn, a step of
    /// the phase): a quiet run now says so.
    fn begin_work(&mut self, what: Option<&str>) {
        if !self.quiet {
            return;
        }
        self.quiet = false;
        let what = what.map(str::to_string).or_else(|| self.pending_say.take());
        let what = what.unwrap_or_else(|| "running on this machine".to_string());
        self.say(&what);
        self.hold();
    }

    /// Say in the node's run state what this runner is doing now.
    fn say(&mut self, what: &str) {
        if self.quiet {
            self.pending_say = Some(what.to_string());
            return;
        }
        if let Err(err) = crate::run_state::record(&self.fleet, self.node, crate::run_state::working(what), WRITER) {
            self.state_error = Some(format!("{err:#}"));
        }
    }
}

impl<F: FnMut(LocalEvent)> StepHook for Hook<'_, F> {
    fn working_on(&mut self, what: &str) {
        self.begin_work(Some(what));
        self.say(what);
    }

    fn wait_over(&mut self) {
        self.begin_work(Some("running on this machine"));
    }

    fn at(&mut self, fleet: &FleetStore, boundary: Boundary) -> Result<Option<String>> {
        let mut blocked: Option<String> = None;
        // Not while a change is held for tod's review (`super::holds_change`):
        // the pull request's agent pushes it once the review cleared it.
        if boundary == Boundary::Step && !super::holds_change(fleet, self.node)? {
            // Pushing can take seconds in a checkout with submodules, so a push
            // that really runs says so, and begins work for a quiet run. A step
            // boundary where the remote already has the branch says nothing
            // (gap 81): only the push's own callback makes the claim.
            let node = self.node;
            let pushed = resume_activity::measure("Check whether the branch needs pushing", || {
                push_branch_notifying(fleet, node, PushRetrier::Run, true, || {
                    self.begin_work(Some("saving the branch to GitHub"));
                    self.say("saving the branch to GitHub");
                })
            })?;
            self.push_failed |= pushed.is_some();
            match pushed {
                None => {}
                Some(Outcome::Waiting { what, due_at_ms }) => {
                    self.push_retry = Some((what, due_at_ms));
                    blocked = Some(PUSH_RETRY.to_string());
                }
                Some(Outcome::Stopped { reason }) => blocked = Some(reason),
                Some(other) => anyhow::bail!("pushing the branch ended the run as {other:?}"),
            }
            if !self.waiting && !self.quiet {
                // A group of skills run in its own session said so at the last
                // step; the next one is the run at large again.
                self.say("running on this machine");
                self.report(Live::default());
                self.hold();
            }
        }
        if let Some(error) = self.lease_error.take() {
            anyhow::bail!("{error}");
        }
        if let Some(error) = self.state_error.take() {
            anyhow::bail!("{error}");
        }
        Ok(match self.requested() {
            // A user's pause or stop wins over a failing push, which stays
            // recorded on the node either way.
            Request::Run => blocked,
            Request::Pause => Some(PAUSED.to_string()),
            Request::StopNow => Some(STOPPED.to_string()),
            Request::Handover | Request::HandoverNow => Some(HANDOVER.to_string()),
        })
    }

    fn waiting(&mut self, on: Option<&str>, next_poll_ms: Option<i64>) {
        self.waiting = on.is_some();
        let draft = match on {
            Some(what) => crate::run_state::waiting_outside(what),
            None if self.quiet => {
                // Not work yet: the wait row stays until something is done.
                self.pending_say = Some("running on this machine".to_string());
                return;
            }
            None => crate::run_state::working("running on this machine"),
        };
        if let Err(err) = crate::run_state::record(&self.fleet, self.node, draft, WRITER) {
            self.state_error = Some(format!("{err:#}"));
        }
        // Waiting on GitHub or a person is not working: the node says whose
        // turn it is instead (`tod_core::next_actor`).
        if on.is_some() {
            self.let_go();
        } else {
            self.hold();
        }
        if let Some(on) = on {
            self.report(Live {
                protocol: Some(ProtocolKind::Pr),
                conversation_id: None,
                status: ConversationStatus {
                    running: true,
                    activity: Some(on.to_string()),
                    ..Default::default()
                },
                next_poll_ms,
            });
        }
    }

    fn poll_requested(&mut self) -> bool {
        self.poll.swap(false, Ordering::SeqCst)
    }

    fn watch(&mut self, turn: Turn<'_>) -> Option<String> {
        self.begin_work(None);
        match self.requested() {
            Request::StopNow => return Some(STOPPED.to_string()),
            Request::HandoverNow => return Some(HANDOVER.to_string()),
            _ => {}
        }
        let status = turn.status.clone();
        self.report(Live {
            protocol: Some(turn.protocol),
            conversation_id: turn.conversation_id,
            status,
            next_poll_ms: None,
        });
        None
    }
}
