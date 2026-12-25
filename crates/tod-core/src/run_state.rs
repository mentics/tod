//! What a node's runner says it is doing, as the one synced `run_state` row
//! (`tod_store::run_state`; `doc/lifecycle/next-actor.md`, "The run state").
//!
//! [`for_outcome`] is the single, exhaustive map from how a run ended
//! ([`Outcome`], and inside it every [`NeedsHuman`]) to that row. There is no
//! wildcard arm anywhere in it: a new outcome or reason is a compile error
//! here until it has been given a kind, a phase and words, so it cannot reach
//! the user as "not started". The local runner and the cloud supervisor both
//! write through it.
//!
//! [`you_reason`] is the read side: the part of the row `next_actor` shows
//! as the user's.

use crate::autopilot::local::{FAILED_PREFIX, PAUSED, STOPPED, stopped_by_user};
use crate::autopilot::{BudgetLimit, NeedsHuman, Outcome};
use crate::next_actor::YouReason;
use anyhow::{Result, anyhow};
use tod_store::fleet::FleetStore;
use tod_store::run_state::{Draft, Phase, RESUMABLE_BY_NOBODY, RESUMABLE_BY_RUNNER, RESUMABLE_BY_YOU, RunState};
use uuid::Uuid;

/// The stable word for why, in `reason_kind`.
pub mod kind {
    /// The app is sending the node to the cloud; its supervisor has not yet reported in.
    pub const SENDING: &str = "sending";
    /// A supervisor or runner is at work on the node.
    pub const WORKING: &str = "working";
    /// The node reached `done`.
    pub const DONE: &str = "done";
    /// Waiting on something outside (a review, CI, a time); the run wakes by itself.
    pub const WAITING_OUTSIDE: &str = "waiting_outside";
    /// Waiting to try again at a time (the agent failed, a usage limit).
    pub const WAITING_RETRY: &str = "waiting_retry";
    /// Stopped for a request the user answers where requests are answered.
    pub const REQUEST: &str = "request";
    /// The user paused it.
    pub const PAUSED: &str = "paused";
    /// The user stopped it mid-turn.
    pub const STOPPED_NOW: &str = "stopped_now";
    /// The app or supervisor itself failed, or an agent turn did.
    pub const FAILED: &str = "failed";
    /// The run spent its budget.
    pub const BUDGET: &str = "budget";
    /// The run was stopped for a reason of its own wording.
    pub const STOPPED: &str = "stopped";
    /// The user answered a stop question "leave it".
    pub const LEFT_STOPPED: &str = "left_stopped";
    /// A permission nobody has granted.
    pub const PERMISSION: &str = "permission";
    /// The node has no plan to build.
    pub const NO_PLAN: &str = "no_plan";
    /// The independent evaluator rejected the same work twice.
    pub const EVALUATION_STUCK: &str = "evaluation_stuck";
    /// The pull request's agent handed back.
    pub const PR_BLOCKED: &str = "pr_blocked";
    /// The pull request keeps needing work.
    pub const PR_STUCK: &str = "pr_stuck";
    /// A step changed nothing.
    pub const NO_PROGRESS: &str = "no_progress";
    /// The same problem came back too often.
    pub const LOOPING: &str = "looping";
    /// Review and fix ran out of rounds without a review coming back clean.
    pub const REVIEW_NOT_CONVERGING: &str = "review_not_converging";
    /// A phase's check could not run at all.
    pub const CHECK_BROKEN: &str = "check_broken";
    /// A phase's checks went to the fix agent as often as allowed and still fail.
    pub const CHECKS_NOT_CONVERGING: &str = "checks_not_converging";
    /// The fix agent changed nothing when sent the failing checks.
    pub const CHECKS_UNFIXED: &str = "checks_unfixed";
    /// The node's code was lost again after the app reopened its implementation.
    pub const LOST_WORK: &str = "lost_work";
    /// An agent's send-back was refused by the loop guard.
    pub const SEND_BACK_LOOP: &str = "send_back_loop";
    /// The gate failed on criteria no step of the loop can work on (gap 161).
    pub const GATE_FAILING: &str = "gate_failing";
    /// The user's Check now found the stopped reason no longer true.
    pub const CHECKED: &str = "checked";

    /// The stopped reasons a user's answer to a request, or a move of the node
    /// (the state chip, `tod-cli lifecycle set`, "Send it back anyway"), is
    /// the way forward from: every stop a run's own reasoning made for the
    /// user to settle ([`crate::autopilot::NeedsHuman`]). Never the user's own
    /// pause or stop, their "leave it", a spent budget (Resume renews it) or a
    /// failure (retried on its own terms).
    pub fn resumes_on_user_move(kind: &str) -> bool {
        matches!(
            kind,
            NO_PLAN
                | EVALUATION_STUCK
                | PR_BLOCKED
                | PR_STUCK
                | PERMISSION
                | NO_PROGRESS
                | LOOPING
                | REVIEW_NOT_CONVERGING
                | CHECK_BROKEN
                | CHECKS_NOT_CONVERGING
                | CHECKS_UNFIXED
                | LOST_WORK
                | SEND_BACK_LOOP
                | GATE_FAILING
        )
    }

    /// The stopped reasons that are about the phase's work or its gate, so a
    /// gate check that is now clear or has moved the node on can make them
    /// untrue. Never the user's own pause or stop, a failed agent or runner,
    /// a spent budget, a permission, or a pull request's trouble: a gate
    /// check says nothing about those.
    pub fn depends_on_gate(kind: &str) -> bool {
        matches!(
            kind,
            NO_PLAN
                | EVALUATION_STUCK
                | NO_PROGRESS
                | LOOPING
                | REVIEW_NOT_CONVERGING
                | CHECK_BROKEN
                | CHECKS_NOT_CONVERGING
                | CHECKS_UNFIXED
                | LOST_WORK
                | SEND_BACK_LOOP
                | GATE_FAILING
        )
    }
}

/// What Check now leaves in the row when it made the stopped reason untrue:
/// still stopped and resumable by the user (a check never starts a run), with
/// the words saying what the check found.
pub fn checked_now(what: &str) -> Draft {
    draft(Phase::Stopped, kind::CHECKED, what, RESUMABLE_BY_YOU)
}

/// How a run's words differ by who ran it.
#[derive(Clone, Copy)]
pub struct Words<'a> {
    /// What a spent budget says (`budget_text`, or the supervisor's, which
    /// knows the budget's limits).
    pub budget: &'a dyn Fn(&BudgetLimit) -> String,
    /// Who to name when a run was stopped for a reason of its own wording
    /// (`"the supervisor"`); `None` leaves the reason as it is.
    pub stopped_by: Option<&'a str>,
}

impl Words<'static> {
    /// The local runner's words.
    pub fn local() -> Self {
        Self { budget: &budget_text, stopped_by: None }
    }
}

/// A spent budget, in short.
pub fn budget_text(limit: &BudgetLimit) -> String {
    match limit {
        BudgetLimit::Sessions { used, .. } => format!("budget spent: {used} sessions{}", limit.sessions_detail()),
        BudgetLimit::Time { elapsed_secs, .. } => format!(
            "budget spent: {} of work{}",
            crate::runner_status::format_elapsed(*elapsed_secs as i64 * 1000),
            limit.scope_detail()
        ),
    }
}

fn draft(phase: Phase, kind: &str, text: impl Into<String>, resumable_by: &str) -> Draft {
    Draft { phase, reason_kind: kind.into(), reason_text: text.into(), resumable_by: resumable_by.into() }
}

/// The app has begun sending the node to the cloud (written before anything
/// is seeded, so the node never reads as "not started" while it boots).
pub fn sending() -> Draft {
    draft(
        Phase::Starting,
        kind::SENDING,
        "sending the node to the cloud; its supervisor reports in when it has started",
        RESUMABLE_BY_RUNNER,
    )
}

/// [`sending`], saying what the app is doing now (replacing a lost sandbox:
/// forking, installing, checking), so a start that takes minutes shows its
/// progress instead of one fixed line.
pub fn sending_now(what: &str) -> Draft {
    draft(Phase::Starting, kind::SENDING, what, RESUMABLE_BY_RUNNER)
}

/// A runner is at work.
pub fn working(what: &str) -> Draft {
    draft(Phase::Working, kind::WORKING, what, RESUMABLE_BY_NOBODY)
}

/// The run is waiting on `what` outside, and wakes by itself.
pub fn waiting_outside(what: &str) -> Draft {
    draft(Phase::Waiting, kind::WAITING_OUTSIDE, what, RESUMABLE_BY_RUNNER)
}

/// The user answered a stop question "leave it".
pub fn left_stopped(reason: &str) -> Draft {
    draft(Phase::Stopped, kind::LEFT_STOPPED, reason, RESUMABLE_BY_YOU)
}

/// The runner itself failed (not the node's work).
pub fn runner_failed(error: &str) -> Draft {
    draft(Phase::Stopped, kind::FAILED, error, RESUMABLE_BY_YOU)
}

/// A `Stopped` outcome whose reason says the run waits for a time.
fn is_scheduled_wait(reason: &str) -> bool {
    reason.starts_with("waiting") || reason.starts_with("usage limit: waiting")
}

/// What a run that ended with `outcome` leaves in the row. Exhaustive over
/// [`Outcome`] and [`NeedsHuman`]; see the module comment.
pub fn for_outcome(outcome: &Outcome, words: Words<'_>) -> Draft {
    match outcome {
        Outcome::Done => draft(Phase::Done, kind::DONE, "the node reached done", RESUMABLE_BY_NOBODY),
        Outcome::Waiting { what, .. } => waiting_outside(what),
        Outcome::BudgetExhausted { limit } => {
            draft(Phase::Stopped, kind::BUDGET, (words.budget)(limit), RESUMABLE_BY_YOU)
        }
        Outcome::Stopped { reason } => {
            if stopped_by_user(outcome) {
                return if reason == PAUSED {
                    draft(Phase::Stopped, kind::PAUSED, "you paused it; resume it to carry on", RESUMABLE_BY_YOU)
                } else {
                    debug_assert_eq!(reason, STOPPED);
                    draft(Phase::Stopped, kind::STOPPED_NOW, "you stopped it; run it again to carry on", RESUMABLE_BY_YOU)
                };
            }
            if is_scheduled_wait(reason) {
                return draft(Phase::Waiting, kind::WAITING_RETRY, reason.clone(), RESUMABLE_BY_RUNNER);
            }
            if let Some(error) = reason.strip_prefix(FAILED_PREFIX) {
                return draft(Phase::Stopped, kind::FAILED, error, RESUMABLE_BY_YOU);
            }
            let text = match words.stopped_by {
                Some(who) => format!("{who} stopped: {reason}"),
                None => reason.clone(),
            };
            draft(Phase::Stopped, kind::STOPPED, text, RESUMABLE_BY_YOU)
        }
        Outcome::NeedsHuman { reason } => {
            let text = reason.describe();
            match reason {
                // Requests: the user answers them where requests are answered,
                // and the run goes on by itself once none is left.
                NeedsHuman::Decision { .. } | NeedsHuman::BlockedSteps { .. } => {
                    draft(Phase::Waiting, kind::REQUEST, text, RESUMABLE_BY_YOU)
                }
                // No request stands behind a failing gate, so a "request"
                // wait would be resumed by the daemon every tick and show
                // "working" with nothing running (gap 161): a named stop.
                // The legacy `GateNotPassed` (an old saved run) is the same
                // thing: no decision stands behind it either (gap 164).
                NeedsHuman::FailingCriteria { .. } | NeedsHuman::GateNotPassed { .. } => draft(Phase::Stopped, kind::GATE_FAILING, text, RESUMABLE_BY_YOU),
                NeedsHuman::NoPlan | NeedsHuman::PlanInLaterPhase { .. } => draft(Phase::Stopped, kind::NO_PLAN, text, RESUMABLE_BY_YOU),
                NeedsHuman::EvaluationStuck { .. }
                | NeedsHuman::EvaluationNotConverging { .. }
                | NeedsHuman::ScopeGrowing { .. } => {
                    draft(Phase::Stopped, kind::EVALUATION_STUCK, text, RESUMABLE_BY_YOU)
                }
                NeedsHuman::PrBlocked { .. } => draft(Phase::Stopped, kind::PR_BLOCKED, text, RESUMABLE_BY_YOU),
                NeedsHuman::PrStuck { .. } => draft(Phase::Stopped, kind::PR_STUCK, text, RESUMABLE_BY_YOU),
                NeedsHuman::Permission { .. } => draft(Phase::Stopped, kind::PERMISSION, text, RESUMABLE_BY_YOU),
                // The row carries the error itself, as `outcome_reason` shows it.
                NeedsHuman::AgentFailed { error } => draft(Phase::Stopped, kind::FAILED, error.clone(), RESUMABLE_BY_YOU),
                NeedsHuman::NoProgress { .. } => draft(Phase::Stopped, kind::NO_PROGRESS, text, RESUMABLE_BY_YOU),
                NeedsHuman::Looping { .. } => draft(Phase::Stopped, kind::LOOPING, text, RESUMABLE_BY_YOU),
                NeedsHuman::ReviewNotConverging { .. } => {
                    draft(Phase::Stopped, kind::REVIEW_NOT_CONVERGING, text, RESUMABLE_BY_YOU)
                }
                NeedsHuman::CheckBroken { .. } => draft(Phase::Stopped, kind::CHECK_BROKEN, text, RESUMABLE_BY_YOU),
                NeedsHuman::ChecksNotConverging { .. } => {
                    draft(Phase::Stopped, kind::CHECKS_NOT_CONVERGING, text, RESUMABLE_BY_YOU)
                }
                NeedsHuman::ChecksUnfixed { .. } => draft(Phase::Stopped, kind::CHECKS_UNFIXED, text, RESUMABLE_BY_YOU),
                NeedsHuman::LostWork { .. } => draft(Phase::Stopped, kind::LOST_WORK, text, RESUMABLE_BY_YOU),
                NeedsHuman::SendBackLoop { .. } => draft(Phase::Stopped, kind::SEND_BACK_LOOP, text, RESUMABLE_BY_YOU),
            }
        }
    }
}

/// The user's side of a row: what `next_actor` shows when the row says the
/// node is stopped. `None` for every other phase (a run that is starting or
/// working is proved by a lease or heartbeat, a wait is the wait row's, a
/// request is `attention`'s, `done` is the lifecycle's).
pub fn you_reason(state: &RunState) -> Option<YouReason> {
    if state.phase != Phase::Stopped {
        return None;
    }
    Some(match state.reason_kind.as_str() {
        kind::PAUSED | kind::STOPPED_NOW => YouReason::Paused,
        kind::FAILED => YouReason::Failed { error: state.reason_text.clone() },
        _ => YouReason::Stopped { reason: state.reason_text.clone() },
    })
}

/// How long a local `working` row may stand with no live lease before it is
/// a ghost: the runner writes the row, then its lease, a moment apart.
pub const GHOST_GRACE_MS: i64 = 60_000;

/// A local run the row calls `working` that nothing holds: no live lifecycle
/// lease (the owner that held it is gone, or it never took one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ghost {
    /// The owner of the stale lease, when one is left.
    pub owner: Option<String>,
    /// Since when nothing has proved it works (the lease's last beat, else
    /// the row's last write).
    pub silent_since: i64,
}

impl Ghost {
    /// Said to the user and in the logs.
    pub fn describe(&self, row: &RunState, now_ms: i64) -> String {
        let silent = crate::runner_status::format_elapsed(now_ms - self.silent_since);
        match &self.owner {
            Some(owner) => format!(
                "the run was cut off: its row says \"{}\" but {owner}, which held it, stopped responding {silent} ago",
                row.reason_text
            ),
            None => format!(
                "the run was cut off: its row says \"{}\" but nothing has held the node for {silent}",
                row.reason_text
            ),
        }
    }
}

/// The one rule for a run row that claims work: `working`, written by the
/// local runner, older than [`GHOST_GRACE_MS`], with no live lifecycle lease.
/// A cloud supervisor's rows are proved by its heartbeat instead, so they are
/// never a ghost here. Used by the daemon (adopts it), `next_actor` (never
/// shows it as working) and `stop_mismatch` (counts it).
pub fn ghost_working(row: &RunState, leases: &[tod_store::activity::Lease], now_ms: i64) -> Option<Ghost> {
    if row.phase != Phase::Working || row.writer != LOCAL_WRITER || now_ms - row.updated_at <= GHOST_GRACE_MS {
        return None;
    }
    if leases.iter().any(|l| l.is_lifecycle() && l.is_live(now_ms)) {
        return None;
    }
    let stale = leases.iter().filter(|l| l.is_lifecycle()).max_by_key(|l| l.heartbeat_at);
    Some(Ghost {
        owner: stale.map(|l| l.owner.clone()),
        silent_since: stale.map_or(row.updated_at, |l| l.heartbeat_at),
    })
}

/// The `writer` of the local runner's rows.
pub const LOCAL_WRITER: &str = "local";

/// The actor that records a run state from the app or the local runner.
pub const ACTOR: &str = "run-state";

/// Records `draft` as the node's run state, written by `writer` (`app`,
/// `local`). Returns whether the row changed.
pub fn record(fleet: &FleetStore, node: Uuid, draft: Draft, writer: &str) -> Result<bool> {
    let result = fleet
        .interview(
            ACTOR,
            tod_store::interview::InterviewCommand::SetRunState {
                node_id: node,
                draft,
                writer: writer.to_string(),
                at: tod_store::outline::uuid_blob::now_ms(),
            },
        )
        .map_err(|e| anyhow!("record the node's run state: {e}"))?;
    Ok(result["changed"].as_bool().unwrap_or(false))
}

/// Closes what `done` nodes still have open: pending requests are withdrawn
/// and a run state that is not `done` becomes `done`
/// (`tod_store::done_close`). Returns the nodes changed.
pub fn close_done_nodes(fleet: &FleetStore) -> Result<Vec<Uuid>> {
    let result = fleet
        .interview(
            ACTOR,
            tod_store::interview::InterviewCommand::CloseDoneNodes { at: tod_store::outline::uuid_blob::now_ms() },
        )
        .map_err(|e| anyhow!("close the requests of done nodes: {e}"))?;
    Ok(result["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
        .collect())
}

/// A run row that says the node waits on a request while the node has none
/// pending (gap 67): answered, withdrawn, or synced from a machine that never
/// saw it go. The row is the one record every runner shares, so the check is
/// on it, not on any one runner's memory of its last outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleRequestWait {
    pub node: Uuid,
    /// When the row began (ms).
    pub since: i64,
}

/// The nodes whose run row is a request wait with no request left to wait
/// on (`attention`: pending decisions, handed-back steps).
/// Their age (`now - since`) is the statistic that shows the fault sooner:
/// the oldest such wait should always be about one daemon tick.
pub fn stale_request_waits(fleet: &FleetStore) -> Result<Vec<StaleRequestWait>> {
    fleet.read(|conn| {
        let rows: Vec<RunState> = tod_store::run_state::list_waiting(conn)?
            .into_iter()
            .filter(|r| r.reason_kind == kind::REQUEST)
            .collect();
        let ids: Vec<Uuid> = rows.iter().map(|r| r.node_id).collect();
        let asking = crate::attention::for_nodes(conn, &ids)?;
        Ok(rows
            .into_iter()
            .filter(|r| asking.get(&r.node_id).is_none_or(|a| a.waiting_since.is_none()))
            .map(|r| StaleRequestWait { node: r.node_id, since: r.since })
            .collect())
    })
}

/// The nodes whose local run is stopped on a failing gate
/// ([`kind::GATE_FAILING`]): the daemon re-checks their gates itself, with no
/// agent (gap 164), since what failed (a PR link, a check) may be fixed by
/// the world and not by the user pressing Resume.
pub fn failing_gate_nodes(fleet: &FleetStore) -> Result<Vec<Uuid>> {
    fleet.read(|conn| {
        Ok(tod_store::run_state::list_stopped(conn)?
            .into_iter()
            .filter(|r| r.reason_kind == kind::GATE_FAILING && r.writer == "local")
            .map(|r| r.node_id)
            .collect())
    })
}

/// A node whose local run is stopped in a state that works or waits on a pull
/// request ([`stopped_pr_nodes`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoppedPrNode {
    pub node: Uuid,
    /// The user paused or stopped it: only they start it again.
    pub by_user: bool,
}

/// The nodes whose local run is stopped while they are in `pr`, `pr_draft`,
/// `pr_review` or `approved` ([`crate::merged_prs::STATES`]): the daemon looks
/// at whether the pull request was merged outside tod, a fact it records with
/// no agent whatever stopped the run (gap 212,
/// `crate::lifecycle::settle_merged_prs`). A run stopped on a failing gate is
/// left to [`failing_gate_nodes`], whose check covers the merge too.
pub fn stopped_pr_nodes(fleet: &FleetStore) -> Result<Vec<StoppedPrNode>> {
    fleet.read(|conn| {
        let mut found = Vec::new();
        for row in tod_store::run_state::list_stopped(conn)? {
            if row.reason_kind == kind::GATE_FAILING || row.writer != "local" {
                continue;
            }
            let state = tod_store::phase::PhaseRepo::new(conn).current_state(row.node_id)?;
            if state.is_some_and(|state| crate::merged_prs::STATES.contains(&state.as_str())) {
                let by_user = matches!(row.reason_kind.as_str(), kind::PAUSED | kind::STOPPED_NOW);
                found.push(StoppedPrNode { node: row.node_id, by_user });
            }
        }
        Ok(found)
    })
}

/// How long a run's "waiting outside" row may stand with no pending wait under
/// it before [`unserved_github_waits`] reports it: past the daemon's tick and
/// the write that records a wait just after the row.
pub const UNSERVED_WAIT_GRACE_MS: i64 = 10 * 60 * 1000;

/// Nodes in a state that waits on GitHub (`pr_draft`, `pr_review`, `approved`,
/// `merged`) whose run row says "waiting outside" and that have **no pending
/// wait at all** (gap 197): the wait that would wake them was expired
/// (`tod_store::waits::expire_overdue`), swept, pruned or never recorded, so a
/// webhook that was missed, or a deadline nobody served, leaves the row
/// standing forever (ENG-3418 sat in `pr_draft` for weeks after its pull
/// request left draft). Each is for `github_wait::reconcile_unserved`, which
/// reads GitHub and either records a wait again or says the node can go on.
/// `now - since` of the oldest is the statistic that shows the fault sooner:
/// it should be about zero. A node a prerequisite holds waits on that, not on
/// GitHub, and the daemon starts it when the prerequisite ships
/// (`crate::node_block`): it is not one of these.
pub fn unserved_github_waits(fleet: &FleetStore, now: i64) -> Result<Vec<(Uuid, i64)>> {
    fleet.read(|conn| {
        let mut found = Vec::new();
        for row in tod_store::run_state::list_waiting(conn)? {
            if row.reason_kind != kind::WAITING_OUTSIDE || now - row.since < UNSERVED_WAIT_GRACE_MS {
                continue;
            }
            let state = tod_store::phase::PhaseRepo::new(conn).current_state(row.node_id)?;
            if !matches!(state.as_deref(), Some("pr_draft" | "pr_review" | "approved" | "merged")) {
                continue;
            }
            if tod_store::waits::WaitRepo::new(conn).list_pending_for_node(row.node_id)?.is_empty()
                && !crate::node_block::held(conn, row.node_id)?
            {
                found.push((row.node_id, now - row.since));
            }
        }
        Ok(found)
    })
}

/// When each gate-failing node's gate is next re-checked: every
/// [`GateRecheckSchedule::FIRST_MS`], doubling after each check, whatever it
/// found, up to [`GateRecheckSchedule::MAX_MS`]. A check that finds the gate
/// clear keeps the gap too (the run it starts may stop on the same gate again,
/// so a check and the autopilot that disagree cost one look and one session
/// per gap, never one per tick); a node's gap is forgotten only once it has
/// stayed out of `gate_failing` for a full gap. At most
/// [`GateRecheckSchedule::MAX_IN_FLIGHT`] checks run at once, and a node seen
/// for the first time (after a restart, say) is looked at after a delay
/// spread over [`GateRecheckSchedule::SPREAD_MS`] by its id, so a daemon
/// restart does not read GitHub for every stopped node in the same tick.
#[derive(Debug, Default)]
pub struct GateRecheckSchedule {
    nodes: std::collections::HashMap<Uuid, Entry>,
    in_flight: std::collections::HashSet<Uuid>,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    /// Next check at (ms).
    at: i64,
    /// The gap to use after that check.
    gap: i64,
    /// When the node was first seen out of `gate_failing`.
    gone_since: Option<i64>,
}

impl GateRecheckSchedule {
    pub const FIRST_MS: i64 = 2 * 60 * 1000;
    pub const MAX_MS: i64 = 60 * 60 * 1000;
    pub const MAX_IN_FLIGHT: usize = 2;
    pub const SPREAD_MS: i64 = 60 * 1000;

    /// The nodes of `failing` due now (at most the free in-flight slots), each
    /// marked in flight (a check may take minutes and runs off the tick).
    pub fn take_due(&mut self, failing: &[Uuid], now: i64) -> Vec<Uuid> {
        self.nodes.retain(|n, e| {
            if failing.contains(n) {
                e.gone_since = None;
                return true;
            }
            let since = *e.gone_since.get_or_insert(now);
            now - since < e.gap || self.in_flight.contains(n)
        });
        let mut due = Vec::new();
        for node in failing {
            if self.in_flight.len() >= Self::MAX_IN_FLIGHT {
                break;
            }
            if self.in_flight.contains(node) {
                continue;
            }
            let spread = i64::try_from(node.as_u128() % Self::SPREAD_MS as u128).unwrap_or(0);
            let entry = self.nodes.entry(*node).or_insert(Entry { at: now + spread, gap: Self::FIRST_MS, gone_since: None });
            if entry.at <= now {
                self.in_flight.insert(*node);
                due.push(*node);
            }
        }
        due
    }

    /// Bring every scheduled look forward to `now`, keeping the gaps (a user's
    /// "check everything now", and the tests').
    pub fn make_all_due(&mut self, now: i64) {
        for e in self.nodes.values_mut() {
            e.at = now;
        }
    }

    /// A check finished (the gate still fails, or could not be checked, or was
    /// clear and the run was continued): look again after the gap, and double
    /// the gap.
    pub fn checked(&mut self, node: Uuid, now: i64) {
        self.in_flight.remove(&node);
        let gap = self.nodes.get(&node).map_or(Self::FIRST_MS, |e| e.gap);
        self.nodes.insert(node, Entry { at: now + gap, gap: (gap * 2).min(Self::MAX_MS), gone_since: None });
    }
}

/// A stopped run the user has since answered or moved (gaps 134, 139): its row says
/// stopped for the user, and after it began the user answered one of the node's
/// requests (the `send_back_loop` request's "Send it back anyway" or "Keep it
/// here", a permission) or moved the node's state. Nothing else restarts such
/// a run, so the daemon continues it, which rewrites the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnsweredStop {
    pub node: Uuid,
    /// The stop's kind (`kind::*`).
    pub kind: String,
    /// When the row began (ms).
    pub since: i64,
    /// The later of the latest answer and the node's last state change (ms).
    pub acted_at: i64,
}

/// The local runner's stopped rows whose node was answered or moved after the
/// stop. `now - acted_at` of the oldest is the statistic that shows the fault
/// sooner: it should always be about one daemon tick. Only `local` rows: a
/// supervisor's are [`answered_supervisor_stops`].
pub fn answered_stops(fleet: &FleetStore) -> Result<Vec<AnsweredStop>> {
    answered_stops_of(fleet, true)
}

/// The cloud supervisors' stopped rows (any writer but `local`) whose node was
/// answered (by the user, tod or triage: every answer is a `decision_answers`
/// row) or moved after the stop (gap 139). Nothing wakes a supervisor on a bare
/// move, or on an answer someone else recorded, so the daemon wakes these
/// itself (`crate::answered_wake`). A wake that reaches the supervisor rewrites
/// the row, which ends the match; a stop that is the user's own pause, a spent
/// budget or a failure never matches ([`kind::resumes_on_user_move`]).
/// `now - acted_at` of the oldest is the statistic: how long a supervised
/// node stayed stopped with its answer or move waiting.
pub fn answered_supervisor_stops(fleet: &FleetStore) -> Result<Vec<AnsweredStop>> {
    answered_stops_of(fleet, false)
}

fn answered_stops_of(fleet: &FleetStore, local: bool) -> Result<Vec<AnsweredStop>> {
    fleet.read(|conn| {
        let mut out = Vec::new();
        for row in tod_store::run_state::list_stopped(conn)? {
            if (row.writer == LOCAL_WRITER) != local || !kind::resumes_on_user_move(&row.reason_kind) {
                continue;
            }
            let node = tod_store::outline::uuid_blob::uuid_to_blob(row.node_id);
            let answered: Option<i64> = conn.query_row(
                "SELECT MAX(a.answered_at) FROM decision_answers a JOIN decisions d ON d.id = a.decision_id
                 WHERE d.node_id = ?1",
                rusqlite::params![node],
                |r| r.get(0),
            )?;
            let moved = tod_store::phase::PhaseRepo::new(conn).stay_started_at(row.node_id)?;
            let acted_at = answered.into_iter().chain(moved).max();
            if let Some(acted_at) = acted_at.filter(|at| *at > row.since) {
                out.push(AnsweredStop { node: row.node_id, kind: row.reason_kind, since: row.since, acted_at });
            }
        }
        Ok(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(outcome: Outcome) -> Draft {
        for_outcome(&outcome, Words { budget: &budget_text, stopped_by: Some("the supervisor") })
    }

    fn needs(reason: NeedsHuman) -> Draft {
        d(Outcome::NeedsHuman { reason })
    }

    fn shown(draft: &Draft) -> Option<YouReason> {
        you_reason(&RunState {
            node_id: Uuid::nil(),
            phase: draft.phase,
            reason_kind: draft.reason_kind.clone(),
            reason_text: draft.reason_text.clone(),
            since: 1,
            resumable_by: draft.resumable_by.clone(),
            updated_at: 1,
            writer: "t".into(),
        })
    }

    #[test]
    fn every_outcome_maps_to_a_phase_a_kind_and_words_the_user_is_shown() {
        let cases: Vec<(Outcome, Phase, &str, &str, Option<YouReason>)> = vec![
            (Outcome::Done, Phase::Done, kind::DONE, "the node reached done", None),
            (
                Outcome::Waiting { what: "a review of the pull request".into(), due_at_ms: 5 },
                Phase::Waiting,
                kind::WAITING_OUTSIDE,
                "a review of the pull request",
                None,
            ),
            (
                Outcome::BudgetExhausted { limit: BudgetLimit::Sessions { used: 60, elapsed_secs: 0, stay: None, breakdown: Vec::new() } },
                Phase::Stopped,
                kind::BUDGET,
                "budget spent: 60 sessions",
                Some(YouReason::Stopped { reason: "budget spent: 60 sessions".into() }),
            ),
            (
                Outcome::Stopped { reason: PAUSED.into() },
                Phase::Stopped,
                kind::PAUSED,
                "you paused it; resume it to carry on",
                Some(YouReason::Paused),
            ),
            (
                Outcome::Stopped { reason: STOPPED.into() },
                Phase::Stopped,
                kind::STOPPED_NOW,
                "you stopped it; run it again to carry on",
                Some(YouReason::Paused),
            ),
            (
                Outcome::Stopped { reason: "waiting: the agent failed (2 in a row), trying again at 9: boom".into() },
                Phase::Waiting,
                kind::WAITING_RETRY,
                "waiting: the agent failed (2 in a row), trying again at 9: boom",
                None,
            ),
            (
                Outcome::Stopped { reason: format!("{FAILED_PREFIX}the store is locked") },
                Phase::Stopped,
                kind::FAILED,
                "the store is locked",
                Some(YouReason::Failed { error: "the store is locked".into() }),
            ),
            (
                Outcome::Stopped { reason: "a new session was requested".into() },
                Phase::Stopped,
                kind::STOPPED,
                "the supervisor stopped: a new session was requested",
                Some(YouReason::Stopped { reason: "the supervisor stopped: a new session was requested".into() }),
            ),
        ];
        for (outcome, phase, kind, text, you) in cases {
            let got = d(outcome.clone());
            assert_eq!((got.phase, got.reason_kind.as_str(), got.reason_text.as_str()), (phase, kind, text), "{outcome:?}");
            assert_eq!(shown(&got), you, "{outcome:?}");
        }
    }

    /// Gap 164: a failing gate, current or legacy, is a stop in the persisted
    /// run state and in memory alike, and a clear gate may clear it.
    #[test]
    fn a_failing_gate_is_a_stop_that_check_now_may_clear_everywhere() {
        assert!(kind::depends_on_gate(kind::GATE_FAILING));
        for reason in [
            NeedsHuman::FailingCriteria { criteria: vec!["tests".into()] },
            NeedsHuman::GateNotPassed { result: "fail".into(), summary: "s".into() },
        ] {
            assert!(!reason.is_request(), "{reason:?}");
            let got = needs(reason.clone());
            assert_eq!((got.phase, got.reason_kind.as_str()), (Phase::Stopped, kind::GATE_FAILING));
            assert!(
                matches!(
                    crate::next_actor::outcome_reason(&Outcome::NeedsHuman { reason: reason.clone() }),
                    Some(crate::next_actor::YouReason::Stopped { .. })
                ),
                "{reason:?}"
            );
        }
    }

    #[test]
    fn a_failing_gate_is_rechecked_with_a_growing_gap_and_never_twice_at_once() {
        let a = Uuid::from_u128(0);
        let mut s = GateRecheckSchedule::default();
        assert_eq!(s.take_due(&[a], 0), [a]);
        assert!(s.take_due(&[a], 1).is_empty(), "in flight");
        s.checked(a, 10);
        assert!(s.take_due(&[a], 10 + GateRecheckSchedule::FIRST_MS - 1).is_empty());
        assert_eq!(s.take_due(&[a], 10 + GateRecheckSchedule::FIRST_MS), [a]);
        let at = 10 + GateRecheckSchedule::FIRST_MS;
        s.checked(a, at);
        assert!(s.take_due(&[a], at + 2 * GateRecheckSchedule::FIRST_MS - 1).is_empty());
        for _ in 0..20 {
            s.checked(a, 0);
        }
        assert_eq!(s.nodes[&a].gap, GateRecheckSchedule::MAX_MS);
    }

    /// A check that finds the gate clear starts a run; when that run stops on
    /// the gate again the gap must have kept doubling, not started over.
    #[test]
    fn a_clear_check_that_stops_gate_failing_again_keeps_doubling_the_gap() {
        let a = Uuid::from_u128(0);
        let mut s = GateRecheckSchedule::default();
        let mut now = 0;
        let mut gaps = Vec::new();
        for _ in 0..4 {
            assert_eq!(s.take_due(&[a], now), [a]);
            // check_now says clear, the run starts, and it stops gate_failing again.
            s.checked(a, now);
            let at = s.nodes[&a].at;
            gaps.push(at - now);
            // The very next ticks find nothing due.
            assert!(s.take_due(&[a], now + 1).is_empty());
            now = at;
        }
        assert_eq!(gaps, [120_000, 240_000, 480_000, 960_000]);
    }

    /// A node that really stays out of gate_failing for a gap starts over.
    #[test]
    fn a_node_out_of_gate_failing_for_a_full_gap_is_forgotten() {
        let a = Uuid::from_u128(0);
        let mut s = GateRecheckSchedule::default();
        s.take_due(&[a], 0);
        s.checked(a, 0);
        s.take_due(&[], 1_000);
        assert!(s.nodes.contains_key(&a), "not yet a full gap");
        let gap = s.nodes[&a].gap;
        s.take_due(&[], 1_000 + gap);
        assert!(!s.nodes.contains_key(&a));
    }

    /// After a daemon restart every stopped node is new to the schedule: no
    /// more than MAX_IN_FLIGHT checks start at once, and the rest are spread.
    #[test]
    fn many_gate_failing_nodes_after_a_restart_are_not_all_checked_at_once() {
        let nodes: Vec<Uuid> = (0..10u128).map(|i| Uuid::from_u128(i * 7_919_000)).collect();
        let mut s = GateRecheckSchedule::default();
        let first = s.take_due(&nodes, GateRecheckSchedule::SPREAD_MS);
        assert!(first.len() <= GateRecheckSchedule::MAX_IN_FLIGHT, "{first:?}");
        // Distinct ids do not all share one delay.
        let at: std::collections::HashSet<i64> = s.nodes.values().map(|e| e.at).collect();
        assert!(at.len() > 1);
        // While those are in flight nothing more starts.
        assert!(s.take_due(&nodes, GateRecheckSchedule::SPREAD_MS).is_empty());
        for n in &first {
            s.checked(*n, GateRecheckSchedule::SPREAD_MS);
        }
        let second = s.take_due(&nodes, GateRecheckSchedule::SPREAD_MS);
        assert!(second.len() <= GateRecheckSchedule::MAX_IN_FLIGHT);
        assert!(second.iter().all(|n| !first.contains(n)));
    }

    #[test]
    fn a_failing_gate_is_resumed_by_the_users_answer_or_move() {
        assert!(kind::resumes_on_user_move(kind::GATE_FAILING));
        assert!(!kind::resumes_on_user_move(kind::FAILED));
    }

    #[test]
    fn every_needs_human_reason_maps_and_says_what_the_user_can_do() {
        let requests = [
            NeedsHuman::Decision { pending: 2 },
            NeedsHuman::BlockedSteps { count: 1 },
        ];
        for reason in requests {
            let got = needs(reason.clone());
            assert_eq!((got.phase, got.reason_kind.as_str(), got.resumable_by.as_str()), (Phase::Waiting, kind::REQUEST, RESUMABLE_BY_YOU));
            assert_eq!(got.reason_text, reason.describe());
            assert_eq!(shown(&got), None, "a request is attention's, not the run state's");
        }
        let stops: Vec<(NeedsHuman, &str)> = vec![
            (NeedsHuman::NoPlan, kind::NO_PLAN),
            (NeedsHuman::PlanInLaterPhase { state: "active".into(), phases: vec!["released".into()] }, kind::NO_PLAN),
            (NeedsHuman::FailingCriteria { criteria: vec!["tests".into()] }, kind::GATE_FAILING),
            // The legacy reason maps the same way, so a saved run cannot flap (gap 164).
            (NeedsHuman::GateNotPassed { result: "fail".into(), summary: "s".into() }, kind::GATE_FAILING),
            (NeedsHuman::EvaluationStuck { fixes: vec!["x".into()] }, kind::EVALUATION_STUCK),
            (NeedsHuman::PrBlocked { why: "w".into() }, kind::PR_BLOCKED),
            (NeedsHuman::PrStuck { why: "w".into() }, kind::PR_STUCK),
            (NeedsHuman::Permission { title: "edit a.rs".into() }, kind::PERMISSION),
            (NeedsHuman::NoProgress { step: "verify".into() }, kind::NO_PROGRESS),
            (NeedsHuman::Looping { what: "a test".into(), times: 3 }, kind::LOOPING),
            (
                NeedsHuman::ReviewNotConverging { rounds: 3, standing: vec!["[ab12] a bug (fixed)".into()] },
                kind::REVIEW_NOT_CONVERGING,
            ),
            (NeedsHuman::CheckBroken { check: "lint".into(), why: "not found".into() }, kind::CHECK_BROKEN),
            (
                NeedsHuman::ChecksNotConverging { rounds: 5, failing: vec!["lint".into()], attempts: Vec::new() },
                kind::CHECKS_NOT_CONVERGING,
            ),
            (NeedsHuman::ChecksUnfixed { failing: vec!["lint".into()], said: String::new() }, kind::CHECKS_UNFIXED),
            (NeedsHuman::LostWork { why: "w".into() }, kind::LOST_WORK),
            (
                NeedsHuman::SendBackLoop {
                    from: "review".into(),
                    to: "active".into(),
                    why: "unchanged".into(),
                    reasons: vec!["one".into(), "two".into()],
                },
                kind::SEND_BACK_LOOP,
            ),
        ];
        for (reason, expected) in stops {
            let got = needs(reason.clone());
            assert_eq!((got.phase, got.reason_kind.as_str()), (Phase::Stopped, expected), "{reason:?}");
            assert_eq!(got.reason_text, reason.describe(), "{reason:?}");
            assert_eq!(shown(&got), Some(YouReason::Stopped { reason: reason.describe() }), "{reason:?}");
        }
        let failed = needs(NeedsHuman::AgentFailed { error: "429".into() });
        assert_eq!((failed.phase, failed.reason_kind.as_str(), failed.reason_text.as_str()), (Phase::Stopped, kind::FAILED, "429"));
        assert_eq!(shown(&failed), Some(YouReason::Failed { error: "429".into() }));
        // The words users read, pinned for the ones that tell them what to do.
        assert_eq!(
            needs(NeedsHuman::NoPlan).reason_text,
            "the node is ready to be built but has no plan steps; ask the agent to make a plan or add the steps yourself"
        );
        assert!(needs(NeedsHuman::PrStuck { why: "w".into() }).reason_text.contains("then run it again"));
    }

    #[test]
    fn the_rows_the_app_and_runner_write_themselves_say_what_they_mean() {
        let s = sending();
        assert_eq!((s.phase, s.reason_kind.as_str(), s.resumable_by.as_str()), (Phase::Starting, kind::SENDING, RESUMABLE_BY_RUNNER));
        assert_eq!(s.reason_text, "sending the node to the cloud; its supervisor reports in when it has started");
        assert_eq!(working("planning").phase, Phase::Working);
        assert_eq!(waiting_outside("CI").resumable_by, RESUMABLE_BY_RUNNER);
        let left = left_stopped("you left it");
        assert_eq!(shown(&left), Some(YouReason::Stopped { reason: "you left it".into() }));
        assert_eq!(runner_failed("x").reason_kind, kind::FAILED);
    }

    #[test]
    fn the_local_runner_names_no_one_for_a_reason_of_its_own() {
        let got = for_outcome(&Outcome::Stopped { reason: "because".into() }, Words::local());
        assert_eq!(got.reason_text, "because");
    }
}
