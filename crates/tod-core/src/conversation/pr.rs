//! The `pr` protocol: an agent opening a node's pull request as a draft in the
//! `pr` state (or reviewing the one an earlier stay left) and certifying it
//! ready; then, in `pr_draft` and `pr_review`, watching CI, reviews, and
//! comments — pushing fixes and replying, until only a person is missing
//! (`pr_draft`) or GitHub says the PR is mergeable (`pr_review`).
//!
//! Nothing in the reply is parsed: the app reads the pull requests linked to
//! the node (its Ticket capability's links, where `tod-cli pr open` adds the
//! one it opens; `tod_store::github::NodePrRepo`) and
//! knows the protocol's job is done when the agent records `mergeable` (or
//! `merged`, if it happened out of band) through `tod-cli pr`, or, in `pr`,
//! certifies the phase (`tod-cli phase certify`). The forward gates
//! (`pr → pr_draft`, `pr_draft → pr_review`, `pr_review → approved`,
//! `approved → merged`) are app-checked directly
//! against GitHub (`tod_core::gate::derived`), not decided by this protocol
//! or its agent.
//!
//! Spec: `doc/conversation/protocols.md` §4e.

use crate::context_manifest::OpeningContext;
use tod_store::fleet::Workdir;
use super::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV, node_id, plan_steps};
use super::protocol::{
    Next, Protocol, ProtocolEnv, Stop, TurnContext, cap_or_stall, hand_back_for_pending_decision,
};
use crate::agent_context::{ImplementRequest, NodeSelection, build_pr_message};
use crate::process_bundle::{ProcessManifest, TodInstallPaths, state_role_doc};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::PathBuf;
use tod_store::conversation::{ProtocolKind, agent_actor_for};
use tod_store::fleet::provision::resolve_launch_cwd;
use tod_store::github::NodePrRepo;
use tod_store::interview::ACTOR_ENV;
use tod_store::outline::repos::NodeRepo;
use uuid::Uuid;

/// The lifecycle state whose role doc says what to do with the PR: `pr`
/// opens a draft and certifies it, `pr_draft` gets the draft ready for a
/// person, `pr_review` drives it through review. The protocol also runs on a
/// node in any other state (the action panel's Chat), which gets the `pr`
/// doc.
fn state_for(lifecycle: &str) -> &'static str {
    match lifecycle {
        "pr_draft" => "pr_draft",
        "pr_review" => "pr_review",
        _ => "pr",
    }
}

/// Whether the `pr` phase is certified in the node's current stay.
fn pr_certified(fleet: &tod_store::fleet::FleetStore, node: Uuid) -> Result<bool> {
    fleet.read(|conn| {
        Ok(matches!(
            tod_store::phase::PhaseRepo::new(conn).certificate_status(node, "pr")?,
            tod_store::phase::CertificateStatus::Current(_)
        ))
    })
}

/// What the `pr` state's agent is sent while its draft is not certified.
const CERTIFY_MESSAGE: &str = "The `pr` phase is not certified yet. Make sure the draft pull request is open and linked (`tod-cli pr status`), its branch pushed, and its title and description describe what was built; apply this phase's skills. Then certify the phase with `tod-cli phase certify --note <why>`. If you cannot, record why with `tod-cli pr blocked`.

Your reply, when you stop, is at most a sentence or two, or nothing.";

/// The report `tod-cli pr mergeable` records: the agent's job is done, the
/// `pr_review → approved` gate can now check GitHub itself.
pub fn mergeable_report(note: Option<String>) -> Value {
    json!({ "pr": "mergeable", "note": note })
}

/// The report `tod-cli pr merged` records, when the PR was merged out of
/// band before the app noticed. Informational only — `approved → merged` is
/// still an app-checked GitHub query, not this report.
pub fn merged_report(note: Option<String>) -> Value {
    json!({ "pr": "merged", "note": note })
}

/// The report `tod-cli pr blocked` records: the agent cannot make further
/// progress without the user (an unresolvable conflict, a requested change it
/// cannot judge) and hands back with why.
pub fn blocked_report(why: String) -> Value {
    json!({ "pr": "blocked", "why": why })
}

/// Whether `report` says the PR is mergeable, already merged, or blocked on
/// the user — all three end the loop.
pub fn is_done_report(report: &Value) -> bool {
    matches!(
        report.get("pr").and_then(Value::as_str),
        Some("mergeable") | Some("merged") | Some("blocked")
    )
}

pub struct PrProtocol;

impl Protocol for PrProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Pr
    }

    fn surface(&self) -> &'static str {
        crate::session_name::PR_SURFACE
    }

    fn starter(&self) -> Option<&'static str> {
        Some("Open the pull request, or drive it through review.")
    }

    /// The state the PR agent works in (`pr`, `pr_draft`, `pr_review`), so the
    /// list can say which stay a session belongs to.
    fn transition(&self, fleet: &tod_store::fleet::FleetStore, focus: tod_store::conversation::Focus) -> Option<(String, String)> {
        super::phase::state_and_next(fleet, focus)
    }

    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        let mut vars = vec![
            (ACTOR_ENV.to_string(), agent_actor_for(env.conversation_id)),
            (IMPLEMENT_CONVERSATION_ENV.to_string(), env.conversation_id.to_string()),
        ];
        if let Ok(node) = node_id(env) {
            vars.push((IMPLEMENT_NODE_ENV.to_string(), node.to_string()));
        }
        vars
    }

    /// The node's worktree — where fixes get pushed from.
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
        let tag_context = fleet
            .read(|conn| {
                crate::node_context::render_tag_context(
                    conn,
                    &NodeRepo::new(conn),
                    node_id,
                    None,
                )
            })
            .context("could not read the tag context")?;
        let manifest = ProcessManifest::load(&TodInstallPaths::discover()?)?;
        let state = state_for(&node.lifecycle);
        let role_doc = state_role_doc(&manifest, state)?;
        let cwd = self.cwd(env)?;
        let working_dir = PathBuf::from(cwd.path_text());
        let mut skills = crate::skills_context::for_group(fleet, node_id, state, &cwd, env.skill_group())?;
        // With the review steps in `pr_draft`, this agent fixes what tod's own
        // code review finds there (`crate::pr_draft_review`): the `fix` phase's
        // skills (its first group) are for that.
        if state == crate::pr_draft_review::STATE
            && env.skill_group() == 0
            && fleet.read(|conn| crate::pr_draft_review::enabled(conn, node_id))?
        {
            let fix = crate::skills_context::for_group(fleet, node_id, "fix", &cwd, 0)?;
            if !fix.is_empty() {
                skills.dynamic("pr_fix_instruction",
                    "\nThe fix phase's skills below are for fixing what tod's own code review \
                     finds on this pull request (its review threads, and findings sent to you by id).\n",
                );
                skills.extend(fix);
            }
        }
        build_pr_message(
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
                plan_steps: plan_steps(fleet, node_id),
                obligations,
                tag_context,
                verdicts: super::verify::current_verdicts(fleet, node_id),
                skills,
                pull_requests: crate::pr_context::for_node(fleet, node_id),
            },
            &role_doc,
        )
    }

    /// A fresh session gets the same opening; the PR reference (if any) is on
    /// the node, where `tod-cli pr status` reads it.
    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        _budget_tokens: i64,
        _before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        let mut out = self.opening(env)?;
        out.dynamic(
            "continuation",
            "\n\n---\n\n# Continuing a pull request\n\n\
             An earlier session was driving this PR. Run `tod-cli pr status` before you \
             go on, so you pick up where it left off rather than opening a second PR.\n",
        );
        Ok(out)
    }

    fn may_edit_tree(&self) -> bool {
        true
    }

    fn loops(&self) -> bool {
        true
    }

    /// Fingerprint of the PR's live state (its head commit, mergeability,
    /// comment count, and open threads), so a turn that changed none of it
    /// stops the loop rather than going round again. Before any of it can be
    /// read, the PR links alone.
    fn progress(&self, env: &ProtocolEnv<'_>) -> Result<Option<String>> {
        let node = node_id(env)?;
        let prs = env.fleet.read(|conn| NodePrRepo::new(conn).read(node))?.prs;
        if prs.is_empty() {
            return Ok(None);
        }
        if let Some(live) = live_prs(env, node, &prs)? {
            return Ok(Some(live.iter().map(|p| p.fingerprint.clone()).collect::<Vec<_>>().join(" ")));
        }
        Ok(Some(
            prs.iter()
                .map(|pr| format!("{}/{}#{}", pr.owner, pr.repo, pr.pr_number))
                .collect::<Vec<_>>()
                .join(" "),
        ))
    }

    /// In `pr`, done when the agent has certified the draft; until then
    /// another turn goes out, up to the cap or a turn that changed nothing.
    /// In `pr_draft` and `pr_review`, done after every turn: the autopilot's
    /// babysitter (`crate::autopilot`) is the loop there. It reads the pull
    /// request, sends the agent what is left, waits for CI and reviews
    /// without an agent, and holds the round limits.
    fn next(&self, turn: &TurnContext<'_>) -> Result<Next> {
        if let Some(next) = hand_back_for_pending_decision(turn)? {
            return Ok(next);
        }
        if turn.report.is_some_and(is_done_report) {
            return Ok(Next::Done(Stop::Complete));
        }
        let node = node_id(turn.env)?;
        let lifecycle = turn.env.fleet.read(|conn| NodeRepo::new(conn).get_lifecycle(node))?;
        if lifecycle.as_deref() != Some("pr") || pr_certified(turn.env.fleet, node)? {
            return Ok(Next::Done(Stop::Complete));
        }
        if let Some(done) = cap_or_stall(turn) {
            return Ok(done);
        }
        Ok(Next::Continue {
            message: CERTIFY_MESSAGE.to_string(),
            reason: "the draft pull request is not certified yet".to_string(),
        })
    }
}

/// Every linked pull request as it stands now. `Ok(None)` only when there are
/// no GitHub credentials at all (nothing to read with); every failure of a
/// look (settings unreadable, GitHub failing, a head with no time while a bot
/// has not reviewed) is an error, never a quiet fallback.
fn live_prs(
    env: &ProtocolEnv<'_>,
    node: Uuid,
    prs: &[tod_store::github::NodePr],
) -> Result<Option<Vec<crate::pr_readiness::LivePr>>> {
    let Some(feed) = crate::pr_readiness::feed_for(env.data_root) else {
        return Ok(None);
    };
    // A bot the user told the node to go on without is not read as missing.
    let settings = crate::pr_readiness::settings_for_node(env.fleet, node, env.data_root)
        .context("reading the pull request readiness settings")?;
    // Called after an agent turn: whatever it was asked has had its answer.
    crate::pr_readiness::live_answered(feed.as_ref(), prs, &settings, Some(chrono::Utc::now()))
        .map(Some)
        .map_err(|why| anyhow::anyhow!("a look at the pull request failed: {why}"))
}

/// How to go about the work, after what it is.
const WORK_GUIDANCE: &str = "
Do it now, in order: bring the branch up to date, fix what the feedback needs, run the tests, push, and only then answer each thread with `tod-cli pr threads answer` (which posts your reply and resolves it). Apply this phase's skills, given at the start of this session, throughout.

Stay within what this node set out to do. Fix a problem this change introduces. Reject, giving the reason, one that was already there or would enlarge the scope. A thread you cannot decide goes to the user with `tod-cli decisions ask`.

Your reply, when you stop, is at most a sentence or two, or nothing.";

/// What the agent is sent for a turn: the work, then how to go about it.
pub fn work_message(live: &[crate::pr_readiness::LivePr]) -> String {
    render_work(live, WORK_GUIDANCE)
}

fn render_work(live: &[crate::pr_readiness::LivePr], guidance: &str) -> String {
    let mut out = String::new();
    for p in live.iter().filter(|p| !p.assessment.work().is_empty()) {
        out.push_str(&crate::pr_readiness::render_work(&p.pr.url, &p.assessment));
    }
    out.push_str(guidance);
    out
}

/// How to go about the work when tod reviews the change before it is pushed
/// (`pr_draft` or `pr_review` with the review steps on): change and commit, nothing more.
const CHANGE_GUIDANCE: &str = "
Do it now, in order: pull the branch (tod merges a base that only moved in on GitHub itself; merge the base in yourself only to resolve a conflict and use the overlay merge command when one is installed), fix what the feedback needs, run the tests, and commit. Then stop: do not push, and do not answer any thread yet. tod reviews your commits first, and once that review is clean you will be told to push and answer. Apply this phase's skills, given at the start of this session, throughout.

Stay within what this node set out to do. Fix a problem this change introduces. A problem that was already there, or one whose fix would enlarge the scope, you leave alone now and reject, giving the reason, when you are told to answer. A thread you cannot decide goes to the user with `tod-cli decisions ask`.

Your reply, when you stop, is at most a sentence or two, or nothing.";

/// The first of the two turns the agent takes on feedback in `pr_draft` or `pr_review`
/// with the review steps on: the work, and to commit it without pushing
/// (`crate::pr_draft_review`).
pub fn change_message(live: &[crate::pr_readiness::LivePr]) -> String {
    render_work(live, CHANGE_GUIDANCE)
}

/// The second of those turns, once tod's review of the commits is clean
/// (`reviewed`), or when the first changed nothing of the branch's own
/// change and there was nothing to review.
pub fn push_message(reviewed: bool) -> String {
    let lead = if reviewed {
        "tod reviewed your commits and its review is clean (any fixes it needed are committed on the branch)."
    } else {
        "Your commits leave the branch's own change as it was, so there was nothing for tod to review."
    };
    format!(
        "{lead} Now push the branch, then answer each open review thread with `tod-cli pr threads answer` \
         (which posts your reply and resolves it): say what you changed for it, or why you rejected it. \
         Make no other change. A thread you cannot decide goes to the user with `tod-cli decisions ask`.\n\n\
         Your reply, when you stop, is at most a sentence or two, or nothing."
    )
}

/// The push turn for commits found on the branch and not pushed (a
/// conversation the user directs commits without pushing;
/// `crate::pr_pushes::held_for`), once tod's review of them is clean: they
/// are not the agent's, and there may be no thread to answer.
pub fn push_held_message() -> String {
    "Commits on this branch were not pushed (a conversation with the user commits without pushing). tod reviewed \
     them and its review is clean (any fixes it needed are committed on the branch). Now push the branch. If any open \
     review thread is about what they change, answer it with `tod-cli pr threads answer` (which posts your reply and \
     resolves it). Make no other change.\n\nYour reply, when you stop, is at most a sentence or two, or nothing."
        .to_string()
}

/// Why the babysitter must hand back rather than go on: a thread answered
/// as often as allowed and still open, or as many rounds as allowed.
pub fn pr_stuck(
    live: &[crate::pr_readiness::LivePr],
    settings: &tod_store::PrReadinessSettings,
    rounds: u32,
) -> Option<String> {
    for p in live {
        if let Some(thread) = p.assessment.stuck_thread(settings.max_thread_rounds) {
            return Some(format!(
                "{} rounds on one review thread ({}) and it is still open",
                thread.rounds,
                thread.path.as_deref().unwrap_or("no file")
            ));
        }
    }
    (rounds >= settings.max_rounds).then(|| {
        format!("{rounds} rounds of fixing and reviewing and the pull request still is not clear")
    })
}

/// Plays the pr agent for `--agent mock`. In `pr` it opens the PR if there
/// is none and certifies the phase. Elsewhere the first turn opens the PR
/// and stops without finishing; the next records mergeable.
///
/// Without a directive the PR is a fake reference, with no GitHub call. A
/// line `open pr: <title>` in one of the node's plan steps makes it open a
/// real one instead, the way a real agent does: `tod-cli pr open` with the
/// checkout's `origin` repository, its branch as head, and `origin`'s
/// default branch as base (so the branch must already be pushed, as a cloud
/// node's supervisor does after each session).
pub fn mock_turn(
    access: &impl super::mock::Access,
    node_id: Uuid,
    conversation_id: Uuid,
    place: super::mock::Place<'_>,
) -> Result<String> {
    let (has_pr, lifecycle) = access.read(|conn| {
        Ok((
            NodePrRepo::new(conn).get(node_id)?.is_some(),
            NodeRepo::new(conn).get_lifecycle(node_id)?,
        ))
    })?;
    let in_pr = lifecycle.as_deref() == Some("pr");
    if !has_pr {
        let steps = mock_step_bodies(access, node_id)?;
        match steps.iter().find_map(|body| mock_pr_title(body)) {
            Some(title) => open_real_pr(access, node_id, title, place)?,
            None => {
                access.interview(tod_store::interview::InterviewCommand::RecordNodePr {
                    node_id,
                    owner: "mock-owner".to_string(),
                    repo: "mock-repo".to_string(),
                    pr_number: 1,
                    url: "https://github.com/mock-owner/mock-repo/pull/1".to_string(),
                })?;
            }
        }
        if !in_pr {
            return Ok(String::new());
        }
    }
    if in_pr {
        access.interview(tod_store::interview::InterviewCommand::PhaseCertify {
            node_id,
            state: "pr".to_string(),
            note: "Mock: the draft pull request is open and ready.".to_string(),
        })?;
        return Ok(String::new());
    }
    access.interview(
        tod_store::interview::InterviewCommand::RecordConversationReport {
            conversation_id,
            body: mergeable_report(None),
        },
    )?;
    Ok(String::new())
}

fn mock_step_bodies(access: &impl super::mock::Access, node_id: Uuid) -> Result<Vec<String>> {
    access.read(|conn| {
        Ok(tod_store::outline::repos::PlanStepRepo::new(conn)
            .list_for_node(node_id)?
            .into_iter()
            .map(|step| step.body)
            .collect())
    })
}

/// The title of an `open pr: <title>` line (see [`mock_turn`]).
fn mock_pr_title(body: &str) -> Option<&str> {
    body.lines()
        .filter_map(|line| line.trim().strip_prefix("open pr:"))
        .map(str::trim)
        .find(|title| !title.is_empty())
}

/// `tod-cli pr open` for the checkout at `place.cwd`, as a real agent runs it.
fn open_real_pr(
    access: &impl super::mock::Access,
    node_id: Uuid,
    title: &str,
    place: super::mock::Place<'_>,
) -> Result<()> {
    use anyhow::bail;
    let cwd = place.cwd.context("the mock was given no checkout to open a pull request from")?;
    let git = |args: &[&str]| -> Result<String> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
            .with_context(|| format!("run git {}", args.join(" ")))?;
        if !out.status.success() {
            bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let remote = git(&["remote", "get-url", "origin"])?;
    let repo = tod_store::github::parse_remote_url(&remote)
        .with_context(|| format!("origin is not on GitHub ({remote})"))?;
    let head = git(&["rev-parse", "--abbrev-ref", "HEAD"])?;
    let base = git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])?;
    let base = base.strip_prefix("origin/").unwrap_or(&base).to_string();
    // The installed `tod-cli` beside this binary, else the one on `PATH` (in
    // a node's sandbox, the shim, which runs `pr` there).
    let installed = crate::interview::tod_cli_path();
    let program = if installed.is_file() { installed } else { PathBuf::from("tod-cli") };
    let data_root = access.data_root();
    let node = node_id.to_string();
    let out = std::process::Command::new(&program)
        .current_dir(cwd)
        .envs(place.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .args(["--data-root".as_ref(), data_root.as_os_str()])
        .args(["pr", "open", "--node", &node, "--owner", &repo.owner, "--repo", &repo.repo])
        .args(["--head", &head, "--base", &base, "--title", title])
        .args(["--body", "Opened by tod's mock agent, testing the `pr` state."])
        .output()
        .with_context(|| format!("run {}", program.display()))?;
    if !out.status.success() {
        bail!(
            "tod-cli pr open: {}{}",
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interview::test_support::fixture;
    use crate::media::MediaPaths;
    use tod_store::conversation::Focus;
    use tod_store::interview::InterviewCommand;

    #[test]
    fn pr_session_can_record_its_draft_brief() {
        let fx = fixture();
        let focus = Focus::Node(fx.node);
        let conversation_id = Uuid::new_v4();
        fx.fleet
            .interview("test", InterviewCommand::CreateConversation {
                id: conversation_id,
                focus,
                protocol: ProtocolKind::Pr,
                platform: None,
                model: None,
                effort: None,
            })
            .unwrap();
        let media = MediaPaths::discover().expect("media paths");
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id,
            focus,
        };
        let (_, actor) = PrProtocol
            .turn_env(&env)
            .into_iter()
            .find(|(key, _)| key == ACTOR_ENV)
            .expect("the PR session supplies its writer identity");
        let head = "abcdef1234";
        fx.fleet
            .interview(&actor, InterviewCommand::DraftBrief {
                node_id: fx.node,
                head: head.into(),
                summary: "Adds retries.".into(),
                diagram: None,
            })
            .unwrap();
        let brief = fx.fleet
            .read(|conn| tod_store::draft_briefs::latest(conn, fx.node))
            .unwrap()
            .expect("the brief was saved");
        assert_eq!(brief.head, head);
    }

    fn decide(report: Option<Value>, continuations: u32, progressed: bool) -> Next {
        let fx = fixture();
        let media = MediaPaths::discover().expect("media paths");
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id: Uuid::new_v4(),
            focus: Focus::Node(fx.node),
        };
        PrProtocol
            .next(&TurnContext {
                env: &env,
                report: report.as_ref(),
                continuations,
                progressed,
            })
            .expect("a decision")
    }

    #[test]
    fn open_pr_lines_name_the_title() {
        assert_eq!(mock_pr_title("Add a file
open pr: Cloud test"), Some("Cloud test"));
        assert_eq!(mock_pr_title("open pr:   "), None);
        assert_eq!(mock_pr_title("Open the PR"), None);
    }

    #[test]
    fn mergeable_hands_back() {
        assert!(matches!(decide(Some(mergeable_report(None)), 0, true), Next::Done(Stop::Complete)));
    }

    #[test]
    fn merged_hands_back_too() {
        assert!(matches!(decide(Some(merged_report(None)), 0, true), Next::Done(Stop::Complete)));
    }

    struct Fake;

    impl crate::pr_readiness::PrFeed for Fake {
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            use tod_store::github::{PrSnapshot, PrStatus, ReviewThread};
            Ok(PrSnapshot {
                status: PrStatus {
                    mergeable: Some(true),
                    mergeable_state: Some("blocked".into()),
                    behind_by: Some(0),
                    checks: Some("success".into()),
                    head_sha: Some("abcdef1".into()),
                    open: true,
                    ..Default::default()
                },
                threads: vec![ReviewThread {
                    id: "PRRT_1".into(),
                    resolved: false,
                    outdated: false,
                    path: Some("src/a.rs".into()),
                    line: Some(4),
                    comments: vec![],
                }],
                comments: vec![],
                reviews: vec![],
            })
        }
    }

    #[test]
    fn after_the_pr_state_each_turn_hands_back_to_the_babysitter() {
        // An open review thread is still work, but the babysitter sends it:
        // the protocol does not loop on it.
        let fx = fixture();
        fx.fleet
            .interview(
                "test",
                tod_store::interview::InterviewCommand::RecordNodePr {
                    node_id: fx.node,
                    owner: "o".into(),
                    repo: "r".into(),
                    pr_number: 1,
                    url: "https://github.com/o/r/pull/1".into(),
                },
            )
            .unwrap();
        crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "pr_review").unwrap();
        crate::pr_readiness::set_feed_override(Some(std::sync::Arc::new(Fake)));
        let media = MediaPaths::discover().expect("media paths");
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id: Uuid::new_v4(),
            focus: Focus::Node(fx.node),
        };
        let next = PrProtocol.next(&TurnContext { env: &env, report: None, continuations: 0, progressed: true });
        crate::pr_readiness::set_feed_override(None);
        assert!(matches!(next.expect("a decision"), Next::Done(Stop::Complete)));
    }

    /// A feed whose only open thing is a bot that never reviewed.
    struct BotSilent;

    impl crate::pr_readiness::PrFeed for BotSilent {
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            use tod_store::github::{PrSnapshot, PrStatus};
            Ok(PrSnapshot {
                status: PrStatus {
                    mergeable: Some(true),
                    mergeable_state: Some("blocked".into()),
                    behind_by: Some(0),
                    checks: Some("success".into()),
                    head_sha: Some("abcdef1".into()),
                    head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                    open: true,
                    base_ref: Some("main".into()),
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![],
            })
        }
    }

    #[test]
    fn live_prs_ignores_a_bot_the_user_waived() {
        let fx = fixture();
        std::fs::write(fx.root.join("tod.yml"), "pr_readiness:\n  bots:\n    - name: greptile\n").unwrap();
        let pr = tod_store::github::NodePr {
            owner: "o".into(),
            repo: "r".into(),
            pr_number: 1,
            url: "https://github.com/o/r/pull/1".into(),
        };
        let media = MediaPaths::discover().expect("media paths");
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id: Uuid::new_v4(),
            focus: Focus::Node(fx.node),
        };
        crate::pr_readiness::set_feed_override(Some(std::sync::Arc::new(BotSilent)));
        let waiting = live_prs(&env, fx.node, std::slice::from_ref(&pr)).expect("read").expect("a feed");
        crate::bot_silence::waive_for_test(&fx.fleet, fx.node, "greptile");
        let waived = live_prs(&env, fx.node, std::slice::from_ref(&pr)).expect("read").expect("a feed");
        crate::pr_readiness::set_feed_override(None);
        assert!(!waiting[0].assessment.waits().is_empty(), "the bot is waited for before it is waived");
        assert!(waived[0].assessment.bots.is_empty(), "{:?}", waived[0].assessment.bots);
        assert!(waived[0].assessment.waits().iter().all(|w| matches!(w, crate::pr_readiness::Wait::HumanReview)));
    }

    /// A feed whose head has no commit time, with a bot that has not reviewed.
    struct NoHeadTime;

    impl crate::pr_readiness::PrFeed for NoHeadTime {
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            let mut snap = BotSilent.snapshot(pr)?;
            snap.status.head_committed_at = None;
            Ok(snap)
        }
    }

    fn lone_pr() -> tod_store::github::NodePr {
        tod_store::github::NodePr {
            owner: "o".into(),
            repo: "r".into(),
            pr_number: 1,
            url: "https://github.com/o/r/pull/1".into(),
        }
    }

    #[test]
    fn a_failed_look_is_an_error_not_a_quiet_fallback() {
        let fx = fixture();
        std::fs::write(fx.root.join("tod.yml"), "pr_readiness:\n  bots:\n    - name: greptile\n").unwrap();
        let pr = lone_pr();
        fx.fleet
            .interview(
                "test",
                tod_store::interview::InterviewCommand::RecordNodePr {
                    node_id: fx.node,
                    owner: "o".into(),
                    repo: "r".into(),
                    pr_number: 1,
                    url: pr.url.clone(),
                },
            )
            .unwrap();
        let media = MediaPaths::discover().expect("media paths");
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id: Uuid::new_v4(),
            focus: Focus::Node(fx.node),
        };
        // A head with no time while a bot has not reviewed.
        crate::pr_readiness::set_feed_override(Some(std::sync::Arc::new(NoHeadTime)));
        let no_time = live_prs(&env, fx.node, std::slice::from_ref(&pr));
        let no_time_progress = PrProtocol.progress(&env);
        assert!(no_time.is_err_and(|e| format!("{e:#}").contains("no time for the head commit")));
        assert!(no_time_progress.is_err(), "progress must not fall back to the PR ids");
        // A settings read that fails (the decisions it reads are gone).
        crate::pr_readiness::set_feed_override(Some(std::sync::Arc::new(BotSilent)));
        let db = rusqlite::Connection::open(fx.fleet.writer().db_path()).unwrap();
        db.execute_batch("DROP TABLE decision_answers; DROP TABLE decisions;").unwrap();
        let settings = live_prs(&env, fx.node, std::slice::from_ref(&pr));
        crate::pr_readiness::set_feed_override(None);
        assert!(settings.is_err_and(|e| format!("{e:#}").contains("readiness settings")));
    }

    #[test]
    fn a_pr_that_cannot_be_read_is_left_to_the_gate() {
        assert!(matches!(decide(None, 0, true), Next::Done(Stop::Complete)));
    }
}
