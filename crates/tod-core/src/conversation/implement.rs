//! The implementation protocol: an agent working a node's plan steps in its
//! worktree, looped by the app until the plan is done.
//!
//! Nothing in the agent's reply is parsed. What the app reads is what the
//! agent wrote as it worked: plan steps it closed or blocked through
//! `tod-cli plan update --status`, and the test run it recorded through
//! `tod-cli tests record` (stored as the turn's report, a [`TestRun`]). The
//! reply is only a short note for the user — usually why it stopped — so none
//! of that is repeated in it. When a turn ends with work left, the driver
//! sends another one without the user: the habit this protocol exists to fix
//! is an agent stopping early with a list of what it skipped.
//!
//! Spec: `doc/conversation/protocols.md` §4.

use crate::context_manifest::OpeningContext;
use tod_store::fleet::Workdir;
use super::problems::or_report;
use super::protocol::{Next, Protocol, ProtocolEnv, RunNotice, Stop, TurnContext, cap_or_stall};
use crate::agent_context::{ImplementRequest, NodeSelection, build_implement_message};
use crate::gate::PlanStepWithLinks;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use tod_agent::SessionPurpose;
use tod_store::conversation::ProtocolKind;
use tod_store::fleet::provision::resolve_launch_cwd;
use tod_store::fleet::worktree::{self, current_branch};
use tod_store::fleet::{FleetMutation, FleetStore};
use tod_store::interview::short_id;
use tod_store::outline::EXTRA_CONTENT_DETAILS;
use tod_store::outline::PlanStep;
use tod_store::outline::repos::plan_steps::{
    HandoffReason, PHASE_ACTIVE, STATUS_FAILED, STATUS_IMPLEMENTED, STATUS_VERIFIED, needs_user,
};
use tod_store::outline::repos::{NodeRepo, PlanStepRepo};
use uuid::Uuid;

/// One test run, as the agent records it with `tod-cli tests record`. The
/// latest one a turn records is that turn's report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestRun {
    /// The command that ran them.
    pub command: String,
    pub passed: u32,
    #[serde(default)]
    pub failed: u32,
    /// Tests that could not run to a verdict (a panic in setup, a timeout).
    #[serde(default)]
    pub errors: u32,
}

impl TestRun {
    /// Something ran, and nothing failed.
    pub fn green(&self) -> bool {
        self.passed > 0 && self.failed == 0 && self.errors == 0
    }

    /// "24 passed", or "22 passed, 2 failed, 1 error".
    pub fn label(&self) -> String {
        let mut parts = vec![format!("{} passed", self.passed)];
        if self.failed > 0 {
            parts.push(format!("{} failed", self.failed));
        }
        match self.errors {
            0 => {}
            1 => parts.push("1 error".to_string()),
            n => parts.push(format!("{n} errors")),
        }
        parts.join(", ")
    }

    /// A stored report, when it is one.
    pub fn from_report(value: &Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }
}

/// The node being implemented (or verified, or reviewed), passed to the
/// agent's process so a tool that needs it does not have to parse the context
/// back out.
pub const IMPLEMENT_NODE_ENV: &str = "TOD_IMPLEMENT_NODE";

/// The implementation (or verification, or review) conversation, passed to
/// the agent's process so `tod-cli tests record` and `tod-cli review` know
/// which conversation they record for.
pub const IMPLEMENT_CONVERSATION_ENV: &str = "TOD_IMPLEMENT_CONVERSATION";

/// `opening` with the send-back that brought the node into this stay, when
/// one did (`tod_store::send_back`): the reason, the evidence, the state it
/// came from and who sent it, so the session starts from the cause.
pub(crate) fn with_sent_back(fleet: &FleetStore, node: Uuid, mut opening: OpeningContext) -> Result<OpeningContext> {
    let section = fleet.read(|conn| tod_store::send_back::render_for_opening(conn, node))?;
    if !section.is_empty() {
        opening.append_paragraph("send_backs", section.trim_end());
    }
    Ok(opening)
}

/// What the agent must clear before tod can bring origin's branch in and push:
/// the uncommitted files git will not merge over, per repository (a submodule
/// included), from [`tod_store::fleet::provision::uncommitted_blockers`]. `None`
/// when nothing blocks, and when git cannot be read: the push itself then says
/// so, this note is only a help (gap 176).
pub(crate) fn uncommitted_notice(cwd: &Workdir) -> Result<Option<String>> {
    let blockers = tod_store::fleet::provision::uncommitted_blockers(cwd)
        .context("checking for uncommitted files that block merging origin's branch in")?;
    if blockers.is_empty() {
        return Ok(None);
    }
    let mut out = String::from(
        "# Uncommitted files are blocking the push\n\ntod could not bring the branch's newer commits from origin into this \
         checkout, so it cannot push your work. Decide for each repository below, using your own judgment (a staged diff may be \
         stale), before you go on:\n",
    );
    for blocker in &blockers {
        out.push_str("\n- ");
        out.push_str(&blocker.agent_note());
    }
    out.push_str("\n\nThen tod merges origin's commits in itself.\n");
    Ok(Some(out))
}

/// [`uncommitted_notice`] for `node`'s own checkout. A node with no Files, no
/// workspace directory set, or a checkout not made yet has no tree to block a
/// push: nothing, said by the configuration and not a git failure. A real git
/// error is returned.
pub(crate) fn node_uncommitted_notice(fleet: &FleetStore, node: Uuid) -> Result<Option<String>> {
    let id = node.to_string();
    let Some(files) = fleet.resolve_files_for_node(&id)? else { return Ok(None) };
    if matches!(files.directory(), tod_store::fleet::FilesDirectory::Missing(_)) {
        return Ok(None);
    }
    match tod_store::fleet::provision::launch_cwd_if_made(fleet, &id)? {
        Some(cwd) => uncommitted_notice(&cwd),
        None => Ok(None),
    }
}

/// `message` followed by [`uncommitted_notice`], when there is one.
pub(super) fn with_uncommitted_notice(cwd: &Workdir, mut message: OpeningContext) -> OpeningContext {
    match uncommitted_notice(cwd) {
        Ok(Some(notice)) => message.append_paragraph("uncommitted_files", &notice),
        Ok(None) => {}
        Err(err) => message.append_paragraph("uncommitted_files", &format!("(tod could not check for uncommitted files that block its push: {err:#})")),
    }
    message
}

pub struct ImplementationProtocol;

impl Protocol for ImplementationProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Implementation
    }

    fn surface(&self) -> &'static str {
        crate::session_name::IMPLEMENT_SURFACE
    }

    fn starter(&self) -> Option<&'static str> {
        Some("Implement the plan.")
    }

    /// Nobody is waiting at a prompt between turns: the app is.
    fn purpose(&self) -> SessionPurpose {
        SessionPurpose::Conversation
    }

    fn finish(&self, env: &ProtocolEnv<'_>) -> Vec<RunNotice> {
        match self.cwd(env) {
            Ok(cwd) => commit_run(env, &cwd, "Implement"),
            Err(err) => vec![RunNotice::Error(format!("{err:#}"))],
        }
    }

    fn prepare(&self, env: &ProtocolEnv<'_>) -> Result<()> {
        prepare_submodules(env, &self.cwd(env)?)
    }

    fn on_reply(&self, env: &ProtocolEnv<'_>, _reply: &str) -> Vec<RunNotice> {
        reopen_verification_after_change(env, "Implementation")
    }

    /// Its writes are not a reversible change set, so no conversation actor:
    /// plan-step and file changes are the agent's own, like any other caller.
    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        let mut vars = vec![(
            IMPLEMENT_CONVERSATION_ENV.to_string(),
            env.conversation_id.to_string(),
        )];
        if let Ok(node) = node_id(env) {
            vars.push((IMPLEMENT_NODE_ENV.to_string(), node.to_string()));
        }
        vars
    }

    /// The node's worktree — this agent edits files, not just the outline.
    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir> {
        let node = node_id(env)?;
        resolve_launch_cwd(env.fleet, &node.to_string())
    }

    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        let node_id = node_id(env)?;
        let fleet = env.fleet;
        let node = fleet
            .get_node(&node_id.to_string())?
            .with_context(|| format!("node {node_id} not found"))?;
        let body = fleet
            .get_extra_content(node_id, EXTRA_CONTENT_DETAILS)
            .ok()
            .flatten();
        let plan_steps = open_plan_steps(implement_steps(fleet, node_id));
        let obligations = fleet.list_obligations_for_node(node_id).context("could not read the node's obligations")?;
        let ancestor_context = fleet
            .read(|conn| {
                crate::node_context::render_inherited_context(
                    conn,
                    &NodeRepo::new(conn),
                    node_id,
                    None,
                )
            })
            .context("could not read the inherited context")?;
        let lifecycle = Some(node.lifecycle.clone());
        let cwd = self.cwd(env)?;
        let working_dir = PathBuf::from(cwd.path_text());
        let skills = crate::skills_context::for_work(fleet, node_id, "implement", &cwd, env.skill_group())?;
        let opening = build_implement_message(
            env.media,
            &ImplementRequest {
                data_root: env.data_root,
                cloud_sandbox: cwd.sandbox_name().is_some(),
                working_dir: &working_dir,
                node: NodeSelection {
                    id: node_id,
                    slug: Some(node.slug.clone()),
                    title: node.title.clone(),
                    body,
                    lifecycle,
                },
                plan_steps,
                obligations,
                ancestor_context,
                verdicts: super::verify::current_verdicts(fleet, node_id),
                skills,
                pull_requests: crate::pr_context::for_node(fleet, node_id),
            },
        )?;
        with_sent_back(fleet, node_id, opening)
    }

    /// A fresh session gets the same opening: the plan and obligations it
    /// describes are read live, so they are already current, and the turns
    /// that matter are the plan-step statuses the last session left behind.
    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        _budget_tokens: i64,
        _before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        let mut out = self.opening(env)?;
        out.dynamic(
            "continuation",
            "\n\n---\n\n# Continuing an implementation\n\n\
             An earlier session was working this plan. The plan steps above \
             carry its progress: work the ones that are not yet `implemented` \
             or `verified`.\n",
        );
        Ok(out)
    }

    fn loops(&self) -> bool {
        true
    }

    fn may_edit_tree(&self) -> bool {
        true
    }

    /// Plan-step statuses and the worktree's dirty files: a continuation that
    /// moves neither is getting nowhere.
    fn progress(&self, env: &ProtocolEnv<'_>) -> Result<Option<String>> {
        let node = node_id(env)?;
        let mut marks: Vec<String> = implement_steps(env.fleet, node)
            .iter()
            .map(|linked| format!("{}={}", linked.step.id, linked.step.status))
            .collect();
        marks.sort();
        if let Ok(cwd) = self.cwd(env) {
            marks.push(worktree_fingerprint(&cwd));
        }
        Ok(Some(marks.join("\n")))
    }

    /// Done when every plan step is closed and this turn recorded a green
    /// test run. Handed back once nothing is left but `partial` and `blocked`
    /// steps: those need the user, but only after everything else is done, so
    /// one stuck step never stops work on the rest. Otherwise another turn
    /// goes out, until the cap or a turn that changed nothing.
    fn next(&self, turn: &TurnContext<'_>) -> Result<Next> {
        if let Some(done) = super::protocol::hand_back_for_pending_decision(turn)? {
            return Ok(done);
        }
        let node = node_id(turn.env)?;
        let steps = implement_steps(turn.env.fleet, node);
        let open: Vec<&PlanStepWithLinks> = steps
            .iter()
            .filter(|linked| step_is_open(&linked.step.status))
            .collect();
        let needs_user = steps.iter().any(|linked| needs_user(&linked.step.status));
        let tests = turn.report.and_then(TestRun::from_report);
        if open.is_empty() && (needs_user || tests.as_ref().is_some_and(TestRun::green)) {
            // Steps closed and tests green are claims: the work must also be
            // on the branch, or it is lost with the checkout.
            if crate::lost_work::code_missing(turn.env.fleet, node)?.is_none() {
                // Uncommitted files that block the merge of origin's branch are
                // the agent's to commit or drop before the run can push (gap 176).
                if let Some(notice) = node_uncommitted_notice(turn.env.fleet, node)? {
                    if let Some(done) = cap_or_stall(turn) {
                        return Ok(done);
                    }
                    return Ok(Next::Continue { message: notice, reason: "uncommitted files block the push".to_string() });
                }
                return Ok(Next::Done(Stop::Complete));
            }
            if let Some(done) = cap_or_stall(turn) {
                return Ok(done);
            }
            return Ok(Next::Continue {
                message: MISSING_WORK_MESSAGE.to_string(),
                reason: "the work is not on the branch".to_string(),
            });
        }
        if let Some(done) = cap_or_stall(turn) {
            return Ok(done);
        }
        // An answer given while the run was going is added by the driver to
        // every protocol's continuation (`ConversationDriver::unsent_answers`).
        Ok(Next::Continue {
            message: continuation_message(&open, tests.as_ref()),
            reason: continuation_reason(&open, tests.as_ref()),
        })
    }
}

/// What the agent is told when it calls the work done but the branch holds none of it.
const MISSING_WORK_MESSAGE: &str = "The branch holds none of your work: it has no commit beyond its base and nothing \
     uncommitted in this checkout, so the changes are not where the task's branch points (a different directory, or \
     lost). Make the changes in this working directory, commit them on the task's branch and push it, then run the \
     tests again and record the result. If the plan really changes no code, say \"no code change\" in the plan \
     step.\n\n";

/// A short account of why the loop is continuing, for the journey.
fn continuation_reason(open: &[&PlanStepWithLinks], tests: Option<&TestRun>) -> String {
    match (open.len(), tests) {
        (0, None) => "no test run recorded".to_string(),
        (0, Some(run)) => format!("tests not green ({})", run.label()),
        (1, _) => "1 plan step open".to_string(),
        (n, _) => format!("{n} plan steps open"),
    }
}

/// What the loop sends: the plan steps the store still shows open, and what
/// the tests still need. The transcript shows it verbatim, so its first
/// sentence is what the collapsed entry reads as.
fn continuation_message(open: &[&PlanStepWithLinks], tests: Option<&TestRun>) -> String {
    let mut out = match open.len() {
        0 => String::from("Every plan step is closed, but the plan is not done yet.\n\n"),
        1 => String::from("1 plan step is still open. Implement it now, in this turn.\n\n"),
        n => format!("{n} plan steps are still open. Implement them now, in this turn.\n\n"),
    };
    if !open.is_empty() {
        for linked in open {
            out.push_str(&format!(
                "- {} ({}): {}\n",
                linked.step.id, linked.step.status, linked.step.body
            ));
            if let Some(note) = &linked.step.note {
                out.push_str(&format!("  note: {note}\n"));
            }
        }
        if open.iter().any(|linked| is_failure_note(&linked.step)) {
            out.push_str(
                "\nA step that failed verification was implemented once already \
                 and did not hold up: its note says what verification found. \
                 Fix what the note describes, check it the way the note says it \
                 was checked, then mark the step `implemented`.\n",
            );
        }
        out.push_str(
            "\nEvery plan step is part of the work. It is not yours to decide \
             that a step is optional, an enhancement, or unnecessary because \
             the rest works without it: write the code, then mark the step \
             `implemented`. Do not stop to report progress, and do not ask \
             whether to continue.\n\n",
        );
    }
    match tests {
        None => out.push_str(
            "No test run was recorded this turn. After your last change, run \
             the tests for this work and record the result.\n\n",
        ),
        Some(run) if !run.green() => out.push_str(&format!(
            "The recorded test run is not green ({}). Fix it, run the tests \
             again, and record the result.\n\n",
            run.label()
        )),
        Some(_) => out.push_str(
            "Once the code changes, the last test run no longer counts: run \
             the tests again after your last change and record the result.\n\n",
        ),
    }
    out.push_str(
        "Do as much of every step as you can. Only what needs the user may be \
         left, and only by naming what the user must do: mark the step \
         `partial` (with `--did`, what you built) or `blocked` (nothing was \
         possible) with one of three reasons — `conflict` (obligations that \
         cannot all hold, cited by id), `decision` (a choice they leave \
         open, with the options), or `access` (a secret or permission you \
         lack: `--needs` what the user must supply, `--tried` the command \
         you ran and the error it gave) — and `--why`, why you cannot go on \
         until they do. If you cannot name what the user must do, there is \
         nothing to hand back: do the work. The size of a step, work left \
         in one layer while the rest is done, or existing code that does not \
         fit an obligation, is not a reason: write it, extend it, or replace \
         it. A missing credential or live service is not one by itself \
         either: build and test against fixtures, and reach the real service \
         through `secrets run` when it has the secret you need.\n\n\
         Your reply, when you stop, is at most a sentence or two: nothing \
         when the plan is done, or what the user must do to unblock what you \
         left. No summary of what works, no list of steps, no test counts — \
         the user already sees all of that.",
    );
    out
}

/// The user's answer to a plan step the agent left for them, by its reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffAnswer {
    /// Of a conflict's cited obligations, this one stands.
    Keep(Uuid),
    /// Of a decision's options, this one (by index).
    Choose(usize),
    /// The access, or the outside thing, is in place now.
    Retry,
}

/// What the app tells the agent when the user answers `step`. The app sets the
/// step back to `in_progress` as it sends this, which clears the step's note
/// and reason, so the message carries them.
pub fn handoff_answer_message(step: &PlanStep, answer: &HandoffAnswer) -> String {
    let id = short_id(step.id);
    let mut out = match (&step.reason, answer) {
        (Some(HandoffReason::Conflict { obligations }), HandoffAnswer::Keep(kept)) => {
            let others: Vec<String> = obligations
                .iter()
                .filter(|o| *o != kept)
                .map(|o| format!("[{}]", short_id(*o)))
                .collect();
            format!(
                "Plan step [{id}]: keep obligation [{}] as written. Where {} disagree{} \
                 with it, it wins: update {} to fit, then carry on with the step.",
                short_id(*kept),
                others.join(", "),
                if others.len() == 1 { "s" } else { "" },
                if others.len() == 1 { "it" } else { "them" },
            )
        }
        (Some(HandoffReason::Decision { options }), HandoffAnswer::Choose(ix)) => {
            let choice = options.get(*ix).map(String::as_str).unwrap_or_default();
            format!("Plan step [{id}]: go with \"{choice}\". Carry on with the step.")
        }
        _ => format!("Plan step [{id}]: the access it needed is in place now. Carry on with it."),
    };
    if let Some(note) = &step.note {
        out.push_str(&format!("\n\nYour note on it was: {note}"));
    }
    out
}

/// How a verification failure carried over from an earlier status reads.
const FAILURE_PREFIX: &str = "failed verification: ";

/// `step`'s note is a verification failure: it is `failed`, or its note was
/// carried over from when it was.
fn is_failure_note(step: &PlanStep) -> bool {
    step.status == STATUS_FAILED
        || step
            .note
            .as_deref()
            .is_some_and(|note| note.starts_with(FAILURE_PREFIX))
}

/// The body of `step_id`'s latest note, when that note came with `failed`.
fn latest_failure(fleet: &FleetStore, step_id: Uuid) -> Option<String> {
    fleet
        .read(|conn| Ok(PlanStepRepo::new(conn).list_notes(step_id)?))
        .ok()?
        .pop()
        .filter(|note| note.status == STATUS_FAILED)
        .map(|note| note.body)
}

/// A plan step the agent is done with.
fn step_is_done(status: &str) -> bool {
    status == STATUS_IMPLEMENTED || status == STATUS_VERIFIED
}

/// A plan step still waiting on the agent: neither done nor handed to the
/// user.
fn step_is_open(status: &str) -> bool {
    !step_is_done(status) && !needs_user(status)
}

/// The steps the implementation agent is shown: those not yet `implemented`
/// or `verified`. Finished steps are not its work, and a dependency on one is
/// already met, so it is dropped rather than left pointing at a step the
/// agent never sees.
fn open_plan_steps(steps: Vec<PlanStepWithLinks>) -> Vec<PlanStepWithLinks> {
    let open: Vec<Uuid> = steps
        .iter()
        .filter(|linked| !step_is_done(&linked.step.status))
        .map(|linked| linked.step.id)
        .collect();
    steps
        .into_iter()
        .filter(|linked| open.contains(&linked.step.id))
        .map(|mut linked| {
            linked.depends_on.retain(|dep| open.contains(dep));
            linked
        })
        .collect()
}

/// Where a node's plan stands, for deciding whether implementing it makes
/// sense at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanProgress {
    /// No plan steps. The lifecycle gate is meant to guarantee a plan by
    /// `planning` → `ready`, but nothing stops one being emptied afterwards.
    NoPlan,
    /// Some steps are not done yet: `remaining` of `total`, counting the
    /// `partial` and `blocked` ones left for the user.
    Remaining { remaining: usize, total: usize },
    /// Every step is `implemented` or `verified`.
    Complete { total: usize },
}

pub fn plan_progress(fleet: &FleetStore, node_id: Uuid) -> PlanProgress {
    let steps: Vec<_> = or_report(node_id, "the plan", fleet.list_plan_steps_for_node(node_id))
        .into_iter()
        .filter(|step| step.phase == PHASE_ACTIVE)
        .collect();
    let total = steps.len();
    let remaining = steps
        .iter()
        .filter(|step| !step_is_done(&step.status))
        .count();
    match (total, remaining) {
        (0, _) => PlanProgress::NoPlan,
        (total, 0) => PlanProgress::Complete { total },
        (total, remaining) => PlanProgress::Remaining { remaining, total },
    }
}

pub(super) fn node_id(env: &ProtocolEnv<'_>) -> Result<Uuid> {
    env.focus
        .node_id()
        .context("an implementation conversation without a node")
}

/// The node's `active` plan steps: implementation's work. A later phase's
/// steps wait for that phase, and none of these depends on one.
pub fn implement_steps(fleet: &FleetStore, node_id: Uuid) -> Vec<PlanStepWithLinks> {
    plan_steps(fleet, node_id)
        .into_iter()
        .filter(|linked| linked.step.phase == PHASE_ACTIVE)
        .collect()
}

/// The node's plan steps, as the agent is shown them. An open step whose
/// latest note is a verification failure keeps showing that note even once
/// the agent has moved it on from `failed` — a status change clears the
/// step's own note, but the failure is what the step is being fixed for.
pub fn plan_steps(fleet: &FleetStore, node_id: Uuid) -> Vec<PlanStepWithLinks> {
    or_report(node_id, "the plan", fleet.list_plan_steps_for_node(node_id))
        .into_iter()
        .map(|mut step| {
            if step.note.is_none() && step_is_open(&step.status) {
                step.note =
                    latest_failure(fleet, step.id).map(|note| format!("{FAILURE_PREFIX}{note}"));
            }
            let depends_on =
                or_report(node_id, "a plan step's dependencies", fleet.list_plan_step_dependencies(step.id));
            let satisfies =
                or_report(node_id, "a plan step's obligations", fleet.list_plan_step_obligations(step.id));
            PlanStepWithLinks {
                step,
                depends_on,
                satisfies,
            }
        })
        .collect()
}

/// `git status --porcelain` in the worktree, or an empty mark when it cannot
/// be read (a worktree that is not a repository still implements fine; it
/// just contributes nothing to the progress check).
pub(super) fn worktree_fingerprint(cwd: &Workdir) -> String {
    cwd.git_output(&["status", "--porcelain"])
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

/// Commit whatever the agent left in the worktree, at the end of a run.
///
/// Does nothing outside a repository or when the tree is clean. A detached
/// HEAD has no branch to commit to, so one named `branch` is created first
/// (an error when there is none). Returns whether a commit was made.
pub(super) fn commit_worktree(
    cwd: &Workdir,
    branch: Option<&str>,
    message: &str,
) -> Result<bool> {
    // Each submodule's work is committed on the superproject's branch, like the
    // rest. No repository records a submodule's commit: tod never writes a
    // submodule pointer (see `commit_repo`).
    let branch = current_branch(cwd).or_else(|| branch.map(str::to_string));
    let mut committed = false;
    if let Some(branch) = branch.as_deref() {
        let submodules = worktree::submodule_dirs(cwd).unwrap_or_default();
        for dir in submodules.iter().rev() {
            committed |= commit_repo(dir, Some(branch), message)?;
        }
        worktree::prune_submodule_branches(cwd, branch)?;
    }
    Ok(commit_repo(cwd, branch.as_deref(), message)? || committed)
}

/// Commit everything in the one repository at `cwd` except its submodule
/// pointers; see [`commit_worktree`].
///
/// Each repository is worked on as if it stood alone: a submodule checked out
/// at another commit than its parent records (its own work, or a checkout that
/// came from elsewhere) is not a change of the parent's. The pointers are
/// updated outside tod, so a run never stages or commits them.
fn commit_repo(cwd: &Workdir, branch: Option<&str>, message: &str) -> Result<bool> {
    fn git(cwd: &Workdir, args: &[&str]) -> Result<std::process::Output> {
        cwd.git_output(args)
            .with_context(|| format!("running git {}", args.join(" ")))
    }
    let inside = git(cwd, &["rev-parse", "--is-inside-work-tree"])?;
    if !inside.status.success() {
        return Ok(false);
    }
    let status = git(cwd, &["status", "--porcelain", "--ignore-submodules=all"])?;
    anyhow::ensure!(
        status.status.success(),
        "git status: {}",
        String::from_utf8_lossy(&status.stderr).trim()
    );
    if String::from_utf8_lossy(&status.stdout).trim().is_empty() {
        return Ok(false);
    }
    let gitlinks = submodule_pointers(cwd)?;
    // `symbolic-ref` fails on a detached HEAD.
    if !git(cwd, &["symbolic-ref", "-q", "HEAD"])?.status.success() {
        let branch =
            branch.context("HEAD is detached and Files has no branch to commit the run to")?;
        let out = git(cwd, &["checkout", "-b", branch])?;
        anyhow::ensure!(
            out.status.success(),
            "git checkout -b {branch}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let mut add_args: Vec<String> = ["add", "-A", "--", "."].map(String::from).to_vec();
    add_args.extend(gitlinks.iter().map(|path| format!(":(exclude,literal){path}")));
    let add_args: Vec<&str> = add_args.iter().map(String::as_str).collect();
    let add = git(cwd, &add_args)?;
    anyhow::ensure!(
        add.status.success(),
        "git add: {}",
        String::from_utf8_lossy(&add.stderr).trim()
    );
    let commit = git(cwd, &["commit", "-m", message])?;
    anyhow::ensure!(
        commit.status.success(),
        "git commit: {}{}",
        String::from_utf8_lossy(&commit.stdout).trim(),
        String::from_utf8_lossy(&commit.stderr).trim()
    );
    Ok(true)
}

/// The paths of the submodule pointers (gitlinks) in `cwd`'s index, the
/// repository's direct submodules, whether checked out or not.
fn submodule_pointers(cwd: &Workdir) -> Result<Vec<String>> {
    let out = cwd
        .git_output(&["ls-files", "--stage", "-z"])
        .context("running git ls-files --stage")?;
    anyhow::ensure!(
        out.status.success(),
        "git ls-files --stage: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            meta.starts_with("160000 ").then(|| path.to_string())
        })
        .collect())
}

/// What tells one run's commit from another's: which run of the conversation
/// it is, where the plan stood when it ended, and the last test run.
fn commit_message(env: &ProtocolEnv<'_>, node: Uuid, what: &str) -> String {
    let title = env
        .fleet
        .get_node(&node.to_string())
        .ok()
        .flatten()
        .map(|n| n.title)
        .unwrap_or_default();
    let (run, tests) = env
        .fleet
        .read(|conn| {
            let repo = tod_store::conversation::ConversationRepo::new(conn);
            let runs = repo
                .turns(env.conversation_id)?
                .iter()
                .filter(|t| t.role == tod_store::conversation::TurnRole::User)
                .count();
            Ok((runs, repo.latest_report(env.conversation_id)?))
        })
        .unwrap_or_default();
    let steps = implement_steps(env.fleet, node);
    let done = steps
        .iter()
        .filter(|s| step_is_done(&s.step.status))
        .count();
    let mut message = format!(
        "{what}: {title} (run {})
",
        run.max(1)
    );
    if !steps.is_empty() {
        message.push_str(&format!(
            "
Plan: {done}/{} steps done
",
            steps.len()
        ));
        for s in &steps {
            let first_line = s.step.body.lines().next().unwrap_or_default();
            message.push_str(&format!(
                "- [{}] {first_line}
",
                s.step.status
            ));
        }
    }
    if let Some(test) = tests.as_ref().and_then(TestRun::from_report) {
        message.push_str(&format!(
            "
Tests: {}
",
            test.label()
        ));
    }
    message.push_str(&format!(
        "
Conversation {}",
        short_id(env.conversation_id)
    ));
    message
}

/// Put every submodule of the worktree on the node's branch before a turn, so
/// the agent's commits inside one land on a branch, not a detached HEAD.
/// The branch is the Files branch, else the worktree's own.
pub(super) fn prepare_submodules(env: &ProtocolEnv<'_>, cwd: &Workdir) -> Result<()> {
    let node = node_id(env)?;
    let recorded = env
        .fleet
        .resolve_files_for_node(&node.to_string())?
        .and_then(|files| files.branch().map(str::to_string))
        .filter(|b| !b.is_empty());
    let Some(branch) = recorded.or_else(|| current_branch(cwd)) else {
        return Ok(());
    };
    worktree::ensure_on_branch(cwd, &branch)?;
    for warning in worktree::branch_submodules(cwd, &branch)? {
        tracing::warn!("{warning}");
    }
    Ok(())
}

/// Commit at the end of an implementation or fix run (see [`Protocol::finish`]),
/// then make the node's Files branch agree with what is checked out.
pub(super) fn commit_run(
    env: &ProtocolEnv<'_>,
    cwd: &Workdir,
    what: &str,
) -> Vec<RunNotice> {
    let mut notices = Vec::new();
    let node = match node_id(env) {
        Ok(node) => node,
        Err(err) => return vec![RunNotice::Error(format!("{err:#}"))],
    };
    let branch = run_branch(env, node);
    if let Err(err) = commit_worktree(cwd, branch.as_deref().ok(), &commit_message(env, node, what)) {
        notices.push(RunNotice::Error(format!(
            "Committing the run failed: {err:#}"
        )));
    }
    notices.extend(sync_branch(env, node, cwd));
    notices
}

/// The lifecycle state whose verification a change to the code invalidates.
const VERIFYING: &str = "verifying";

/// After a turn that may have changed the node's code, withdraw what
/// verification confirmed against the code before it, when the node is in
/// `verifying`: a fix or reimplementation there means the node has to be
/// verified again before its gate can pass, and the stored verdicts are what
/// every button, the gate's criteria, and the verification loop read. Past
/// `verifying` a fix answers a review finding and does not send the node back.
pub(super) fn reopen_verification_after_change(
    env: &ProtocolEnv<'_>,
    what: &str,
) -> Vec<RunNotice> {
    let reopen = || -> Result<()> {
        let node = node_id(env)?;
        let lifecycle = env
            .fleet
            .read(|conn| NodeRepo::new(conn).get_lifecycle(node))?;
        if lifecycle.as_deref() != Some(VERIFYING) {
            return Ok(());
        }
        env.fleet.interview(
            tod_store::interview::ACTOR_USER,
            tod_store::interview::InterviewCommand::ReopenVerification {
                node_id: node,
                why: format!("{what} changed the code after this was verified."),
            },
        )?;
        Ok(())
    };
    match reopen() {
        Ok(()) => Vec::new(),
        Err(err) => vec![RunNotice::Error(format!(
            "Could not reopen verification after the change: {err:#}"
        ))],
    }
}

/// The branch a run on a detached HEAD commits to: the Files branch, which
/// the `ready` → `active` gate check fills in when it is blank.
fn run_branch(env: &ProtocolEnv<'_>, node: Uuid) -> Result<String> {
    env.fleet.reload_if_stale().ok();
    env.fleet
        .resolve_files_for_node(&node.to_string())?
        .and_then(|files| files.branch().map(str::to_string))
        .context("Files has no branch to commit the run to")
}

/// Record the checked-out branch on the Files capability when it has none;
/// warn when it has a different one.
fn sync_branch(env: &ProtocolEnv<'_>, node: Uuid, cwd: &Workdir) -> Option<RunNotice> {
    let actual = current_branch(cwd)?;
    env.fleet.reload_if_stale().ok();
    let files = env.fleet.resolve_files_for_node(&node.to_string()).ok()??;
    match files.branch() {
        Some(recorded) if recorded == actual => None,
        Some(recorded) => Some(RunNotice::Warning(format!(
            "The Files branch is \"{recorded}\", but the worktree is on \"{actual}\"."
        ))),
        None => {
            let saved = env
                .fleet
                .enqueue(FleetMutation::UpdateTaskBranch {
                    id: files.source_node_id.clone(),
                    branch: Some(actual.clone()),
                })
                .and_then(|_| env.fleet.writer().flush());
            env.fleet.reload_if_stale().ok();
            saved.err().map(|err| {
                RunNotice::Error(format!("Could not record branch \"{actual}\": {err:#}"))
            })
        }
    }
}

/// Plays the implementation agent for `--agent mock`: closes the first open
/// plan step and records a green test run. It takes two turns on a two-step
/// plan, so the app's loop is what carries it to the end — which is the point
/// of running it under the mock at all. Like a real agent, it has nothing to
/// say while the work goes to plan.
///
/// A step whose text starts `wait <duration>` (`wait 3m: …`, a
/// `tod_store::waits::parse_duration`) makes it record a timed wait instead,
/// as `tod-cli wait --until +<duration>` would, the first time only (while
/// the node has no wait yet): so a cloud node can be taken through a sleep
/// and a wake with the mock.
///
/// A line `write <path>: <text>` in the step it closes writes `<text>` (and a
/// newline) to `<path>`, relative to the turn's working directory, the way a
/// real agent edits the checkout: so the run's commit, and the branch pushed
/// from it, differ from the base, and a mock run can open a real pull request
/// (see `pr::mock_turn`).
pub fn mock_turn(
    access: &impl super::mock::Access,
    node_id: Uuid,
    conversation_id: Uuid,
    place: super::mock::Place<'_>,
) -> Result<String> {
    let steps = access.read(|conn| {
        Ok(tod_store::outline::repos::PlanStepRepo::new(conn).list_for_node(node_id)?)
    })?;
    if let Some(step) = steps
        .iter()
        .find(|step| step.phase == PHASE_ACTIVE && !step_is_done(&step.status))
        && let Some(secs) = mock_wait_secs(&step.body)
    {
        let waited = access.read(|conn| Ok(!tod_store::waits::WaitRepo::new(conn).list_for_node(node_id)?.is_empty()))?;
        if !waited {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            access.interview(tod_store::interview::InterviewCommand::RecordWait {
                node_id,
                wait: tod_store::waits::NewWait::until(now + secs * 1000),
            })?;
            return Ok(String::new());
        }
    }
    if let Some(step) = steps
        .iter()
        .find(|step| step.phase == PHASE_ACTIVE && !step_is_done(&step.status)) {
        for (path, text) in mock_writes(&step.body) {
            mock_write(place.cwd, path, text)?;
        }
        access.interview(tod_store::interview::InterviewCommand::Outline {
            mutation: tod_store::outline::OutlineMutation::UpdatePlanStepStatus {
                step_id: step.id,
                status: STATUS_IMPLEMENTED.to_string(),
                note: None,
                reason: None,
            },
        })?;
    }
    let run = TestRun {
        command: "mock agent — no tests were really run".to_string(),
        passed: 1,
        failed: 0,
        errors: 0,
    };
    access.interview(
        tod_store::interview::InterviewCommand::RecordConversationReport {
            conversation_id,
            body: serde_json::to_value(&run)?,
        },
    )?;
    Ok(String::new())
}

/// The `write <path>: <text>` lines of a plan step (see [`mock_turn`]).
fn mock_writes(body: &str) -> Vec<(&str, &str)> {
    body.lines()
        .filter_map(|line| line.trim().strip_prefix("write "))
        .filter_map(|rest| rest.split_once(':'))
        .map(|(path, text)| (path.trim(), text.trim()))
        .filter(|(path, _)| !path.is_empty())
        .collect()
}

/// Writes one `write` line's file under `cwd`, refusing a path that leaves it.
fn mock_write(cwd: Option<&std::path::Path>, path: &str, text: &str) -> Result<()> {
    let cwd = cwd.context("the mock was given no working directory to write in")?;
    let rel = std::path::Path::new(path);
    anyhow::ensure!(
        rel.components().all(|c| matches!(c, std::path::Component::Normal(_))),
        "the mock writes only inside the checkout, not {path:?}"
    );
    let file = cwd.join(rel);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::write(&file, format!("{text}
")).with_context(|| format!("write {}", file.display()))
}

/// `wait 3m: …` → 180 (see [`mock_turn`]).
fn mock_wait_secs(body: &str) -> Option<i64> {
    let rest = body.trim().strip_prefix("wait ")?;
    let word = rest.split(|c: char| c.is_whitespace() || c == ':').next()?;
    tod_store::waits::parse_duration(word).ok()
}

#[cfg(test)]
mod commit_tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn mock_wait_steps_name_a_duration() {
        assert_eq!(mock_wait_secs("wait 3m: then carry on"), Some(180));
        assert_eq!(mock_wait_secs("wait 90s"), Some(90));
        assert_eq!(mock_wait_secs("Write the parser"), None);
        assert_eq!(mock_wait_secs("wait for CI"), None);
    }

    #[test]
    fn mock_write_lines_write_inside_the_checkout_only() {
        let body = "Add the marker file.
write notes/marker.txt: hello: world
write : nothing";
        assert_eq!(mock_writes(body), vec![("notes/marker.txt", "hello: world")]);
        let dir = tod_test_util::scratch_dir(format!("tod-mock-write-{}", Uuid::new_v4()));
        mock_write(Some(&dir), "notes/marker.txt", "hello").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("notes/marker.txt")).unwrap(), "hello
");
        assert!(mock_write(Some(&dir), "../escape.txt", "x").is_err());
        assert!(mock_write(None, "a.txt", "x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commits_dirty_tree_on_detached_head_and_skips_clean_one() {
        let dir = tod_test_util::scratch_dir(format!("tod-commit-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-q", "-m", "init"]);
        git(&dir, &["checkout", "-q", "--detach"]);

        // A clean tree makes no commit and creates no branch.
        let work = Workdir::host(&dir);
        assert!(!commit_worktree(&work, Some("task/x"), "nothing").unwrap());
        assert_eq!(current_branch(&work), None);

        std::fs::write(dir.join("b.txt"), "b").unwrap();
        assert!(commit_worktree(&work, Some("task/x"), "second").unwrap());
        assert_eq!(current_branch(&work).as_deref(), Some("task/x"));
        assert_eq!(git(&dir, &["log", "-1", "--format=%s"]), "second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The work inside a submodule is committed there, and the superproject
    /// never records the submodule's commit: a run that changes only the
    /// submodule leaves the superproject without a commit, and one that also
    /// changes the superproject commits only its own files.
    #[test]
    fn a_run_never_commits_a_submodule_pointer() {
        let root = tod_test_util::scratch_dir(format!("tod-commit-sub-{}", Uuid::new_v4()));
        let (lib, top) = (root.join("lib"), root.join("top"));
        for dir in [&lib, &top] {
            std::fs::create_dir_all(dir).unwrap();
            git(dir, &["init", "-q", "-b", "main"]);
            std::fs::write(dir.join("a.txt"), "a").unwrap();
            git(dir, &["add", "."]);
            git(dir, &["commit", "-q", "-m", "init"]);
        }
        git(
            &top,
            &["-c", "protocol.file.allow=always", "submodule", "add", "-q", lib.to_str().unwrap(), "lib"],
        );
        git(&top, &["commit", "-q", "-m", "add lib"]);
        git(&top, &["switch", "-q", "-c", "task/x"]);
        let pinned = git(&top, &["rev-parse", "HEAD:lib"]);
        let top_head = git(&top, &["rev-parse", "HEAD"]);
        let work = Workdir::host(&top);

        // Only the submodule changed: it is committed, the superproject is not.
        std::fs::write(top.join("lib/b.txt"), "b").unwrap();
        assert!(commit_worktree(&work, Some("task/x"), "run 1").unwrap());
        let sub = top.join("lib");
        assert_eq!(git(&sub, &["log", "-1", "--format=%s"]), "run 1");
        assert_eq!(git(&top, &["rev-parse", "HEAD"]), top_head, "no superproject commit");

        // A submodule at another commit than the one recorded, with nothing
        // else changed, is not a change of the superproject's.
        assert!(!commit_worktree(&work, Some("task/x"), "nothing").unwrap());
        assert_eq!(git(&top, &["rev-parse", "HEAD"]), top_head);

        // The superproject's own files are committed; the pointer stays.
        std::fs::write(top.join("c.txt"), "c").unwrap();
        assert!(commit_worktree(&work, Some("task/x"), "run 2").unwrap());
        assert_eq!(git(&top, &["log", "-1", "--format=%s"]), "run 2");
        assert_eq!(git(&top, &["rev-parse", "HEAD:lib"]), pinned, "the pointer is not committed");
        assert_eq!(git(&top, &["show", "--name-only", "--format=", "HEAD"]), "c.txt");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::outline::repos::plan_steps::{STATUS_BLOCKED, STATUS_PARTIAL};

    fn run(passed: u32, failed: u32, errors: u32) -> TestRun {
        TestRun {
            command: "cargo test -p tod-store".into(),
            passed,
            failed,
            errors,
        }
    }

    /// A review sends the task back to `active`: the implementation opening
    /// starts from that cause; with none, the opening is unchanged.
    #[test]
    fn the_implementation_opening_carries_the_send_back() {
        use tod_store::conversation::{ConversationRepo, Focus};
        use tod_store::interview::{ACTOR_AGENT, InterviewCommand};
        use tod_store::outline::repos::NodeRepo;

        let root = tod_test_util::scratch_dir(format!("tod-implement-sent-back-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        let conn = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(node, "n", "N").unwrap();
        NodeRepo::new(&conn).set_lifecycle(node, "review").unwrap();
        let mut opening = OpeningContext::default();
        opening.dynamic("test", "opening");
        assert_eq!(&*with_sent_back(&fleet, node, opening.clone()).unwrap(), "opening");

        let review = ConversationRepo::new(&conn)
            .create(Focus::Node(node), ProtocolKind::Review, None, None, None)
            .unwrap()
            .id;
        tod_store::interview::execute(
            &conn,
            &root,
            ACTOR_AGENT,
            &InterviewCommand::SendBack(tod_store::send_back::Request {
                conversation_id: review,
                to: "active".into(),
                reason: "the retry loop never backs off".into(),
                evidence: Vec::new(),
                obligations: Vec::new(),
            }),
        )
        .unwrap();

        let opening = with_sent_back(&fleet, node, opening).unwrap();
        assert!(opening.starts_with("opening\n\n## Sent back"), "{opening}");
        assert!(opening.contains("review session sent this task back from `review` to `active`"), "{opening}");
        assert!(opening.contains("never backs off"), "{opening}");
    }

    #[test]
    fn a_test_run_is_green_only_when_something_passed_and_nothing_failed() {
        assert!(run(24, 0, 0).green());
        assert!(!run(22, 2, 0).green());
        assert!(!run(24, 0, 1).green());
        assert!(!run(0, 0, 0).green(), "nothing ran");
    }

    /// The side pane shows counts, not a verdict word.
    #[test]
    fn a_test_run_reads_as_counts() {
        assert_eq!(run(24, 0, 0).label(), "24 passed");
        assert_eq!(run(22, 2, 1).label(), "22 passed, 2 failed, 1 error");
        assert_eq!(run(3, 0, 2).label(), "3 passed, 2 errors");
    }

    #[test]
    fn a_stored_run_round_trips() {
        let value = serde_json::to_value(run(5, 1, 0)).unwrap();
        assert_eq!(TestRun::from_report(&value), Some(run(5, 1, 0)));
        // A report from before test runs were recorded is not one.
        assert_eq!(
            TestRun::from_report(&serde_json::json!({ "status": "complete" })),
            None
        );
    }

    #[test]
    fn the_continuation_message_asks_for_a_missing_or_red_test_run() {
        let missing = continuation_message(&[], None);
        assert!(missing.contains("No test run was recorded"), "{missing}");

        let red = continuation_message(&[], Some(&run(22, 2, 0)));
        assert!(red.contains("not green (22 passed, 2 failed)"), "{red}");
        let green = continuation_message(&[], Some(&run(24, 0, 0)));
        assert!(!green.contains("not green"), "{green}");
        assert!(!green.contains("No test run"), "{green}");
        assert!(
            green.contains("run the tests again after your last change"),
            "{green}"
        );
    }

    /// The message opens with what is left, since that is all the
    /// collapsed transcript entry shows of it.
    #[test]
    fn the_continuation_message_leads_with_what_is_left() {
        assert!(continuation_message(&[], None).starts_with("Every plan step is closed"));
        let fx = loops::planned(3, 0);
        let steps = plan_steps(&fx.fleet, fx.node);
        let open: Vec<&PlanStepWithLinks> = steps.iter().collect();
        let message = continuation_message(&open, None);
        assert!(
            message.starts_with("3 plan steps are still open"),
            "{message}"
        );
        assert!(message.contains("not yours to decide"), "{message}");
        assert!(message.contains("at most a sentence or two"), "{message}");
    }

    mod loops {
        use super::*;
        use crate::conversation::protocol::{CONTINUATION_CAP, Next};
        use crate::interview::test_support::{Fixture, fixture};
        use crate::media::MediaPaths;
        use tod_store::conversation::Focus;
        use tod_store::outline::OutlineMutation;
        use tod_store::outline::repos::PlanStepRepo;

        /// A node with `steps` plan steps, the first `done` of them closed.
        pub(super) fn planned(steps: usize, done: usize) -> Fixture {
            let fx = fixture();
            for n in 0..steps {
                fx.fleet
                    .enqueue_outline(OutlineMutation::CreatePlanStep {
                        step_id: None,
                        node_id: fx.node,
                        after_id: None,
                        before: false,
                        body: format!("Step {n}"),
                    })
                    .unwrap();
            }
            let ids: Vec<_> = fx
                .fleet
                .read(|conn| Ok(PlanStepRepo::new(conn).list_for_node(fx.node)?))
                .unwrap()
                .into_iter()
                .map(|step| step.id)
                .collect();
            for step_id in ids.into_iter().take(done) {
                fx.fleet
                    .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                        step_id,
                        status: STATUS_IMPLEMENTED.to_string(),
                        note: None,
                        reason: None,
                    })
                    .unwrap();
            }
            fx
        }

        /// Plan step `n` of `fx`'s node.
        fn step(fx: &Fixture, n: usize) -> uuid::Uuid {
            fx.fleet
                .read(|conn| Ok(PlanStepRepo::new(conn).list_for_node(fx.node)?))
                .unwrap()[n]
                .id
        }

        fn decide(
            fx: &Fixture,
            tests: Option<TestRun>,
            continuations: u32,
            progressed: bool,
        ) -> Next {
            let media = MediaPaths::discover().expect("media paths");
            let env = ProtocolEnv {
                fleet: &fx.fleet,
                media: &media,
                data_root: &fx.root,
                conversation_id: Uuid::new_v4(),
                focus: Focus::Node(fx.node),
            };
            let report = tests.map(|run| serde_json::to_value(run).unwrap());
            ImplementationProtocol
                .next(&TurnContext {
                    env: &env,
                    report: report.as_ref(),
                    continuations,
                    progressed,
                })
                .expect("a decision")
        }

        fn green() -> Option<TestRun> {
            Some(run(24, 0, 0))
        }

        /// Steps handed to the user still count as remaining: the plan is
        /// complete only once every step is done.
        #[test]
        fn plan_progress_counts_what_is_not_done() {
            let fx = planned(0, 0);
            assert_eq!(plan_progress(&fx.fleet, fx.node), PlanProgress::NoPlan);
            let fx = planned(3, 1);
            hand_over(&fx, 1, STATUS_BLOCKED);
            assert_eq!(
                plan_progress(&fx.fleet, fx.node),
                PlanProgress::Remaining {
                    remaining: 2,
                    total: 3
                }
            );
            let fx = planned(2, 2);
            assert_eq!(
                plan_progress(&fx.fleet, fx.node),
                PlanProgress::Complete { total: 2 }
            );
        }

        /// The agent is shown only the steps still to do.
        #[test]
        fn the_opening_lists_only_open_plan_steps() {
            let fx = planned(3, 2);
            let open = open_plan_steps(plan_steps(&fx.fleet, fx.node));
            assert_eq!(open.len(), 1);
            assert!(!step_is_done(&open[0].step.status));
        }

        #[test]
        fn an_open_plan_step_keeps_the_loop_going_however_green_the_tests() {
            let fx = planned(2, 1);
            let Next::Continue { message, reason } = decide(&fx, green(), 0, true) else {
                panic!("an open plan step should continue");
            };
            assert!(
                message.starts_with("1 plan step is still open"),
                "{message}"
            );
            assert!(message.contains("Step 1"), "{message}");
            assert_eq!(reason, "1 plan step open");
        }

        #[test]
        fn a_closed_plan_and_green_tests_hand_back() {
            let fx = planned(2, 2);
            assert!(matches!(decide(&fx, green(), 0, true), Next::Done(Stop::Complete)));
        }

        #[test]
        fn red_tests_keep_the_loop_going_even_with_every_step_closed() {
            let fx = planned(2, 2);
            let Next::Continue { message, reason } = decide(&fx, Some(run(22, 2, 0)), 0, true) else {
                panic!("red tests should continue");
            };
            assert!(message.contains("not green"), "{message}");
            assert!(reason.contains("not green"), "{reason}");
        }

        /// A closed plan is not done until this turn has recorded its tests.
        #[test]
        fn no_recorded_test_run_keeps_the_loop_going() {
            let fx = planned(2, 2);
            let Next::Continue { message, reason } = decide(&fx, None, 0, true) else {
                panic!("an unrecorded test run should continue");
            };
            assert!(message.contains("No test run was recorded"), "{message}");
            assert_eq!(reason, "no test run recorded");
        }

        fn handed_back(reason: HandoffReason) -> PlanStep {
            PlanStep {
                id: Uuid::from_u128(0xaaaa_aaaa << 96),
                node_id: Uuid::nil(),
                ordinal: 1,
                body: "Build the filter form".into(),
                status: STATUS_BLOCKED.into(),
                note: Some("The form outgrew ConfigSchema.".into()),
                reason: Some(reason),
                phase: PHASE_ACTIVE.into(),
            }
        }

        /// Each answer names the step and what the user decided, and carries
        /// the note the reopened step no longer has.
        #[test]
        fn an_answer_tells_the_agent_what_the_user_decided() {
            let a = Uuid::from_u128(0xbbbb_bbbb << 96);
            let b = Uuid::from_u128(0xcccc_cccc << 96);
            let conflict = handed_back(HandoffReason::Conflict {
                obligations: vec![a, b],
            });
            let text = handoff_answer_message(&conflict, &HandoffAnswer::Keep(a));
            assert!(
                text.starts_with("Plan step [aaaaaaaa]: keep obligation [bbbbbbbb]"),
                "{text}"
            );
            assert!(
                text.contains("Where [cccccccc] disagrees with it"),
                "{text}"
            );
            assert!(
                text.ends_with("Your note on it was: The form outgrew ConfigSchema."),
                "{text}"
            );

            let decision = handed_back(HandoffReason::Decision {
                options: vec!["Generic".into(), "Linear-specific".into()],
            });
            let text = handoff_answer_message(&decision, &HandoffAnswer::Choose(1));
            assert!(text.contains("go with \"Linear-specific\""), "{text}");

            let access = handed_back(HandoffReason::Access {
                needs: "the Linear API key".into(),
                tried: "a request, which returned 401".into(),
            });
            let text = handoff_answer_message(&access, &HandoffAnswer::Retry);
            assert!(
                text.contains("the access it needed is in place now"),
                "{text}"
            );
        }

        fn hand_over(fx: &Fixture, n: usize, status: &str) {
            fx.fleet
                .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                    step_id: step(fx, n),
                    status: status.to_string(),
                    note: Some("Needs the Linear API key".into()),
                    reason: Some(HandoffReason::Access {
                        needs: "the Linear API key".into(),
                        tried: "a request, which returned 401".into(),
                    }),
                })
                .unwrap();
        }

        /// One stuck step does not stop work on the rest: the others are
        /// still sent back, and the stuck one is not among them.
        #[test]
        fn a_blocked_step_does_not_stop_the_open_ones() {
            let fx = planned(3, 0);
            hand_over(&fx, 1, STATUS_BLOCKED);
            let Next::Continue { message, reason } = decide(&fx, None, 0, true) else {
                panic!("the other open steps should continue");
            };
            assert!(
                message.starts_with("2 plan steps are still open"),
                "{message}"
            );
            assert!(!message.contains("Step 1"), "{message}");
            assert_eq!(reason, "2 plan steps open");
        }

        /// Once nothing but `partial` and `blocked` steps is left, the work
        /// goes back to the user, tests or not.
        #[test]
        fn only_steps_that_need_the_user_left_hands_back() {
            let fx = planned(3, 1);
            hand_over(&fx, 1, STATUS_PARTIAL);
            hand_over(&fx, 2, STATUS_BLOCKED);
            assert!(matches!(decide(&fx, None, 0, true), Next::Done(Stop::Complete)));
        }

        fn set(fx: &Fixture, n: usize, status: &str, note: Option<&str>) {
            fx.fleet
                .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                    step_id: step(fx, n),
                    status: status.to_string(),
                    note: note.map(str::to_string),
                    reason: None,
                })
                .unwrap();
            fx.fleet.writer().flush().unwrap();
        }

        /// A step that failed verification is open work again, sent back with
        /// what verification found — and still with it once the agent has
        /// moved the step on from `failed`, which clears the step's own note.
        #[test]
        fn a_failed_step_goes_back_with_its_failure() {
            let fx = planned(2, 2);
            set(&fx, 0, STATUS_FAILED, Some("Empty input panics"));
            let Next::Continue { message, .. } = decide(&fx, green(), 0, true) else {
                panic!("a failed step should continue");
            };
            assert!(
                message.starts_with("1 plan step is still open"),
                "{message}"
            );
            assert!(message.contains("(failed): Step 0"), "{message}");
            assert!(message.contains("note: Empty input panics"), "{message}");
            assert!(
                message.contains("failed verification was implemented once"),
                "{message}"
            );

            set(&fx, 0, "in_progress", None);
            let Next::Continue { message, .. } = decide(&fx, green(), 0, true) else {
                panic!("an in-progress step should continue");
            };
            assert!(
                message.contains("note: failed verification: Empty input panics"),
                "{message}"
            );

            // Once implemented again, the old failure is no longer shown.
            set(&fx, 0, STATUS_IMPLEMENTED, None);
            let steps = plan_steps(&fx.fleet, fx.node);
            assert_eq!(steps[0].step.note, None);
        }

        #[test]
        fn the_cap_stops_the_loop() {
            let fx = planned(2, 0);
            assert!(matches!(
                decide(&fx, None, CONTINUATION_CAP, true),
                Next::Done(Stop::ContinuationCap)
            ));
        }

        #[test]
        fn a_turn_that_changed_nothing_stops_the_loop() {
            let fx = planned(2, 0);
            assert!(matches!(decide(&fx, None, 1, false), Next::Done(Stop::NoProgress)));
        }
    }
}
