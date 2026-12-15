//! What the autopilot keeps of its own between restarts. Everything it decides
//! from is in the store; this is only its run's bookkeeping, one JSON file
//! per node under the data root, replaced atomically on every save.

use super::Outcome;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

/// The file the app puts in a cloud node's supervisor state directory to ask
/// for a new session; the supervisor takes it (and deletes it) at its next
/// stopping point, or when it wakes.
pub const FRESH_SESSION_REQUEST_FILE: &str = "fresh-session";

/// The file the app puts in a cloud node's supervisor state directory to
/// cancel the turn in flight ("Stop now"): the supervisor sees it while the
/// turn runs, cancels it and deletes the file.
pub const STOP_NOW_REQUEST_FILE: &str = "stop-now";

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Where `node`'s autopilot state is saved.
pub fn state_path(data_root: &Path, node: Uuid) -> PathBuf {
    data_root.join("autopilot").join(format!("{node}.json"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutopilotState {
    /// When the run started (ms since the epoch).
    pub started_at_ms: i64,
    /// Time spent working (ms), summed over every stretch the autopilot ran:
    /// the time budget counts this, not time asleep between wakes.
    #[serde(default)]
    pub active_ms: u64,
    /// When the stretch running now began; not saved (a restart begins a
    /// new one).
    #[serde(skip)]
    pub active_since_ms: Option<i64>,
    /// Conversations started or reopened over the whole run (every state),
    /// held to the run's ceiling (`Budget::max_run_sessions`).
    pub sessions: u32,
    /// The same sessions by the stay in a lifecycle state they were spent
    /// in, and by state over the run, and where the stay's time began: the
    /// per-stay budget (`Budget::max_sessions`, `Budget::max_duration`)
    /// counts the stay, and a stop for either says what the sessions were.
    #[serde(default)]
    pub session_counts: SessionCounts,
    /// The conversation in progress, reopened by a restart.
    pub current: Option<CurrentStep>,
    /// Every finished step, in order.
    pub steps: Vec<StepRecord>,
    /// How the last run stopped; `None` while one runs.
    pub outcome: Option<Outcome>,
    /// The workflow visit that owns the saved timed outcome, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_wait: Option<Uuid>,
    /// The quota wait to restore after a local branch retry takes over the
    /// next wake. The branch and the agent can be ready at different times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_after_push: Option<Outcome>,
    /// Retries already scheduled for each renewable ACP usage window.
    /// Retained across wakes, cleared when a turn succeeds.
    #[serde(default)]
    pub acp_quota_retries: AcpQuotaRetries,
    /// Waits already spent on a git-transport outage
    /// ([`super::Autopilot::git_transport_failed`]); kept across wakes, so the
    /// count holds with the incident switch off, and cleared by the user.
    #[serde(default)]
    pub git_transport_waits: u32,
    /// The user asked for the next run's agent to start a new session
    /// instead of continuing or reopening one; the run clears it as it
    /// starts ([`super::Autopilot::new`]).
    #[serde(default)]
    pub fresh_session: bool,
    /// The run's loop counters, where the app reads them to show them.
    #[serde(default)]
    pub loops: LoopCounters,
    /// Later groups of the phase's skills still owed after the step that
    /// just finished; run before anything else, so an interruption resumes
    /// at the group it stopped in instead of moving on without it.
    #[serde(default)]
    pub pending_groups: Option<PendingGroups>,
    /// In `pr_draft`: the pull request's agent made its change for the
    /// feedback (committed, not pushed) and tod's own review of it, then the
    /// push and the answers, are still owed (`super::Autopilot::babysit`).
    /// Saved so a restart goes on with the review instead of asking for the
    /// change again.
    #[serde(default)]
    pub pr_change: Option<PrChange>,
    /// The heads tod had the pull request's agent push after its review (the
    /// local head before each push turn), newest last and at most
    /// [`TOD_PUSHED_KEPT`]: a head the pull request shows later, once GitHub
    /// caught up, is still tod's own push, never an unreviewed one
    /// (`crate::pr_pushes`).
    #[serde(default)]
    pub tod_pushed: Vec<String>,
    /// The reruns tod asked GitHub for of a CI job that failed for the
    /// infrastructure's reasons, one per (pull request, head, check)
    /// (`super::Autopilot::rerun_infra_failures`), newest last, at most
    /// [`MECHANICAL_KEPT`].
    #[serde(default)]
    pub infra_reruns: Vec<InfraRerun>,
    /// How often tod's configured fixer ran for a failing CI check
    /// (`super::Autopilot::run_ci_fixers`), per (pull request, check).
    #[serde(default)]
    pub ci_fix_attempts: Vec<CiFixAttempt>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpQuotaRetries {
    pub five_hour: u8,
    pub weekly: u8,
}

impl AcpQuotaRetries {
    /// Count one scheduled quota check. Returns its attempt and limit, or
    /// the limit alone if this window's checks have already been exhausted.
    pub fn reserve(&mut self, window: tod_store::incident_class::AcpUsageWindow) -> std::result::Result<(u8, u8), u8> {
        use tod_store::incident_class::AcpUsageWindow;
        let (attempt, max) = match window {
            AcpUsageWindow::FiveHour => (&mut self.five_hour, 5),
            AcpUsageWindow::Weekly => (&mut self.weekly, 7),
        };
        if *attempt >= max {
            return Err(max);
        }
        *attempt += 1;
        Ok((*attempt, max))
    }
}

/// How many entries of [`AutopilotState::infra_reruns`] and
/// [`AutopilotState::ci_fix_attempts`] are kept.
pub const MECHANICAL_KEPT: usize = 32;

/// tod's reruns of one CI check at one head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfraRerun {
    pub pr: String,
    pub head: String,
    pub check: String,
    /// Reruns asked for so far.
    pub count: u32,
    /// When the last one was asked (ms since the epoch).
    pub at_ms: i64,
    /// Whether the check's passing after a rerun is already recorded as a flake.
    #[serde(default)]
    pub flaked: bool,
    /// A flake probe ([`super::api_work::probe_flakes`]): the check failed an
    /// ordinary way and tod reran it once before asking anyone. Kept apart
    /// from the infrastructure reruns of the same check and head.
    #[serde(default)]
    pub probe: bool,
}

/// How often the configured fixer ran for one CI check of one pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiFixAttempt {
    pub pr: String,
    pub check: String,
    pub count: u32,
}

/// How many of the heads tod pushed are kept ([`AutopilotState::tod_pushed`]).
pub const TOD_PUSHED_KEPT: usize = 8;

/// A change the pull request's agent is making for feedback in `pr_draft`,
/// not yet reviewed by tod or pushed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrChange {
    /// When the round began (ms since the epoch): a change saved in an
    /// earlier stay in the state is dropped.
    pub started_ms: i64,
    /// The branch's change against its base before the agent's turn
    /// (`crate::pr_draft_review::branch_change`).
    pub before: String,
    /// When the agent's turn that made the change ended; `None` until it
    /// has (a restart asks for the change again). The reviews of the change
    /// are the ones started after.
    pub made_at_ms: Option<i64>,
    /// Whether the turn changed the branch's own change: when it did not (a
    /// merge of the base alone), no review of it is owed.
    pub changed: bool,
    /// Whether the pull request conflicted with its base when the round
    /// began: the agent's turn resolves it, and a resolution is always
    /// reviewed.
    #[serde(default)]
    pub conflict: bool,
    /// Commits found on the branch and not pushed (a conversation the user
    /// directs commits rather than pushing), adopted to be reviewed before
    /// they are pushed (`crate::pr_pushes::held_for`), rather than a change
    /// the pull request's agent made for feedback.
    #[serde(default)]
    pub held: bool,
}

impl PrChange {
    /// A round that began and holds nothing: the agent's turn for it never
    /// ended with a change recorded (a stop, a restart or a deploy in the
    /// turn), and nothing was adopted. It owes no review and no push, so it
    /// blocks nothing (gap 179); a round with work still to do makes a new one.
    pub fn holds_nothing(&self) -> bool {
        self.made_at_ms.is_none() && !self.held
    }
}

/// The run's sessions by where they were spent, and the current stay
/// ([`AutopilotState::session_counts`]). The run's totals are
/// [`AutopilotState::sessions`] and [`AutopilotState::elapsed`]; this says
/// what they were made of, and how much of them is the stay's.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCounts {
    /// The lifecycle state of the stay counted in `stay` (empty before the
    /// first session, and in a state saved before stays were counted).
    #[serde(default)]
    pub stay_state: String,
    /// The current stay's sessions, by protocol (`ProtocolKind::as_str`,
    /// `workflow` for a workflow's agent action).
    #[serde(default)]
    pub stay: BTreeMap<String, u32>,
    /// The run's sessions by the lifecycle state they were spent in.
    #[serde(default)]
    pub by_state: BTreeMap<String, u32>,
    /// The run's time worked ([`AutopilotState::elapsed`], ms) when the
    /// stay began: the stay's time is what the run worked since.
    #[serde(default)]
    pub stay_since_ms: u64,
}

impl SessionCounts {
    /// The node is in `state`, the run having worked `worked_ms`. A state
    /// other than the stay's begins a new stay: a move on or back (a
    /// send-back is one; its own guard caps those loops) starts its counts
    /// again.
    pub fn enter(&mut self, state: &str, worked_ms: u64) {
        if self.stay_state != state {
            self.stay_state = state.to_string();
            self.clear_stay(worked_ms);
        }
    }

    /// One session of `kind` started in `state` ([`Self::enter`] first).
    pub fn note(&mut self, state: &str, kind: &str, worked_ms: u64) {
        self.enter(state, worked_ms);
        *self.stay.entry(kind.to_string()).or_insert(0) += 1;
        *self.by_state.entry(state.to_string()).or_insert(0) += 1;
    }

    /// The sessions of the stay in `state` so far: none when the node is
    /// no longer in the state the last ones were spent in.
    pub fn in_stay(&self, state: &str) -> u32 {
        if self.stay_state == state { self.stay.values().sum() } else { 0 }
    }

    /// The time the stay in `state` has worked so far, the run having worked
    /// `worked_ms`: none when the node is no longer in that state.
    pub fn stay_worked_ms(&self, state: &str, worked_ms: u64) -> u64 {
        if self.stay_state == state { worked_ms.saturating_sub(self.stay_since_ms) } else { 0 }
    }

    /// The current stay's sessions by protocol, most first (ties by name).
    pub fn stay_breakdown(&self) -> Vec<(String, u32)> {
        most_first(&self.stay)
    }

    /// The run's sessions by state, most first (ties by name).
    pub fn run_breakdown(&self) -> Vec<(String, u32)> {
        most_first(&self.by_state)
    }

    /// The stay starts its counts again, the run having worked `worked_ms`
    /// (a new state, the user asked to redo it or go on, the pull request
    /// rests with a person).
    pub fn clear_stay(&mut self, worked_ms: u64) {
        self.stay.clear();
        self.stay_since_ms = worked_ms;
    }
}

fn most_first(counts: &BTreeMap<String, u32>) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = counts.iter().map(|(k, v)| (k.clone(), *v)).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// The later skill groups (`lifecycle_config::groups`, 1 and up) a finished
/// step still owes, and where it is among them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingGroups {
    /// `ProtocolKind::as_str` of the conversations they run as.
    pub protocol: String,
    /// The lifecycle config's phase key.
    pub phase_key: String,
    /// The node's state when they became owed: they are dropped if it moved.
    pub lifecycle: String,
    /// The next group to run (1-based among the later ones: group index).
    pub next: usize,
}

/// How many times the same problem may come back in the same state before
/// the run stops and asks the user ([`LoopCounters::note`]).
pub const CYCLE_LIMIT: u32 = 3;

/// How many reviews a node may have in one stay in `review` before the run
/// stops and asks the user: review, fix, review again, and so on, until a
/// review finds nothing. Reaching it means the two are not converging. This
/// is the default; `lifecycle.review_round_limit` in the settings overrides it.
pub const REVIEW_ROUND_LIMIT: u32 = tod_store::settings::DEFAULT_REVIEW_ROUND_LIMIT;

/// Everything that counts a loop the run is in. Sessions
/// ([`AutopilotState::sessions`]) stays beside it; this holds the rest,
/// so one place says how far each loop has gone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoopCounters {
    /// Consecutive rounds of work on the pull request's feedback
    /// ([`crate::pr_readiness::Work::is_feedback`]) that have not got it
    /// clear; reset when it is clear or waits for a person.
    #[serde(default)]
    pub pr_rounds: u32,
    /// Consecutive agent turns that left the pull request exactly as it was
    /// while work the agent could fix was shown. Persisted so a run that is
    /// resumed (or woken) does not start the count again; reset with
    /// `pr_rounds`.
    #[serde(default)]
    pub pr_unchanged: u32,
    /// Consecutive rounds whose only work was merging a moved base branch in,
    /// since the pull request last was clear or waited for a person.
    #[serde(default)]
    pub pr_housekeeping_rounds: u32,
    /// When the last such round started (ms since the epoch).
    #[serde(default)]
    pub pr_housekeeping_at_ms: i64,
    /// When tod last merged a moved base in on GitHub itself
    /// (`Autopilot::update_branches`; ms since the epoch).
    #[serde(default)]
    pub pr_base_updated_at_ms: i64,
    /// Consecutive gate looks that waited only for tod to bring an approved
    /// pull request up to date (`Autopilot::up_to_date_net`), and the failing
    /// detail they were for (it names the pull request); bounded so the wait
    /// is never endless.
    #[serde(default)]
    pub up_to_date_waits: u32,
    #[serde(default)]
    pub up_to_date_key: String,
    /// Evaluator rejections in the current stay in the state being judged.
    #[serde(default)]
    pub evaluator_rejections: u32,
    /// Rejections before an explicit resume or rerun do not spend the new allowance.
    #[serde(default)]
    pub evaluation_floor_ms: i64,
    /// Reviews started in the current stay in `review`. Each is a round of
    /// review, then fix; the run stops for the user at [`REVIEW_ROUND_LIMIT`].
    #[serde(default)]
    pub review_rounds: u32,
    /// Times failing checks (`tod_core::checks`) went to the fix agent since
    /// they last all passed; the run stops for the user at the review round
    /// limit (`lifecycle.review_round_limit`).
    #[serde(default)]
    pub check_rounds: u32,
    /// Reviews of the pull request's draft started before this (ms since the
    /// epoch) are not counted toward the review round limit: a user's go-on
    /// after a [`crate::autopilot::NeedsHuman::ReviewNotConverging`] stop moves
    /// it to now, as those rounds are counted from the database, not here.
    #[serde(default)]
    pub review_floor_ms: i64,
    /// The fingerprint of the files the failing checks were last sent to the
    /// fix agent for: failing again on the same files means it changed nothing.
    #[serde(default)]
    pub checks_sent: Option<String>,
    /// The checks (their `quick_fixes::check_key`) a quick fix was tried on
    /// since the failing checks last all passed: each gets one attempt there,
    /// a failure after the Fix protocol went to work on it is not tried again
    /// (`doc/requests/design.md` section 5).
    #[serde(default)]
    pub quick_fix_tried: Vec<String>,
    /// What each check round since the checks last all passed did, one line a
    /// round (which quick fixes made which check pass, what went to the Fix
    /// agent and which of it a quick fix broke), for the
    /// [`crate::autopilot::NeedsHuman::ChecksNotConverging`] stop.
    #[serde(default)]
    pub check_attempts: Vec<String>,
    /// The untracked files the checkout held when the review round in
    /// progress started (`crate::review_leftovers`): what it holds beyond
    /// them when the round is done is what the round left. `None` outside a
    /// round, and for a round an older run started.
    #[serde(default)]
    pub review_untracked_before: Option<Vec<String>>,
    /// Times the app reopened the node's implementation because its code was
    /// lost ([`crate::lost_work`]); once is the repair, again means the rebuilt
    /// work is gone too and the run stops for the user.
    #[serde(default)]
    pub lost_work_reopens: u32,
    /// Times a failed verification sent the node back to be fixed.
    #[serde(default)]
    pub fix_cycles: u32,
    /// How often each problem has come back, keyed `<state>|<what>`
    /// (a failing obligation, or what an evaluator asked for).
    #[serde(default)]
    pub cycles: BTreeMap<String, u32>,
}

impl LoopCounters {
    /// `what` failed again in `state`: its count so far, this time included.
    pub fn note(&mut self, state: &str, what: &str) -> u32 {
        let count = self.cycles.entry(format!("{state}|{what}")).or_insert(0);
        *count += 1;
        *count
    }

    /// Forgets what `state` had counted that is not in `still`: those
    /// problems are gone, so a different one failing next is progress.
    pub fn keep_only(&mut self, state: &str, still: &[String]) {
        let prefix = format!("{state}|");
        self.cycles.retain(|key, _| {
            key.strip_prefix(&prefix)
                .is_none_or(|what| still.iter().any(|s| s == what))
        });
    }

    /// Starts counting again: the user has seen why the run stopped.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentStep {
    /// `ProtocolKind::as_str`.
    pub protocol: String,
    /// The node's state when it started; a conversation is only reopened in
    /// the same state.
    pub lifecycle: String,
    pub conversation_id: Uuid,
    /// The group of the phase's skills the conversation works with (0: the
    /// phase agent's own), so a restart reopens the right session.
    #[serde(default)]
    pub skill_group: usize,
    /// For a review round, the risk reviewer's conversation beside this one
    /// (the main reviewer's, the round's lead), once it was started: a
    /// restart reopens both (`tod_store::review::round`).
    #[serde(default)]
    pub partner: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRecord {
    /// A protocol (`implementation`, `gate_check`, …), `advance`, or
    /// `fix_failed`.
    pub step: String,
    pub from: String,
    pub to: String,
    pub conversation_id: Option<Uuid>,
    pub at_ms: i64,
}

impl AutopilotState {
    pub fn fresh() -> Self {
        Self {
            started_at_ms: now_ms(),
            active_ms: 0,
            active_since_ms: None,
            sessions: 0,
            session_counts: SessionCounts::default(),
            current: None,
            steps: Vec::new(),
            outcome: None,
            workflow_wait: None,
            quota_after_push: None,
            acp_quota_retries: AcpQuotaRetries::default(),
            git_transport_waits: 0,
            fresh_session: false,
            loops: LoopCounters::default(),
            pending_groups: None,
            pr_change: None,
            tod_pushed: Vec::new(),
            infra_reruns: Vec::new(),
            ci_fix_attempts: Vec::new(),
        }
    }

    /// `node`'s saved state, or a fresh one.
    pub fn load(data_root: &Path, node: Uuid) -> Result<Self> {
        let path = state_path(data_root, node);
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("read autopilot state {}", path.display())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::fresh()),
            Err(err) => Err(err).with_context(|| format!("read {}", path.display())),
        }
    }

    /// Ask that the next run of `node` start its agent in a new session.
    pub fn request_fresh_session(data_root: &Path, node: Uuid) -> Result<()> {
        let mut state = Self::load(data_root, node)?;
        state.fresh_session = true;
        state.save(data_root, node)
    }

    /// Ask that the next run of `node` redo its state from the top, as if it
    /// had just entered it: a new session, and none of the earlier run's
    /// conversation, owed skill groups or loop counts carried over.
    pub fn request_rerun_phase(data_root: &Path, node: Uuid) -> Result<()> {
        let mut state = Self::load(data_root, node)?;
        state.fresh_session = true;
        state.current = None;
        state.pending_groups = None;
        state.loops.clear();
        state.loops.review_floor_ms = now_ms();
        state.loops.evaluation_floor_ms = state.loops.review_floor_ms;
        // Redone from the top: the stay's sessions and time count from here
        // (the run's ceiling still holds).
        state.restart_stay();
        state.outcome = None;
        state.quota_after_push = None;
        state.acp_quota_retries = AcpQuotaRetries::default();
        state.git_transport_waits = 0;
        state.save(data_root, node)
    }

    pub fn save(&self, data_root: &Path, node: Uuid) -> Result<()> {
        let path = state_path(data_root, node);
        let dir = path.parent().expect("state path has a parent");
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)
            .with_context(|| format!("write {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("replace {}", path.display()))?;
        Ok(())
    }

    /// The stay's sessions and time count from here
    /// ([`SessionCounts::clear_stay`]).
    pub fn restart_stay(&mut self) {
        let worked = self.worked_ms();
        self.session_counts.clear_stay(worked);
    }

    /// [`Self::elapsed`] in ms.
    pub fn worked_ms(&self) -> u64 {
        self.elapsed().as_millis() as u64
    }

    /// Time spent working: every finished stretch plus the one running.
    pub fn elapsed(&self) -> Duration {
        let running = self.active_since_ms.map_or(0, |since| now_ms().saturating_sub(since).max(0) as u64);
        Duration::from_millis(self.active_ms + running)
    }

    /// A working stretch begins (ending any still open).
    pub fn begin_active(&mut self) {
        self.end_active();
        self.active_since_ms = Some(now_ms());
    }

    /// The working stretch ends: its time is added to `active_ms`.
    pub fn end_active(&mut self) {
        if let Some(since) = self.active_since_ms.take() {
            self.active_ms += now_ms().saturating_sub(since).max(0) as u64;
        }
    }

    /// Adds the running stretch's time so far to `active_ms` and keeps it
    /// running, so a save holds it.
    pub fn checkpoint_active(&mut self) {
        if self.active_since_ms.is_some() {
            self.begin_active();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_session_request_is_saved_and_old_files_load() {
        let dir = tod_test_util::scratch_dir(format!("tod-fresh-{}", Uuid::new_v4()));
        let node = Uuid::new_v4();
        assert!(!AutopilotState::load(&dir, node).unwrap().fresh_session);
        AutopilotState::request_fresh_session(&dir, node).unwrap();
        assert!(AutopilotState::load(&dir, node).unwrap().fresh_session);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_problem_that_comes_back_counts_and_a_fixed_one_is_forgotten() {
        let mut loops = LoopCounters::default();
        assert_eq!(loops.note("verifying", "a"), 1);
        assert_eq!(loops.note("verifying", "a"), 2);
        assert_eq!(loops.note("verifying", "b"), 1);
        loops.keep_only("verifying", &["b".to_string()]);
        assert_eq!(loops.note("verifying", "a"), 1);
        assert_eq!(loops.note("verifying", "b"), 2);
        // Other states' counts are left alone.
        loops.note("review", "x");
        loops.keep_only("verifying", &[]);
        assert_eq!(loops.cycles.len(), 1);
        // Saved states from before the counters load.
        let old: AutopilotState = serde_json::from_str(
            r#"{"started_at_ms":1,"sessions":2,"current":null,"steps":[],"outcome":null}"#,
        )
        .unwrap();
        assert_eq!(old.loops, LoopCounters::default());
    }

    #[test]
    fn time_asleep_does_not_count() {
        let mut state = AutopilotState::fresh();
        // Started a day ago, worked ten minutes.
        state.started_at_ms -= 24 * 60 * 60 * 1000;
        state.active_ms = 10 * 60 * 1000;
        assert!(state.elapsed() < Duration::from_secs(11 * 60));
        state.active_since_ms = Some(now_ms() - 60_000);
        state.end_active();
        let elapsed = state.elapsed();
        assert!(elapsed >= Duration::from_secs(11 * 60) && elapsed < Duration::from_secs(12 * 60), "{elapsed:?}");
        // The sum is saved; a stretch in progress is not.
        let saved: AutopilotState = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(saved.active_ms, state.active_ms);
    }
}
