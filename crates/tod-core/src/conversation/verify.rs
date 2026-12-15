//! The verification protocol: an agent checking, in the node's worktree, that
//! its obligations hold in the running work, looped by the app until every
//! obligation and every plan step has a verdict.
//!
//! The mirror of [`super::implement`]: the same node, plan, and obligations,
//! checked instead of built. The obligations are what is being verified — the
//! plan only exists to satisfy them, and a plan whose every step checks out
//! can still add up to a feature that does not work. The steps get verdicts
//! too, because a `failed` step is how a defect gets back to implementation.
//!
//! Nothing in the reply is parsed. The app reads the verdicts the agent
//! recorded on the obligations through `tod-cli verdicts record`, the ones it
//! set on the plan steps through `tod-cli plan update --status` (`verified`,
//! or `failed` with a note), and the test run it recorded through `tod-cli
//! tests record`. The reply is a short note for the user. When a turn ends
//! with anything still owed a verdict, the driver sends another one without
//! the user.
//!
//! Spec: `doc/conversation/protocols.md` §4b.

use crate::context_manifest::OpeningContext;
use tod_store::fleet::Workdir;
use super::implement::{
    IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV, TestRun, node_id, plan_steps,
};
use super::problems::or_report;
use super::protocol::{Next, Protocol, ProtocolEnv, Stop, TurnContext, cap_or_stall};
use crate::agent_context::{ImplementRequest, NodeSelection, build_verify_message};
use crate::gate::PlanStepWithLinks;
use crate::process_bundle::{ProcessManifest, TodInstallPaths, state_lifecycle_doc};
use anyhow::{Context, Result};
use std::path::PathBuf;
use tod_store::conversation::ProtocolKind;
use tod_store::fleet::provision::resolve_launch_cwd;
use tod_store::outline::repos::NodeRepo;
use tod_store::fleet::FleetStore;
use tod_store::interview::short_id;
use tod_store::outline::repos::plan_steps::{STATUS_FAILED, STATUS_VERIFIED};
use tod_store::verification::{
    ObligationStanding, ObligationVerdict, VERDICT_VERIFIED, VerdictRepo,
};
use uuid::Uuid;

/// The lifecycle state whose role doc says how verification is done.
const VERIFYING: &str = "verifying";

pub struct VerificationProtocol;

impl Protocol for VerificationProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Verification
    }

    fn surface(&self) -> &'static str {
        crate::session_name::VERIFY_SURFACE
    }

    fn starter(&self) -> Option<&'static str> {
        Some("Verify the requirements.")
    }

    /// The same variables as implementation: `tod-cli tests record` needs the
    /// conversation, and the verdicts are the agent's own writes, not a
    /// reversible change set. The actor still names the conversation
    /// (`agent:<id>`, not `conversation:<id>`), so the writer applies the
    /// verification protocol's own rule (an obligation only a later phase can
    /// show true may be moved there) instead of the generic one.
    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        let mut vars = vec![(
            tod_store::interview::ACTOR_ENV.to_string(),
            tod_store::conversation::agent_actor_for(env.conversation_id),
        ), (
            IMPLEMENT_CONVERSATION_ENV.to_string(),
            env.conversation_id.to_string(),
        )];
        if let Ok(node) = node_id(env) {
            vars.push((IMPLEMENT_NODE_ENV.to_string(), node.to_string()));
        }
        vars
    }

    /// The node's worktree — the code being verified.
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
        let body = fleet.read(|conn| crate::node_context::task_details(conn, node_id))?;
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
        let manifest = ProcessManifest::load(&TodInstallPaths::discover()?)?;
        let role_doc = state_lifecycle_doc(&manifest, VERIFYING)?;
        let cwd = self.cwd(env)?;
        let working_dir = PathBuf::from(cwd.path_text());
        let skills = crate::skills_context::for_work(fleet, node_id, "verify", &cwd, env.skill_group())?;
        let fixes = fleet.read(|conn| crate::phase::evidence_fixes(conn, node_id))?;
        let mut message = build_verify_message(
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
                    lifecycle: Some(node.lifecycle.clone()),
                },
                plan_steps: verify_steps(fleet, node_id),
                obligations,
                ancestor_context,
                verdicts: current_verdicts(fleet, node_id),
                skills,
                pull_requests: crate::pr_context::for_node(fleet, node_id),
            },
            &role_doc,
        )?;
        if let Some(section) = evidence_fixes_section(&fixes) {
            message.separator("\n\n");
            message.dynamic("evidence_fixes", &section);
        }
        if let Some(section) = not_on_pull_request_section(fleet, node_id, &cwd) {
            message.separator("\n\n");
            message.dynamic("not_on_pull_request", &section);
        }
        super::implement::with_sent_back(fleet, node_id, message)
    }

    /// A fresh session gets the same opening, read live: the verdicts the
    /// last session set are already on the steps.
    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        _budget_tokens: i64,
        _before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        let mut out = self.opening(env)?;
        out.dynamic(
            "continuation",
            "\n\n---\n\n# Continuing a verification\n\n\
             An earlier session was verifying this node. The verdicts and plan \
             steps above carry what it found: check the obligations that have \
             no `verified` or `failed` verdict, and the steps that are not yet \
             `verified` or `failed`.\n",
        );
        Ok(out)
    }

    fn loops(&self) -> bool {
        true
    }

    /// Each obligation's verdict, and each step's status and note: a
    /// continuation that rules on nothing and writes no note is getting
    /// nowhere.
    fn progress(&self, env: &ProtocolEnv<'_>) -> Result<Option<String>> {
        let node = node_id(env)?;
        let verdicts = due_standings(env.fleet, node).into_iter().map(|standing| {
            format!(
                "{}={}#{}",
                standing.obligation.id,
                standing.status(),
                standing.verdict.as_ref().map(|v| v.id).unwrap_or_default()
            )
        });
        let mut marks: Vec<String> = verify_steps(env.fleet, node)
            .iter()
            .map(|linked| {
                format!(
                    "{}={}:{}",
                    linked.step.id,
                    linked.step.status,
                    linked.step.note.as_deref().unwrap_or_default()
                )
            })
            .chain(verdicts)
            .collect();
        marks.sort();
        Ok(Some(marks.join("\n")))
    }

    /// Done when every obligation and every plan step has a verdict, every
    /// failed obligation has a failed step to carry it back to
    /// implementation, and this turn recorded a test run — red or green: a
    /// red run is a finding, not something verification fixes. Otherwise
    /// another turn goes out, until the cap or a turn that changed nothing.
    fn next(&self, turn: &TurnContext<'_>) -> Result<Next> {
        if let Some(done) = super::protocol::hand_back_for_pending_decision(turn)? {
            return Ok(done);
        }
        let node = node_id(turn.env)?;
        let steps = verify_steps(turn.env.fleet, node);
        let standings = due_standings(turn.env.fleet, node);
        let all_standings = self::standings(turn.env.fleet, node);
        let all_steps = plan_steps(turn.env.fleet, node);
        let evidence_fixes = turn
            .env
            .fleet
            .read(|conn| crate::phase::evidence_fixes(conn, node))?;
        let owed = Owed {
            evidence_fixes,
            untraced: untraced_for_later_phase(&all_standings, &all_steps),
            obligations: standings.iter().filter(|s| s.needs_verdict()).collect(),
            stranded: stranded_failures(&standings, &steps),
            steps: steps
                .iter()
                .filter(|linked| !has_verdict(&linked.step.status))
                .collect(),
            tests_recorded: turn.report.and_then(TestRun::from_report).is_some(),
        };
        if owed.nothing() {
            return Ok(Next::Done(Stop::Complete));
        }
        if let Some(done) = cap_or_stall(turn) {
            return Ok(done);
        }
        Ok(Next::Continue {
            message: owed.message(),
            reason: owed.reason(),
        })
    }
}

/// The plan steps verification rules on: `active` ones and its own. A later
/// phase's steps are done and checked by that phase.
fn verify_steps(fleet: &FleetStore, node_id: Uuid) -> Vec<PlanStepWithLinks> {
    plan_steps(fleet, node_id)
        .into_iter()
        .filter(|linked| linked.step.due_by(VERIFYING))
        .collect()
}

/// The obligations verification rules on: those not delivered only by a
/// later phase's steps.
fn due_standings(fleet: &FleetStore, node_id: Uuid) -> Vec<ObligationStanding> {
    standings(fleet, node_id)
        .into_iter()
        .filter(|standing| standing.due_by(VERIFYING))
        .collect()
}

/// The node's own obligations with verification's current verdict on each.
pub fn standings(fleet: &FleetStore, node_id: Uuid) -> Vec<ObligationStanding> {
    or_report(node_id, "the verdicts", fleet.read(|conn| VerdictRepo::new(conn).standings(node_id)))
}

/// Every current verdict on the node, own obligations and inherited alike, in
/// the order they were recorded.
pub fn current_verdicts(fleet: &FleetStore, node_id: Uuid) -> Vec<ObligationVerdict> {
    let mut verdicts: Vec<ObligationVerdict> = or_report(
        node_id,
        "the verdicts",
        fleet.read(|conn| VerdictRepo::new(conn).latest_for_node(node_id)),
    )
    .into_values()
        .collect();
    verdicts.sort_by_key(|verdict| verdict.id);
    verdicts
}

/// Failed obligations no `failed` plan step satisfies. Implementation works
/// from failed steps, so a failure recorded only on the obligation would
/// never reach it.
fn stranded_failures<'a>(
    standings: &'a [ObligationStanding],
    steps: &[PlanStepWithLinks],
) -> Vec<&'a ObligationStanding> {
    standings
        .iter()
        .filter(|standing| standing.is_failed())
        .filter(|standing| {
            !steps.iter().any(|linked| {
                linked.step.status == STATUS_FAILED
                    && linked.satisfies.contains(&standing.obligation.id)
            })
        })
        .collect()
}

/// Obligations (of any kind a plan step delivers, `needs_plan_step`) that
/// act in `merged` or `released` and that no plan step of that phase or a
/// later one satisfies. That phase's agent works from steps, and the planning
/// trace gate is long past: an obligation verification moved to a later phase
/// (it can only be shown true there) must leave a step of that phase that
/// delivers it, or nothing would ever take the action. A step of an earlier
/// phase does not count: it runs before the thing it must follow.
fn untraced_for_later_phase<'a>(
    standings: &'a [ObligationStanding],
    steps: &[PlanStepWithLinks],
) -> Vec<&'a ObligationStanding> {
    use tod_store::outline::repos::plan_steps::due_by;
    standings
        .iter()
        .filter(|s| s.obligation.needs_plan_step())
        .filter(|s| {
            s.obligation.acts_in == tod_store::outline::ACTS_IN_MERGED
                || s.obligation.acts_in == tod_store::outline::ACTS_IN_RELEASED
        })
        .filter(|s| {
            !steps.iter().any(|l| {
                l.satisfies.contains(&s.obligation.id)
                    && due_by(&s.obligation.acts_in, &l.step.phase)
            })
        })
        .collect()
}

/// What a verification turn left undone.
struct Owed<'a> {
    /// What the evidence evaluator said is missing, while its rejection
    /// stands (no verdict recorded since).
    evidence_fixes: Vec<String>,
    untraced: Vec<&'a ObligationStanding>,
    obligations: Vec<&'a ObligationStanding>,
    stranded: Vec<&'a ObligationStanding>,
    steps: Vec<&'a PlanStepWithLinks>,
    tests_recorded: bool,
}

impl Owed<'_> {
    fn nothing(&self) -> bool {
        self.obligations.is_empty()
            && self.evidence_fixes.is_empty()
            && self.untraced.is_empty()
            && self.stranded.is_empty()
            && self.steps.is_empty()
            && self.tests_recorded
    }

    /// A short account of why the loop is continuing, for the journey.
    fn reason(&self) -> String {
        let mut parts = Vec::new();
        if !self.evidence_fixes.is_empty() {
            parts.push("the evidence evaluator sent the evidence back".to_string());
        }
        if !self.obligations.is_empty() {
            parts.push(format!("{} obligation(s) with no accepted verdict", self.obligations.len()));
        }
        if !self.untraced.is_empty() {
            parts.push(format!("{} later-phase obligation(s) with no plan step", self.untraced.len()));
        }
        if !self.stranded.is_empty() {
            parts.push(format!("{} stranded failure(s)", self.stranded.len()));
        }
        if !self.steps.is_empty() {
            parts.push(format!("{} step(s) with no verdict", self.steps.len()));
        }
        if !self.tests_recorded {
            parts.push("no test run recorded".to_string());
        }
        parts.join(", ")
    }

    /// What the loop sends. Its first sentence is what the collapsed
    /// transcript entry reads as.
    fn message(&self) -> String {
        let mut out = String::from("Verification is not done yet.\n\n");
        if let Some(section) = evidence_fixes_section(&self.evidence_fixes) {
            out.push_str(&section);
            out.push_str("\n\n");
        }
        if !self.obligations.is_empty() {
            out.push_str(&format!(
                "{} with no verdict, or a verdict the gate does not accept \
                 (an obligation that is not code-only needs a `live` or \
                 `local-data` verdict; a `unit` or `static` one does not \
                 count). Exercise each one in the running work and record \
                 what you saw with `verdicts record`, in this turn:\n\n",
                count(self.obligations.len(), "obligation")
            ));
            for standing in &self.obligations {
                out.push_str(&obligation_bullet(standing));
            }
            out.push('\n');
        }
        if !self.untraced.is_empty() {
            out.push_str(&format!(
                "{} acts in a later phase (`merged` or `released`) but no plan \
                 step of that phase delivers it, so nothing would ever do the \
                 action. For each, add the step (`plan add --phase <that phase> \
                 --satisfies <id>`): the action that phase takes (run the \
                 cleanup on production, apply the migration), never a check, \
                 since that phase verifies it. Do not ask the user:\n\n",
                count(self.untraced.len(), "obligation")
            ));
            for standing in &self.untraced {
                out.push_str(&obligation_bullet(standing));
            }
            out.push('\n');
        }
        if !self.stranded.is_empty() {
            out.push_str(&format!(
                "{} failed, but no failed plan step satisfies it, so \
                 implementation would never see the failure. For each, fail \
                 the step that should have delivered it — or add one that \
                 `--satisfies` it and fail that — with a note that stands on \
                 its own:\n\n",
                count(self.stranded.len(), "obligation")
            ));
            for standing in &self.stranded {
                out.push_str(&obligation_bullet(standing));
            }
            out.push('\n');
        }
        if !self.steps.is_empty() {
            out.push_str(&format!(
                "{} with no verdict:\n\n",
                count(self.steps.len(), "plan step")
            ));
            for linked in &self.steps {
                out.push_str(&format!(
                    "- {} ({}): {}\n",
                    linked.step.id, linked.step.status, linked.step.body
                ));
            }
            out.push_str(
                "\nSet each one `verified` if it holds, or `failed` with a note \
                 saying what you checked, how, what happened, and what was \
                 expected.\n\n",
            );
        }
        if !self.tests_recorded {
            out.push_str(
                "No test run was recorded this turn. Run the node's tests and \
                 record the result.\n\n",
            );
        }
        out.push_str(
            "Do not stop to report progress. Your reply, when you stop, is at \
             most a sentence or two, or nothing: the user already sees every \
             verdict and note.",
        );
        out
    }
}

/// The evidence evaluator's rejection, for verification to answer: what it
/// said is missing. `None` when no rejection stands.
/// When the node's branch has a pull request and the checkout holds commits
/// it does not have, say so: this session may not push them, so CI cannot
/// run on this head here, and an obligation that needs CI results for it acts
/// in `pr`. `None` when there is nothing to say. A failed read is logged and
/// said, never left out silently.
fn not_on_pull_request_section(fleet: &FleetStore, node_id: Uuid, cwd: &Workdir) -> Option<String> {
    let found = fleet
        .read(|conn| Ok(tod_store::github::NodePrRepo::new(conn).read(node_id)?.prs))
        .and_then(|prs| if prs.is_empty() { Ok(Vec::new()) } else { crate::pr_pushes::not_on_pull_request(cwd, &prs) });
    match found {
        Ok(found) => render_not_on_pull_request(&found),
        Err(err) => {
            tracing::error!(%node_id, "could not tell whether the checkout holds commits its pull request lacks: {err:#}");
            Some(format!(
                "## Commits not on the pull request\n\n(Could not tell whether this checkout holds commits \
                 its pull request lacks: {err:#}.)"
            ))
        }
    }
}

fn render_not_on_pull_request(found: &[(String, String, usize)]) -> Option<String> {
    if found.is_empty() {
        return None;
    }
    let mut out = String::from("## Commits not on the pull request\n\n");
    for (pr, branch, n) in found {
        out.push_str(&format!("- `{branch}` has {} that {pr} does not have.\n", count(*n, "local commit")));
    }
    out.push_str(
        "\nOnly the PR agent pushes a branch that has a pull request; this session may not push \
         these commits, so CI cannot run on this head here. An obligation that needs CI results \
         for this head belongs to `pr`, where tod checks it from the pull request's checks: move \
         it there, and never record it `failed`.",
    );
    Some(out)
}

fn evidence_fixes_section(fixes: &[String]) -> Option<String> {
    if fixes.is_empty() {
        return None;
    }
    let mut out = String::from(
        "An independent evaluator audited your evidence and sent it back. \
         Record each verdict it names again (`verdicts record`), with a method \
         that fits and what you ran, after doing what is missing:\n\n",
    );
    for fix in fixes {
        out.push_str(&format!("- {fix}\n"));
    }
    Some(out.trim_end().to_string())
}

fn count(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

fn obligation_bullet(standing: &ObligationStanding) -> String {
    format!(
        "- [{}] {} ({}): {}\n",
        short_id(standing.obligation.id),
        standing.obligation.kind,
        standing.status(),
        standing.obligation.body
    )
}

/// A step verification has ruled on.
fn has_verdict(status: &str) -> bool {
    status == STATUS_VERIFIED || status == STATUS_FAILED
}

/// Plays the verification agent for `--agent mock`: rules every unchecked
/// obligation verified, verifies the first step without a verdict, and
/// records a green test run, so a multi-step plan takes the app's loop to
/// finish — like [`super::implement::mock_turn`].
pub fn mock_turn(
    access: &impl super::mock::Access,
    node_id: Uuid,
    conversation_id: Uuid,
) -> Result<String> {
    let unchecked: Vec<Uuid> = access
        .read(|conn| VerdictRepo::new(conn).standings(node_id))?
        .iter()
        .filter(|standing| standing.due_by(VERIFYING) && standing.needs_verdict())
        .map(|standing| standing.obligation.id)
        .collect();
    for obligation_id in unchecked {
        access.interview(
            tod_store::interview::InterviewCommand::RecordObligationVerdict {
                node_id,
                obligation_id,
                conversation_id: Some(conversation_id),
                status: VERDICT_VERIFIED.to_string(),
                evidence: "mock agent — nothing was really exercised".to_string(),
                method: Some(tod_store::verification::METHOD_LIVE.to_string()),
                ran: Some("mock agent: nothing".to_string()),
            },
        )?;
    }
    let steps = access.read(|conn| {
        Ok(tod_store::outline::repos::PlanStepRepo::new(conn).list_for_node(node_id)?)
    })?;
    if let Some(step) = steps
        .iter()
        .find(|step| step.due_by(VERIFYING) && !has_verdict(&step.status))
    {
        access.interview(tod_store::interview::InterviewCommand::Outline {
            mutation: tod_store::outline::OutlineMutation::UpdatePlanStepStatus {
                step_id: step.id,
                status: STATUS_VERIFIED.to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::protocol::CONTINUATION_CAP;
    use crate::interview::test_support::{Fixture, fixture};
    use crate::media::MediaPaths;
    use tod_store::conversation::Focus;
    use tod_store::outline::OutlineMutation;
    use tod_store::outline::repos::PlanStepRepo;
    use tod_store::outline::repos::plan_steps::STATUS_IMPLEMENTED;

    /// A node whose plan steps have `statuses`.
    fn planned(statuses: &[&str]) -> Fixture {
        let fx = fixture();
        for n in 0..statuses.len() {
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
        for (step_id, status) in ids.into_iter().zip(statuses) {
            fx.fleet
                .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                    step_id,
                    status: status.to_string(),
                    note: (*status == STATUS_FAILED).then(|| "Empty input panics".to_string()),
                    reason: None,
                })
                .unwrap();
        }
        fx.fleet.writer().flush().unwrap();
        fx
    }

    fn decide(fx: &Fixture, tests: bool, continuations: u32, progressed: bool) -> Next {
        let media = MediaPaths::discover().expect("media paths");
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id: Uuid::new_v4(),
            focus: Focus::Node(fx.node),
        };
        let report = tests.then(|| {
            serde_json::to_value(TestRun {
                command: "cargo test".into(),
                passed: 3,
                failed: 0,
                errors: 0,
            })
            .unwrap()
        });
        VerificationProtocol
            .next(&TurnContext {
                env: &env,
                report: report.as_ref(),
                continuations,
                progressed,
            })
            .expect("a decision")
    }

    #[test]
    fn a_step_without_a_verdict_keeps_the_loop_going() {
        let fx = planned(&[STATUS_VERIFIED, STATUS_IMPLEMENTED]);
        let Next::Continue { message, reason } = decide(&fx, true, 0, true) else {
            panic!("an unchecked step should continue");
        };
        assert!(message.contains("1 plan step with no verdict"), "{message}");
        assert!(message.contains("(implemented): Step 1"), "{message}");
        assert!(!message.contains("Step 0"), "{message}");
        assert_eq!(reason, "1 step(s) with no verdict");
    }

    /// A failed step is a verdict: verification is done with it, whatever
    /// implementation makes of it next.
    #[test]
    fn every_step_ruled_on_and_a_test_run_hands_back() {
        let fx = planned(&[STATUS_VERIFIED, STATUS_FAILED]);
        assert!(matches!(decide(&fx, true, 0, true), Next::Done(Stop::Complete)));
    }

    #[test]
    fn no_recorded_test_run_keeps_the_loop_going() {
        let fx = planned(&[STATUS_VERIFIED, STATUS_VERIFIED]);
        let Next::Continue { message, reason } = decide(&fx, false, 0, true) else {
            panic!("an unrecorded test run should continue");
        };
        assert!(!message.contains("plan step"), "{message}");
        assert!(message.contains("No test run was recorded"), "{message}");
        assert_eq!(reason, "no test run recorded");
    }

    /// An obligation `fx.node` owns, satisfied by the plan steps in `by`.
    fn requirement(fx: &Fixture, body: &str, by: &[Uuid]) -> Uuid {
        let id = Uuid::new_v4();
        fx.fleet
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(id),
                node_id: fx.node,
                kind: "requirement".into(),
                after_id: None,
                before: false,
                section: None,
                body: body.into(),
                phase: "requirements".into(),
            })
            .unwrap();
        for step_id in by {
            fx.fleet
                .enqueue_outline(OutlineMutation::LinkPlanStepObligation {
                    step_id: *step_id,
                    obligation_id: id,
                })
                .unwrap();
        }
        fx.fleet.writer().flush().unwrap();
        id
    }

    fn rule(fx: &Fixture, obligation_id: Uuid, status: &str) {
        fx.fleet
            .writer()
            .execute_interview(
                "test",
                tod_store::interview::InterviewCommand::RecordObligationVerdict {
                    node_id: fx.node,
                    obligation_id,
                    conversation_id: None,
                    status: status.into(),
                    evidence: "Drove the app and looked.".into(),
                    method: Some("live".into()),
                    ran: None,
                },
            )
            .unwrap();
    }

    /// Gap 161: a `static` verdict on a live obligation is one the gate
    /// rejects, so the loop is not done until Verify rules again.
    #[test]
    fn a_static_verdict_on_a_live_obligation_keeps_the_loop_going() {
        let fx = planned(&[STATUS_VERIFIED]);
        let syncs = requirement(&fx, "Tickets sync from Linear", &step_ids(&fx));
        fx.fleet
            .writer()
            .execute_interview(
                "test",
                tod_store::interview::InterviewCommand::RecordObligationVerdict {
                    node_id: fx.node,
                    obligation_id: syncs,
                    conversation_id: None,
                    status: "verified".into(),
                    evidence: "Read the code.".into(),
                    method: Some("static".into()),
                    ran: None,
                },
            )
            .unwrap();
        let Next::Continue { message, .. } = decide(&fx, true, 0, true) else {
            panic!("a static verdict on a live obligation should continue");
        };
        assert!(message.contains("Tickets sync from Linear") && message.contains("`live`"), "{message}");
        rule(&fx, syncs, "verified");
        assert!(matches!(decide(&fx, true, 0, true), Next::Done(Stop::Complete)));
    }

    fn step_ids(fx: &Fixture) -> Vec<Uuid> {
        fx.fleet
            .read(|conn| Ok(PlanStepRepo::new(conn).list_for_node(fx.node)?))
            .unwrap()
            .into_iter()
            .map(|step| step.id)
            .collect()
    }

    /// Every step verified is not verification done: the requirement the
    /// plan exists for has to be exercised and ruled on itself.
    #[test]
    fn an_obligation_without_a_verdict_keeps_the_loop_going() {
        let fx = planned(&[STATUS_VERIFIED]);
        let syncs = requirement(&fx, "Tickets sync from Linear", &step_ids(&fx));
        let Next::Continue { message, reason } = decide(&fx, true, 0, true) else {
            panic!("an unchecked obligation should continue");
        };
        assert!(message.contains("1 obligation with no verdict"), "{message}");
        assert!(message.contains("Tickets sync from Linear"), "{message}");
        assert_eq!(reason, "1 obligation(s) with no accepted verdict");
        rule(&fx, syncs, "verified");
        assert!(matches!(decide(&fx, true, 0, true), Next::Done(Stop::Complete)));
    }

    /// An obligation verification moved to a later phase is not ruled on
    /// here (it is not due), but it must leave a step of that phase, or
    /// nothing would take the action it needs.
    #[test]
    fn a_requirement_moved_to_a_later_phase_needs_a_step_of_that_phase() {
        let fx = planned(&[STATUS_VERIFIED]);
        let cleanup = requirement(&fx, "After the cleanup runs on prod, no row dangles", &[]);
        fx.fleet
            .enqueue_outline(OutlineMutation::UpdateObligationActsIn {
                obligation_id: cleanup,
                acts_in: "released".into(),
                reason: None,
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        let Next::Continue { message, reason } = decide(&fx, true, 0, true) else {
            panic!("a later-phase requirement with no step should continue");
        };
        assert!(message.contains("acts in a later phase"), "{message}");
        assert!(message.contains("no row dangles"), "{message}");
        assert!(message.contains("Do not ask the user"), "{message}");
        assert!(!message.contains("no verdict"), "{message}");
        assert_eq!(reason, "1 later-phase obligation(s) with no plan step");
        // A step of an earlier phase does not deliver it.
        fx.fleet
            .enqueue_outline(OutlineMutation::CreatePlanStep {
                step_id: None,
                node_id: fx.node,
                after_id: None,
                before: false,
                body: "Write the cleanup asset".into(),
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        let early = *step_ids(&fx).last().unwrap();
        fx.fleet
            .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: early,
                status: STATUS_VERIFIED.into(),
                note: None,
                reason: None,
            })
            .unwrap();
        fx.fleet
            .enqueue_outline(OutlineMutation::LinkPlanStepObligation {
                step_id: early,
                obligation_id: cleanup,
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        assert!(matches!(decide(&fx, true, 0, true), Next::Continue { .. }));
        // The step that delivers it: of that phase, satisfying it.
        fx.fleet
            .enqueue_outline(OutlineMutation::CreatePlanStep {
                step_id: None,
                node_id: fx.node,
                after_id: None,
                before: false,
                body: "Run the cleanup asset on prod".into(),
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        let added = *step_ids(&fx).last().unwrap();
        for mutation in [
            OutlineMutation::SetPlanStepPhase {
                step_id: added,
                phase: "released".into(),
            },
            OutlineMutation::LinkPlanStepObligation {
                step_id: added,
                obligation_id: cleanup,
            },
        ] {
            fx.fleet.enqueue_outline(mutation).unwrap();
        }
        fx.fleet.writer().flush().unwrap();
        assert!(matches!(decide(&fx, true, 0, true), Next::Done(Stop::Complete)));
    }

    /// A constraint verification moved to a later phase needs a step too
    /// (`needs_plan_step`), and a `merged` one accepts a `released` step.
    #[test]
    fn a_constraint_moved_to_a_later_phase_needs_a_step_too() {
        let fx = planned(&[STATUS_VERIFIED]);
        let id = Uuid::new_v4();
        for mutation in [
            OutlineMutation::CreateObligation {
                obligation_id: Some(id),
                node_id: fx.node,
                kind: "constraint".into(),
                after_id: None,
                before: false,
                section: None,
                body: "Prod keeps no dangling rows".into(),
                phase: "design".into(),
            },
            OutlineMutation::UpdateObligationActsIn {
                obligation_id: id,
                acts_in: "merged".into(),
                reason: None,
            },
        ] {
            fx.fleet.enqueue_outline(mutation).unwrap();
        }
        fx.fleet.writer().flush().unwrap();
        assert!(matches!(decide(&fx, true, 0, true), Next::Continue { .. }));
        let step = step_ids(&fx)[0];
        for mutation in [
            OutlineMutation::SetPlanStepPhase {
                step_id: step,
                phase: "released".into(),
            },
            OutlineMutation::LinkPlanStepObligation {
                step_id: step,
                obligation_id: id,
            },
        ] {
            fx.fleet.enqueue_outline(mutation).unwrap();
        }
        fx.fleet.writer().flush().unwrap();
        assert!(matches!(decide(&fx, true, 0, true), Next::Done(Stop::Complete)));
    }

    /// Implementation works from failed steps, so a failed obligation has to
    /// land on one.
    #[test]
    fn a_failed_obligation_needs_a_failed_step_to_carry_it() {
        let fx = planned(&[STATUS_VERIFIED]);
        let steps = step_ids(&fx);
        let syncs = requirement(&fx, "Tickets sync from Linear", &steps);
        rule(&fx, syncs, "failed");
        let Next::Continue { message, reason } = decide(&fx, true, 0, true) else {
            panic!("a stranded failure should continue");
        };
        assert!(message.contains("no failed plan step satisfies it"), "{message}");
        assert!(reason.contains("stranded failure"), "{reason}");
        fx.fleet
            .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: steps[0],
                status: STATUS_FAILED.into(),
                note: Some("No tickets appear after sync.".into()),
                reason: None,
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        assert!(matches!(decide(&fx, true, 0, true), Next::Done(Stop::Complete)));
    }

    #[test]
    fn the_cap_or_a_turn_that_changed_nothing_stops_the_loop() {
        let fx = planned(&[STATUS_IMPLEMENTED]);
        assert!(matches!(
            decide(&fx, false, CONTINUATION_CAP, true),
            Next::Done(Stop::ContinuationCap)
        ));
        assert!(matches!(decide(&fx, false, 1, false), Next::Done(Stop::NoProgress)));
    }

    /// ENG-3129: the driver passes `progressed` true for a quiet turn within
    /// `QUIET_TURN_LIMIT`, so the loop continues; once the allowance is used
    /// up it passes false and the loop stops, mid-loop or not.
    #[test]
    fn a_quiet_turn_after_progress_continues_and_an_exhausted_allowance_stops() {
        let fx = planned(&[STATUS_IMPLEMENTED]);
        assert!(matches!(decide(&fx, false, 1, true), Next::Continue { .. }));
        assert!(matches!(decide(&fx, false, 2, true), Next::Continue { .. }));
        assert!(matches!(decide(&fx, false, 2, false), Next::Done(Stop::NoProgress)));
    }

    /// A step of a later phase (`merged`) is not owed by verification.
    #[test]
    fn a_post_merge_step_is_not_owed_by_verification() {
        use tod_store::outline::repos::plan_steps::due_by;
        assert!(!due_by("merged", VERIFYING));
        assert!(!due_by("pr", VERIFYING), "an obligation that acts in pr is tod's, from the checks");
        assert!(due_by("verifying", VERIFYING));
    }

    #[test]
    fn commits_the_pull_request_lacks_are_said_only_when_there_are_some() {
        assert_eq!(render_not_on_pull_request(&[]), None);
        let text = render_not_on_pull_request(&[("o/r#1".into(), "task/x".into(), 2)]).unwrap();
        assert!(text.contains("`task/x` has 2 local commits that o/r#1 does not have"), "{text}");
        assert!(text.contains("may not push") && text.contains("belongs to `pr`"), "{text}");
    }

}
