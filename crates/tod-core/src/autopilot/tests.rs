//! The autopilot against the mock agents (`conversation::mock`, and the
//! phase agent and evaluator in `conversation::phase`), played synchronously
//! against the fixture's store.

use super::*;
use crate::conversation::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV};
use crate::conversation::mock::Direct;
use crate::interview::test_support::{Fixture, fixture};
use crate::media::MediaPaths;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tod_agent::{
    AgentLaunchOptions, AgentPlatform, AgentProvider, AgentRunHandle, AgentRunState, RunId,
    SessionTurn,
};
use tod_store::interview::{ACTOR_ENV, ACTOR_USER, InterviewCommand};
use tod_store::outline::repos::PlanStepRepo;
use tod_store::outline::repos::plan_steps::STATUS_BLOCKED;
use tod_store::outline::{Capability, OutlineMutation};
use tod_store::settings::InterviewContextSettings;

mod agent_incident;
mod blocked;
mod budget;
mod ci_quick_fix;
mod default_parity;
mod guidance;
mod lost_work;
mod push_failure;
mod person_only_gate;
mod quiet_resume;
mod diagnosis;
mod process_review;
mod tag_change;
mod triage;
mod unrecorded_push;

/// Plays every protocol's mock agent; each run finishes at once.
struct FakeAgent {
    fleet: Arc<FleetStore>,
    runs: HashMap<RunId, AgentRunState>,
    sessions: HashMap<String, String>,
    turns: usize,
    /// Every turn played, counted where a fake pull request can see it.
    shared_turns: Option<Arc<std::sync::atomic::AtomicUsize>>,
    /// Replaces the verification agent: given which verify turn this is
    /// (from 1) and the obligations verification covers, the ones it fails.
    verify_script: Option<VerifyScript>,
    verify_rounds: std::sync::atomic::AtomicUsize,
    /// Every phase-agent turn first adds an obligation, so the work the
    /// evaluator judges is new each time.
    phase_churn: bool,
    /// With `phase_churn`, the obligation each phase-agent turn adds is
    /// long: the work balloons as the rounds go on.
    phase_bloat: bool,
    /// Evaluations always reject, naming a different problem each time.
    novel_evaluator_fixes: bool,
    /// Every review turn records a new finding and finishes: a reviewer that
    /// never comes back clean.
    review_never_clean: bool,
    /// The root cause every `review_never_clean` finding names (`None`: none).
    review_root_cause: Option<String>,
    /// With `review_never_clean`, each review records one more finding than
    /// the one before (the first records one).
    review_growing: bool,
    /// The scores every `review_never_clean` finding carries, as
    /// (importance, complexity). `involved` majors by default, so they go to Fix.
    review_scores: (String, String),
    review_played: std::sync::atomic::AtomicUsize,
    /// The next this-many review turns fail (the agent died) before doing anything.
    review_fails: std::sync::atomic::AtomicUsize,
    /// Every fix turn first writes this file (its path and content): the
    /// change that makes a configured check pass.
    fix_writes: Option<(PathBuf, String)>,
    /// Every quick fix turn first writes this file (its path and content).
    quick_fix_writes: Option<(PathBuf, String)>,
    /// The small-change reviewer records a finding.
    small_review_finds: bool,
    /// Called when a small-change review turn plays (before tod pushes what it
    /// reviewed): what happens on GitHub or in the checkout meanwhile.
    small_review_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Every node turn fails with this error (the agent run, not the change).
    fail_turns: Option<String>,
    /// The provider refuses to start a turn at all (a launch that fails).
    send_error: Option<String>,
    /// The first node turn files `decisions ask --reason broken` with this
    /// error, as an agent does, and keeps what came back.
    broken_ask: Option<String>,
    broken_ask_result: Arc<std::sync::Mutex<Option<serde_json::Value>>>,
    /// Every node turn, in order: its protocol and what it was sent.
    log: Arc<std::sync::Mutex<Vec<(ProtocolKind, String)>>>,
    /// The session key and environment of every turn sent.
    envs: Vec<(String, Vec<(String, String)>)>,
    /// Called with what a pull request turn was sent, before the mock plays
    /// it: what the agent does to the checkout and on GitHub.
    pr_hook: Option<PrHook>,
    /// Every turn stays in flight this long and files a pending request
    /// (with this protocol) on this node as the turn's own conversation: an
    /// agent held open on a question.
    hold: Option<(Duration, Option<String>, Uuid)>,
    started: HashMap<RunId, std::time::Instant>,
}

type PrHook = Arc<dyn Fn(&str) + Send + Sync>;

type VerifyScript = Arc<dyn Fn(usize, &[Uuid]) -> Vec<Uuid> + Send + Sync>;

impl FakeAgent {
    fn new(fleet: &Arc<FleetStore>) -> Self {
        Self {
            fleet: fleet.clone(),
            runs: HashMap::new(),
            sessions: HashMap::new(),
            turns: 0,
            shared_turns: None,
            verify_script: None,
            verify_rounds: std::sync::atomic::AtomicUsize::new(0),
            phase_churn: false,
            phase_bloat: false,
            novel_evaluator_fixes: false,
            review_never_clean: false,
            review_root_cause: None,
            review_growing: false,
            review_scores: ("major".into(), "involved".into()),
            review_played: std::sync::atomic::AtomicUsize::new(0),
            review_fails: std::sync::atomic::AtomicUsize::new(0),
            fix_writes: None,
            quick_fix_writes: None,
            small_review_finds: false,
            small_review_hook: None,
            fail_turns: None,
            send_error: None,
            broken_ask: None,
            broken_ask_result: Default::default(),
            log: Default::default(),
            envs: Vec::new(),
            pr_hook: None,
            hold: None,
            started: HashMap::new(),
        }
    }

    /// One scripted verification turn: a verdict on every obligation due
    /// (failed for the ones `script` names), the plan step failed when any
    /// obligation is, and a green test run.
    fn scripted_verify(&self, script: &VerifyScript, node: Uuid, conversation: Uuid) -> anyhow::Result<()> {
        use tod_store::interview::InterviewCommand as Cmd;
        let round = self.verify_rounds.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let user = Direct { fleet: &self.fleet, actor: format!("conversation:{conversation}") };
        let due: Vec<Uuid> = self.fleet.read(|conn| {
            Ok(tod_store::verification::VerdictRepo::new(conn)
                .standings(node)?
                .iter()
                .filter(|s| s.due_by("verifying"))
                .map(|s| s.obligation.id)
                .collect())
        })?;
        let failing = script(round, &due);
        for id in &due {
            let failed = failing.contains(id);
            crate::conversation::mock::Access::interview(&user, Cmd::RecordObligationVerdict {
                node_id: node,
                obligation_id: *id,
                conversation_id: Some(conversation),
                status: if failed { "failed" } else { "verified" }.to_string(),
                evidence: format!("scripted round {round}"),
                method: Some("live".into()),
                ran: Some("the scripted check".into()),
            })?;
        }
        let steps = self.fleet.read(|conn| Ok(PlanStepRepo::new(conn).list_for_node(node)?))?;
        for (n, step) in steps.iter().filter(|s| s.due_by("verifying")).enumerate() {
            let failed = !failing.is_empty() && n == 0;
            crate::conversation::mock::Access::interview(&user, Cmd::Outline {
                mutation: OutlineMutation::UpdatePlanStepStatus {
                    step_id: step.id,
                    status: if failed { "failed" } else { "verified" }.to_string(),
                    note: failed.then(|| "scripted failure".to_string()),
                    reason: None,
                },
            })?;
        }
        let run = crate::conversation::implement::TestRun {
            command: "scripted".to_string(),
            passed: 1,
            failed: 0,
            errors: 0,
        };
        crate::conversation::mock::Access::interview(&user, Cmd::RecordConversationReport {
            conversation_id: conversation,
            body: serde_json::to_value(&run)?,
        })?;
        Ok(())
    }

    fn play(&self, turn: &SessionTurn) -> anyhow::Result<String> {
        let env = |name: &str| {
            turn.env
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        if let (Some(node), Some(conversation)) =
            (env(IMPLEMENT_NODE_ENV), env(IMPLEMENT_CONVERSATION_ENV))
        {
            let user = Direct {
                fleet: &self.fleet,
                actor: env(ACTOR_ENV).unwrap_or_else(|| ACTOR_USER.to_string()),
            };
            let kind = self.fleet.read(|conn| {
                Ok(tod_store::conversation::ConversationRepo::new(conn)
                    .get(conversation.parse()?)?
                    .map(|c| c.protocol))
            })?;
            if let Some(kind) = kind {
                let sent = turn.prompt_blocks().join("\n");
                if kind == ProtocolKind::Pr
                    && let Some(hook) = &self.pr_hook
                {
                    hook(&sent);
                }
                self.log.lock().unwrap().push((kind, sent));
            }
            if let Some(script) = &self.verify_script {
                let protocol = self.fleet.read(|conn| {
                    Ok(tod_store::conversation::ConversationRepo::new(conn)
                        .get(conversation.parse()?)?
                        .map(|c| c.protocol))
                })?;
                if protocol == Some(tod_store::conversation::ProtocolKind::Verification) {
                    self.scripted_verify(script, node.parse()?, conversation.parse()?)?;
                    return Ok(String::new());
                }
            }
            if self.review_fails.load(std::sync::atomic::Ordering::SeqCst) > 0 {
                let protocol = self.fleet.read(|conn| {
                    Ok(tod_store::conversation::ConversationRepo::new(conn)
                        .get(conversation.parse()?)?
                        .map(|c| (c.protocol, c.is_risk_reviewer())))
                })?;
                if protocol == Some((tod_store::conversation::ProtocolKind::Review, false)) {
                    self.review_fails.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    anyhow::bail!("ACP error -32603: Internal error: The Claude Agent process exited unexpectedly");
                }
            }
            if self.review_never_clean {
                let protocol = self.fleet.read(|conn| {
                    Ok(tod_store::conversation::ConversationRepo::new(conn)
                        .get(conversation.parse()?)?
                        .map(|c| (c.protocol, c.is_risk_reviewer())))
                })?;
                if protocol == Some((tod_store::conversation::ProtocolKind::Review, false)) {
                    use crate::conversation::mock::Access;
                    let round = self.review_played.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    let count = if self.review_growing { round } else { 1 };
                    for n in 0..count {
                        user.interview(InterviewCommand::AddReviewFinding {
                            node_id: node.parse()?,
                            conversation_id: Some(conversation.parse()?),
                            finding: tod_store::review::NewFinding {
                                importance: self.review_scores.0.clone(), impact: "medium".into(), complexity: self.review_scores.1.clone(),
                                file: Some("src/lib.rs".into()),
                                line: Some(1),
                                summary: if self.review_growing {
                                    format!("Another defect, {round}.{n}.")
                                } else {
                                    "Another defect.".into()
                                },
                                detail: None,
                                root_cause: self.review_root_cause.clone(),
                                rule: None,
                            },
                        })?;
                    }
                    user.interview(InterviewCommand::RecordConversationReport {
                        conversation_id: conversation.parse()?,
                        body: crate::conversation::review::done_report(),
                    })?;
                    return Ok(String::new());
                }
            }
            if self.phase_churn || self.novel_evaluator_fixes {
                let record = self
                    .fleet
                    .read(|conn| {
                        tod_store::conversation::ConversationRepo::new(conn).get(conversation.parse()?)
                    })?
                    .expect("mock conversation exists");
                if self.phase_churn && record.protocol == ProtocolKind::Phase {
                    self.fleet.interview(
                        &format!("conversation:{conversation}"),
                        InterviewCommand::Outline {
                            mutation: OutlineMutation::CreateObligation {
                                obligation_id: None,
                                node_id: node.parse()?,
                                kind: tod_store::outline::KIND_REQUIREMENT.into(),
                                after_id: None,
                                before: false,
                                section: None,
                                body: if self.phase_bloat {
                                    format!("Churn {} {}", Uuid::new_v4(), "machinery ".repeat(600))
                                } else {
                                    format!("Churn {}", Uuid::new_v4())
                                },
                                phase: tod_store::interview::PHASE_REQUIREMENTS.into(),
                            },
                        },
                    )?;
                }
                if self.novel_evaluator_fixes && record.protocol == ProtocolKind::Evaluate {
                    self.fleet.interview(
                        &format!("conversation:{conversation}"),
                        InterviewCommand::PhaseReject {
                            node_id: node.parse()?,
                            state: record.from_state.expect("evaluation has a phase"),
                            fixes: vec![format!("New finding in turn {}", self.turns)],
                            reopen: vec![],
                        },
                    )?;
                    return Ok(String::new());
                }
            }
            if let Some((path, content)) = &self.fix_writes {
                let protocol = self.fleet.read(|conn| {
                    Ok(tod_store::conversation::ConversationRepo::new(conn)
                        .get(conversation.parse()?)?
                        .map(|c| c.protocol))
                })?;
                if protocol == Some(tod_store::conversation::ProtocolKind::Fix) {
                    std::fs::write(path, content)?;
                }
            }
            if let Some((path, content)) = &self.quick_fix_writes {
                let protocol = self.fleet.read(|conn| {
                    Ok(tod_store::conversation::ConversationRepo::new(conn)
                        .get(conversation.parse()?)?
                        .map(|c| c.protocol))
                })?;
                if protocol == Some(tod_store::conversation::ProtocolKind::QuickFix) {
                    std::fs::write(path, content)?;
                }
            }
            if let Some(error) = &self.fail_turns {
                anyhow::bail!("{error}");
            }
            if let Some(error) = &self.broken_ask
                && self.broken_ask_result.lock().unwrap().is_none()
            {
                use crate::conversation::mock::Access;
                let result = user.interview(InterviewCommand::AskDecision {
                    node_id: node.parse()?,
                    conversation_id: Some(conversation.parse()?),
                    protocol: None,
                    decision: tod_store::decisions::NewDecision {
                        question: "The tool is broken".into(),
                        options: vec!["Fixed: try again".into()],
                        reason: tod_store::decisions::REASON_BROKEN.into(),
                        guard_reask: true,
                        brief: tod_store::decisions::Brief { error: error.clone(), ..Default::default() },
                        ..Default::default()
                    },
                })?;
                *self.broken_ask_result.lock().unwrap() = Some(result);
            }
            if let Some(hook) = &self.small_review_hook {
                let protocol = self.fleet.read(|conn| {
                    Ok(tod_store::conversation::ConversationRepo::new(conn)
                        .get(conversation.parse()?)?
                        .map(|c| c.protocol))
                })?;
                if protocol == Some(tod_store::conversation::ProtocolKind::SmallReview) {
                    hook();
                }
            }
            if self.small_review_finds {
                let protocol = self.fleet.read(|conn| {
                    Ok(tod_store::conversation::ConversationRepo::new(conn)
                        .get(conversation.parse()?)?
                        .map(|c| c.protocol))
                })?;
                if protocol == Some(tod_store::conversation::ProtocolKind::SmallReview) {
                    use crate::conversation::mock::Access;
                    user.interview(InterviewCommand::AddReviewFinding {
                        node_id: node.parse()?,
                        conversation_id: Some(conversation.parse()?),
                        finding: tod_store::review::NewFinding {
                            importance: "major".into(), impact: "medium".into(), complexity: "simple".into(),
                            file: Some("lint.txt".into()),
                            line: Some(1),
                            summary: "The small review found a defect.".into(),
                            detail: None,
                            root_cause: None,
                            rule: None,
                        },
                    })?;
                    return Ok(String::new());
                }
            }
            let place = crate::conversation::mock::Place {
                cwd: Some(&turn.cwd),
                env: &turn.env,
            };
            return crate::conversation::mock::plan_turn(&user, node.parse()?, conversation.parse()?, place);
        }
        match env(ACTOR_ENV) {
            Some(actor) => {
                let client = Direct {
                    fleet: &self.fleet,
                    actor,
                };
                Ok(crate::conversation::mock::reply(&client, &turn.prompt_blocks())?.text)
            }
            None => Ok(String::new()),
        }
    }
}

impl AgentProvider for FakeAgent {
    fn start_fleet_agent(
        &mut self,
        _: &str,
        _: PathBuf,
        _: String,
        _: AgentLaunchOptions,
        _: String,
        _: tod_agent::AgentEnvironment,
    ) -> anyhow::Result<AgentRunHandle> {
        anyhow::bail!("not used")
    }

    fn send_session_turn(&mut self, turn: SessionTurn) -> anyhow::Result<AgentRunHandle> {
        if let Some(error) = &self.send_error {
            anyhow::bail!("{error}");
        }
        self.envs.push((turn.key.clone(), turn.env.clone()));
        let id = RunId::new();
        self.sessions
            .entry(turn.key.clone())
            .or_insert_with(|| format!("agent-side-{}", Uuid::new_v4()));
        let state = match self.play(&turn) {
            Ok(text) => AgentRunState::Success(Some(text)),
            Err(err) => AgentRunState::Failure(format!("{err:#}")),
        };
        self.turns += 1;
        if let Some(shared) = &self.shared_turns {
            shared.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        self.runs.insert(id, state);
        if let Some((_, protocol, node)) = self.hold.clone() {
            self.started.insert(id, std::time::Instant::now());
            let conversation = turn.key.strip_prefix("conversation-").and_then(|k| Uuid::parse_str(k).ok());
            self.fleet
                .interview(
                    ACTOR_USER,
                    InterviewCommand::AskDecision {
                        node_id: node,
                        conversation_id: conversation,
                        protocol,
                        decision: tod_store::decisions::NewDecision {
                            question: "Held?".into(),
                            options: vec!["Yes".into(), "No".into()],
                            ..Default::default()
                        },
                    },
                )
                .unwrap();
        }
        Ok(AgentRunHandle { id })
    }

    fn session_id(&self, key: &str) -> Option<String> {
        self.sessions.get(key).cloned()
    }

    fn fleet_run_session_id(&self, _: RunId) -> Option<String> {
        None
    }

    fn session_context_chars(&self, _: &str) -> Option<u64> {
        None
    }

    fn close_session(&mut self, key: &str) {
        self.sessions.remove(key);
    }

    fn poll_run(&mut self, id: RunId) -> Option<AgentRunState> {
        if let (Some((hold, _, _)), Some(at)) = (&self.hold, self.started.get(&id))
            && at.elapsed() < *hold
        {
            return Some(AgentRunState::InFlight(None));
        }
        self.runs.get(&id).cloned()
    }

    fn respond_to_permission(&mut self, _: RunId, _: &str) -> anyhow::Result<()> {
        anyhow::bail!("not used")
    }

    fn cancel_run(&mut self, _: RunId) -> anyhow::Result<()> {
        Ok(())
    }

}

fn config(fx: &Fixture) -> ConversationConfig {
    ConversationConfig {
        data_root: fx.root.clone(),
        media: MediaPaths::from_media_root(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("tod")
                .join("media"),
        )
        .unwrap(),
        launch: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
        settings_path: None,
        context: InterviewContextSettings {
            context_budget_tokens: 1_000_000,
            ..Default::default()
        },
    }
}

/// A node with a workspace, one requirement, and a two-step plan.
fn setup() -> Fixture {
    let fx = bare();
    fx.fleet
        .enqueue_outline(OutlineMutation::CreateObligation {
            obligation_id: None,
            node_id: fx.node,
            kind: tod_store::outline::KIND_REQUIREMENT.into(),
            after_id: None,
            before: false,
            section: None,
            body: "It works.".into(),
            phase: tod_store::interview::PHASE_REQUIREMENTS.into(),
        })
        .unwrap();
    for n in 0..2 {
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
    fx.fleet.writer().flush().unwrap();
    fx
}

/// What a pull request that is merged, and named in a release, reads as:
/// GitHub as most tests need it, where the pull request is no obstacle.
fn finished_merge() -> tod_store::github::PrMerge {
    tod_store::github::PrMerge {
        title: "Mock change".into(),
        merged: true,
        merged_at: Some("2026-03-01T00:00:00Z".into()),
        merge_commit_sha: None,
    }
}

fn finished_releases() -> Vec<tod_store::github::Release> {
    vec![tod_store::github::Release {
        tag: "v1.0.0".into(),
        name: None,
        body: "Mock change".into(),
        url: "https://github.com/mock-owner/mock-repo/releases/tag/v1.0.0".into(),
        published_at: Some("2026-03-02T00:00:00Z".into()),
    }]
}

/// GitHub as a test has it: every pull request merged and released, so
/// nothing about it holds the node up. (An unreadable GitHub is an error the
/// run reports, never something left to the gate: see
/// `an_unreadable_pull_request_fails_the_run_visibly`.)
struct FinishedGithub;

impl crate::pr_readiness::PrFeed for FinishedGithub {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        use tod_store::github::{PrSnapshot, PrStatus};
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some("clean".into()),
                behind_by: Some(0),
                merged: true,
                checks: Some("success".into()),
                head_sha: Some("abcdef1".into()),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                draft: false,
                base_ref: Some("main".into()),
                body: None,
                ..Default::default()
            },
            threads: vec![],
            comments: vec![],
            reviews: vec![],
        })
    }


    fn merge(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrMerge, String> {
        Ok(finished_merge())
    }

    fn releases(&self, _: &tod_store::github::NodePr, _: &tod_store::github::PrMerge) -> Result<Vec<tod_store::github::Release>, String> {
        Ok(finished_releases())
    }
}

/// GitHub that fails every look with `error`.
struct FailingGithub {
    error: std::sync::Mutex<String>,
}

impl FailingGithub {
    fn new(error: &str) -> Arc<Self> {
        Arc::new(Self { error: std::sync::Mutex::new(error.to_string()) })
    }
}

impl crate::pr_readiness::PrFeed for FailingGithub {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        Err(self.error.lock().unwrap().clone())
    }

    fn merge(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrMerge, String> {
        Err(self.error.lock().unwrap().clone())
    }

    fn releases(&self, _: &tod_store::github::NodePr, _: &tod_store::github::PrMerge) -> Result<Vec<tod_store::github::Release>, String> {
        Err(self.error.lock().unwrap().clone())
    }
}

/// A node with a workspace and nothing else: no requirements, no plan.
/// The workspace is a real repository with one commit: every launch puts the
/// node's checkout on its branch (`worktree::ensure_on_branch`), which a plain
/// directory cannot be (git: "not a git repository"). `origin` is a bare
/// repository beside it, because a branch that does not exist yet is made from
/// `origin`'s default branch. Hermetic: no network, no user git config needed.
fn init_workspace_repo(workspace: &std::path::Path) {
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    let root = workspace.parent().unwrap();
    assert_eq!(workspace, root.join("workspace"));
    tod_test_util::copy_of_repos("autopilot-workspace", root, |root| {
        let (origin, workspace) = (root.join("origin.git"), &root.join("workspace"));
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::create_dir_all(workspace).unwrap();
        git(&origin, &["init", "-q", "--bare"]);
        git(workspace, &["init", "-q"]);
        git(workspace, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(workspace, &["remote", "add", "origin", &origin.display().to_string()]);
        git(workspace, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
        git(workspace, &["fetch", "-q", "origin"]);
        git(workspace, &["remote", "set-head", "origin", "main"]);
    });
}

fn bare() -> Fixture {
    crate::pr_readiness::set_feed_override(Some(Arc::new(FinishedGithub)));
    let fx = fixture();
    let workspace = fx.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    init_workspace_repo(&workspace);
    // What the node's agent leaves behind: its work, uncommitted. A node whose
    // checkout holds none of it is not done (`crate::lost_work::code_missing`).
    std::fs::write(workspace.join("work.txt"), "the node's work").unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![Capability::Files, Capability::Lifecycle],
        })
        .unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::SetLifecycle {
            node_id: fx.node,
            state: "proposed".into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    // The workspace itself: a worktree of its own would need a data root.
    tod_store::fleet::places::pick_matching(
        &fx.fleet,
        &fx.node.to_string(),
        &tod_store::fleet::FilesPlace {
            repo: Some(workspace.display().to_string()),
            use_worktree: false,
            ..Default::default()
        },
    )
    .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx
}

/// Retire the gate criteria that need what a test has not got: an agent
/// configuration, and GitHub.
fn retire_outside_criteria(fx: &Fixture) {
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute(
        "UPDATE gate_criteria SET active = 0
         WHERE slug = ?1 OR from_state IN ('pr', 'pr_draft', 'pr_review', 'approved')",
        [tod_store::outline::repos::gate::READY_ACTIVE_ACTION_CONFIG_SLUG],
    )
    .unwrap();
    drop(conn);
    fx.fleet.reload_if_stale().ok();
}

fn autopilot(fx: &Fixture, budget: Budget) -> Autopilot {
    Autopilot::new(config(fx), fx.node, budget)
        .unwrap()
        .with_poll_interval(Duration::ZERO)
        .with_housekeeping_gap(Duration::ZERO)
}

#[test]
fn takes_a_node_from_proposed_to_done() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps: Vec<_> = pilot
        .state()
        .steps
        .iter()
        .map(|s| format!("{} {}->{}", s.step, s.from, s.to))
        .collect();
    assert_eq!(outcome, Outcome::Done, "{steps:#?}");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "done");
    for step in [
        "phase",
        "evaluate",
        "implementation",
        "verification",
        "review",
        "pr",
        "advance",
    ] {
        assert!(steps.iter().any(|s| s.starts_with(step)), "{step}: {steps:#?}");
    }
    // Saved: a new autopilot reads the same run back.
    let saved = AutopilotState::load(&fx.root, fx.node).unwrap();
    assert_eq!(saved.outcome, Some(Outcome::Done));
    assert_eq!(&saved, pilot.state());
    assert_eq!(saved.current, None);
    // Every finished step's session was ended, not left holding an agent.
    assert!(agent.sessions.is_empty(), "{:?}", agent.sessions.keys().collect::<Vec<_>>());
}

#[test]
fn codex_default_covers_a_whole_lifecycle_with_the_configured_provider() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let path = fx.root.join(tod_store::paths::SETTINGS_FILE);
    std::fs::write(&path, "default_agent:\n  platform: codex\n").unwrap();
    let mut config = config(&fx);
    config.settings_path = Some(path);
    let mut pilot = Autopilot::new(config, fx.node, Budget::default()).unwrap()
        .with_poll_interval(Duration::ZERO)
        .with_housekeeping_gap(Duration::ZERO);
    let mut agent = FakeAgent::new(&fx.fleet);
    assert_eq!(pilot.run(&fx.fleet, &mut agent).unwrap(), Outcome::Done);
    let platforms = fx.fleet.read(|conn| {
        let mut statement = conn.prepare("SELECT DISTINCT platform FROM conversations")?;
        Ok(statement.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?)
    }).unwrap();
    assert_eq!(platforms, ["open_ai"]);
}

#[test]
fn review_not_converging_is_never_raised_with_nothing_standing() {
    assert_eq!(NeedsHuman::review_not_converging(5, vec![]), None);
    assert!(matches!(
        NeedsHuman::review_not_converging(5, vec!["[ab12] x (fixed)".into()]),
        Some(NeedsHuman::ReviewNotConverging { rounds: 5, .. })
    ));
}

#[test]
fn review_attempts_the_agent_died_in_are_not_rounds() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.review_never_clean = true;
    // Twice the limit of killed reviews, each a fresh run as after a backoff.
    agent.review_fails = std::sync::atomic::AtomicUsize::new(2 * REVIEW_ROUND_LIMIT as usize);
    for n in 0..2 * REVIEW_ROUND_LIMIT {
        let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
        assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::AgentFailed { .. } }), "{n}: {outcome:?}");
        let saved = AutopilotState::load(&fx.root, fx.node).unwrap();
        assert_eq!(saved.loops.review_rounds, 0, "failed attempt {n} was counted as a round");
    }
    // Now the reviews complete: the whole limit of rounds is still there.
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { rounds, standing } } => {
            assert_eq!(*rounds, REVIEW_ROUND_LIMIT);
            assert!(!standing.is_empty());
        }
        other => panic!("{other:?}"),
    }
    let reviews = pilot.state().steps.iter().filter(|s| s.step == "review").count();
    assert_eq!(reviews, REVIEW_ROUND_LIMIT as usize);
}

#[test]
fn a_review_that_never_comes_back_clean_stops_for_the_user_after_the_round_limit() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.review_never_clean = true;
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps = &pilot.state().steps;
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { rounds, standing } } => {
            assert_eq!(*rounds, REVIEW_ROUND_LIMIT);
            // What the last review recorded, and the fixer's claim on it.
            assert_eq!(standing.len(), 1, "{standing:?}");
            assert!(standing[0].contains("Another defect.") && standing[0].contains("fixed"), "{standing:?}");
        }
        other => panic!("{other:?} {steps:#?}"),
    }
    // Review then fix, the limit's times, and no fix after the last one went
    // unreviewed past the limit: each a conversation (so a session) of its own.
    let of = |name: &str| steps.iter().filter(|s| s.step == name).collect::<Vec<_>>();
    assert_eq!(of("review").len(), REVIEW_ROUND_LIMIT as usize, "{steps:#?}");
    assert_eq!(of("fix").len(), REVIEW_ROUND_LIMIT as usize, "{steps:#?}");
    let mut conversations: Vec<_> = of("review").iter().chain(of("fix").iter()).map(|s| s.conversation_id).collect();
    conversations.sort();
    conversations.dedup();
    assert_eq!(conversations.len(), 2 * REVIEW_ROUND_LIMIT as usize, "{steps:#?}");
    // The node stayed in `review`: nothing the fixer claimed moved it on.
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "review");
    // And the user is told why, in words that say what to do.
    let words = outcome_words(&outcome);
    assert!(words.contains("rounds of review and fix"), "{words}");
}

fn outcome_words(outcome: &Outcome) -> String {
    match outcome {
        Outcome::NeedsHuman { reason } => reason.describe(),
        other => format!("{other:?}"),
    }
}

#[test]
fn a_review_that_finds_something_is_followed_by_a_fix_and_then_another_review() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done);
    let order: Vec<_> = pilot
        .state()
        .steps
        .iter()
        .map(|s| s.step.as_str())
        .filter(|s| matches!(*s, "review" | "fix"))
        .collect();
    // The mock reviewer finds one thing the first time, then nothing.
    assert_eq!(order, ["review", "fix", "review"], "{order:?}");
}

#[test]
fn stops_at_a_failing_criterion_it_cannot_fix() {
    // No agent configured: `ready` → `active` fails, and nothing earlier is
    // owed that could fix it.
    let fx = setup();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default())
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert!(
        matches!(
            &outcome,
            Outcome::NeedsHuman {
                reason: NeedsHuman::FailingCriteria { criteria }
            } if !criteria.is_empty()
        ),
        "{outcome:?}"
    );
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "ready");
}

#[test]
fn stops_for_a_blocked_step() {
    let fx = setup();
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
    let steps = fx
        .fleet
        .read(|conn| Ok(PlanStepRepo::new(conn).list_for_node(fx.node)?))
        .unwrap();
    for step in steps {
        fx.fleet
            .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: step.id,
                status: STATUS_BLOCKED.to_string(),
                note: None,
                reason: None,
            })
            .unwrap();
    }
    fx.fleet.writer().flush().unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default())
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert_eq!(
        outcome,
        Outcome::NeedsHuman {
            reason: NeedsHuman::BlockedSteps { count: 2 }
        }
    );
    assert_eq!(agent.turns, 0);
}

/// ENG-2506: a node in `active` whose plan steps all belong to a later phase
/// stopped `no_plan` with nothing to answer. It stops naming the mismatch and
/// files a request whose first option makes the steps implementation work.
#[test]
fn a_plan_wholly_in_a_later_phase_files_a_request_instead_of_a_bare_no_plan() {
    let fx = setup();
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
    {
        let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        conn.execute("UPDATE node_plan_steps SET phase = 'released'", []).unwrap();
    }
    fx.fleet.reload_if_stale().ok();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(
        outcome,
        Outcome::NeedsHuman {
            reason: NeedsHuman::PlanInLaterPhase { state: "active".into(), phases: vec!["released".into()] }
        }
    );
    assert_eq!(agent.turns, 0);
    let open = fx
        .fleet
        .read(|conn| Ok(tod_store::decisions::DecisionRepo::new(conn).list_open_for_node(fx.node)?))
        .unwrap();
    let ours: Vec<_> = open
        .iter()
        .filter(|d| d.protocol.as_deref() == Some(tod_store::plan_mismatch::PROTOCOL))
        .collect();
    assert_eq!(ours.len(), 1, "one request names the mismatch");
    // A second stop files no second request.
    autopilot(&fx, Budget::default()).run(&fx.fleet, &mut FakeAgent::new(&fx.fleet)).unwrap();
    let again = fx
        .fleet
        .read(|conn| Ok(tod_store::decisions::DecisionRepo::new(conn).list_open_for_node(fx.node)?))
        .unwrap();
    assert_eq!(again.iter().filter(|d| d.protocol.as_deref() == Some(tod_store::plan_mismatch::PROTOCOL)).count(), 1);
}

#[test]
fn stops_for_a_pending_decision() {
    let fx = setup();
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AskDecision {
                node_id: fx.node,
                conversation_id: None,
                protocol: None,
                decision: tod_store::decisions::NewDecision {
                    question: "Which database?".into(),
                    options: vec!["SQLite".into(), "Postgres".into()],
                    evidence: Vec::new(),
                    ..Default::default()
                },
            },
        )
        .unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default())
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert_eq!(
        outcome,
        Outcome::NeedsHuman {
            reason: NeedsHuman::Decision { pending: 1 }
        }
    );
}

#[test]
fn stops_when_the_session_budget_runs_out_and_a_restart_keeps_count() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let budget = Budget {
        max_sessions: 2,
        ..Budget::default()
    };
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, budget).run(&fx.fleet, &mut agent).unwrap();
    // Elapsed seconds depend on the machine's load, so only the sessions count.
    assert!(
        matches!(
            outcome,
            Outcome::BudgetExhausted { limit: BudgetLimit::Sessions { used: 2, .. } }
        ),
        "{outcome:?}"
    );

    // A restart reads the spent budget back and stops at once.
    let mut again = autopilot(&fx, budget);
    assert_eq!(again.state().sessions, 2);
    let turns = agent.turns;
    assert!(
        matches!(
            again.run(&fx.fleet, &mut agent).unwrap(),
            Outcome::BudgetExhausted { limit: BudgetLimit::Sessions { used: 2, .. } }
        ),
        "a restart stops at once"
    );
    assert_eq!(agent.turns, turns);

    // With a larger budget it continues from where it stopped.
    let mut more = autopilot(
        &fx,
        Budget {
            max_sessions: 100,
            ..budget
        },
    );
    assert_eq!(more.run(&fx.fleet, &mut agent).unwrap(), Outcome::Done);
    assert_eq!(more.state().steps.first(), again.state().steps.first());
}

#[test]
fn a_restart_reopens_the_conversation_in_progress() {
    let fx = setup();
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
    // A run that stopped mid-implementation: its conversation is saved as
    // current.
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx),
        Focus::Node(fx.node),
        ProtocolKind::Implementation,
    );
    driver.send(&fx.fleet, &mut agent, "Implement the plan.").unwrap();
    let id = driver.conversation_id().unwrap();
    let mut state = AutopilotState::fresh();
    state.current = Some(CurrentStep {
        protocol: "implementation".into(),
        lifecycle: "active".into(),
        conversation_id: id,
        skill_group: 0,
        partner: None,
    });
    state.save(&fx.root, fx.node).unwrap();

    let mut pilot = autopilot(&fx, Budget::default());
    pilot.run(&fx.fleet, &mut agent).unwrap();
    // Picked up again: its opening already carries its guidance.
    let first = pilot.state().steps.first().unwrap();
    assert_eq!(first.step, "implementation");
    assert_eq!(first.conversation_id, Some(id));
    let turns = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).turns(id))
        .unwrap();
    assert!(
        turns.iter().any(|t| t.body == RESUME_MESSAGE),
        "{:?}",
        turns.iter().map(|t| &t.body).collect::<Vec<_>>()
    );
}

#[test]
fn a_requested_fresh_session_starts_a_new_conversation_instead_of_reopening() {
    let fx = setup();
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx),
        Focus::Node(fx.node),
        ProtocolKind::Implementation,
    );
    driver.send(&fx.fleet, &mut agent, "Implement the plan.").unwrap();
    let id = driver.conversation_id().unwrap();
    let mut state = AutopilotState::fresh();
    state.current = Some(CurrentStep {
        protocol: "implementation".into(),
        lifecycle: "active".into(),
        conversation_id: id,
        skill_group: 0,
        partner: None,
    });
    state.save(&fx.root, fx.node).unwrap();
    AutopilotState::request_fresh_session(&fx.root, fx.node).unwrap();

    let mut pilot = autopilot(&fx, Budget::default());
    // The request was taken as the run was set up, so a later run does not
    // start a new session again.
    assert!(!AutopilotState::load(&fx.root, fx.node).unwrap().fresh_session);
    pilot.run(&fx.fleet, &mut agent).unwrap();
    // The guidance selector goes first: the new session's opening carries it.
    assert_eq!(pilot.state().steps[0].step, "guidance");
    let first = pilot.state().steps.iter().find(|s| s.step != "guidance").unwrap();
    assert_eq!(first.step, "implementation");
    assert_ne!(first.conversation_id, Some(id), "the earlier conversation was not reopened");
    let turns = fx.fleet.read(|conn| ConversationRepo::new(conn).turns(id)).unwrap();
    assert!(!turns.iter().any(|t| t.body == RESUME_MESSAGE));
}

/// A local runner takes a request row as the supervisor does: a request for a
/// new session starts one, and every request is consumed (by whom, and when).
#[test]
fn a_local_runner_consumes_request_rows_and_starts_a_new_session_for_one() {
    let fx = setup();
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx), Focus::Node(fx.node), ProtocolKind::Implementation);
    driver.send(&fx.fleet, &mut agent, "Implement the plan.").unwrap();
    let id = driver.conversation_id().unwrap();
    let mut state = AutopilotState::fresh();
    state.current = Some(CurrentStep { protocol: "implementation".into(), lifecycle: "active".into(), conversation_id: id, skill_group: 0, partner: None });
    state.save(&fx.root, fx.node).unwrap();
    for kind in [tod_store::node_requests::KIND_FRESH_SESSION, tod_store::node_requests::KIND_CHECK_NOW] {
        fx.fleet
            .interview(
                "test",
                InterviewCommand::RecordNodeRequest { node_id: fx.node, kind: kind.into(), by: "app".into(), at: 5 },
            )
            .unwrap();
    }

    let mut pilot = autopilot(&fx, Budget::default());
    pilot.run(&fx.fleet, &mut agent).unwrap();
    let first = pilot.state().steps.first().unwrap();
    assert_ne!(first.conversation_id, Some(id), "the earlier conversation was not reopened");
    let all = fx.fleet.read(|conn| tod_store::node_requests::list_for_node(conn, fx.node)).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|r| r.consumed_at.is_some() && r.consumed_by.as_deref() == Some(LOCAL_CONSUMER)), "{all:?}");
}

/// Stops the run from `watch`, the first time a turn is in flight.
struct StopMidTurn(bool);

impl StepHook for StopMidTurn {
    fn at(&mut self, _: &FleetStore, _: Boundary) -> Result<Option<String>> {
        Ok(None)
    }

    fn watch(&mut self, _: Turn<'_>) -> Option<String> {
        (!std::mem::replace(&mut self.0, true)).then(|| "stop".to_string())
    }
}

#[test]
fn stopping_mid_turn_keeps_the_conversation_for_the_next_run() {
    let fx = setup();
    retire_outside_criteria(&fx);
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run_with(&fx.fleet, &mut agent, &mut StopMidTurn(false)).unwrap();
    assert_eq!(outcome, Outcome::Stopped { reason: "stop".into() });
    let current = pilot.state().current.clone().expect("the conversation stays current");
    // The first turn is the guidance selector's, ahead of implementation.
    assert_eq!(current.protocol, "guidance");

    // The next run reopens it and carries on to the end.
    let mut pilot = autopilot(&fx, Budget::default());
    assert_eq!(pilot.run(&fx.fleet, &mut agent).unwrap(), Outcome::Done);
    let first = &pilot.state().steps[0];
    assert_eq!((first.step.as_str(), first.conversation_id), (current.protocol.as_str(), Some(current.conversation_id)));
}

#[test]
fn a_renewed_budget_keeps_the_steps() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    let budget = Budget {
        max_sessions: 1,
        ..Budget::default()
    };
    let mut pilot = autopilot(&fx, budget);
    assert!(matches!(
        pilot.run(&fx.fleet, &mut agent).unwrap(),
        Outcome::BudgetExhausted { .. }
    ));
    let steps = pilot.state().steps.len();
    assert!(steps > 0);
    pilot.renew_budget().unwrap();
    let saved = AutopilotState::load(&fx.root, fx.node).unwrap();
    assert_eq!(saved.sessions, 0);
    assert_eq!(saved.steps.len(), steps);
}

#[test]
fn a_local_run_takes_the_node_to_done_on_its_own_thread() {
    use super::local::{LocalEvent, LocalRun};
    let fx = setup();
    retire_outside_criteria(&fx);
    let agent: tod_agent::SharedAgent =
        Arc::new(std::sync::Mutex::new(Box::new(FakeAgent::new(&fx.fleet))));
    let (tx, rx) = std::sync::mpsc::channel();
    let run = LocalRun::start_with(
        fx.fleet.clone(),
        agent,
        config(&fx),
        fx.node,
        Budget::default(),
        false,
        false,
        Some(Duration::ZERO),
        None,
        move |event| {
            let _ = tx.send(event);
        },
    )
    .unwrap();
    let events: Vec<LocalEvent> = rx.iter().collect();
    run.join();
    assert!(
        events.iter().any(|e| matches!(e, LocalEvent::Live(live) if live.protocol == Some(ProtocolKind::Implementation))),
        "{events:#?}"
    );
    assert_eq!(events.last(), Some(&LocalEvent::Finished(Ok(Outcome::Done))));
    // The run held a lease while it worked and let it go when it ended: the
    // node is not left claiming to be processed.
    fx.fleet.writer().flush().unwrap();
    let leases = fx
        .fleet
        .read(|conn| tod_store::activity::ActivityRepo::new(conn).list_for_nodes(&[fx.node]))
        .unwrap();
    assert!(leases.is_empty(), "{leases:?}");
}

#[test]
fn a_local_run_asked_to_pause_stops_at_the_first_boundary() {
    use super::local::{LocalEvent, LocalRun, PAUSED, stopped_by_user};
    let fx = setup();
    retire_outside_criteria(&fx);
    let agent: tod_agent::SharedAgent =
        Arc::new(std::sync::Mutex::new(Box::new(FakeAgent::new(&fx.fleet))));
    let (tx, rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    // Held on the first event until the pause is asked for.
    let mut first = Some(go_rx);
    let run = LocalRun::start_with(
        fx.fleet.clone(),
        agent,
        config(&fx),
        fx.node,
        Budget::default(),
        false,
        false,
        Some(Duration::ZERO),
        None,
        move |event| {
            if let Some(go) = first.take() {
                let _ = go.recv();
            }
            let _ = tx.send(event);
        },
    )
    .unwrap();
    run.pause();
    go_tx.send(()).unwrap();
    let events: Vec<LocalEvent> = rx.iter().collect();
    run.join();
    let outcome = Outcome::Stopped { reason: PAUSED.into() };
    assert!(stopped_by_user(&outcome));
    assert_eq!(events.last(), Some(&LocalEvent::Finished(Ok(outcome))));
    assert_ne!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "done");
}

/// Runs `request` against a fresh local run, asked before its first event, and
/// returns how it finished.
fn local_run_asked(request: impl FnOnce(&super::local::LocalRun)) -> (Fixture, Vec<super::local::LocalEvent>) {
    use super::local::{LocalEvent, LocalRun};
    let fx = setup();
    retire_outside_criteria(&fx);
    let agent: tod_agent::SharedAgent =
        Arc::new(std::sync::Mutex::new(Box::new(FakeAgent::new(&fx.fleet))));
    let (tx, rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let mut first = Some(go_rx);
    let run = LocalRun::start_with(
        fx.fleet.clone(),
        agent,
        config(&fx),
        fx.node,
        Budget::default(),
        false,
        false,
        Some(Duration::ZERO),
        None,
        move |event: LocalEvent| {
            if let Some(go) = first.take() {
                let _ = go.recv();
            }
            let _ = tx.send(event);
        },
    )
    .unwrap();
    request(&run);
    go_tx.send(()).unwrap();
    let events: Vec<LocalEvent> = rx.iter().collect();
    run.join();
    (fx, events)
}

/// Gap 85: the daemon can exit during the final branch push, before
/// LocalRun reports completion or updates the quiet check's waiting row.
#[test]
fn a_handover_checkpoint_is_restartable_before_the_final_branch_push() {
    let fx = bare();
    let mut pilot = autopilot(&fx, Budget::default());
    pilot.state.sessions = 3;
    pilot.state.begin_active();
    let outcome = Outcome::Stopped { reason: super::local::HANDOVER.into() };
    assert_eq!(pilot.finish(outcome.clone()).unwrap(), outcome);
    let saved = AutopilotState::load(&fx.root, fx.node).unwrap();
    assert_eq!(saved.outcome, None);
    assert_eq!(saved.sessions, 3);
    assert_eq!(saved.active_since_ms, None);
}

/// Gap 61: a daemon handover stopped three live runs as if the user had, and
/// each said "you stopped it".
#[test]
fn a_run_handed_over_to_the_next_daemon_is_not_a_user_stop_and_keeps_no_outcome() {
    use super::local::{HANDOVER, LocalEvent, stopped_by_user};
    for now in [false, true] {
        let (fx, events) = local_run_asked(|run| if now { run.hand_over_now() } else { run.hand_over() });
        let outcome = Outcome::Stopped { reason: HANDOVER.into() };
        assert!(!stopped_by_user(&outcome));
        assert_eq!(events.last(), Some(&LocalEvent::Finished(Ok(outcome))));
        let saved = AutopilotState::load(&fx.root, fx.node).unwrap();
        assert_eq!(saved.outcome, None, "the next daemon continues it, as a cut-off run");
        let row = fx.fleet.read(|conn| tod_store::run_state::get(conn, fx.node)).unwrap().unwrap();
        assert_ne!(row.reason_kind, crate::run_state::kind::STOPPED_NOW, "{row:?}");
        assert_ne!(row.reason_kind, crate::run_state::kind::PAUSED, "{row:?}");
        assert!(crate::run_state::you_reason(&row).is_none(), "{row:?}");
    }
}

/// A real user pause or stop already asked for holds across a handover.
#[test]
fn a_user_pause_or_stop_survives_a_handover_request() {
    use super::local::{PAUSED, STOPPED};
    for (stop, reason) in [(false, PAUSED), (true, STOPPED)] {
        let (fx, events) = local_run_asked(|run| {
            if stop { run.stop_now() } else { run.pause() }
            run.hand_over();
            run.hand_over_now();
        });
        let outcome = Outcome::Stopped { reason: reason.into() };
        assert_eq!(events.last(), Some(&super::local::LocalEvent::Finished(Ok(outcome.clone()))));
        let saved = AutopilotState::load(&fx.root, fx.node).unwrap();
        assert_eq!(saved.outcome, Some(outcome));
    }
}

/// A node with nothing on it that says what it is for: the `proposed` agent
/// asks the user, in free text, and carries on from the answer.
#[test]
fn proposed_with_nothing_to_go_on_asks_the_user_what_it_is_for() {
    let fx = bare();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default())
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert_eq!(
        outcome,
        Outcome::NeedsHuman {
            reason: NeedsHuman::Decision { pending: 1 }
        }
    );
    let asked = fx
        .fleet
        .read(|conn| Ok(tod_store::decisions::DecisionRepo::new(conn).list_for_node(fx.node)?))
        .unwrap();
    let [question] = asked.as_slice() else {
        panic!("{asked:?}");
    };
    assert!(question.options.is_empty(), "free text: {question:?}");
    assert_eq!(question.reason, tod_store::decisions::REASON_INTENT);

    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AnswerDecision {
                decision_id: question.id,
                option: None,
                text: Some("Show the weather.".into()),
            },
        )
        .unwrap();
    let outcome = autopilot(&fx, Budget::default())
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert_eq!(outcome, Outcome::Done);
    let requirements = fx
        .fleet
        .read(|conn| Ok(tod_store::outline::repos::ObligationRepo::new(conn).list_for_node(fx.node)?))
        .unwrap();
    assert!(
        requirements.iter().any(|o| o.body == "Show the weather."),
        "{requirements:?}"
    );
}

/// An evaluator that sends the same work back twice, with nothing changed
/// between, stops the run for the user instead of looping.
#[test]
fn an_evaluator_that_keeps_rejecting_the_same_work_stops_the_run() {
    let fx = setup();
    retire_outside_criteria(&fx);
    fx.fleet
        .enqueue_outline(OutlineMutation::UpdateNodeTitle {
            node_id: fx.node,
            title: "Interview node [reject]".into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(
        matches!(
            &outcome,
            Outcome::NeedsHuman {
                reason: NeedsHuman::EvaluationStuck { fixes }
            } if !fixes.is_empty()
        ),
        "{outcome:?}"
    );
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "proposed");
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| s.step.clone()).collect();
    assert_eq!(steps, ["phase", "evaluate", "phase", "evaluate"], "{steps:?}");
    // The stop leaves the user a request to answer, not a blind resume.
    let open = fx
        .fleet
        .read(|conn| tod_store::scope_growth::is_open(conn, fx.node))
        .unwrap();
    assert!(open, "an evaluation stop must file the scope request");
}

/// In `verifying`, finished verification is audited by an independent
/// evaluator before the gate. One that sends the same evidence back twice
/// (verification redid the reopened verdicts, but they read the same) stops
/// the run for the user.
#[test]
fn the_evidence_evaluator_audits_verification_and_stops_when_stuck() {
    let fx = setup();
    retire_outside_criteria(&fx);
    fx.fleet
        .enqueue_outline(OutlineMutation::UpdateNodeTitle {
            node_id: fx.node,
            title: "Interview node [reject]".into(),
        })
        .unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: "verifying".into() })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute("UPDATE node_plan_steps SET status = 'implemented'", []).unwrap();
    drop(conn);
    fx.fleet.reload_if_stale().ok();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| s.step.clone()).collect();
    assert!(
        matches!(
            &outcome,
            Outcome::NeedsHuman { reason: NeedsHuman::EvaluationStuck { fixes } } if !fixes.is_empty()
        ),
        "{outcome:?} {steps:?}"
    );
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "verifying");
    assert_eq!(steps, ["guidance", "verification", "evaluate", "verification", "evaluate"], "{steps:?}");
    // The evaluator was given the verdicts with their method.
    let log = agent.log.lock().unwrap();
    let audit = log
        .iter()
        .find(|(kind, _)| *kind == ProtocolKind::Evaluate)
        .map(|(_, sent)| sent.clone())
        .unwrap();
    assert!(audit.contains("method: live"), "{audit}");
    assert!(audit.contains("audit the evidence"), "{audit}");
}

/// Without the rejection, the evaluator certifies verification's evidence
/// and the node goes on to review.
#[test]
fn the_evidence_evaluator_certifies_and_the_node_moves_on() {
    let fx = setup();
    retire_outside_criteria(&fx);
    fx.fleet
        .enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: "verifying".into() })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute("UPDATE node_plan_steps SET status = 'implemented'", []).unwrap();
    drop(conn);
    fx.fleet.reload_if_stale().ok();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| s.step.clone()).collect();
    assert_eq!(&steps[..4], ["guidance", "verification", "evaluate", "advance"], "{outcome:?} {steps:?}");
    let events = fx
        .fleet
        .read(|conn| tod_store::phase::PhaseRepo::new(conn).list_for_node(fx.node))
        .unwrap();
    assert!(
        events.iter().any(|e| e.state == tod_store::phase::VERIFYING
            && e.kind == tod_store::phase::PHASE_CERTIFY
            && e.certifier == tod_store::phase::CERTIFIER_INDEPENDENT),
        "the evaluator certified verification's evidence"
    );
    assert_ne!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "verifying", "{steps:?}");
}

/// A pull request that changes as the agent takes turns: it opens with an
/// unanswered review thread; once the agent has taken a turn the thread is
/// answered and the head is new, and the review bot has not looked at it
/// until the agent has had a turn on that and it has been polled a couple of
/// times.
struct Sim {
    turns: Arc<std::sync::atomic::AtomicUsize>,
    base: std::sync::Mutex<Option<usize>>,
    polls_after_nudge: std::sync::atomic::AtomicUsize,
}

impl crate::pr_readiness::PrFeed for Sim {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        use std::sync::atomic::Ordering::SeqCst;
        use tod_store::github::{IssueComment, PrSnapshot, PrStatus, ReviewThread};
        let turns = self.turns.load(SeqCst);
        let base = *self.base.lock().unwrap().get_or_insert(turns);
        let round = turns - base;
        // After the fix, the bot is waited for (the agent takes no turn on it).
        if round >= 1 {
            self.polls_after_nudge.fetch_add(1, SeqCst);
        }
        let mut comments = Vec::new();
        if self.polls_after_nudge.load(SeqCst) >= 3 {
            comments.push(IssueComment {
                id: 2,
                author: Some("greptile-apps".into()),
                body: "Confidence Score: 5/5\n".into(),
                created_at: "2021-01-01T00:00:00Z".into(),
                updated_at: "2021-01-01T00:00:00Z".into(),
            });
        }
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some("blocked".into()),
                behind_by: Some(0),
                merged: false,
                checks: Some("success".into()),
                head_sha: Some(format!("{:07}", round.min(1) + 1)),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                draft: false,
                open: true,
                reviewers: Vec::new(),
                base_ref: Some("main".into()),
                body: None,
                ..Default::default()
            },
            threads: if round == 0 {
                vec![ReviewThread {
                    id: "PRRT_1".into(),
                    resolved: false,
                    outdated: false,
                    path: Some("src/a.rs".into()),
                    line: Some(1),
                    comments: vec![],
                }]
            } else {
                Vec::new()
            },
            comments,
            // A person approves once the bot has been through.
            reviews: if self.polls_after_nudge.load(SeqCst) >= 3 {
                vec![tod_store::github::PrReview {
                    id: None,
                    author_kind: None,
                    author: Some("alice".into()),
                    submitted_at: "2021-06-01T00:00:00Z".into(),
                    state: "APPROVED".into(),
            body: String::new(),
                }]
            } else {
                vec![]
            },
        })
    }

    // Once the review is through, the pull request merges and ships.
    fn merge(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrMerge, String> {
        Ok(finished_merge())
    }

    fn releases(&self, _: &tod_store::github::NodePr, _: &tod_store::github::PrMerge) -> Result<Vec<tod_store::github::Release>, String> {
        Ok(finished_releases())
    }

    // The app asks the bot itself, with the built-in bot's own words.
    fn post_comment(&self, _: &tod_store::github::NodePr, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn babysits_a_pull_request_through_feedback_and_a_bots_review() {
    let fx = setup();
    retire_outside_criteria(&fx);
    std::fs::write(
        fx.root.join("tod.yml"),
        // No wait before the agent is told the bot has not reviewed.
        "pr_readiness:\n  bots:\n    - name: greptile\n      rerun_after_minutes: 0\n",
    )
    .unwrap();
    let turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sim = Arc::new(Sim {
        turns: turns.clone(),
        base: std::sync::Mutex::new(None),
        polls_after_nudge: std::sync::atomic::AtomicUsize::new(0),
    });
    crate::pr_readiness::set_feed_override(Some(sim.clone()));
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "pr").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.shared_turns = Some(turns);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| format!("{} {}->{}", s.step, s.from, s.to)).collect();
    assert_eq!(outcome, Outcome::Done, "{steps:#?}");
    // The agent opened the PR and took a turn for the open thread; the
    // bot's missing review is waited for, with no turn spent on it.
    assert!(steps.iter().any(|s| s.starts_with("pr ")), "{steps:#?}");
    assert!(agent.turns >= 2, "turns: {}", agent.turns);
    assert!(sim.polls_after_nudge.load(std::sync::atomic::Ordering::SeqCst) >= 3);
}

#[test]
fn pr_review_never_opens_a_pull_request() {
    // Opening the draft is `pr`'s work: a node that reaches `pr_review` with
    // none linked hands back rather than start a second state's job.
    let fx = setup();
    retire_outside_criteria(&fx);
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "pr_review").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(
        matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::PrBlocked { .. } }),
        "{outcome:?}"
    );
    assert_eq!(agent.turns, 0);
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "pr_review");
}

#[test]
fn pr_certifies_the_draft_in_every_stay_even_when_the_pull_request_exists() {
    // A node moved back to `pr` may still link the pull request it had: its
    // agent runs again anyway, and only a certificate from this stay lets the
    // gate pass.
    let fx = setup();
    retire_outside_criteria(&fx);
    // Back on: the certificate is what this test is about. Whether the PR is
    // open needs GitHub, which a test has not got.
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute(
        "UPDATE gate_criteria SET active = 1 WHERE slug = ?1",
        [tod_store::outline::repos::gate::PR_PR_DRAFT_PHASE_CERTIFIED_SLUG],
    )
    .unwrap();
    drop(conn);
    fx.fleet.reload_if_stale().ok();
    struct Clean;
    impl crate::pr_readiness::PrFeed for Clean {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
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
                    draft: true,
                    open: true,
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![],
            })
        }
    }
    crate::pr_readiness::set_feed_override(Some(Arc::new(Clean)));
    linked_to_prs(&fx, "pr", &["https://github.com/acme/app/pull/42"]);
    let certificate = || {
        fx.fleet
            .read(|conn| Ok(PhaseRepo::new(conn).certificate_status(fx.node, "pr")?))
            .unwrap()
    };
    let mut agent = FakeAgent::new(&fx.fleet);

    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| format!("{} {}->{}", s.step, s.from, s.to)).collect();
    assert!(steps.iter().any(|s| s == "advance pr->pr_draft"), "{outcome:?} {steps:#?}");
    let turns_in_pr = steps.iter().filter(|s| s.ends_with("pr->pr")).count();
    assert_eq!(turns_in_pr, 1, "{steps:#?}");

    // Moved back: the certificate from the earlier stay no longer counts, so
    // the agent goes round again although the pull request is still linked.
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "pr").unwrap();
    assert_eq!(certificate(), tod_store::phase::CertificateStatus::None);
    let mut again = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = again.run(&fx.fleet, &mut agent).unwrap();
    let steps: Vec<_> = again.state().steps.iter().map(|s| format!("{} {}->{}", s.step, s.from, s.to)).collect();
    assert!(steps.iter().any(|s| s == "pr pr->pr"), "{outcome:?} {steps:#?}");
    assert!(steps.iter().any(|s| s == "advance pr->pr_draft"), "{outcome:?} {steps:#?}");
}

/// Configure `phase`'s skills on the fixture's node from the text a user enters.
fn set_phase_skills(fx: &Fixture, phase: &str, text: &str) {
    let list = tod_store::lifecycle_config::parse_list(text).unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![Capability::LifecycleConfig],
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::SetNodeLifecycleConfig {
            node_id: fx.node,
            skills: [(phase.to_string(), list)].into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
}

/// What the conversations of `kind` on the fixture's node were given, by skill
/// group: the group and the opening context its first turn sent.
fn openings(fx: &Fixture, kind: ProtocolKind) -> Vec<(usize, String)> {
    fx.fleet
        .read(|conn| {
            let repo = ConversationRepo::new(conn);
            let mut found = Vec::new();
            for summary in repo.list_for_focus(Focus::Node(fx.node))? {
                let conversation = summary.conversation;
                // A review round counts once: its main reviewer's conversation.
                if conversation.protocol == kind && !conversation.is_risk_reviewer() {
                    found.push((
                        repo.skill_group(conversation.id)?,
                        repo.opening_context(conversation.id)?.unwrap_or_default(),
                    ));
                }
            }
            found.sort_by_key(|(group, _)| *group);
            Ok(found)
        })
        .unwrap()
}

#[test]
fn a_later_group_of_skills_runs_in_a_session_of_its_own_with_only_its_skills() {
    let fx = setup();
    retire_outside_criteria(&fx);
    // `simplify` for the implementing agent's own session, `code-review` apart.
    set_phase_skills(&fx, "implement", "simplify; code-review");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done);
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| s.step.clone()).collect();
    assert!(steps.iter().any(|s| s == "implementation (skills group 2)"), "{steps:?}");

    let sessions = openings(&fx, ProtocolKind::Implementation);
    assert_eq!(sessions.iter().map(|(g, _)| *g).collect::<Vec<_>>(), [0, 1], "{sessions:#?}");
    assert!(sessions[0].1.contains("simplify") && !sessions[0].1.contains("code-review"));
    assert!(sessions[1].1.contains("code-review") && !sessions[1].1.contains("simplify"));
}

#[test]
fn a_group_the_run_stopped_before_is_run_before_the_evaluator_not_skipped() {
    // The phase agent records `ready` and the run stops (here: its session
    // budget) before the later group has run. Coming back, the next thing is
    // that group, not the evaluation the standing would otherwise ask for.
    let fx = setup();
    retire_outside_criteria(&fx);
    set_phase_skills(&fx, "proposed", "simplify; code-review");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget { max_sessions: 1, ..Budget::default() });
    assert!(matches!(pilot.run(&fx.fleet, &mut agent).unwrap(), Outcome::BudgetExhausted { .. }));
    let owed = pilot.state().pending_groups.clone().expect("the later group is still owed");
    assert_eq!((owed.phase_key.as_str(), owed.next), ("proposed", 1));
    let steps = |pilot: &Autopilot| pilot.state().steps.iter().map(|s| s.step.clone()).collect::<Vec<_>>();
    assert_eq!(steps(&pilot), ["phase"]);

    // A new run (reading the saved state) does the group, then the evaluator.
    let mut again = autopilot(&fx, Budget::default());
    assert_eq!(again.run(&fx.fleet, &mut agent).unwrap(), Outcome::Done);
    let steps = steps(&again);
    let at = |name: &str| steps.iter().position(|s| s == name).unwrap_or_else(|| panic!("{name}: {steps:?}"));
    assert!(at("phase (skills group 2)") < at("evaluate"), "{steps:?}");
    assert!(again.state().pending_groups.is_none());
}

#[test]
fn a_phase_with_later_groups_is_evaluated_even_with_independent_evaluation_off() {
    let fx = setup();
    retire_outside_criteria(&fx);
    std::fs::write(fx.root.join("tod.yml"), "lifecycle:\n  independent_evaluation: false\n").unwrap();
    set_phase_skills(&fx, "proposed", "simplify; code-review");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    assert_eq!(pilot.run(&fx.fleet, &mut agent).unwrap(), Outcome::Done);
    let steps: Vec<String> = pilot.state().steps.iter().map(|s| s.step.clone()).collect();
    let at = |name: &str| steps.iter().position(|s| s == name).unwrap_or_else(|| panic!("{name}: {steps:?}"));
    // Group 0 only recorded the phase `ready`: the evaluator, last, certified it.
    assert!(at("phase") < at("phase (skills group 2)") && at("phase (skills group 2)") < at("evaluate"), "{steps:?}");
    // The evaluator judges the result, not how the work was done: no skills.
    let evaluations = openings(&fx, ProtocolKind::Evaluate);
    assert!(!evaluations.is_empty());
    assert!(evaluations.iter().all(|(_, o)| !o.contains("simplify") && !o.contains("code-review")), "{evaluations:#?}");
}

#[test]
fn a_leading_semicolon_keeps_every_skill_out_of_the_phase_agents_session() {
    let fx = setup();
    retire_outside_criteria(&fx);
    set_phase_skills(&fx, "implement", "; code-review");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    assert_eq!(pilot.run(&fx.fleet, &mut agent).unwrap(), Outcome::Done);
    let sessions = openings(&fx, ProtocolKind::Implementation);
    assert_eq!(sessions.iter().map(|(g, _)| *g).collect::<Vec<_>>(), [0, 1], "{sessions:#?}");
    assert!(!sessions[0].1.contains("code-review"));
    assert!(sessions[1].1.contains("code-review"));
}

#[test]
fn pr_draft_runs_the_review_group_when_the_pull_request_reads_clean() {
    // `fix CI, feedback; code review`: the first group's session works the
    // pull request, and once it is clean the second group reviews it in a
    // session of its own. What the review posts is work the next round gives
    // the first group again; this feed never has any, so the run ends there.
    let fx = setup();
    retire_outside_criteria(&fx);
    struct Clean;
    impl crate::pr_readiness::PrFeed for Clean {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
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
                    draft: true,
                    open: true,
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![],
            })
        }
    }
    crate::pr_readiness::set_feed_override(Some(Arc::new(Clean)));
    set_phase_skills(&fx, "pr_draft", "simplify; code-review");
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(agent.turns, 2, "{outcome:?}");
    let sessions = openings(&fx, ProtocolKind::Pr);
    assert_eq!(sessions.iter().map(|(g, _)| *g).collect::<Vec<_>>(), [0, 1], "{sessions:#?}");
    assert!(sessions[0].1.contains("simplify") && !sessions[0].1.contains("code-review"));
    assert!(sessions[1].1.contains("code-review") && !sessions[1].1.contains("simplify"));

    // A restart in the same stay is not a new phase: nothing runs again.
    let mut again = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    again.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(agent.turns, 2);
}

/// A pull request that is open, ready, and waits on a person's review.
struct AwaitingReview;

impl crate::pr_readiness::PrFeed for AwaitingReview {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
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
                draft: false,
                open: true,
                ..Default::default()
            },
            threads: vec![],
            comments: vec![],
            reviews: vec![],
        })
    }
}

#[test]
fn pr_review_with_skills_runs_every_group_on_entry_then_waits_for_the_person() {
    // Entering `pr_review` runs the agent's session and each later group of the
    // phase's skills, in order, once; then the run waits for the human review
    // (and is woken by it). A restart in the same stay runs nothing again.
    let fx = setup();
    retire_outside_criteria(&fx);
    crate::pr_readiness::set_feed_override(Some(Arc::new(AwaitingReview)));
    set_phase_skills(&fx, "pr_review", "simplify; code-review");
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(agent.turns, 2);
    let sessions = openings(&fx, ProtocolKind::Pr);
    assert_eq!(sessions.iter().map(|(g, _)| *g).collect::<Vec<_>>(), [0, 1], "{sessions:#?}");

    let again = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(again, Outcome::Waiting { .. }), "{again:?}");
    assert_eq!(agent.turns, 2, "a restart is not a new phase");
}

/// A pull request waiting on a person's review that falls behind its base is
/// still just waiting: no sandbox is woken to merge the base in (a busy base
/// moves all day, and each wake resets the idle clock the workspace's prune
/// reads). A conflict is work, so it still wakes it.
#[test]
fn pr_review_behind_its_base_alone_keeps_waiting_for_the_person() {
    struct Moving(std::sync::Mutex<(u32, bool)>);
    impl crate::pr_readiness::PrFeed for Moving {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            let mut snap = AwaitingReview.snapshot(pr)?;
            let (behind, conflict) = *self.0.lock().unwrap();
            snap.status.behind_by = Some(behind);
            if conflict {
                snap.status.mergeable = Some(false);
                snap.status.mergeable_state = Some("dirty".into());
            }
            Ok(snap)
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let feed = Arc::new(Moving(std::sync::Mutex::new((4, false))));
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);

    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::GithubCheck::Waiting { .. }), "behind alone must wait: {found:?}");

    *feed.0.lock().unwrap() = (4, true);
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    let super::GithubCheck::Feedback { what } = found else { panic!("expected Feedback, got {found:?}") };
    assert!(what.contains("conflicts with its base"), "{what}");
}

#[test]
fn pr_review_without_skills_takes_no_entry_turn() {
    let fx = setup();
    retire_outside_criteria(&fx);
    crate::pr_readiness::set_feed_override(Some(Arc::new(AwaitingReview)));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(agent.turns, 0);
}

#[test]
fn pr_draft_runs_its_agent_on_every_stay_even_with_a_pull_request_and_no_work() {
    // `pr_draft` gets the draft ready for review: a linked pull request that
    // shows no work still gets the agent's turn (the phase's skills apply),
    // once per stay, and the run then moves on to the gate.
    let fx = setup();
    retire_outside_criteria(&fx);
    struct Clean;
    impl crate::pr_readiness::PrFeed for Clean {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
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
                    draft: true,
                    open: true,
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![],
            })
        }
    }
    crate::pr_readiness::set_feed_override(Some(Arc::new(Clean)));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(agent.turns, 1, "{outcome:?}");
    assert!(!matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::PrBlocked { .. } }), "{outcome:?}");

    // Run again in the same stay: the agent is not sent again.
    let mut again = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    again.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(agent.turns, 1);

    // A new session was asked for: it goes out again.
    super::AutopilotState::request_fresh_session(&fx.root, fx.node).unwrap();
    let mut fresh = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    fresh.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(agent.turns, 2);
}

#[test]
fn a_pull_request_waiting_for_a_person_ends_the_run_with_a_timed_wait() {
    let fx = setup();
    retire_outside_criteria(&fx);
    struct Pending;
    impl crate::pr_readiness::PrFeed for Pending {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            use tod_store::github::{PrSnapshot, PrStatus};
            Ok(PrSnapshot {
                status: PrStatus {
                    mergeable: Some(true),
                    mergeable_state: Some("blocked".into()),
                    behind_by: Some(0),
                    merged: false,
                    checks: Some("success".into()),
                    head_sha: Some("abcdef1".into()),
                    head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                    draft: false,
                    open: true,
                    reviewers: Vec::new(),
                    base_ref: None,
                    body: None,
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![],
            })
        }
    }
    crate::pr_readiness::set_feed_override(Some(Arc::new(Pending)));
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "pr").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let before = chrono::Utc::now().timestamp_millis();
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { due_at_ms, .. } = outcome else {
        panic!("expected Waiting, got {outcome:?}");
    };
    assert!(due_at_ms > before, "the next look is in the future");
    // The wait is recorded, so a scheduler (and a webhook) can wake the node.
    let waits = fx
        .fleet
        .read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node))
        .unwrap();
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert!(waits[0].match_spec.starts_with("github:pr:"), "{waits:?}");
    assert_eq!(waits[0].due_at, due_at_ms);
}

#[test]
fn the_wait_for_a_person_records_who_was_asked_to_review() {
    let fx = setup();
    retire_outside_criteria(&fx);
    struct Asked;
    impl crate::pr_readiness::PrFeed for Asked {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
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
                    reviewers: vec!["maria".into(), "acme/core".into()],
                    open: true,
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![],
            })
        }
    }
    crate::pr_readiness::set_feed_override(Some(Arc::new(Asked)));
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "pr").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    let waits = fx
        .fleet
        .read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node))
        .unwrap();
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert!(waits[0].match_spec.starts_with("github:pr:"), "{waits:?}");
    assert!(waits[0].match_spec.ends_with(":review:maria,acme/core"), "{waits:?}");
    assert_eq!(crate::next_actor::WaitKind::from_spec(&waits[0].match_spec), crate::next_actor::WaitKind::HumanReview);
}

struct SplitPrReadinessFeed {
    reads_of_7: std::sync::atomic::AtomicU32,
}
impl crate::pr_readiness::PrFeed for SplitPrReadinessFeed {
    fn viewer_login(&self) -> Result<String, String> {
        Ok("tod-test-user".to_string())
    }
    fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        use tod_store::github::{PrSnapshot, PrStatus};
        // #7's checks finish on its third read.
        let checks = if pr.pr_number == 7 && self.reads_of_7.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
            "pending"
        } else {
            "success"
        };
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some("blocked".into()),
                behind_by: Some(0),
                checks: Some(checks.into()),
                head_sha: Some("abcdef1".into()),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                reviewers: vec!["maria".into()],
                open: true,
                ..Default::default()
            },
            threads: vec![],
            comments: vec![],
            reviews: vec![],
        })
    }
}

/// Seen live with three repositories: one pull request waiting for a person
/// put another's running checks on the review cadence (the run ended with
/// "a review of" the first, and the checks finishing woke nothing).
#[test]
fn one_pull_request_waiting_for_a_person_does_not_end_the_poll_on_anothers_checks() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let fx = bare();
    retire_outside_criteria(&fx);
    let feed = Arc::new(SplitPrReadinessFeed { reads_of_7: AtomicU32::new(0) });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(
        &fx,
        "pr_review",
        &["https://github.com/acme/app/pull/42", "https://github.com/acme/infra/pull/7"],
    );
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    let Outcome::Waiting { what, .. } = &outcome else { panic!("{outcome:?}") };
    assert!(feed.reads_of_7.load(Ordering::SeqCst) >= 3, "the checks were polled until they finished");
    assert!(what.starts_with("a review of https://github.com/acme/app/pull/42"), "{what}");
    let specs = pending_specs(&fx);
    assert_eq!(specs.len(), 1, "{specs:?}");
    assert!(specs[0].starts_with("github:pr:42:review"), "{specs:?}");
}

#[test]
fn a_pull_request_that_never_changes_stops_for_a_person() {
    let fx = setup();
    retire_outside_criteria(&fx);
    struct Stuck;
    impl crate::pr_readiness::PrFeed for Stuck {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            use tod_store::github::{PrSnapshot, PrStatus, ReviewThread};
            Ok(PrSnapshot {
                status: PrStatus {
                    mergeable: Some(true),
                    mergeable_state: Some("blocked".into()),
                    behind_by: Some(0),
                    merged: false,
                    checks: Some("success".into()),
                    head_sha: Some("abcdef1".into()),
                    head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                    draft: false,
                    open: true,
                    reviewers: Vec::new(),
                    base_ref: None,
                    body: None,
                    ..Default::default()
                },
                threads: vec![ReviewThread {
                    id: "PRRT_1".into(),
                    resolved: false,
                    outdated: false,
                    path: None,
                    line: None,
                    comments: vec![],
                }],
                comments: vec![],
                reviews: vec![],
            })
        }
    }
    crate::pr_readiness::set_feed_override(Some(Arc::new(Stuck)));
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "pr").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(
        matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::PrStuck { .. } }),
        "{outcome:?}"
    );
}

/// What a pull request shows on one agent turn of [`Scripted`].
#[derive(Clone, Copy)]
enum Look {
    /// Main moved: the branch is behind (housekeeping).
    Behind,
    /// The branch conflicts with its base (housekeeping).
    Conflict,
    /// One open review thread (feedback).
    Thread,
    /// Nothing for the agent; only a person's review is missing.
    HumanReview,
}

/// A pull request that looks as a script says, one entry per agent turn
/// since the script was set; the head is new on every turn, so no turn
/// leaves it as it was.
struct Scripted {
    turns: Arc<std::sync::atomic::AtomicUsize>,
    script: std::sync::Mutex<(Vec<Look>, usize)>,
}

impl Scripted {
    fn new(turns: Arc<std::sync::atomic::AtomicUsize>, script: Vec<Look>) -> Arc<Self> {
        Arc::new(Self { turns, script: std::sync::Mutex::new((script, 0)) })
    }

    /// From the next turn on, look as `script` says.
    fn restart(&self, script: Vec<Look>) {
        *self.script.lock().unwrap() = (script, self.turns.load(std::sync::atomic::Ordering::SeqCst));
    }
}

impl crate::pr_readiness::PrFeed for Scripted {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        use tod_store::github::{IssueComment, PrSnapshot, PrStatus, ReviewThread};
        let turns = self.turns.load(std::sync::atomic::Ordering::SeqCst);
        let (script, base) = &*self.script.lock().unwrap();
        let look = script.get(turns - base).copied().unwrap_or(Look::HumanReview);
        let comments = vec![IssueComment {
            id: 2,
            author: Some("greptile-apps".into()),
            body: "Confidence Score: 5/5\n".into(),
            created_at: "2021-01-01T00:00:00Z".into(),
            updated_at: "2021-01-01T00:00:00Z".into(),
        }];
        let behind = matches!(look, Look::Behind);
        let conflict = matches!(look, Look::Conflict);
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(!conflict),
                mergeable_state: Some(if conflict { "dirty" } else if behind { "behind" } else { "blocked" }.into()),
                behind_by: Some(if behind { 3 } else { 0 }),
                checks: Some("success".into()),
                head_sha: Some(format!("{:07}", turns + 1)),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                open: true,
                reviewers: vec!["maria".into()],
                base_ref: Some("main".into()),
                ..Default::default()
            },
            threads: if matches!(look, Look::Thread) {
                vec![ReviewThread {
                    id: format!("PRRT_{turns}"),
                    resolved: false,
                    outdated: false,
                    path: Some("src/a.rs".into()),
                    line: Some(1),
                    comments: vec![],
                }]
            } else {
                Vec::new()
            },
            comments,
            reviews: vec![],
        })
    }
}

/// A node in `pr_review` on a scripted pull request, two rounds allowed.
fn scripted_pr(script: Vec<Look>) -> (Fixture, Arc<Scripted>, FakeAgent) {
    let fx = bare();
    retire_outside_criteria(&fx);
    std::fs::write(
        fx.root.join("tod.yml"),
        "pr_readiness:\n  max_rounds: 2\n  bots:\n    - name: greptile\n      rerun_after_minutes: 0\n",
    )
    .unwrap();
    let turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let feed = Scripted::new(turns.clone(), script);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.shared_turns = Some(turns);
    (fx, feed, agent)
}

/// A step that cannot get the node's files because another node holds the
/// repository's worktree lock.
struct FilesBusy;

impl StepHook for FilesBusy {
    fn at(&mut self, _: &FleetStore, _: Boundary) -> Result<Option<String>> {
        let busy = tod_store::fleet::worktree::WorktreeLockBusy {
            repo: "/repo".into(),
            holder: "tod-other on branch task/other, setting up submodules".into(),
            waited: Duration::from_secs(1200),
        };
        Err(anyhow::Error::new(busy).context("this node's files are not available"))
    }
}

#[test]
fn a_step_that_waits_too_long_for_the_files_lock_ends_waiting_not_failed() {
    let fx = setup();
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "active").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run_with(&fx.fleet, &mut agent, &mut FilesBusy).unwrap();
    match outcome {
        Outcome::Waiting { what, due_at_ms } => {
            assert!(what.contains("tod-other on branch task/other"), "{what}");
            assert!(due_at_ms > chrono::Utc::now().timestamp_millis());
        }
        other => panic!("{other:?}"),
    }
}

/// Stops the run after `n` looks at the pull request.
struct StopAfter(u32);

impl StepHook for StopAfter {
    fn at(&mut self, _: &FleetStore, _: Boundary) -> Result<Option<String>> {
        self.0 = self.0.saturating_sub(1);
        Ok((self.0 == 0).then(|| "test over".to_string()))
    }
}

#[test]
fn a_conflicting_base_counts_toward_the_gap_and_the_limit() {
    use Look::*;
    let (fx, _, mut agent) = scripted_pr(vec![Conflict; 20]);
    let mut pilot = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .with_housekeeping_gap(Duration::from_secs(3600));
    let outcome = pilot.run_with(&fx.fleet, &mut agent, &mut StopAfter(40)).unwrap();
    assert!(matches!(outcome, Outcome::Stopped { .. }), "{outcome:?}");
    assert_eq!(agent.turns, 1, "the gap holds for a conflict");
    let (fx, _, mut agent) = scripted_pr(vec![Conflict; 20]);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::PrStuck { .. } }), "{outcome:?}");
    assert_eq!(agent.turns, 8);
}

/// A failed look at GitHub after a turn says nothing about whether the turn
/// changed anything: the count of unchanged turns stays.
#[test]
fn a_failed_read_after_a_turn_keeps_the_unchanged_count() {
    use Look::*;
    let (fx, _, mut agent) = scripted_pr(vec![Thread; 5]);
    let turns = agent.shared_turns.clone().unwrap();
    struct FailsAfterATurn {
        inner: Arc<Scripted>,
        turns: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl crate::pr_readiness::PrFeed for FailsAfterATurn {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            if self.turns.load(std::sync::atomic::Ordering::SeqCst) >= 1 {
                return Err("GitHub is down".into());
            }
            self.inner.snapshot(pr)
        }
    }
    let inner = Scripted::new(turns.clone(), vec![Thread; 5]);
    crate::pr_readiness::set_feed_override(Some(Arc::new(FailsAfterATurn { inner, turns })));
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    pilot.state.loops.pr_unchanged = 1;
    let _ = pilot.run_with(&fx.fleet, &mut agent, &mut StopAfter(6)).unwrap();
    assert_eq!(agent.turns, 1);
    assert_eq!(pilot.state().loops.pr_unchanged, 1);
}

#[test]
fn consecutive_rounds_of_feedback_still_stop_the_babysitter() {
    use Look::*;
    let (fx, _, mut agent) = scripted_pr(vec![Thread, Thread, Thread]);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(
        matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::PrStuck { .. } }),
        "{outcome:?}"
    );
    assert_eq!(agent.turns, 2);
    assert_eq!(pilot.state().loops.pr_rounds, 2);
}

#[test]
fn a_pull_request_waiting_for_a_person_starts_the_count_again() {
    use Look::*;
    let (fx, feed, mut agent) = scripted_pr(vec![Thread, HumanReview]);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(pilot.state().loops.pr_rounds, 0);
    // The person's review brings two more rounds: three in all, two together.
    feed.restart(vec![Thread, Thread, HumanReview]);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(agent.turns, 3);
}

/// GitHub after the review: whether the pull request is merged yet, and the
/// notes of the one release (if any) published since.
struct AfterReview {
    merged: std::sync::atomic::AtomicBool,
    notes: std::sync::Mutex<Option<String>>,
}

impl AfterReview {
    fn new() -> Arc<Self> {
        Arc::new(Self { merged: Default::default(), notes: Default::default() })
    }
}

impl crate::pr_readiness::PrFeed for AfterReview {
    fn viewer_login(&self) -> Result<String, String> {
        Ok("tod-test-user".to_string())
    }
    /// The learn agent's opening reads the pull request once for the findings
    /// made outside tod: nothing outside, here.
    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        Ok(tod_store::github::PrSnapshot {
            status: tod_store::github::PrStatus { merged: true, ..Default::default() },
            threads: Vec::new(),
            comments: Vec::new(),
            reviews: Vec::new(),
        })
    }

    fn merge(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrMerge, String> {
        let merged = self.merged.load(std::sync::atomic::Ordering::SeqCst);
        Ok(tod_store::github::PrMerge {
            title: if pr.pr_number == 7 { "Apply the infra change" } else { "Add the widget" }.into(),
            merged,
            merged_at: merged.then(|| "2026-03-01T00:00:00Z".to_string()),
            merge_commit_sha: None,
        })
    }

    fn releases(&self, _: &tod_store::github::NodePr, _: &tod_store::github::PrMerge) -> Result<Vec<tod_store::github::Release>, String> {
        Ok(self
            .notes
            .lock()
            .unwrap()
            .iter()
            .map(|body| tod_store::github::Release {
                tag: "v1.0.0".into(),
                name: None,
                body: body.clone(),
                url: "https://github.com/acme/app/releases/tag/v1.0.0".into(),
                published_at: Some("2026-03-02T00:00:00Z".into()),
            })
            .collect())
    }
}

/// A node with the pull request linked, at `lifecycle`.
fn linked_to_pr(fx: &Fixture, lifecycle: &str) {
    linked_to_prs(fx, lifecycle, &["https://github.com/acme/app/pull/42"]);
}

fn linked_to_prs(fx: &Fixture, lifecycle: &str, urls: &[&str]) {
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![Capability::Ticket],
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet
        .enqueue(tod_store::fleet::FleetMutation::UpdateTaskLinkedPrs {
            id: fx.node.to_string(),
            linked_prs: urls.iter().map(|u| u.to_string()).collect(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().ok();
    lifecycle::set_lifecycle(&fx.fleet, fx.node, lifecycle).unwrap();
}

fn pending_specs(fx: &Fixture) -> Vec<String> {
    fx.fleet
        .read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node))
        .unwrap()
        .into_iter()
        .map(|w| w.match_spec)
        .collect()
}

#[test]
fn an_approved_node_waits_for_the_merge_then_for_the_release() {
    let fx = bare();
    retire_outside_criteria(&fx);
    let github = AfterReview::new();
    crate::pr_readiness::set_feed_override(Some(github.clone()));
    linked_to_pr(&fx, "approved");
    let mut agent = FakeAgent::new(&fx.fleet);

    // Not merged: the run ends with a timed wait a scheduler can wake.
    let before = chrono::Utc::now().timestamp_millis();
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { due_at_ms, what } = outcome else {
        panic!("expected Waiting, got {outcome:?}");
    };
    assert!(due_at_ms > before && what.contains("merged"), "{what}");
    assert_eq!(pending_specs(&fx), ["github:pr:42:merged"]);
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "approved");
    assert_eq!(agent.turns, 0, "waiting uses no agent");

    // A wake before the merge waits again, replacing the wait.
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(pending_specs(&fx), ["github:pr:42:merged"]);

    // Merged: it goes on, and now waits for a release.
    github.merged.store(true, std::sync::atomic::Ordering::SeqCst);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { what, .. } = outcome else {
        panic!("expected Waiting, got {outcome:?}");
    };
    assert!(what.contains("release"), "{what}");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "merged");
    assert_eq!(pending_specs(&fx), ["github:release:published"]);
    assert_eq!(agent.turns, 0, "the release is not driven while it is awaited");

    // A release whose notes do not name the pull request is not its release.
    *github.notes.lock().unwrap() = Some("* Something else by @bob in #7".into());
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");

    // One that does lets the lifecycle go on as normal, and clears the wait.
    *github.notes.lock().unwrap() = Some("* Add the widget by @ann in #42".into());
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{outcome:?}");
    assert!(pending_specs(&fx).is_empty(), "{:?}", pending_specs(&fx));
}

fn read_wait(fx: &Fixture) -> Option<tod_store::waits::Wait> {
    fx.fleet
        .read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node))
        .unwrap()
        .into_iter()
        .find(|w| w.match_spec == "github:pr:read")
}

#[test]
fn an_unreadable_pull_request_fails_the_run_visibly() {
    let fx = bare();
    retire_outside_criteria(&fx);
    // An error asking again cannot fix: the run ends failed, naming it, and
    // the failure is on the node (not in a log), where it shows.
    crate::pr_readiness::set_feed_override(Some(FailingGithub::new(
        "GitHub rejected the token (HTTP 401): it is expired, revoked, or mistyped",
    )));
    linked_to_pr(&fx, "approved");
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Stopped { reason } = &outcome else { panic!("{outcome:?}") };
    assert!(reason.starts_with(crate::autopilot::local::FAILED_PREFIX), "{reason}");
    assert!(reason.contains("rejected the token"), "{reason}");

    let wait = read_wait(&fx).expect("the failure is recorded on the node");
    assert!(wait.exhausted(), "{wait:?}");
    assert_eq!(wait.attempt, wait.max_attempts.unwrap());
    assert!(wait.last_error.as_deref().unwrap().contains("rejected the token"));
}

#[test]
fn a_pull_request_github_could_not_serve_is_retried_then_fails_visibly() {
    let fx = bare();
    retire_outside_criteria(&fx);
    crate::pr_readiness::set_feed_override(Some(FailingGithub::new("GitHub is unavailable (HTTP 503)")));
    linked_to_pr(&fx, "approved");
    let mut agent = FakeAgent::new(&fx.fleet);

    let max = tod_store::waits::DEFAULT_MAX_ATTEMPTS;
    for attempt in 1..max {
        let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
        let Outcome::Waiting { what, due_at_ms } = &outcome else { panic!("attempt {attempt}: {outcome:?}") };
        assert!(what.contains(&format!("{attempt} of {max}")), "{what}");
        assert!(what.contains("503"), "{what}");
        assert!(*due_at_ms > chrono::Utc::now().timestamp_millis());
        let wait = read_wait(&fx).unwrap();
        assert_eq!((wait.attempt, wait.exhausted()), (attempt, false));
    }
    // The last attempt: retries spent, the user is told.
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Stopped { reason } = &outcome else { panic!("{outcome:?}") };
    assert!(reason.starts_with(crate::autopilot::local::FAILED_PREFIX) && reason.contains("503"), "{reason}");
    assert!(read_wait(&fx).unwrap().exhausted());
}

#[test]
fn a_head_with_no_time_is_a_retried_look_never_a_failed_stop() {
    let fx = bare();
    retire_outside_criteria(&fx);
    // Seen live (ENG-3417, 2026-12): one read gave no head time and the run
    // stayed failed for 27 hours although the next read was fine.
    let github = FailingGithub::new(
        "https://github.com/acme/app/pull/42: GitHub gave no time for the head commit, so how long greptile has had to review it cannot be measured",
    );
    crate::pr_readiness::set_feed_override(Some(github.clone()));
    linked_to_pr(&fx, "approved");
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { what, .. } = &outcome else { panic!("{outcome:?}") };
    assert!(what.contains("no time for the head commit"), "{what}");
    assert!(!read_wait(&fx).unwrap().exhausted());

    crate::pr_readiness::set_feed_override(Some(Arc::new(FinishedGithub)));
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{outcome:?}");
}

#[test]
fn a_look_that_reads_github_again_ends_the_recorded_failure() {
    let fx = bare();
    retire_outside_criteria(&fx);
    let github = FailingGithub::new("GitHub is unavailable (HTTP 503)");
    crate::pr_readiness::set_feed_override(Some(github.clone()));
    linked_to_pr(&fx, "approved");
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert!(read_wait(&fx).is_some());

    crate::pr_readiness::set_feed_override(Some(Arc::new(FinishedGithub)));
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{outcome:?}");
    assert!(read_wait(&fx).is_none(), "{:?}", pending_specs(&fx));
}

#[test]
fn a_wait_on_several_pull_requests_says_where_each_stands() {
    let fx = bare();
    retire_outside_criteria(&fx);
    let github = AfterReview::new();
    github.merged.store(true, std::sync::atomic::Ordering::SeqCst);
    // Only acme/app#42 is named in a release; acme/infra#7 never is.
    *github.notes.lock().unwrap() = Some("* Add the widget by @ann in #42".into());
    crate::pr_readiness::set_feed_override(Some(github.clone()));
    linked_to_prs(
        &fx,
        "merged",
        &["https://github.com/acme/app/pull/42", "https://github.com/acme/infra/pull/7"],
    );
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { what, .. } = outcome else {
        panic!("expected Waiting, got {outcome:?}");
    };
    assert!(what.contains("acme/app#42 released in v1.0.0"), "{what}");
    assert!(what.contains("acme/infra#7 merged, no release names it yet"), "{what}");

    // What the task panel reads back later, with no run in this app.
    let waits = fx.fleet.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node)).unwrap();
    let (shown, _) = crate::runner_status::github_wait(&waits).expect("a scheduled look");
    assert_eq!(shown, what);
}

/// Raises (or sets) `lifecycle.review_round_limit` for a test that needs more
/// rounds than the default of 2 (a cause that must recur in three).
fn set_review_round_limit(fx: &Fixture, limit: u32) {
    let paths = tod_store::TodPaths::at(&fx.root);
    let mut settings = tod_store::TodSettings::load(&paths).unwrap();
    settings.lifecycle.review_round_limit = limit;
    settings.save(&paths).unwrap();
}

#[test]
fn a_repository_that_does_not_release_is_not_waited_on_for_one() {
    let fx = bare();
    retire_outside_criteria(&fx);
    let github = AfterReview::new();
    github.merged.store(true, std::sync::atomic::Ordering::SeqCst);
    crate::pr_readiness::set_feed_override(Some(github.clone()));
    let mut settings = tod_store::TodSettings::default();
    settings.lifecycle.repo_profiles = vec![tod_store::RepoProfileSetting {
        repo: "acme/infra".into(),
        profile: tod_store::RepoProfile::Merge,
    }];
    settings.save(&tod_store::TodPaths::at(&fx.root)).unwrap();
    linked_to_prs(
        &fx,
        "merged",
        &["https://github.com/acme/app/pull/42", "https://github.com/acme/infra/pull/7"],
    );
    let mut agent = FakeAgent::new(&fx.fleet);

    // The release for acme/app is still out: that alone holds the node.
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { what, .. } = outcome else {
        panic!("expected Waiting, got {outcome:?}");
    };
    assert!(what.contains("acme/app#42"), "{what}");
    assert!(what.contains("acme/infra#7 merged (this repository does not release)"), "{what}");

    // Once it is released, the infra PR does not hold the node.
    *github.notes.lock().unwrap() = Some("* Add the widget by @ann in #42".into());
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{outcome:?}");
}

#[test]
fn check_now_records_where_each_pull_request_stands_with_no_run() {
    let fx = bare();
    retire_outside_criteria(&fx);
    let github = AfterReview::new();
    github.merged.store(true, std::sync::atomic::Ordering::SeqCst);
    crate::pr_readiness::set_feed_override(Some(github.clone()));
    linked_to_prs(
        &fx,
        "merged",
        &["https://github.com/acme/app/pull/42", "https://github.com/acme/infra/pull/7"],
    );

    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    let super::GithubCheck::Waiting { what, .. } = found else {
        panic!("expected Waiting, got {found:?}");
    };
    assert!(what.contains("acme/app#42 merged, no release names it yet"), "{what}");
    assert_eq!(pending_specs(&fx), ["github:release:published"]);
    let waits = fx.fleet.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node)).unwrap();
    assert_eq!(crate::runner_status::github_wait(&waits).unwrap().0, what);

    // Both released: nothing left, and the wait is gone.
    *github.notes.lock().unwrap() = Some("* Add the widget in #42\n* Apply the infra change in #7".into());
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert_eq!(found, super::GithubCheck::Clear);
    assert!(pending_specs(&fx).is_empty());
}

#[test]
fn a_pr_draft_wake_leaves_running_checks_to_the_babysitter() {
    use tod_store::github::{PrSnapshot, PrStatus};
    struct Feed(PrSnapshot);
    impl crate::pr_readiness::PrFeed for Feed {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(self.0.clone())
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let status = PrStatus {
        mergeable: Some(true),
        mergeable_state: Some("blocked".into()),
        behind_by: Some(0),
        merged: false,
        checks: Some("pending".into()),
        failing_checks: Vec::new(),
        failing_signatures: Vec::new(),
        signature_notes: Vec::new(),
        failing_evidence: Vec::new(),
        base_failures: Vec::new(),
        base_notes: Vec::new(),
        infra_failures: Vec::new(),
        failed_jobs: Vec::new(),
        checks_running: false,
        check_results: Vec::new(),
        head_sha: None,
        head_committed_at: None,
        draft: true,
        open: true,
        reviewers: Vec::new(),
        base_ref: None,
        body: None,
    };
    crate::pr_readiness::set_feed_override(Some(Arc::new(Feed(PrSnapshot {
        status,
        threads: vec![],
        comments: vec![],
        reviews: vec![],
    }))));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);

    // Not a wait for a person: the run's own poll of the checks comes first,
    // so the orchestrator's gate wakes the node instead of moving the wake
    // hours out.
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert_eq!(found, super::GithubCheck::NothingToWaitOn);
    assert!(pending_specs(&fx).is_empty());
}

#[test]
fn check_now_in_pr_draft_waits_for_the_draft_to_be_ready_and_reviewed() {
    use tod_store::github::{PrReview, PrSnapshot, PrStatus};
    struct Feed(std::sync::Mutex<PrSnapshot>);
    impl crate::pr_readiness::PrFeed for Feed {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(self.0.lock().unwrap().clone())
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let status = PrStatus {
        mergeable: Some(true),
        mergeable_state: Some("blocked".into()),
        behind_by: Some(0),
        merged: false,
        checks: None,
        failing_checks: Vec::new(),
        failing_signatures: Vec::new(),
        signature_notes: Vec::new(),
        failing_evidence: Vec::new(),
        base_failures: Vec::new(),
        base_notes: Vec::new(),
        infra_failures: Vec::new(),
        failed_jobs: Vec::new(),
        checks_running: false,
        check_results: Vec::new(),
        head_sha: None,
        head_committed_at: None,
        draft: true,
        open: true,
        reviewers: Vec::new(),
        base_ref: None,
        body: None,
    };
    let feed = Arc::new(Feed(std::sync::Mutex::new(PrSnapshot {
        status,
        threads: vec![],
        comments: vec![],
        reviews: vec![],
    })));
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);

    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    let super::GithubCheck::Waiting { what, .. } = found else { panic!("expected Waiting, got {found:?}") };
    assert!(what.contains("marked ready for review"), "{what}");
    assert_eq!(pending_specs(&fx), ["github:pr:42:ready_for_review"]);

    feed.0.lock().unwrap().status.draft = false;
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    let super::GithubCheck::Waiting { what, .. } = found else { panic!("expected Waiting, got {found:?}") };
    assert!(what.contains("reviewer"), "{what}");
    assert_eq!(pending_specs(&fx), ["github:pr:42:review_requested"]);

    feed.0.lock().unwrap().reviews.push(PrReview {
        id: None,
        author_kind: None,
        author: Some("alice".into()),
        submitted_at: "2026-01-01T10:00:00Z".into(),
        state: "COMMENTED".into(),
            body: String::new(),
    });
    assert_eq!(super::check_now(&fx.fleet, fx.node, &fx.root).unwrap(), super::GithubCheck::Clear);
    assert!(pending_specs(&fx).is_empty());
}

/// Gap 197 (ENG-3418): a run waited on `github:pr:N:ready_for_review`, the
/// webhook was missed and the wait row expired, and the node sat in `pr_draft`
/// for weeks after its pull request left draft. A wait registered after the
/// pull request left draft is never waited on, and a run row that waits with no
/// wait under it is found and reconciled against GitHub as it is now.
#[test]
fn a_missed_ready_for_review_event_is_found_and_reconciled_against_github() {
    use tod_store::github::{PrReview, PrSnapshot, PrStatus};
    struct Feed(std::sync::Mutex<PrSnapshot>);
    impl crate::pr_readiness::PrFeed for Feed {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(self.0.lock().unwrap().clone())
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let status = PrStatus {
        mergeable: Some(true),
        mergeable_state: Some("draft".into()),
        behind_by: Some(0),
        draft: true,
        open: true,
        ..Default::default()
    };
    let feed = Arc::new(Feed(std::sync::Mutex::new(PrSnapshot { status, threads: vec![], comments: vec![], reviews: vec![] })));
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);

    // The run waits for the draft to be marked ready, a wait row under it.
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::GithubCheck::Waiting { .. }), "{found:?}");
    let long_ago = state::now_ms() - 3 * 60 * 60 * 1000;
    {
        let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        tod_store::run_state::set(
            &conn,
            fx.node,
            &crate::run_state::waiting_outside("event github:pr:42:ready_for_review"),
            "supervisor",
            long_ago,
        )
        .unwrap();
    }
    fx.fleet.reload_if_stale().ok();
    let unserved = || crate::run_state::unserved_github_waits(&fx.fleet, state::now_ms()).unwrap();
    assert!(unserved().is_empty(), "a wait row is under the run");

    // The webhook is missed and the wait row is gone: the run waits on nothing.
    for wait in fx.fleet.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node)).unwrap() {
        fx.fleet
            .interview("test", tod_store::interview::InterviewCommand::SetWaitState { wait_id: wait.id, state: "expired".into() })
            .unwrap();
    }
    assert_eq!(unserved().iter().map(|(n, _)| *n).collect::<Vec<_>>(), vec![fx.node]);

    // Held by a prerequisite, it waits on that and not on GitHub.
    {
        let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        let blocker = uuid::Uuid::new_v4();
        tod_store::outline::repos::NodeRepo::new(&conn).create_with_id(blocker, "blocker", "blocker").unwrap();
        conn.execute(
            "INSERT INTO node_lifecycle (node_id, state, updated_at) VALUES (?1, 'active', 7)",
            rusqlite::params![tod_store::outline::uuid_blob::uuid_to_blob(blocker)],
        )
        .unwrap();
        tod_store::node_blocks::block(&conn, "user", fx.node, blocker, "ships first").unwrap();
        assert!(unserved().is_empty(), "the prerequisite owns the wait");
        conn.execute("UPDATE node_lifecycle SET state = 'released' WHERE node_id = ?1", rusqlite::params![tod_store::outline::uuid_blob::uuid_to_blob(blocker)])
            .unwrap();
    }
    assert_eq!(unserved().len(), 1, "the prerequisite shipped");

    // Still a draft: the look records the wait again, and the run is served.
    let found = super::reconcile_unserved(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::Reconciled::StillWaiting { .. }), "{found:?}");
    assert_eq!(pending_specs(&fx), ["github:pr:42:ready_for_review"]);
    assert!(unserved().is_empty());

    // The pull request left draft while the wait row was gone: the poll sees it.
    for wait in fx.fleet.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node)).unwrap() {
        fx.fleet
            .interview("test", tod_store::interview::InterviewCommand::SetWaitState { wait_id: wait.id, state: "expired".into() })
            .unwrap();
    }
    {
        let mut snap = feed.0.lock().unwrap();
        snap.status.draft = false;
        snap.status.mergeable_state = Some("blocked".into());
        snap.reviews.push(PrReview {
            id: None,
            author_kind: None,
            author: Some("alice".into()),
            submitted_at: "2026-01-01T10:00:00Z".into(),
            state: "COMMENTED".into(),
            body: String::new(),
        });
    }
    let found = super::reconcile_unserved(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::Reconciled::GoOn { .. }), "{found:?}");
    assert!(pending_specs(&fx).is_empty(), "nothing is waited for once the condition holds");
    crate::pr_readiness::set_feed_override(None);
}

/// A draft waiting for a person to mark it ready, then main moves: being
/// behind alone changes nothing (no sandbox is woken for it); a conflict is
/// work for the agent and cancels the wait, instead of waiting on. GitHub reports a draft's
/// `mergeable_state` as `draft`, so a conflict shows only in `mergeable`.
#[test]
fn a_draft_waiting_to_be_marked_ready_gets_work_when_it_falls_behind_or_conflicts() {
    use tod_store::github::{PrSnapshot, PrStatus};
    struct Feed(std::sync::Mutex<PrSnapshot>);
    impl crate::pr_readiness::PrFeed for Feed {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(self.0.lock().unwrap().clone())
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let status = PrStatus {
        mergeable: Some(true),
        mergeable_state: Some("draft".into()),
        behind_by: Some(0),
        draft: true,
        open: true,
        ..Default::default()
    };
    let feed = Arc::new(Feed(std::sync::Mutex::new(PrSnapshot {
        status,
        threads: vec![],
        comments: vec![],
        reviews: vec![],
    })));
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);

    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::GithubCheck::Waiting { .. }), "{found:?}");
    assert_eq!(pending_specs(&fx), ["github:pr:42:ready_for_review"]);

    // Main moved: behind. Only housekeeping: the wait stands and no sandbox
    // is woken for it (the base is merged in when something else wakes it).
    feed.0.lock().unwrap().status.behind_by = Some(4);
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::GithubCheck::Waiting { .. }), "{found:?}");
    assert_eq!(pending_specs(&fx), ["github:pr:42:ready_for_review"]);
    feed.0.lock().unwrap().status.behind_by = Some(0);

    // Conflicting on a draft: `mergeable` is false, the state still `draft`.
    {
        let mut snap = feed.0.lock().unwrap();
        snap.status.behind_by = Some(0);
        snap.status.mergeable = Some(false);
    }
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    let super::GithubCheck::Feedback { what } = found else { panic!("expected Feedback, got {found:?}") };
    assert!(what.contains("conflicts with its base"), "{what}");

    // GitHub still computing it (`mergeable` null): not clean, not a
    // conflict, and not a wait for a person; the run's own poll looks again.
    {
        let mut snap = feed.0.lock().unwrap();
        snap.status.mergeable = None;
        snap.status.mergeable_state = None;
    }
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert_eq!(found, super::GithubCheck::NothingToWaitOn);
}

#[test]
fn check_now_in_pr_draft_sends_new_changes_requested_to_the_agent_even_on_a_draft() {
    use tod_store::github::{PrReview, PrSnapshot, PrStatus};
    struct Feed(PrSnapshot);
    impl crate::pr_readiness::PrFeed for Feed {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(self.0.clone())
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let status = PrStatus {
        mergeable: Some(true),
        mergeable_state: Some("blocked".into()),
        behind_by: Some(0),
        merged: false,
        checks: None,
        failing_checks: Vec::new(),
        failing_signatures: Vec::new(),
        signature_notes: Vec::new(),
        failing_evidence: Vec::new(),
        base_failures: Vec::new(),
        base_notes: Vec::new(),
        infra_failures: Vec::new(),
        failed_jobs: Vec::new(),
        checks_running: false,
        check_results: Vec::new(),
        head_sha: None,
        head_committed_at: Some("2026-01-01T09:00:00Z".into()),
        draft: true,
        open: true,
        reviewers: Vec::new(),
        base_ref: None,
        body: None,
    };
    crate::pr_readiness::set_feed_override(Some(Arc::new(Feed(PrSnapshot {
        status,
        threads: vec![],
        comments: vec![],
        reviews: vec![PrReview {
            id: None,
            author_kind: None,
            author: Some("alice".into()),
            submitted_at: "2026-01-01T10:00:00Z".into(),
            state: "CHANGES_REQUESTED".into(),
            body: String::new(),
        }],
    }))));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);

    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    let super::GithubCheck::Feedback { what } = found else { panic!("expected Feedback, got {found:?}") };
    assert!(what.contains("changes requested"), "{what}");
    assert!(pending_specs(&fx).is_empty(), "the agent goes on, so nothing is waited for");
}

#[test]
fn check_now_in_pr_draft_clears_a_leftover_review_wait_and_ignores_a_bot_reviewer() {
    use tod_store::github::{PrSnapshot, PrStatus};
    struct Feed(PrSnapshot);
    impl crate::pr_readiness::PrFeed for Feed {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(self.0.clone())
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let status = |reviewers: &[&str]| PrStatus {
        mergeable: Some(true),
        mergeable_state: Some("blocked".into()),
        behind_by: Some(0),
        merged: false,
        checks: None,
        failing_checks: Vec::new(),
        failing_signatures: Vec::new(),
        signature_notes: Vec::new(),
        failing_evidence: Vec::new(),
        base_failures: Vec::new(),
        base_notes: Vec::new(),
        infra_failures: Vec::new(),
        failed_jobs: Vec::new(),
        checks_running: false,
        check_results: Vec::new(),
        head_sha: None,
        head_committed_at: None,
        draft: false,
        open: true,
        reviewers: reviewers.iter().map(|r| r.to_string()).collect(),
        base_ref: None,
        body: None,
    };
    let snapshot = |reviewers: &[&str]| {
        Arc::new(Feed(PrSnapshot { status: status(reviewers), threads: vec![], comments: vec![], reviews: vec![] }))
    };
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);

    // Only a bot is asked: no reviewer yet.
    crate::pr_readiness::set_feed_override(Some(snapshot(&["greptile-apps[bot]"])));
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::GithubCheck::Waiting { .. }), "{found:?}");

    // A wait from the review babysitter is still open when a person is put on it.
    fx.fleet
        .interview(
            "test",
            InterviewCommand::RecordWait {
                node_id: fx.node,
                wait: tod_store::waits::NewWait::event("github:pr:42:review".to_string(), i64::MAX / 2),
            },
        )
        .unwrap();
    crate::pr_readiness::set_feed_override(Some(snapshot(&["alice"])));
    assert_eq!(super::check_now(&fx.fleet, fx.node, &fx.root).unwrap(), super::GithubCheck::Clear);
    assert!(pending_specs(&fx).is_empty(), "{:?}", pending_specs(&fx));
}

#[test]
fn a_wait_an_agent_wrote_with_spaces_is_cleared_like_the_colon_form() {
    let fx = bare();
    for spec in ["github:pr 2810 checks", "github:pr:2811:review", "slack:thread 1"] {
        fx.fleet
            .interview(
                "agent",
                tod_store::interview::InterviewCommand::RecordWait {
                    node_id: fx.node,
                    wait: tod_store::waits::NewWait::event(spec, 1_000),
                },
            )
            .unwrap();
    }
    // Written in one spelling, whichever the agent used.
    assert_eq!(pending_specs(&fx), ["github:pr:2810:checks", "github:pr:2811:review", "slack:thread:1"]);

    autopilot(&fx, Budget::default()).clear_poll_waits(&fx.fleet).unwrap();
    assert_eq!(pending_specs(&fx), ["slack:thread:1"]);
}

fn failing(ids: &[&str]) -> Vec<(String, String)> {
    ids.iter().map(|id| (id.to_string(), format!("obligation {id}"))).collect()
}

#[test]
fn a_verify_fix_verify_ping_pong_stops_at_the_limit() {
    let mut loops = LoopCounters::default();
    for _ in 1..CYCLE_LIMIT {
        assert_eq!(cycle_stop(&mut loops, "verifying", &failing(&["a"])), None);
    }
    assert_eq!(
        cycle_stop(&mut loops, "verifying", &failing(&["a"])),
        Some(NeedsHuman::Looping { what: "[a] obligation a".into(), times: CYCLE_LIMIT })
    );
}

#[test]
fn a_run_that_makes_progress_never_hits_the_cycle_limit() {
    let mut loops = LoopCounters::default();
    // A different obligation fails each time, and a fixed one stays fixed.
    for ids in [&["a"][..], &["a", "b"], &["b"], &["c"], &["c", "d"], &["d"]] {
        assert_eq!(cycle_stop(&mut loops, "verifying", &failing(ids)), None, "{ids:?}");
    }
    // Another state's count does not mix in.
    let mut loops = LoopCounters::default();
    for state in ["verifying", "review", "verifying", "review"] {
        assert_eq!(cycle_stop(&mut loops, state, &failing(&["a"])), None);
    }
}

/// Gap 202: a stop line pasted a ~3000-character obligation whole.
#[test]
fn a_looping_stop_names_a_long_obligation_by_short_id_and_first_words() {
    let body = "Before merge, replay branch code read-only against a bounded sample ".repeat(60);
    let id = "3a94eaa3-1111-4222-8333-444455556666".to_string();
    let mut loops = LoopCounters::default();
    let mut stop = None;
    for _ in 0..CYCLE_LIMIT {
        stop = cycle_stop(&mut loops, "verifying", &[(id.clone(), body.clone())]);
    }
    let text = stop.expect("looped").describe();
    assert!(text.contains("[3a94eaa3] Before merge, replay"), "{text}");
    assert!(text.chars().count() < 400, "{} chars", text.chars().count());
    assert!(text.contains('\u{2026}'));
}

#[test]
fn looping_is_stated_in_plain_words_and_is_on_you_as_stopped() {
    let reason = NeedsHuman::Looping { what: "it must keep the cache warm".into(), times: 3 };
    assert_eq!(
        reason.describe(),
        "the same problem has come back 3 times and the agent is going in circles: it must keep the cache warm. \
         Look at it yourself, or change the plan or the instructions, then run it again"
    );
    assert!(!reason.is_request());
    let outcome = Outcome::NeedsHuman { reason: reason.clone() };
    assert_eq!(
        crate::next_actor::outcome_reason(&outcome),
        Some(crate::next_actor::YouReason::Stopped { reason: reason.describe() })
    );
}

/// A node whose verification runs per `script`, in a store with `extra`
/// more obligations besides the one `setup` makes.
fn verify_run(extra: usize, script: VerifyScript, budget: Budget) -> (Fixture, FakeAgent, Autopilot, Outcome) {
    let fx = setup();
    retire_outside_criteria(&fx);
    for n in 0..extra {
        fx.fleet
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: None,
                node_id: fx.node,
                kind: tod_store::outline::KIND_REQUIREMENT.into(),
                after_id: None,
                before: false,
                section: None,
                body: format!("Extra {n}."),
                phase: tod_store::interview::PHASE_REQUIREMENTS.into(),
            })
            .unwrap();
    }
    fx.fleet.writer().flush().unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.verify_script = Some(script);
    let mut pilot = autopilot(&fx, budget);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    (fx, agent, pilot, outcome)
}

#[test]
fn the_real_loop_stops_a_verify_fix_ping_pong_on_the_same_obligation() {
    let budget = Budget::default();
    let (_fx, agent, pilot, outcome) = verify_run(0, Arc::new(|_, due| due.to_vec()), budget);
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| s.step.clone()).collect();
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::Looping { what, times } } => {
            assert_eq!(*times, CYCLE_LIMIT, "{steps:?}");
            assert!(what.contains("It works."), "{what}");
        }
        other => panic!("{other:?} {steps:?}"),
    }
    // Exactly the limit: not before, and not after spending the budget.
    assert_eq!(agent.verify_rounds.load(std::sync::atomic::Ordering::SeqCst), CYCLE_LIMIT as usize, "{steps:?}");
    assert!(pilot.state().sessions < budget.max_sessions, "{}", pilot.state().sessions);
    assert_eq!(pilot.state().loops.fix_cycles, CYCLE_LIMIT - 1);
}

#[test]
fn the_real_loop_never_stops_a_run_whose_failures_keep_changing() {
    // A, then B, then A again (it was fixed in between), then B, then green.
    let (fx, agent, pilot, outcome) = verify_run(
        1,
        Arc::new(|round, due| match round {
            1 | 3 => vec![due[0]],
            2 | 4 => vec![due[1]],
            _ => vec![],
        }),
        Budget::default(),
    );
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| s.step.clone()).collect();
    assert_eq!(outcome, Outcome::Done, "{steps:?}");
    assert_eq!(agent.verify_rounds.load(std::sync::atomic::Ordering::SeqCst), 5);
    assert_eq!(pilot.state().loops.fix_cycles, 4);
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "done");
}

#[test]
fn the_real_loop_does_not_stop_an_obligation_that_went_green_between_returns() {
    // Fails twice (below the limit), is fixed, and passes.
    let (_fx, _agent, pilot, outcome) = verify_run(
        0,
        Arc::new(|round, due| if round <= CYCLE_LIMIT as usize - 1 { due.to_vec() } else { vec![] }),
        Budget::default(),
    );
    assert_eq!(outcome, Outcome::Done, "{:?}", pilot.state().steps);
    assert_eq!(pilot.state().loops.fix_cycles, CYCLE_LIMIT - 1);
}

#[test]
fn the_loop_counters_survive_a_restart_mid_loop() {
    // Enough sessions for the first verify -> fix round trip, not the limit.
    let (fx, _agent, pilot, outcome) = verify_run(
        0,
        Arc::new(|_, due| due.to_vec()),
        // Two of them are the guidance selector's.
        Budget { max_sessions: 11, max_run_sessions: 11, ..Budget::default() },
    );
    assert!(matches!(outcome, Outcome::BudgetExhausted { .. }), "{outcome:?} {:?}", pilot.state().steps);
    let saved = AutopilotState::load(&fx.root, fx.node).unwrap();
    assert!(saved.loops.fix_cycles >= 1, "{:?}", saved.loops);
    assert_eq!(saved.loops, pilot.state().loops);
    let count = saved.loops.cycles.values().copied().next().expect("a counted problem");
    assert!(count >= 1 && count < CYCLE_LIMIT, "{count}");
    // A renewed run keeps the counts and finishes the count to the limit.
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.verify_script = Some(Arc::new(|_, due| due.to_vec()));
    let mut again = autopilot(&fx, Budget::default());
    assert_eq!(again.state().loops, saved.loops);
    let outcome = again.run(&fx.fleet, &mut agent).unwrap();
    assert!(
        matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Looping { times, .. } } if *times == CYCLE_LIMIT),
        "{outcome:?}"
    );
}

#[test]
fn the_real_loop_stops_an_evaluator_that_rejects_changed_work_with_the_same_asks() {
    let fx = setup();
    retire_outside_criteria(&fx);
    fx.fleet
        .enqueue_outline(OutlineMutation::UpdateNodeTitle {
            node_id: fx.node,
            title: "Interview node [reject]".into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.phase_churn = true;
    let budget = Budget::default();
    let mut pilot = autopilot(&fx, budget);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps: Vec<_> = pilot.state().steps.iter().map(|s| s.step.clone()).collect();
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::Looping { what, times } } => {
            assert_eq!(*times, CYCLE_LIMIT, "{steps:?}");
            assert!(what.contains("Mock fix"), "{what}");
        }
        other => panic!("{other:?} {steps:?}"),
    }
    let evaluations = steps.iter().filter(|s| *s == "evaluate").count();
    assert_eq!(evaluations, CYCLE_LIMIT as usize, "{steps:?}");
    assert!(pilot.state().sessions < budget.max_sessions);
}

#[test]
fn new_evaluator_findings_reach_the_round_limit_until_explicit_resume() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.phase_churn = true;
    agent.novel_evaluator_fixes = true;

    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let latest_fixes = fx.fleet.read(|conn| {
        let rejections = PhaseRepo::new(conn).rejections_in_stay(fx.node, "proposed")?;
        Ok(rejections.last().expect("the evaluator rejected the phase").fixes())
    }).unwrap();
    assert!(matches!(
        outcome,
        Outcome::NeedsHuman { reason: NeedsHuman::EvaluationNotConverging { ref phase, rounds, ref fixes } }
            if phase == "proposed" && rounds == EVALUATION_ROUND_LIMIT
                && *fixes == latest_fixes
    ), "{outcome:?}");
    let evaluations = || openings(&fx, ProtocolKind::Evaluate).len();
    assert_eq!(evaluations(), EVALUATION_ROUND_LIMIT);

    // The stop files the scope request; a wake nobody asked for waits on it.
    let mut pilot = autopilot(&fx, Budget::default());
    assert!(matches!(pilot.run(&fx.fleet, &mut agent).unwrap(), Outcome::NeedsHuman { reason: NeedsHuman::Decision { .. } }));
    assert_eq!(evaluations(), EVALUATION_ROUND_LIMIT);
    let scope_open = || {
        fx.fleet
            .read(|conn| Ok(tod_store::scope_growth::is_open(conn, fx.node)?))
            .unwrap()
    };
    assert!(scope_open());
    // Resume is the user's "keep going": it needs the stop as the saved outcome.
    let mut pilot = autopilot(&fx, Budget::default());
    pilot.state.outcome = Some(outcome.clone());
    pilot.save().unwrap();

    pilot.user_go_on(&fx.fleet).unwrap();
    assert!(!scope_open(), "Resume withdrew the scope request");
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::NeedsHuman {
        reason: NeedsHuman::EvaluationNotConverging { rounds: EVALUATION_ROUND_LIMIT, .. }
    }), "{outcome:?}");
    assert_eq!(evaluations(), 2 * EVALUATION_ROUND_LIMIT);
}

#[test]
fn a_phase_that_grows_while_rejected_asks_for_a_scope_decision_and_narrowing_writes_the_users_constraint() {
    use tod_store::scope_growth;
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.phase_churn = true;
    agent.phase_bloat = true;
    agent.novel_evaluator_fixes = true;
    let evaluations = || openings(&fx, ProtocolKind::Evaluate).len();
    let open_scope = || {
        fx.fleet
            .read(|conn| Ok(DecisionRepo::new(conn).list_open_for_node(fx.node)?))
            .unwrap()
            .into_iter()
            .filter(|d| d.protocol.as_deref() == Some(scope_growth::PROTOCOL))
            .collect::<Vec<_>>()
    };

    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::ScopeGrowing { phase, rounds, from_chars, to_chars, .. } } => {
            assert_eq!(phase, "proposed");
            assert!((SCOPE_GROWTH_MIN_ROUNDS..EVALUATION_ROUND_LIMIT).contains(rounds), "{rounds}");
            assert!(*to_chars > SCOPE_GROWTH_FACTOR * *from_chars, "{from_chars} -> {to_chars}");
        }
        other => panic!("{other:?}"),
    }
    let first = evaluations();
    assert!(first < EVALUATION_ROUND_LIMIT, "stopped before the round limit: {first}");
    let open = open_scope();
    assert_eq!(open.len(), 1, "one scope request");
    assert_eq!(open[0].status, "pending", "the app's own request, never triaged");

    // A run that comes back without an answer waits on the request.
    let mut pilot = autopilot(&fx, Budget::default());
    assert!(matches!(pilot.run(&fx.fleet, &mut agent).unwrap(), Outcome::NeedsHuman { reason: NeedsHuman::Decision { .. } }));
    assert_eq!(evaluations(), first);

    // Narrowing writes the constraint in the user's name and gives the phase
    // a fresh set of rounds.
    fx.fleet
        .interview(
            tod_store::interview::ACTOR_USER,
            InterviewCommand::AnswerDecision { decision_id: open[0].id, option: Some(1), text: None },
        )
        .unwrap();
    let scope: Vec<_> = fx
        .fleet
        .read(|conn| Ok(tod_store::outline::repos::ObligationRepo::new(conn).list_for_node(fx.node)?))
        .unwrap()
        .into_iter()
        .filter(|o| o.body == scope_growth::SCOPE_CONSTRAINT)
        .collect();
    assert_eq!(scope.len(), 1);
    assert_eq!(scope[0].authority, "user");
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    // Counted from the answer, against the work as it stood then: this agent
    // keeps adding, so it runs on to the round limit and asks again.
    assert!(matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::EvaluationNotConverging { .. } }), "{outcome:?}");
    assert!(evaluations() >= first + SCOPE_GROWTH_MIN_ROUNDS, "rounds counted from the answer: {}", evaluations());
    assert_eq!(open_scope().len(), 1, "a new request for the new growth");
}

/// Turns on the review steps in `pr_draft` for the fixture's node.
fn with_pr_draft_review(fx: &Fixture) {
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![Capability::LifecycleConfig],
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::SetNodeLifecyclePrDraftReview {
            node_id: fx.node,
            pr_draft_review: Some(true),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
}

/// A draft pull request with nothing on it but what tod's own review posts.
/// Each posted line comment becomes a thread, resolved when `resolve` (a
/// person dismissed it on GitHub).
struct OwnReviewFeed {
    resolve: bool,
    threads: std::sync::Mutex<Vec<tod_store::github::ReviewThread>>,
    posts: std::sync::atomic::AtomicUsize,
}

impl OwnReviewFeed {
    fn new(resolve: bool) -> Arc<Self> {
        Arc::new(Self {
            resolve,
            threads: std::sync::Mutex::new(Vec::new()),
            posts: std::sync::atomic::AtomicUsize::new(0),
        })
    }
}

impl crate::pr_readiness::PrFeed for OwnReviewFeed {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        use tod_store::github::{PrSnapshot, PrStatus};
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some("blocked".into()),
                behind_by: Some(0),
                checks: Some("success".into()),
                head_sha: Some("abcdef1".into()),
                base_ref: Some("main".into()),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                draft: true,
                open: true,
                ..Default::default()
            },
            threads: self.threads.lock().unwrap().clone(),
            comments: vec![],
            reviews: vec![],
        })
    }

    fn changed_files(&self, _: &tod_store::github::NodePr) -> Result<Vec<tod_store::github::PrFile>, String> {
        Ok(vec![tod_store::github::PrFile {
            filename: "src/lib.rs".into(),
            patch: Some("@@ -0,0 +1,3 @@\n+a\n+b\n+c".into()),
        }])
    }

    fn post_review(&self, _: &tod_store::github::NodePr, post: &crate::pr_readiness::ReviewPost) -> Result<(), String> {
        assert_eq!(post.commit_id, "abcdef1");
        self.posts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut threads = self.threads.lock().unwrap();
        let before = threads.len();
        for (i, line) in post.lines.iter().enumerate() {
            threads.push(tod_store::github::ReviewThread {
                id: format!("T_{before}_{i}"),
                resolved: self.resolve,
                outdated: false,
                path: Some(line.path.clone()),
                line: Some(line.line),
                comments: vec![tod_store::github::ThreadComment {
                    author_kind: None,
                    id: 1,
                    author: Some("someone".into()),
                    body: line.body.clone(),
                    created_at: "2020-01-02T00:00:00Z".into(),
                    diff_hunk: None,
                }],
            });
        }
        Ok(())
    }
}

#[test]
fn pr_draft_with_review_steps_reviews_the_clean_head_once() {
    // Nothing on the draft but a person: tod's own review runs on the head,
    // records nothing, and the run goes on to the gate. A restart in the same
    // stay does not review the same head again.
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = OwnReviewFeed::new(false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    // The mock reviewer finds something only on a node with no findings yet:
    // one from `review` makes this head's review clean.
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AddReviewFinding {
                node_id: fx.node,
                conversation_id: None,
                finding: tod_store::review::NewFinding {
                    importance: "minor".into(), impact: "low".into(), complexity: "simple".into(),
                    file: None,
                    line: None,
                    summary: "From the review before the pull request.".into(),
                    detail: None,
                    root_cause: None,
                    rule: None,
                },
            },
        )
        .unwrap();
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let reviews = openings(&fx, ProtocolKind::Review);
    assert_eq!(reviews.len(), 1, "{outcome:?}");
    assert!(reviews[0].1.contains("pr_draft"), "the reviewer is told it reviews the pull request");
    assert_eq!(feed.posts.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing to post");
    let heads = [("acme/app#42".to_string(), "abcdef1".to_string())].into();
    let gate = fx.fleet.read(|conn| crate::pr_draft_review::gate(conn, fx.node, &heads)).unwrap();
    assert!(gate.is_ok(), "{gate:?}");

    autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1, "the same head is not reviewed again");
}

/// A finished review round in `review` (before the pull request) that
/// recorded the heads it reviewed; with `finding`, one finding of it still
/// stands.
fn seed_review_phase_round(fx: &Fixture, repo_heads: serde_json::Value, finding: bool) -> Uuid {
    let id = Uuid::new_v4();
    let conversation = |command| fx.fleet.interview(ACTOR_USER, command).unwrap();
    conversation(InterviewCommand::CreateConversation {
        id,
        focus: Focus::Node(fx.node),
        protocol: ProtocolKind::Review,
        platform: None,
        model: None,
        effort: None,
    });
    conversation(InterviewCommand::SetConversationTransition {
        conversation_id: id,
        from_state: "review".into(),
        to_state: "pr".into(),
    });
    if finding {
        conversation(InterviewCommand::AddReviewFinding {
            node_id: fx.node,
            conversation_id: Some(id),
            finding: tod_store::review::NewFinding {
                importance: "minor".into(), impact: "low".into(), complexity: "simple".into(),
                file: None,
                line: None,
                summary: "Still standing.".into(),
                detail: None,
                root_cause: None,
                rule: None,
            },
        });
    }
    conversation(InterviewCommand::RecordConversationReport {
        conversation_id: id,
        body: crate::conversation::review::done_report(),
    });
    conversation(InterviewCommand::RecordConversationReport {
        conversation_id: id,
        body: serde_json::json!({ "review": "done", crate::pr_draft_review::REPO_HEADS_KEY: repo_heads }),
    });
    std::thread::sleep(Duration::from_millis(3));
    id
}

const REVIEW_COMPARE_UNAVAILABLE: &str = "resolving main: HTTP request failed: io: Connection refused";
const REVIEW_COMPARE_INCOMPLETE: &str = "GitHub API error: GitHub did not supply a patch for binary.dat";

struct OwnReviewComparisonFeed {
    draft: Arc<OwnReviewFeed>,
    error: std::sync::Mutex<Option<&'static str>>,
}

impl crate::pr_readiness::PrFeed for OwnReviewComparisonFeed {
    fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        self.draft.snapshot(pr)
    }

    fn same_change(&self, _: &tod_store::github::NodePr, base: &str, reviewed: &str, head: &str) -> Result<bool, String> {
        assert_eq!((base, reviewed, head), ("main", "old-head", "abcdef1"));
        match *self.error.lock().unwrap() {
            Some(error) => Err(error.to_string()),
            None => Ok(true),
        }
    }
}

fn own_review_comparison_fixture(error: &'static str) -> (Fixture, Arc<OwnReviewComparisonFeed>) {
    let fx = setup();
    retire_outside_criteria(&fx);
    with_pr_draft_review(&fx);
    seed_review_phase_round(&fx, serde_json::json!({ "acme/app": "old-head" }), false);
    linked_to_pr(&fx, "pr_draft");
    // Reproduce an existing draft after its phase-entry turn.
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::CreateConversation {
                id: Uuid::new_v4(),
                focus: Focus::Node(fx.node),
                protocol: ProtocolKind::Pr,
                platform: None,
                model: None,
                effort: None,
            },
        )
        .unwrap();
    let feed = Arc::new(OwnReviewComparisonFeed {
        draft: OwnReviewFeed::new(false),
        error: std::sync::Mutex::new(Some(error)),
    });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    (fx, feed)
}

#[test]
fn local_review_comparison_retries_without_resetting_attempts_on_snapshot_success() {
    let (fx, feed) = own_review_comparison_fixture(REVIEW_COMPARE_UNAVAILABLE);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let mut retry_wait_id = None;
    let max = tod_store::waits::DEFAULT_MAX_ATTEMPTS;
    for attempt in 1..max {
        let outcome = pilot.babysit(&fx.fleet, &mut agent, &mut (), true).unwrap();
        let Some(Outcome::Waiting { what, due_at_ms }) = outcome else { panic!("{outcome:?}") };
        assert!(what.contains("comparing tod's review of old-head"), "{what}");
        let wait = read_wait(&fx).expect("comparison failure is recorded");
        assert_eq!(wait.attempt, attempt);
        assert_eq!(wait.due_at, due_at_ms);
        assert_eq!(*retry_wait_id.get_or_insert(wait.id), wait.id);
    }

    let outcome = pilot.babysit(&fx.fleet, &mut agent, &mut (), true).unwrap();
    let Some(Outcome::Stopped { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.contains(REVIEW_COMPARE_UNAVAILABLE), "{reason}");
    assert!(read_wait(&fx).expect("spent retry budget stays recorded").exhausted());

    *feed.error.lock().unwrap() = None;
    let outcome = pilot.babysit(&fx.fleet, &mut agent, &mut (), true).unwrap();
    assert_eq!(outcome, None);
    assert!(read_wait(&fx).is_none());
    assert_eq!(agent.turns, 0);
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1, "only the seeded review");
}

#[test]
fn a_permanently_uncomparable_review_still_stops_without_an_agent_turn() {
    let (fx, _) = own_review_comparison_fixture(REVIEW_COMPARE_INCOMPLETE);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default())
        .babysit(&fx.fleet, &mut agent, &mut (), true)
        .unwrap();
    let Some(Outcome::Stopped { reason }) = outcome else { panic!("{outcome:?}") };
    assert!(reason.starts_with(local::FAILED_PREFIX), "{reason}");
    assert!(reason.contains(REVIEW_COMPARE_INCOMPLETE), "{reason}");
    assert!(read_wait(&fx).expect("permanent failure stays recorded").exhausted());
    assert_eq!(agent.turns, 0);
}

#[test]
fn api_wake_review_comparison_records_read_retries_without_waking_an_agent() {
    let (fx, feed) = own_review_comparison_fixture(REVIEW_COMPARE_UNAVAILABLE);
    let root = &config(&fx).data_root;
    for attempt in 1..=2 {
        let found = check_github_as(&fx.fleet, fx.node, root, "pr_draft", GithubLook::Act).unwrap();
        let GithubCheck::Unreadable(why) = found else { panic!("{found:?}") };
        assert!(why.contains("comparing tod's review of old-head"), "{why}");
        let next = look_failed_next_look(&fx.fleet, fx.node, false, &why, state::now_ms()).unwrap();
        let wait = read_wait(&fx).expect("comparison failure is recorded");
        assert_eq!(wait.attempt, attempt);
        assert_eq!(wait.due_at, next);
    }

    *feed.error.lock().unwrap() = None;
    let found = check_github_as(&fx.fleet, fx.node, root, "pr_draft", GithubLook::Act).unwrap();
    assert!(matches!(found, GithubCheck::Waiting { .. }), "{found:?}");
    assert!(read_wait(&fx).is_none());
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1, "only the seeded review");
}

/// ENG-3558: the clean round in `review` reviewed exactly the change the pull
/// request opened with, so tod's own review in `pr_draft` does not review it
/// again; the gate counts that round for the head.
#[test]
fn a_clean_review_before_the_pull_request_covers_its_first_head() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = OwnReviewFeed::new(false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    let round = seed_review_phase_round(&fx, serde_json::json!({ "acme/app": "abcdef1" }), false);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    // Only the seeded round: no review ran.
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1, "no second review of the same change: {outcome:?} {:?}", steps_of(&turn_labels(&agent)));
    let heads = [("acme/app#42".to_string(), "abcdef1".to_string())].into();
    let gate = fx.fleet.read(|conn| crate::pr_draft_review::gate(conn, fx.node, &heads)).unwrap();
    assert!(gate.is_ok(), "{gate:?}");
    assert_eq!(fx.fleet.read(|conn| crate::pr_draft_review::latest_review(conn, fx.node)).unwrap().map(|c| c.id), Some(round));
}

/// The round in `review` counts only when it came back clean and covered
/// the pull request's repository.
#[test]
fn a_review_before_the_pull_request_that_left_a_finding_or_another_repository_does_not_cover_it() {
    for (heads, finding) in [
        (serde_json::json!({ "acme/app": "abcdef1" }), true),
        (serde_json::json!({ "acme/top": "abcdef1", "acme/lib": "abcdef1" }), false),
    ] {
        let fx = setup();
        retire_outside_criteria(&fx);
        let feed = OwnReviewFeed::new(false);
        crate::pr_readiness::set_feed_override(Some(feed.clone()));
        with_pr_draft_review(&fx);
        // The mock reviewer finds nothing on a node with a finding already.
        a_finding_before_the_pull_request(&fx);
        seed_review_phase_round(&fx, heads.clone(), finding);
        linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
        let mut agent = FakeAgent::new(&fx.fleet);
        let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
        // The seeded round and the review of the head.
        assert_eq!(openings(&fx, ProtocolKind::Review).len(), 2, "{heads} {finding}: {outcome:?} {:?}", steps_of(&turn_labels(&agent)));
    }
}

#[test]
fn pr_draft_review_findings_are_posted_and_a_resolved_thread_declines_its_finding() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = OwnReviewFeed::new(true);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.review_never_clean = true;
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(feed.posts.load(std::sync::atomic::Ordering::SeqCst), 1, "{outcome:?}");
    let findings = fx.fleet.read(|conn| crate::pr_draft_review::own_findings(conn, fx.node)).unwrap();
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].pr_thread.as_deref(), Some("T_0_0"));
    assert_eq!(findings[0].status, tod_store::review::FINDING_DECLINED);
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1, "a declined finding leaves the round clean");
}


#[test]
fn a_finding_left_open_by_an_earlier_stay_is_still_owed_after_the_phase_is_rerun() {
    use crate::pr_draft_review::{Owed, own_findings, owed};
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = OwnReviewFeed::new(false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    // The babysitter reviews the agent's commits before a push, which reads the checkout.
    git_workspace(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.review_never_clean = true;
    autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let open = |fx: &Fixture| {
        fx.fleet
            .read(|conn| own_findings(conn, fx.node))
            .unwrap()
            .into_iter()
            .filter(|f| f.is_open())
            .count()
    };
    assert_eq!(open(&fx), 1, "the review's finding is open");

    // Rerun this phase: a new stay. The open finding is still the node's.
    crate::lifecycle::restart_stay(&fx.fleet, fx.node).unwrap();
    assert_eq!(open(&fx), 1, "an open finding outlives the stay that recorded it");
    let links = fx.fleet.read(|conn| tod_store::github::NodePrRepo::new(conn).read(fx.node)).unwrap();
    let settings = crate::pr_readiness::settings_for_node(&fx.fleet, fx.node, &fx.root).unwrap();
    let live = crate::pr_readiness::live_answered(feed.as_ref(), &links.prs, &settings, None).unwrap();
    let owed = fx.fleet.read(|conn| owed(conn, fx.node, &live, feed.as_ref())).unwrap();
    assert!(!matches!(owed, Owed::Clear), "the open finding is owed, not a clear review: {owed:?}");
}

/// A repository in the fixture's workspace (checks fingerprint it with git),
/// with `command` configured as a check for `phase`.
fn with_check(fx: &Fixture, phase: &str, label: &str, command: &str) -> PathBuf {
    let workspace = fx.root.join("workspace");
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![Capability::LifecycleConfig],
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::SetNodeLifecycleChecks {
            node_id: fx.node,
            checks: [(
                phase.to_string(),
                vec![tod_store::lifecycle_config::Check { label: label.into(), command: command.into(), ..Default::default() }],
            )]
            .into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    workspace
}

#[test]
fn a_failing_check_goes_to_the_fix_agent_as_a_finding_and_a_change_reruns_it() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = with_check(&fx, "review", "ok file", "test -f ok.txt || { echo 'ok.txt is missing'; exit 1; }");
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fix_writes = Some((workspace.join("ok.txt"), "fixed".into()));
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{:#?}", pilot.state().steps);
    let steps = &pilot.state().steps;
    assert_eq!(steps.iter().filter(|s| s.step == "fix_checks").count(), 1, "{steps:#?}");
    // The failure was a finding the fix agent was given, with the output.
    let findings = fx.fleet.read(|conn| Ok(tod_store::review::ReviewRepo::new(conn).list_for_node(fx.node)?)).unwrap();
    let finding = findings.iter().find(|f| f.summary == "Check `ok file` fails").expect("a finding for the check");
    assert!(finding.detail.as_deref().unwrap().contains("ok.txt is missing"), "{finding:?}");
    let fixes = openings(&fx, ProtocolKind::Fix);
    assert!(fixes.iter().any(|(_, opening)| opening.contains("Check `ok file` fails")), "the fixer is told");
    // And it passes now, on the files the fix left.
    let run = fx
        .fleet
        .read(|conn| tod_store::check_runs::CheckRunRepo::new(conn).latest(fx.node, "review", "", "test -f ok.txt || { echo 'ok.txt is missing'; exit 1; }"))
        .unwrap()
        .unwrap();
    assert_eq!(run.verdict, tod_store::check_runs::Verdict::Passed);
    // The node's activity has a round per run of the command: the failure,
    // with its output, then the pass.
    let timeline = fx.fleet.read(|conn| tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)).unwrap();
    let rounds: Vec<_> = timeline.iter().filter(|e| e.kind == tod_store::node_timeline::KIND_CHECKS).collect();
    assert_eq!(rounds.len(), 2, "{timeline:#?}");
    assert!(rounds[0].failed && rounds[0].commands()[0].output.contains("ok.txt is missing"));
    assert_eq!(rounds[0].commands()[0].name, "ok file");
    assert!(!rounds[1].failed);
    // And gate checks are there, each phase change too.
    assert!(timeline.iter().any(|e| e.kind == tod_store::node_timeline::KIND_GATE), "{timeline:#?}");
}

const OK_FILE_CHECK: &str = "test -f ok.txt || { echo 'ok.txt is missing'; exit 1; }";

fn quick_fixes_of(fx: &Fixture) -> Vec<tod_store::quick_fixes::QuickFix> {
    fx.fleet.read(|conn| tod_store::quick_fixes::list_for_node(conn, fx.node)).unwrap()
}

#[test]
fn a_quick_fix_that_makes_the_check_pass_needs_no_fix_turn() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = with_check(&fx, "review", "ok file", OK_FILE_CHECK);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.quick_fix_writes = Some((workspace.join("ok.txt"), "fixed".into()));
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{:#?}", pilot.state().steps);
    let steps = &pilot.state().steps;
    assert_eq!(steps.iter().filter(|s| s.step == "quick_fix").count(), 1, "{steps:#?}");
    assert!(steps.iter().all(|s| s.step != "fix_checks"), "{steps:#?}");
    assert!(openings(&fx, ProtocolKind::Fix).iter().all(|(_, o)| !o.contains("Check `ok file` fails")), "no Fix session for the check");
    let rows = quick_fixes_of(&fx);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].outcome, tod_store::quick_fixes::OUTCOME_SUCCEEDED);
    assert_eq!(rows[0].check_name, "ok file");
    assert!(!rows[0].head.is_empty(), "the quick fix is committed");
    // The quick fix was given the one failure, not the node's obligations.
    let opening = openings(&fx, ProtocolKind::QuickFix).into_iter().next().expect("a quick fix opening").1;
    assert!(opening.contains("ok.txt is missing"), "{opening}");
}

#[test]
fn a_quick_fix_that_passes_its_check_by_breaking_another_is_not_a_fix() {
    // Two checks that pull against each other, as a line limit and a formatter
    // do: squeezing a.txt passes `short` and fails `formatted`. The quick fix is
    // told what it broke, and when it cannot do better, Fix gets both checks in
    // the same round instead of the next round trading one for the other.
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = with_check(&fx, "review", "short", "true");
    let short = "test \"$(cat a.txt)\" != long || { echo 'a.txt is too long'; exit 1; }";
    let formatted = "test \"$(cat a.txt)\" != squeezed || { echo 'a.txt is not formatted'; exit 1; }";
    fx.fleet
        .enqueue_outline(OutlineMutation::SetNodeLifecycleChecks {
            node_id: fx.node,
            checks: [(
                "review".to_string(),
                vec![
                    tod_store::lifecycle_config::Check { label: "short".into(), command: short.into(), ..Default::default() },
                    tod_store::lifecycle_config::Check { label: "formatted".into(), command: formatted.into(), ..Default::default() },
                ],
            )]
            .into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    std::fs::write(workspace.join("a.txt"), "long").unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.quick_fix_writes = Some((workspace.join("a.txt"), "squeezed".into()));
    agent.fix_writes = Some((workspace.join("a.txt"), "split".into()));
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{:#?}", pilot.state().steps);
    let rows = quick_fixes_of(&fx);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].outcome, tod_store::quick_fixes::OUTCOME_ESCALATED, "passing `short` by breaking `formatted` is no success");
    assert!(rows[0].notes.contains("made formatted fail"), "{}", rows[0].notes);
    // The quick fix was told, in its own session, what its change broke.
    let quick = fx
        .fleet
        .read(|conn| tod_store::conversation::ConversationRepo::new(conn).latest_for_focus_with_protocol(Focus::Node(fx.node), ProtocolKind::QuickFix))
        .unwrap()
        .expect("a quick fix session");
    let turns = fx.fleet.read(|conn| tod_store::conversation::ConversationRepo::new(conn).turns(quick.id)).unwrap();
    assert!(turns.iter().any(|t| t.body.contains("made other checks of this project fail") && t.body.contains("a.txt is not formatted")), "{turns:#?}");
    // One Fix round, given both checks.
    let steps = &pilot.state().steps;
    assert_eq!(steps.iter().filter(|s| s.step == "fix_checks").count(), 1, "{steps:#?}");
    let fixes = openings(&fx, ProtocolKind::Fix);
    assert!(fixes.iter().any(|(_, o)| o.contains("Check `short` fails") && o.contains("Check `formatted` fails")), "{fixes:?}");
}

#[test]
fn the_stop_for_checks_that_do_not_converge_says_what_each_round_did() {
    let failed = tod_store::check_runs::CheckRun {
        node_id: uuid::Uuid::nil(),
        phase: "review".into(),
        dir: String::new(),
        command: "a".into(),
        label: "ratchet".into(),
        fingerprint: String::new(),
        verdict: tod_store::check_runs::Verdict::Failed,
        output: String::new(),
        ran_at: 0,
        tree_key: String::new(),
    };
    let broken = tod_store::check_runs::CheckRun { command: "b".into(), label: "ruff".into(), ..failed.clone() };
    assert_eq!(describe_check_round(&[&failed], &[]), "a quick fix made ratchet pass");
    assert_eq!(
        describe_check_round(&[&failed], &[failed.clone(), broken.clone()]),
        "the Fix agent was sent ratchet, ruff (broken by a quick fix)"
    );
    let text = NeedsHuman::ChecksNotConverging { rounds: 2, failing: vec!["ruff".into()], attempts: vec!["1: a quick fix made ratchet pass".into()] }
        .describe();
    assert!(text.contains("What each round did: 1: a quick fix made ratchet pass."), "{text}");
}

fn review_findings_of(fx: &Fixture) -> Vec<tod_store::review::ReviewFinding> {
    fx.fleet.read(|conn| tod_store::review::ReviewRepo::new(conn).list_for_node(fx.node)).unwrap()
}

/// A node in `review` whose reviewer records one finding with these scores.
fn scored_review(importance: &str, complexity: &str, quick_fix_writes: bool) -> (Fixture, FakeAgent) {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = fx.root.join("workspace");
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.review_never_clean = true;
    agent.review_scores = (importance.into(), complexity.into());
    if quick_fix_writes {
        agent.quick_fix_writes = Some((workspace.join("qf.txt"), "fixed".into()));
    }
    (fx, agent)
}

#[test]
fn a_simple_finding_goes_to_one_quick_fix_and_needs_no_fix_turn() {
    let (fx, mut agent) = scored_review("major", "simple", true);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{:#?}", pilot.state().steps);
    let rows = quick_fixes_of(&fx);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].source, tod_store::quick_fixes::SOURCE_REVIEW);
    assert_eq!(rows[0].outcome, tod_store::quick_fixes::OUTCOME_SUCCEEDED, "{rows:?}");
    assert!(openings(&fx, ProtocolKind::Fix).is_empty(), "no Fix session");
    let findings = review_findings_of(&fx);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].status, tod_store::review::FINDING_FIXED);
    assert!(findings[0].quick_fix.is_some() && !findings[0].stands(), "{findings:#?}");
}

#[test]
fn an_involved_finding_goes_to_fix_not_a_quick_fix() {
    let (fx, mut agent) = scored_review("major", "involved", false);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    // The reviewer never comes back clean, so the run ends not converging; what matters is the routing.
    assert!(matches!(outcome, Outcome::NeedsHuman { .. }), "{outcome:?}");
    assert!(quick_fixes_of(&fx).is_empty());
    assert!(openings(&fx, ProtocolKind::QuickFix).is_empty());
    assert!(!openings(&fx, ProtocolKind::Fix).is_empty());
}

#[test]
fn a_nit_that_is_not_mechanical_is_left_at_once() {
    let (fx, mut agent) = scored_review("nit", "simple", false);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{:#?}", pilot.state().steps);
    assert!(quick_fixes_of(&fx).is_empty());
    assert!(openings(&fx, ProtocolKind::Fix).is_empty());
    let findings = review_findings_of(&fx);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0].status, tod_store::review::FINDING_LEFT);
    assert!(!findings[0].stands());
}

#[test]
fn a_mechanical_nit_is_fixed_by_the_quick_fix() {
    let (fx, mut agent) = scored_review("nit", "mechanical", true);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{:#?}", pilot.state().steps);
    let rows = quick_fixes_of(&fx);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].outcome, tod_store::quick_fixes::OUTCOME_SUCCEEDED, "{rows:?}");
    assert!(openings(&fx, ProtocolKind::Fix).is_empty());
}

#[test]
fn a_failed_review_quick_fix_hands_its_findings_to_fix() {
    // The quick fix makes no commit, so it is escalated and Fix takes the finding.
    let (fx, mut agent) = scored_review("major", "simple", false);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    // The reviewer never comes back clean, so the run ends not converging; what matters is the routing.
    assert!(matches!(outcome, Outcome::NeedsHuman { .. }), "{outcome:?}");
    let rows = quick_fixes_of(&fx);
    assert!(!rows.is_empty(), "{rows:?}");
    assert!(rows.iter().all(|r| r.source == tod_store::quick_fixes::SOURCE_REVIEW), "{rows:?}");
    assert_eq!(rows[0].outcome, tod_store::quick_fixes::OUTCOME_ESCALATED);
    assert!(!openings(&fx, ProtocolKind::Fix).is_empty());
}

#[test]
fn a_quick_fix_that_fails_goes_to_fix_with_its_notes_and_is_recorded_escalated() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = with_check(&fx, "review", "ok file", OK_FILE_CHECK);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fix_writes = Some((workspace.join("ok.txt"), "fixed".into()));
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{:#?}", pilot.state().steps);
    let rows = quick_fixes_of(&fx);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].outcome, tod_store::quick_fixes::OUTCOME_ESCALATED);
    let steps = &pilot.state().steps;
    assert_eq!(steps.iter().filter(|s| s.step == "fix_checks").count(), 1, "{steps:#?}");
    let fixes = openings(&fx, ProtocolKind::Fix);
    assert!(fixes.iter().any(|(_, o)| o.contains("A quick fix") && o.contains("did not make it pass")), "{fixes:?}");
}

#[test]
fn a_check_that_skips_quick_fixes_goes_straight_to_fix() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = with_check(&fx, "review", "ok file", OK_FILE_CHECK);
    fx.fleet
        .enqueue_outline(OutlineMutation::SetNodeLifecycleChecks {
            node_id: fx.node,
            checks: [(
                "review".to_string(),
                vec![tod_store::lifecycle_config::Check {
                    label: "ok file".into(),
                    command: OK_FILE_CHECK.into(),
                    skip_quick_fix: true,
                    ..Default::default()
                }],
            )]
            .into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fix_writes = Some((workspace.join("ok.txt"), "fixed".into()));
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{:#?}", pilot.state().steps);
    assert!(quick_fixes_of(&fx).is_empty());
    assert!(openings(&fx, ProtocolKind::QuickFix).is_empty());
    assert!(!openings(&fx, ProtocolKind::Fix).is_empty());
}

#[test]
fn a_fix_that_changes_nothing_stops_the_run_instead_of_going_round() {
    let fx = setup();
    retire_outside_criteria(&fx);
    with_check(&fx, "review", "", "exit 1");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::ChecksUnfixed { failing, .. } } => {
            assert_eq!(failing, &["exit 1".to_string()], "a check with no label goes by its command");
        }
        other => panic!("{other:?} {:#?}", pilot.state().steps),
    }
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "review");
    assert!(outcome_words(&outcome).contains("changed nothing"));
}

/// A check that reads a file outside the tracked tree (as an ignored file or
/// the environment is), so the repair never changes the files' fingerprint.
fn env_check(fx: &Fixture) -> PathBuf {
    let flag = fx.root.join("env-flag");
    with_check(fx, "review", "env", &format!("test -f '{}' || {{ echo 'env flag is missing'; exit 1; }}", flag.display()));
    flag
}

#[test]
fn a_fix_that_changed_no_tracked_file_but_cured_the_check_is_progress() {
    // Gap 213: the Fix agent repaired the environment (nothing tracked
    // changed), so the failing check's fingerprint was the same and the round
    // stopped as "changed nothing" without running the check again.
    let fx = setup();
    retire_outside_criteria(&fx);
    let flag = env_check(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fix_writes = Some((flag, "ok".into()));
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{outcome:?} {:#?}", pilot.state().steps);
}

#[test]
fn a_run_resumed_after_checks_unfixed_runs_the_failed_check_again() {
    // Gap 213: the files the check failed on went away on their own; the
    // resume served the stored failure (same fingerprint) and stopped again.
    let fx = setup();
    retire_outside_criteria(&fx);
    let flag = env_check(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    let first = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(first, Outcome::NeedsHuman { reason: NeedsHuman::ChecksUnfixed { .. } }), "{first:?}");
    std::fs::write(&flag, "ok").unwrap();
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{outcome:?} {:#?}", pilot.state().steps);
}

#[test]
fn check_now_runs_a_failed_check_again_instead_of_serving_its_stored_failure() {
    // Gap 213: Check now returned the old failed output twice, byte for byte.
    let fx = setup();
    retire_outside_criteria(&fx);
    let flag = env_check(&fx);
    crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "review").unwrap();
    let first = crate::lifecycle::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    let outcome = |found: &crate::lifecycle::CheckNow| {
        found.gate.criteria.iter().find(|c| c.criterion.slug == "check.env").map(|c| c.outcome.to_string()).unwrap()
    };
    assert_eq!(outcome(&first), "fail", "{first:?}");
    std::fs::write(&flag, "ok").unwrap();
    let second = crate::lifecycle::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert_eq!(outcome(&second), "pass", "{second:?}");
}

#[test]
fn a_fix_that_could_not_start_is_not_a_fix_that_changed_nothing() {
    // Gap 109: the quick fix and Fix agents failed to start (no agent in the
    // container). The failing checks must not count as sent: the next run
    // sends them again, and a working agent fixes them.
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = with_check(&fx, "review", "ok file", OK_FILE_CHECK);
    let mut broken = FakeAgent::new(&fx.fleet);
    broken.fail_turns = Some("No Claude ACP agent in dev container `c`".into());
    let first = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut broken).unwrap();
    assert!(!matches!(first, Outcome::NeedsHuman { reason: NeedsHuman::ChecksUnfixed { .. } }), "{first:?}");
    let mut pilot = autopilot(&fx, Budget::default());
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fix_writes = Some((workspace.join("ok.txt"), "fixed".into()));
    agent.quick_fix_writes = Some((workspace.join("ok.txt"), "fixed".into()));
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{outcome:?} {:#?}", pilot.state().steps);
}

#[test]
fn checks_saved_as_sent_before_any_agent_ran_are_sent_again_not_stopped_on_old_words() {
    // Gap 111: a run saved by a build older than gap 109 holds the failing
    // checks as sent although the quick fix only ever errored (no agent in the
    // container). Resumed, the new build stopped at once as "changed nothing",
    // quoting that old error, with no agent started.
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = with_check(&fx, "review", "ok file", OK_FILE_CHECK);
    let mut broken = FakeAgent::new(&fx.fleet);
    broken.fail_turns = Some("No Claude ACP agent in dev container `c`".into());
    autopilot(&fx, Budget::default()).run(&fx.fleet, &mut broken).unwrap();
    let round = crate::checks::run_stale_notifying(&fx.fleet, fx.node, "review", &mut |_| {}).unwrap();
    let mut saved = AutopilotState::load(&fx.root, fx.node).unwrap();
    saved.loops.checks_sent = Some(round.fingerprint.clone());
    saved.loops.check_rounds = 1;
    saved.outcome = None;
    saved.save(&fx.root, fx.node).unwrap();
    let mut pilot = autopilot(&fx, Budget::default());
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fix_writes = Some((workspace.join("ok.txt"), "fixed".into()));
    agent.quick_fix_writes = Some((workspace.join("ok.txt"), "fixed".into()));
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done, "{outcome:?} {:#?}", pilot.state().steps);
}

#[test]
fn the_unfixed_stop_says_what_the_agent_said() {
    let said = "ruff is not installed in this container".to_string();
    let words = NeedsHuman::ChecksUnfixed { failing: vec!["lint".into()], said }.describe();
    assert!(words.contains("What it said last: ruff is not installed in this container"), "{words}");
    let words = NeedsHuman::ChecksUnfixed { failing: vec!["lint".into()], said: String::new() }.describe();
    assert!(words.contains("It said nothing"), "{words}");
}

#[test]
fn a_check_killed_for_memory_stops_the_run_for_the_user_and_never_reaches_the_fix_agent() {
    let fx = setup();
    retire_outside_criteria(&fx);
    with_check(&fx, "review", "tsc", "echo compiling; kill -9 $$");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::CheckBroken { check, why } } => {
            assert_eq!(check, "tsc");
            assert!(why.starts_with("Killed for memory (SIGKILL"), "{why}");
        }
        other => panic!("{other:?} {:#?}", pilot.state().steps),
    }
    // No finding, no fix turn.
    let findings = fx.fleet.read(|conn| Ok(tod_store::review::ReviewRepo::new(conn).list_for_node(fx.node)?)).unwrap();
    assert!(findings.iter().all(|f| !f.summary.contains("tsc")), "{findings:?}");
    assert!(openings(&fx, ProtocolKind::Fix).is_empty());
    // The words open with the decision, then why, then the end of the output.
    let words = outcome_words(&outcome);
    assert!(
        words.starts_with("Lower the heap of check `tsc`, scope it, or remove it: it was killed for lack of memory, not because the code failed.\n\n"),
        "{words}"
    );
    assert!(words.contains("Killed for memory (SIGKILL")
            && words.contains("Command: `echo compiling; kill -9 $$`.")
            && words.contains("Last of its output:\ncompiling"), "{words}");
    // Run again: the stored kill is not the answer, the check runs once more.
    let again = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut FakeAgent::new(&fx.fleet)).unwrap();
    assert!(matches!(again, Outcome::NeedsHuman { reason: NeedsHuman::CheckBroken { .. } }));
    let timeline = fx.fleet.read(|conn| tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)).unwrap();
    let rounds = timeline.iter().filter(|e| e.kind == tod_store::node_timeline::KIND_CHECKS).count();
    assert_eq!(rounds, 2, "{timeline:#?}");
}

/// `with_check` with a setup command on the check (gap 62).
fn with_check_setup(fx: &Fixture, phase: &str, label: &str, command: &str, setup: &str) {
    with_check(fx, phase, label, command);
    fx.fleet
        .enqueue_outline(OutlineMutation::SetNodeLifecycleChecks {
            node_id: fx.node,
            checks: [(
                phase.to_string(),
                vec![tod_store::lifecycle_config::Check {
                    label: label.into(),
                    command: command.into(),
                    setup: setup.into(),
                    ..Default::default()
                }],
            )]
            .into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
}

#[test]
fn identical_setup_text_in_two_directories_runs_in_each() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = fx.root.join("workspace");
    with_check(&fx, "review", "a", "true");
    for d in ["a", "b"] {
        std::fs::create_dir_all(workspace.join(d)).unwrap();
        std::fs::write(workspace.join(d).join("x"), "changed").unwrap();
    }
    let check = |label: &str, dir: &str| tod_store::lifecycle_config::Check {
        label: label.into(),
        command: "true".into(),
        dir: dir.into(),
        setup: "echo run >> setup-runs".into(),
        ..Default::default()
    };
    fx.fleet
        .enqueue_outline(OutlineMutation::SetNodeLifecycleChecks {
            node_id: fx.node,
            checks: [("review".to_string(), vec![check("in a", "a"), check("in b", "b")])].into(),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let round = crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap();
    assert!(round.clear(), "{round:?}");
    for d in ["a", "b"] {
        assert_eq!(std::fs::read_to_string(workspace.join(d).join("setup-runs")).unwrap().lines().count(), 1, "{d}");
    }
}

#[test]
fn a_checks_setup_runs_once_per_worktree_before_the_check_and_a_failed_one_stops_it() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = fx.root.join("workspace");
    // The check can only pass once the setup has made `ready`.
    with_check_setup(&fx, "review", "needs deps", "test -f ready", "echo run >> setup-runs; touch ready");
    let round = crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap();
    assert!(round.clear(), "{round:?}");
    // New files make the check stale; its setup is recorded, so it does not run again.
    std::fs::write(workspace.join("edit.txt"), "changed").unwrap();
    let again = crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap();
    assert!(again.clear(), "{again:?}");
    assert_eq!(std::fs::read_to_string(workspace.join("setup-runs")).unwrap().lines().count(), 1);

    // A worktree recreated at the same path is a new instance: it runs the setup again.
    std::fs::remove_dir_all(workspace.join(".git")).unwrap();
    git_in(&workspace, &["init", "-q"]);
    git_in(&workspace, &["commit", "-q", "--allow-empty", "-m", "new worktree"]);
    std::fs::remove_file(workspace.join("ready")).unwrap();
    let recreated = crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap();
    assert!(recreated.clear(), "{recreated:?}");
    assert_eq!(std::fs::read_to_string(workspace.join("setup-runs")).unwrap().lines().count(), 2);

    // A setup that fails is the check's stop: the check is not run, nothing falls back.
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = fx.root.join("workspace");
    with_check_setup(&fx, "review", "needs deps", "touch check-ran", "echo no network; exit 1");
    let round = crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap();
    let run = &round.runs[0];
    assert_eq!(run.verdict, tod_store::check_runs::Verdict::Broken, "{run:?}");
    assert!(run.output.contains("setup `echo no network; exit 1`") && run.output.contains("no network"), "{}", run.output);
    assert!(!workspace.join("check-ran").exists());
    // And the next look runs the setup again rather than reusing the failure.
    std::fs::write(workspace.join("ok.sh"), "").unwrap();
    let again = crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap();
    assert_eq!(again.runs[0].verdict, tod_store::check_runs::Verdict::Broken);
}

#[test]
fn a_recorded_timeout_is_not_the_answer_for_unchanged_files_a_retry_reruns_it() {
    let fx = setup();
    retire_outside_criteria(&fx);
    with_check(&fx, "review", "slow", "exit 0");
    // The check passes once; then its stored result is replaced by a timeout
    // on the same fingerprint, as a ten-minute stop leaves it (gap 60).
    let round = crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap();
    let mut run = round.runs[0].clone();
    run.verdict = tod_store::check_runs::Verdict::Broken;
    run.output = "the command did not finish in 10 minutes and was stopped".into();
    fx.fleet.enqueue(tod_store::fleet::FleetMutation::RecordCheckRun(Box::new(run))).unwrap();
    fx.fleet.writer().flush().unwrap();
    // The gate criteria say it is a recorded result, and when.
    let criteria = fx.fleet.read(|conn| crate::checks::gate_criteria(conn, fx.node, "review", "pr")).unwrap();
    assert!(criteria[0].detail.contains("recorded result") && criteria[0].detail.contains("UTC"), "{:?}", criteria[0].detail);
    // The next look runs it again (unchanged files) and it passes: no stop.
    let again = crate::checks::run_stale(&fx.fleet, fx.node, "review").unwrap();
    assert!(again.clear(), "{again:?}");
}

#[test]
fn checks_in_a_phase_are_part_of_its_gate() {
    let fx = setup();
    retire_outside_criteria(&fx);
    with_check(&fx, "proposed", "never passes", "exit 2");
    let gate = crate::phase::settle_gate(&fx.fleet, fx.node, "task/{slug}").unwrap();
    let failing: Vec<_> = gate.failing().map(|c| (c.criterion.label.clone(), c.detail.clone())).collect();
    assert!(failing.iter().any(|(label, detail)| label == "Check: never passes" && detail.starts_with("failed")), "{failing:?}");
    assert!(!gate.clear());
}

/// `git args…` in `dir`, which must succeed; its trimmed stdout.
fn git_in(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Makes the fixture's workspace a checkout of the node's branch `task`,
/// one commit ahead of its base `main` (as `origin/main`), and returns it.
fn git_workspace(fx: &Fixture) -> PathBuf {
    let dir = fx.root.join("workspace");
    git_in(&dir, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "fn a() {}\n").unwrap();
    git_in(&dir, &["add", "-A"]);
    git_in(&dir, &["commit", "-q", "-m", "base"]);
    git_in(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git_in(&dir, &["checkout", "-q", "-b", "task"]);
    std::fs::write(dir.join("src/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    git_in(&dir, &["commit", "-q", "-am", "the change"]);
    dir
}

/// A draft pull request on the workspace's branch: its head is what was last
/// pushed ([`Self::push`]), it has the open review threads in `threads`, and
/// what tod's own review posts becomes open threads. With `cached`, it is
/// read through `pr_readiness`'s snapshot cache, as GitHub is.
struct BranchFeed {
    pushed: std::sync::Mutex<String>,
    threads: std::sync::Mutex<Vec<tod_store::github::ReviewThread>>,
    posts: std::sync::atomic::AtomicUsize,
    cached: bool,
    /// Checks failing on the pull request (with the same head, whatever it is).
    failing: std::sync::Mutex<Vec<String>>,
}

impl BranchFeed {
    fn new(dir: &std::path::Path, threads: Vec<tod_store::github::ReviewThread>, cached: bool) -> Arc<Self> {
        Arc::new(Self {
            pushed: std::sync::Mutex::new(git_in(dir, &["rev-parse", "HEAD"])),
            threads: std::sync::Mutex::new(threads),
            posts: Default::default(),
            cached,
            failing: Default::default(),
        })
    }

    /// The agent pushed the checkout and answered every thread.
    fn push(&self, dir: &std::path::Path) {
        *self.pushed.lock().unwrap() = git_in(dir, &["rev-parse", "HEAD"]);
        for thread in self.threads.lock().unwrap().iter_mut() {
            thread.resolved = true;
        }
    }

    fn read(&self) -> tod_store::github::PrSnapshot {
        use tod_store::github::{PrSnapshot, PrStatus};
        PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some("blocked".into()),
                behind_by: Some(0),
                checks: Some(if self.failing.lock().unwrap().is_empty() { "success" } else { "failure" }.into()),
                failing_checks: self.failing.lock().unwrap().clone(),
                head_sha: Some(self.pushed.lock().unwrap().clone()),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                draft: true,
                open: true,
                base_ref: Some("main".into()),
                ..Default::default()
            },
            threads: self.threads.lock().unwrap().clone(),
            comments: vec![],
            reviews: vec![],
        }
    }
}

impl crate::pr_readiness::PrFeed for BranchFeed {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        if self.cached {
            crate::pr_readiness::cached_snapshot_with(pr, || Ok::<_, String>(self.read()))
        } else {
            Ok(self.read())
        }
    }

    fn threads(&self, _: &tod_store::github::NodePr) -> Result<Vec<tod_store::github::ReviewThread>, String> {
        Ok(self.threads.lock().unwrap().clone())
    }

    fn changed_files(&self, _: &tod_store::github::NodePr) -> Result<Vec<tod_store::github::PrFile>, String> {
        Ok(vec![tod_store::github::PrFile {
            filename: "src/lib.rs".into(),
            patch: Some("@@ -1,1 +1,2 @@\n fn a() {}\n+fn b() {}".into()),
        }])
    }

    fn post_review(&self, _: &tod_store::github::NodePr, post: &crate::pr_readiness::ReviewPost) -> Result<(), String> {
        self.posts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut threads = self.threads.lock().unwrap();
        let before = threads.len();
        for (i, line) in post.lines.iter().enumerate() {
            threads.push(review_thread(&format!("T_{before}_{i}"), &line.path, line.line, &line.body));
        }
        for (i, (path, body)) in post.files.iter().enumerate() {
            threads.push(review_thread(&format!("F_{before}_{i}"), path, 1, body));
        }
        Ok(())
    }
}

fn review_thread(id: &str, path: &str, line: i64, body: &str) -> tod_store::github::ReviewThread {
    tod_store::github::ReviewThread {
        id: id.into(),
        resolved: false,
        outdated: false,
        path: Some(path.into()),
        line: Some(line),
        comments: vec![tod_store::github::ThreadComment {
            author_kind: None,
            id: 1,
            author: Some("someone".into()),
            body: body.into(),
            created_at: "2020-01-02T00:00:00Z".into(),
            diff_hunk: None,
        }],
    }
}

/// What the pull request agent's change turn and push turn are told.
const CHANGE_TURN: &str = "do not push, and do not answer any thread yet";
const PUSH_TURN: &str = "Now push the branch";

/// The node turns the agent was sent, as `pr:change`, `pr:push`, `pr`,
/// `review`, `fix`, ….
fn turn_labels(agent: &FakeAgent) -> Vec<String> {
    agent
        .log
        .lock()
        .unwrap()
        .iter()
        .map(|(kind, sent)| match kind {
            ProtocolKind::Pr if sent.contains(CHANGE_TURN) => "pr:change".to_string(),
            ProtocolKind::Pr if sent.contains(PUSH_TURN) => "pr:push".to_string(),
            other => other.as_str().to_string(),
        })
        .collect()
}

/// The labels without a turn repeating the one before it (a conversation's
/// continuations).
fn steps_of(labels: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for label in labels {
        if out.last() != Some(label) {
            out.push(label.clone());
        }
    }
    out
}

/// The agent's change turn runs `change` in the checkout; its push turn
/// pushes it and answers the threads.
fn branch_agent(fx: &Fixture, dir: &std::path::Path, feed: &Arc<BranchFeed>, change: fn(&std::path::Path)) -> FakeAgent {
    let mut agent = FakeAgent::new(&fx.fleet);
    let (dir, feed) = (dir.to_path_buf(), feed.clone());
    agent.pr_hook = Some(Arc::new(move |sent: &str| {
        if sent.contains(CHANGE_TURN) {
            change(&dir);
        } else if sent.contains(PUSH_TURN) {
            feed.push(&dir);
        }
    }));
    agent
}

/// A change to the branch's own lines, committed.
fn edit_and_commit(dir: &std::path::Path) {
    std::fs::write(dir.join("src/lib.rs"), "fn a() {}\nfn b() { /* fixed */ }\n").unwrap();
    git_in(dir, &["commit", "-q", "-am", "answer the feedback"]);
}

#[test]
fn pr_draft_feedback_is_reviewed_and_fixed_before_it_is_pushed() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    let feed = BranchFeed::new(&dir, vec![review_thread("PRRT_1", "src/lib.rs", 2, "Rename b.")], false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = branch_agent(&fx, &dir, &feed, edit_and_commit);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let steps = steps_of(&turn_labels(&agent));
    // The stay's opening turn, then the change, tod's review (which finds
    // something), the fix, the review that comes back clean, and only then
    // the push and the answers. Nothing is reviewed after the push.
    assert_eq!(steps, ["pr", "pr:change", "guidance", "review", "fix", "review", "pr:push"], "{outcome:?}");
    assert_eq!(feed.posts.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing is posted on the pull request");
    // The clean review recorded the head that was pushed.
    let head = git_in(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(*feed.pushed.lock().unwrap(), head);
    let heads = [("acme/app#42".to_string(), head)].into();
    let gate = fx.fleet.read(|conn| crate::pr_draft_review::gate(conn, fx.node, &heads)).unwrap();
    assert!(gate.is_ok(), "{gate:?}");
    let live = crate::pr_readiness::live_answered(
        feed.as_ref(),
        &fx.fleet.read(|conn| tod_store::github::NodePrRepo::new(conn).read(fx.node)).unwrap().prs,
        &Default::default(),
        None,
    )
    .unwrap();
    let owed = fx.fleet.read(|conn| crate::pr_draft_review::owed(conn, fx.node, &live, feed.as_ref())).unwrap();
    assert_eq!(owed, crate::pr_draft_review::Owed::Clear);
    assert!(fx.fleet.read(|conn| Ok(tod_store::review::ReviewRepo::new(conn).list_for_node(fx.node)?)).unwrap().iter().all(|f| !f.is_open()));
    assert!(Autopilot::new(config(&fx), fx.node, Budget::default()).unwrap().state().pr_change.is_none());
}

/// The pull request's heads recorded on the node (`tod_store::pr_pushes`), as
/// `(verdict, protocol)`.
fn pr_pushes(fx: &Fixture) -> Vec<(String, Option<String>)> {
    fx.fleet
        .read(|conn| Ok(tod_store::pr_pushes::PrPushRepo::new(conn).list_for_node(fx.node)?))
        .unwrap()
        .into_iter()
        .map(|p| (p.verdict, p.protocol))
        .collect()
}

/// The titles of the failed notes in the node's Activity.
fn failed_notes(fx: &Fixture) -> Vec<String> {
    fx.fleet
        .read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?))
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == tod_store::node_timeline::KIND_NOTE && e.failed)
        .map(|e| e.title)
        .collect()
}

/// Section 8 of `doc/lifecycle/find-it-first.md`: tod's push after a clean
/// review is accounted for, never a process failure.
#[test]
fn a_head_tod_pushed_after_a_clean_review_is_not_flagged() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    let feed = BranchFeed::new(&dir, vec![review_thread("PRRT_1", "src/lib.rs", 2, "Rename b.")], false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = branch_agent(&fx, &dir, &feed, edit_and_commit);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(
        steps_of(&turn_labels(&agent)),
        ["pr", "pr:change", "guidance", "review", "fix", "review", "pr:push"],
        "{outcome:?}"
    );
    let pushes = pr_pushes(&fx);
    assert_eq!(pushes.first().map(|p| p.0.as_str()), Some("baseline"), "{pushes:?}");
    assert!(
        pushes.iter().any(|(verdict, protocol)| verdict == "pushed_by_tod" && protocol.as_deref() == Some("pr")),
        "the push turn's head is tod's own: {pushes:?}"
    );
    assert!(pushes.iter().all(|(verdict, _)| verdict != "unreviewed"), "{pushes:?}");
    assert!(failed_notes(&fx).is_empty(), "{:?}", failed_notes(&fx));
}

/// A push nothing reviewed (here the agent's opening turn pushes a change and
/// a person comments on it) is recorded around the turn it appeared in, shown
/// as a failed note in the Activity, and reviewed at once: before the
/// person's feedback is worked on.
#[test]
fn an_unexpected_head_is_recorded_and_reviewed_at_once() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    let feed = BranchFeed::new(&dir, Vec::new(), false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let pushed_once = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (hook_dir, hook_feed) = (dir.clone(), feed.clone());
    agent.pr_hook = Some(Arc::new(move |sent: &str| {
        if sent.contains(CHANGE_TURN) {
            let n = changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::write(hook_dir.join("src/lib.rs"), format!("fn a() {{}}\nfn b() {{ /* {n} */ }}\nfn c() {{}}\n")).unwrap();
            git_in(&hook_dir, &["commit", "-q", "-am", "answer the feedback"]);
        } else if sent.contains(PUSH_TURN) {
            hook_feed.push(&hook_dir);
        } else if !pushed_once.swap(true, std::sync::atomic::Ordering::SeqCst) {
            // The opening turn pushes a change of its own, unreviewed, and a
            // person comments on it.
            std::fs::write(hook_dir.join("src/lib.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
            git_in(&hook_dir, &["commit", "-q", "-am", "an unreviewed change"]);
            hook_feed.push(&hook_dir);
            // Written after the turn ended, so not one it answered.
            let mut thread = review_thread("PRRT_9", "src/lib.rs", 3, "Why c?");
            thread.comments[0].created_at = "2999-01-01T00:00:00Z".into();
            hook_feed.threads.lock().unwrap().push(thread);
        }
    }));
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let steps = steps_of(&turn_labels(&agent));
    assert_eq!(
        steps.get(..3),
        Some(&["pr".to_string(), "guidance".to_string(), "review".to_string()][..]),
        "reviewed at once, before the feedback: {steps:?} {outcome:?}"
    );
    let unreviewed = fx
        .fleet
        .read(|conn| Ok(tod_store::pr_pushes::PrPushRepo::new(conn).unreviewed(fx.node)?))
        .unwrap();
    assert_eq!(unreviewed.len(), 1, "{:?}", pr_pushes(&fx));
    let push = &unreviewed[0];
    assert_eq!(push.pr, "acme/app#42");
    assert_eq!(push.protocol.as_deref(), Some("pr"), "it appeared around the opening turn");
    assert!(push.conversation_id.is_some());
    assert_eq!(failed_notes(&fx), ["Unreviewed push to acme/app#42"]);
    // tod's own review recorded the head that was pushed without it.
    let reviewed = fx
        .fleet
        .read(|conn| {
            let mut heads = Vec::new();
            for review in crate::pr_draft_review::reviews_since(conn, fx.node, 0)? {
                heads.extend(crate::pr_draft_review::reviewed_heads(conn, review.id)?.unwrap_or_default().into_values());
            }
            Ok(heads)
        })
        .unwrap();
    assert!(reviewed.contains(&push.head), "{reviewed:?} lacks {}", push.head);
}

/// Commits a conversation the user directs made on the branch, and did not
/// push, are reviewed (Review, Fix, Review) before the pull request agent
/// pushes them; the conversation is told so when it ends.
#[test]
fn a_conversation_commit_on_a_pr_branch_is_reviewed_before_it_is_pushed() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    let feed = BranchFeed::new(&dir, Vec::new(), false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    // The conversation commits and stops; the pull request does not move.
    let before = feed.pushed.lock().unwrap().clone();
    edit_and_commit(&dir);
    let notices =
        crate::pr_pushes::after_conversation(&fx.fleet, &fx.root, uuid::Uuid::new_v4(), ProtocolKind::Chat, fx.node)
            .unwrap();
    assert!(
        notices
            .iter()
            .any(|n| matches!(n, crate::conversation::protocol::RunNotice::Warning(w) if w.contains("tod reviews them"))),
        "{notices:?}"
    );
    assert_eq!(*feed.pushed.lock().unwrap(), before, "nothing reached the pull request");
    let mut agent = branch_agent(&fx, &dir, &feed, edit_and_commit);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let steps = steps_of(&turn_labels(&agent));
    assert_eq!(steps, ["pr", "guidance", "review", "fix", "review", "pr:push"], "{outcome:?}");
    let head = git_in(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(*feed.pushed.lock().unwrap(), head, "pushed once the review was clean");
    assert!(pr_pushes(&fx).iter().all(|(verdict, _)| verdict != "unreviewed"), "{:?}", pr_pushes(&fx));
    assert!(Autopilot::new(config(&fx), fx.node, Budget::default()).unwrap().state().pr_change.is_none());
}

/// A pending question about one check (gap 76) must not stop a draft whose
/// agent just made a change for the feedback: tod's own review follows it.
#[test]
fn a_pending_question_about_one_check_does_not_stop_the_review_after_the_agents_change() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    let feed = BranchFeed::new(&dir, vec![review_thread("PRRT_1", "src/lib.rs", 2, "Rename b.")], false);
    *feed.failing.lock().unwrap() = vec!["pyright".to_string()];
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let head = git_in(&dir, &["rev-parse", "HEAD"]);
    let claim = crate::check_unrelated::Claim {
        pr: "acme/app#42".into(),
        pr_url: "https://github.com/acme/app/pull/42".into(),
        check: "pyright".into(),
        head,
        signature: String::new(),
        reason: "main fails pyright the same way".into(),
        raised: crate::check_unrelated::Raised::Agent,
    };
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AskDecision {
                node_id: fx.node,
                conversation_id: None,
                protocol: Some(crate::check_unrelated::PROTOCOL.to_string()),
                decision: crate::check_unrelated::new_decision(&claim),
            },
        )
        .unwrap();
    fn change_once(dir: &std::path::Path) {
        if git_in(dir, &["log", "--format=%s"]).contains("answer the feedback") {
            return;
        }
        edit_and_commit(dir);
    }
    let mut agent = branch_agent(&fx, &dir, &feed, change_once);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let steps = steps_of(&turn_labels(&agent));
    assert!(
        steps.starts_with(&["pr".to_string(), "pr:change".to_string(), "guidance".to_string(), "review".to_string()]),
        "{steps:?} / {outcome:?}"
    );
    assert_eq!(unrelated_decisions(&fx).iter().filter(|d| d.status == "pending").count(), 1, "the question stands");
}

#[test]
fn a_merge_of_the_base_alone_is_pushed_without_a_review() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    // The mock reviewer finds something only on a node with no findings yet:
    // with one already there, the review after the push is clean.
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AddReviewFinding {
                node_id: fx.node,
                conversation_id: None,
                finding: tod_store::review::NewFinding {
                    importance: "minor".into(), impact: "low".into(), complexity: "simple".into(),
                    file: None,
                    line: None,
                    summary: "From the review before the pull request.".into(),
                    detail: None,
                    root_cause: None,
                    rule: None,
                },
            },
        )
        .unwrap();
    let feed = BranchFeed::new(&dir, vec![review_thread("PRRT_1", "src/lib.rs", 2, "Merge main in.")], false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    // The base moved on (a new file, and a line ahead of the branch's own
    // change), and the agent only merges it in.
    fn merge_base_in(dir: &std::path::Path) {
        git_in(dir, &["checkout", "-q", "-b", "upstream", "origin/main"]);
        std::fs::write(dir.join("src/lib.rs"), "// header\nfn a() {}\n").unwrap();
        std::fs::write(dir.join("other.txt"), "upstream\n").unwrap();
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", "upstream work"]);
        git_in(dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git_in(dir, &["checkout", "-q", "task"]);
        git_in(dir, &["merge", "-q", "--no-edit", "origin/main"]);
    }
    let mut agent = branch_agent(&fx, &dir, &feed, merge_base_in);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let steps = steps_of(&turn_labels(&agent));
    let change = steps.iter().position(|s| s == "pr:change").unwrap_or_else(|| panic!("{steps:?} {outcome:?}"));
    assert_eq!(steps.get(change + 1).map(String::as_str), Some("pr:push"), "{steps:?}");
    let push = agent.log.lock().unwrap().iter().find(|(_, sent)| sent.contains(PUSH_TURN)).unwrap().1.clone();
    assert!(push.contains("nothing for tod to review"), "{push}");
    assert!(git_in(&dir, &["log", "--oneline"]).contains("Merge"), "the merge is on the branch");
}

#[test]
fn a_review_of_the_change_that_never_comes_back_clean_stops_before_the_push() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    let feed = BranchFeed::new(&dir, vec![review_thread("PRRT_1", "src/lib.rs", 2, "Rename b.")], false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = branch_agent(&fx, &dir, &feed, edit_and_commit);
    agent.review_never_clean = true;
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let limit = tod_store::settings::DEFAULT_REVIEW_ROUND_LIMIT;
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { rounds, standing } } => {
            assert_eq!(*rounds, limit);
            assert!(standing.iter().any(|s| s.contains("Another defect.")), "{standing:?}");
        }
        other => panic!("{other:?}"),
    }
    let steps = steps_of(&turn_labels(&agent));
    assert!(!steps.iter().any(|s| s == "pr:push"), "nothing is pushed: {steps:?}");
    assert_eq!(steps.iter().filter(|s| *s == "review").count() as u32, limit, "{steps:?}");
    assert_eq!(feed.posts.load(std::sync::atomic::Ordering::SeqCst), 0);
    // The run stopped in the middle of the round: the next one goes on with
    // the review rather than asking for the change again.
    let saved = Autopilot::new(config(&fx), fx.node, Budget::default()).unwrap().state().pr_change.clone();
    assert!(saved.is_some_and(|c| c.changed && c.made_at_ms.is_some()));
}

#[test]
fn findings_just_posted_are_read_back_as_threads_not_sent_by_name() {
    // GitHub is read through the snapshot cache. tod's review of the pushed
    // head finds something and posts it; the next read, a moment later, must
    // show the new thread (work for the agent's change turn), not a cached
    // pull request without it, which would send the finding by name.
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    let feed = BranchFeed::new(&dir, Vec::new(), true);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = branch_agent(&fx, &dir, &feed, edit_and_commit);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(feed.posts.load(std::sync::atomic::Ordering::SeqCst), 1, "{outcome:?}");
    let log = agent.log.lock().unwrap().clone();
    assert!(
        !log.iter().any(|(_, sent)| sent.contains("findings to answer")),
        "the posted finding was sent by name: {:?}",
        steps_of(&turn_labels(&agent))
    );
    let steps = steps_of(&turn_labels(&agent));
    assert_eq!(steps, ["pr", "guidance", "review", "pr:change", "review", "pr:push"], "{outcome:?}");
}

/// Like [`OwnReviewFeed`], but the pull request's head moves on every read
/// until `moves` reads have passed: a review is owed again each time.
struct MovingHeadFeed {
    inner: Arc<OwnReviewFeed>,
    reads: std::sync::atomic::AtomicUsize,
    moves: usize,
    /// Every move only merges the base in: the change is the same.
    merge_only: bool,
}

impl crate::pr_readiness::PrFeed for MovingHeadFeed {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn same_change(&self, _: &tod_store::github::NodePr, _: &str, _: &str, _: &str) -> Result<bool, String> {
        Ok(self.merge_only)
    }

    fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        let n = self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst).min(self.moves);
        let mut snapshot = self.inner.snapshot(pr)?;
        snapshot.status.head_sha = Some(format!("head{n:04}"));
        Ok(snapshot)
    }

    fn changed_files(&self, pr: &tod_store::github::NodePr) -> Result<Vec<tod_store::github::PrFile>, String> {
        self.inner.changed_files(pr)
    }

    fn post_review(&self, pr: &tod_store::github::NodePr, post: &crate::pr_readiness::ReviewPost) -> Result<(), String> {
        // The inner feed checks the commit id against its fixed head.
        let post = crate::pr_readiness::ReviewPost { commit_id: "abcdef1".into(), ..post.clone() };
        self.inner.post_review(pr, &post)
    }
}

fn a_finding_before_the_pull_request(fx: &Fixture) {
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AddReviewFinding {
                node_id: fx.node,
                conversation_id: None,
                finding: tod_store::review::NewFinding {
                    importance: "minor".into(), impact: "low".into(), complexity: "simple".into(),
                    file: None,
                    line: None,
                    summary: "From the review before the pull request.".into(),
                    detail: None,
                    root_cause: None,
                    rule: None,
                },
            },
        )
        .unwrap();
}

#[test]
fn clean_reviews_of_new_heads_never_count_toward_the_round_limit() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = Arc::new(MovingHeadFeed {
        inner: OwnReviewFeed::new(false),
        reads: Default::default(),
        moves: 8 * REVIEW_ROUND_LIMIT as usize,
        merge_only: false,
    });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    // One finding from before makes every review of the mock reviewer clean.
    a_finding_before_the_pull_request(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let reviews = openings(&fx, ProtocolKind::Review).len();
    assert!(reviews > REVIEW_ROUND_LIMIT as usize, "{reviews} reviews, {outcome:?}");
    assert!(!matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { .. } }), "{outcome:?}");
    assert_eq!(fx.fleet.read(|conn| crate::pr_draft_review::unconverged_rounds(conn, fx.node)).unwrap(), 0);
}

/// A finished review of `pr_draft` that recorded nothing.
fn seed_clean_review(fx: &Fixture) {
    let id = Uuid::new_v4();
    let conversation = |command| fx.fleet.interview(ACTOR_USER, command).unwrap();
    conversation(InterviewCommand::CreateConversation {
        id,
        focus: Focus::Node(fx.node),
        protocol: ProtocolKind::Review,
        platform: None,
        model: None,
        effort: None,
    });
    conversation(InterviewCommand::SetConversationTransition {
        conversation_id: id,
        from_state: "pr_draft".into(),
        to_state: "pr_review".into(),
    });
    conversation(InterviewCommand::RecordConversationReport {
        conversation_id: id,
        body: crate::conversation::review::done_report(),
    });
    std::thread::sleep(Duration::from_millis(3));
}

/// Seen live: a node stopped at "10 rounds" of reviewing one change when the
/// latest review was clean and the one before had a single fixed finding.
#[test]
fn clean_reviews_of_a_change_do_not_count_toward_its_round_limit() {
    let fx = setup();
    retire_outside_criteria(&fx);
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let made_at = chrono::Utc::now().timestamp_millis();
    std::thread::sleep(Duration::from_millis(3));
    for _ in 0..2 * REVIEW_ROUND_LIMIT {
        seed_clean_review(&fx);
    }
    seed_unclean_review(&fx, 0);
    let since = |ms| fx.fleet.read(|conn| crate::pr_draft_review::unconverged_rounds_since(conn, fx.node, ms)).unwrap();
    let every = fx.fleet.read(|conn| crate::pr_draft_review::reviews_since(conn, fx.node, made_at)).unwrap().len();
    assert!(every > REVIEW_ROUND_LIMIT as usize, "the old count would have stopped: {every}");
    assert_eq!(since(Some(made_at)), 1);
    assert_eq!(since(None), 1);
    // A clean review last: nothing is unconverged.
    seed_clean_review(&fx);
    assert_eq!(since(Some(made_at)), 0);
}

/// A review of `pr_draft` whose agent died: no report, nothing recorded.
fn seed_killed_review(fx: &Fixture) {
    let id = Uuid::new_v4();
    let conversation = |command| fx.fleet.interview(ACTOR_USER, command).unwrap();
    conversation(InterviewCommand::CreateConversation {
        id,
        focus: Focus::Node(fx.node),
        protocol: ProtocolKind::Review,
        platform: None,
        model: None,
        effort: None,
    });
    conversation(InterviewCommand::SetConversationTransition {
        conversation_id: id,
        from_state: "pr_draft".into(),
        to_state: "pr_review".into(),
    });
    std::thread::sleep(Duration::from_millis(3));
}

#[test]
fn killed_reviews_in_pr_draft_are_not_rounds() {
    let fx = setup();
    retire_outside_criteria(&fx);
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let made_at = chrono::Utc::now().timestamp_millis();
    std::thread::sleep(Duration::from_millis(3));
    let since = |ms| fx.fleet.read(|conn| crate::pr_draft_review::unconverged_rounds_since(conn, fx.node, ms)).unwrap();
    for _ in 0..2 * REVIEW_ROUND_LIMIT {
        seed_killed_review(&fx);
    }
    assert_eq!(since(Some(made_at)), 0);
    seed_unclean_review(&fx, 0);
    assert_eq!(since(Some(made_at)), 1, "killed attempts plus one real round is one round");
    seed_killed_review(&fx);
    assert_eq!(since(None), 1);
}

/// A finished review of `pr_draft` that recorded one finding the fixer
/// then claimed fixed: a round that did not come back clean.
fn seed_unclean_review(fx: &Fixture, n: usize) {
    seed_unclean_review_saying(fx, &format!("Defect {n}."));
}

/// [`seed_unclean_review`] with the finding's words: the same words in two
/// rounds are a finding that came back.
fn seed_unclean_review_saying(fx: &Fixture, summary: &str) {
    let id = Uuid::new_v4();
    let conversation = |command| fx.fleet.interview(ACTOR_USER, command).unwrap();
    conversation(InterviewCommand::CreateConversation {
        id,
        focus: Focus::Node(fx.node),
        protocol: ProtocolKind::Review,
        platform: None,
        model: None,
        effort: None,
    });
    conversation(InterviewCommand::SetConversationTransition {
        conversation_id: id,
        from_state: "pr_draft".into(),
        to_state: "pr_review".into(),
    });
    let finding = conversation(InterviewCommand::AddReviewFinding {
        node_id: fx.node,
        conversation_id: Some(id),
        finding: tod_store::review::NewFinding {
            importance: "major".into(), impact: "medium".into(), complexity: "simple".into(),
            file: None,
            line: None,
            summary: summary.into(),
            detail: None,
            root_cause: None,
            rule: None,
        },
    });
    conversation(InterviewCommand::RecordConversationReport {
        conversation_id: id,
        body: crate::conversation::review::done_report(),
    });
    conversation(InterviewCommand::RespondReviewFinding {
        finding_id: finding["id"].as_str().unwrap().parse().unwrap(),
        status: tod_store::review::FINDING_FIXED.into(),
        response: Some("Fixed.".into()),
    });
    // Conversations and findings are ordered by their millisecond stamps.
    std::thread::sleep(Duration::from_millis(3));
}

#[test]
fn reviews_that_each_leave_findings_standing_stop_at_the_round_limit_naming_them() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = OwnReviewFeed::new(false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    for _ in 0..REVIEW_ROUND_LIMIT as usize {
        seed_unclean_review_saying(&fx, "Defect.");
    }
    assert_eq!(
        fx.fleet.read(|conn| crate::pr_draft_review::unconverged_rounds(conn, fx.node)).unwrap(),
        REVIEW_ROUND_LIMIT
    );
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { rounds, standing } } => {
            assert_eq!(*rounds, REVIEW_ROUND_LIMIT);
            assert!(standing.iter().any(|s| s.contains("Defect.")), "{standing:?}");
            let words = outcome_words(&outcome);
            assert!(words.contains("Defect."), "{words}");
        }
        other => panic!("{other:?}"),
    }
    assert!(openings(&fx, ProtocolKind::Review).len() == REVIEW_ROUND_LIMIT as usize, "no further review ran");
}

/// Seen live (ENG-2068, 2026-11): Resume and Rerun after a stop at the round
/// limit stopped again at once, because the rounds were never counted afresh.
#[test]
fn a_user_go_on_after_the_review_round_limit_starts_a_fresh_set_of_rounds() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.review_never_clean = true;
    let reviews = |pilot: &Autopilot| pilot.state().steps.iter().filter(|s| s.step == "review").count();
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { .. } }), "{outcome:?}");
    assert_eq!(reviews(&pilot), REVIEW_ROUND_LIMIT as usize);

    // A wake nobody asked for (a timer, a restart) leaves the limit in force.
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { .. } }), "{outcome:?}");
    assert_eq!(reviews(&pilot), REVIEW_ROUND_LIMIT as usize, "no further review ran");

    // The user says go on (Resume, in a freshly loaded run as the supervisor's
    // wake and the daemon's start build it): the next review runs.
    let mut pilot = autopilot(&fx, Budget::default());
    pilot.user_go_on(&fx.fleet).unwrap();
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    match &outcome {
        Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { rounds, .. } } => {
            assert_eq!(*rounds, REVIEW_ROUND_LIMIT)
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(reviews(&pilot), 2 * REVIEW_ROUND_LIMIT as usize, "a whole new set of rounds ran, then the limit held");

    // And again, after the second limit.
    let mut pilot = autopilot(&fx, Budget::default());
    pilot.user_go_on(&fx.fleet).unwrap();
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { .. } }), "{outcome:?}");
    assert_eq!(reviews(&pilot), 3 * REVIEW_ROUND_LIMIT as usize);
}

#[test]
fn a_user_go_on_after_the_pr_draft_review_limit_counts_the_rounds_from_then() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = OwnReviewFeed::new(false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    for _ in 0..REVIEW_ROUND_LIMIT as usize {
        seed_unclean_review_saying(&fx, "Defect.");
    }
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { .. } }), "{outcome:?}");
    let before = openings(&fx, ProtocolKind::Review).len();

    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    pilot.user_go_on(&fx.fleet).unwrap();
    std::thread::sleep(Duration::from_millis(3));
    let _ = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(openings(&fx, ProtocolKind::Review).len() > before, "the next review ran after the user went on");
}

/// A pull request whose review bot may or may not come, and that keeps the
/// comments posted on it. Seen live (2026-11): Greptile stopped answering,
/// and the agent was sent turn after turn to ask it again.
struct BotFeed {
    /// RFC 3339: when the head commit was made.
    head_at: String,
    posted: std::sync::Mutex<Vec<String>>,
    reads: std::sync::atomic::AtomicUsize,
    /// The bot reviews on this read (counting from 1); never when `None`.
    comes_on_read: Option<usize>,
    post_error: std::sync::Mutex<Option<String>>,
    /// The pull request is a draft.
    draft: bool,
    /// The repository's recent pull requests, as GitHub shows them.
    recent: Vec<tod_store::github::RecentPr>,
}

impl BotFeed {
    fn new(head_at: &str, comes_on_read: Option<usize>) -> Arc<Self> {
        Self::drafted(head_at, comes_on_read, false, Vec::new())
    }

    fn drafted(
        head_at: &str,
        comes_on_read: Option<usize>,
        draft: bool,
        recent: Vec<tod_store::github::RecentPr>,
    ) -> Arc<Self> {
        Arc::new(Self {
            head_at: head_at.to_string(),
            posted: Default::default(),
            reads: Default::default(),
            comes_on_read,
            post_error: Default::default(),
            draft,
            recent,
        })
    }
}

/// A repository whose bot reviews ready pull requests and has passed over
/// four drafts since: what GitHub showed on 2026-11-13.
fn drafts_passed_over() -> Vec<tod_store::github::RecentPr> {
    let ago = |hours: i64| (chrono::Utc::now() - chrono::Duration::hours(hours)).to_rfc3339();
    let pr = |number, draft, hours: i64, bot: bool| tod_store::github::RecentPr {
        repo: "acme/app".into(),
        ready_events: Vec::new(),
        number,
        draft,
        created_at: ago(hours),
        activity: if bot { vec![("greptile-apps".to_string(), ago(hours - 1))] } else { Vec::new() },
    };
    // 1: an old draft the bot reviewed before it stopped; 2-4: ready pull
    // requests it reviews; 5-8: the drafts since, which it passed over.
    let mut out = vec![pr(1, true, 100, true), pr(2, false, 30, true), pr(3, false, 20, true), pr(4, false, 10, true)];
    out.extend((5..9).map(|n| pr(n, true, 3, false)));
    out
}

impl crate::pr_readiness::PrFeed for BotFeed {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        use tod_store::github::{IssueComment, PrSnapshot, PrStatus};
        let read = self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        // A second ago: the comments exist before the read that shows them.
        let now = (chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339();
        let mut comments: Vec<IssueComment> = self
            .posted
            .lock()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, body)| IssueComment {
                id: i as i64 + 10,
                author: Some("joel".into()),
                body: body.clone(),
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .collect();
        if self.comes_on_read.is_some_and(|n| read >= n) {
            comments.push(IssueComment {
                id: 2,
                author: Some("greptile-apps".into()),
                body: "Confidence Score: 5/5\n".into(),
                created_at: now.clone(),
                updated_at: now,
            });
        }
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some("blocked".into()),
                behind_by: Some(0),
                checks: Some("success".into()),
                head_sha: Some("0000001".into()),
                head_committed_at: Some(self.head_at.clone()),
                open: true,
                draft: self.draft,
                reviewers: vec!["maria".into()],
                base_ref: Some("main".into()),
                ..Default::default()
            },
            threads: Vec::new(),
            comments,
            reviews: vec![],
        })
    }

    fn recent_prs(
        &self,
        _: &tod_store::github::NodePr,
        _: &[(String, String)],
    ) -> Result<Vec<tod_store::github::RecentPr>, String> {
        Ok(self.recent.clone())
    }

    fn post_comment(&self, _: &tod_store::github::NodePr, body: &str) -> Result<(), String> {
        if let Some(err) = self.post_error.lock().unwrap().clone() {
            return Err(err);
        }
        self.posted.lock().unwrap().push(body.to_string());
        Ok(())
    }
}

fn bot_decisions(fx: &Fixture) -> Vec<tod_store::decisions::Decision> {
    fx.fleet
        .read(|conn| Ok(DecisionRepo::new(conn).list_for_node(fx.node)?))
        .unwrap()
        .into_iter()
        .filter(|d| d.protocol.as_deref() == Some(crate::bot_silence::PROTOCOL))
        .collect()
}

fn bot_node(feed: Arc<BotFeed>, bot_yaml: &str) -> (Fixture, FakeAgent) {
    let fx = bare();
    retire_outside_criteria(&fx);
    std::fs::write(fx.root.join("tod.yml"), format!("pr_readiness:\n  bots:\n    - name: greptile\n{bot_yaml}")).unwrap();
    crate::pr_readiness::set_feed_override(Some(feed));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let agent = FakeAgent::new(&fx.fleet);
    (fx, agent)
}

/// Gap 178 (ENG-3447): two pull requests in `pr_review`, one APPROVED and only
/// behind its base (tod updates it), the other blocked on its reviewer. The plan
/// is API-only (update the approved one's branch). Gap 174 read any API-only plan
/// as "approved and only behind" and ended the look with nothing to wait on, so
/// the run reached the gate, which fails (not approved, behind) and stopped. The
/// node keeps waiting for the other's review, never stops.
#[test]
fn an_approved_behind_pull_request_beside_an_unapproved_one_keeps_waiting_for_the_review() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Two {
        updates: AtomicUsize,
    }
    impl crate::pr_readiness::PrFeed for Two {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            let mut snap = AwaitingReview.snapshot(pr)?;
            snap.status.base_ref = Some("main".into());
            snap.status.behind_by = Some(4);
            if pr.pr_number == 43 {
                snap.status.mergeable_state = Some("clean".into());
                snap.reviews = vec![tod_store::github::PrReview {
                    id: None,
                    author_kind: None,
                    author: Some("sunnyp06".into()),
                    submitted_at: "2026-11-24T17:26:52Z".into(),
                    state: "APPROVED".into(),
                    body: String::new(),
                }];
            }
            Ok(snap)
        }
        fn update_branch(&self, _: &tod_store::github::NodePr) -> Result<crate::pr_readiness::BaseMerge, String> {
            self.updates.fetch_add(1, Ordering::SeqCst);
            Ok(crate::pr_readiness::BaseMerge::Merged)
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let feed = Arc::new(Two { updates: AtomicUsize::new(0) });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42", "https://github.com/acme/ui/pull/43"]);
    // The observing look (Check now, the run's own hold).
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::GithubCheck::Waiting { .. }), "one is not approved: still a review to wait for: {found:?}");
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(&outcome, Outcome::Waiting { what, .. } if what.contains("a review")), "{outcome:?}");
    assert_eq!(agent.turns, 0);
}

/// Gap 178 (ENG-3447), the live shape: one linked PR already MERGED (approved),
/// one OPEN, review required (blocked on its reviewer) and behind its base. The
/// node keeps waiting for the review; it never stops over "not approved" and
/// "behind".
#[test]
fn a_merged_pull_request_beside_an_unapproved_behind_one_keeps_waiting_for_the_review() {
    struct MergedAndOpen;
    impl crate::pr_readiness::PrFeed for MergedAndOpen {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            let mut snap = AwaitingReview.snapshot(pr)?;
            snap.status.base_ref = Some("main".into());
            if pr.pr_number == 43 {
                snap.status.merged = true;
                snap.status.open = false;
                snap.status.behind_by = None;
                snap.reviews = vec![tod_store::github::PrReview {
                    id: None,
                    author_kind: None,
                    author: Some("sunnyp06".into()),
                    submitted_at: "2026-11-24T17:26:52Z".into(),
                    state: "APPROVED".into(),
                    body: String::new(),
                }];
            } else {
                snap.status.behind_by = Some(4);
            }
            Ok(snap)
        }
        fn update_branch(&self, _: &tod_store::github::NodePr) -> Result<crate::pr_readiness::BaseMerge, String> {
            Ok(crate::pr_readiness::BaseMerge::Merged)
        }
    }
    // The phase has skills, so its entry runs before the run's hold on the
    // review, and the run reaches the gate itself (the live node's shape).
    let fx = setup();
    crate::pr_readiness::set_feed_override(Some(Arc::new(MergedAndOpen)));
    set_phase_skills(&fx, "pr_review", "simplify; code-review");
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42", "https://github.com/acme/ui/pull/43"]);
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(matches!(found, super::GithubCheck::Waiting { .. }), "{found:?}");
    let gate = crate::phase::settle_gate_notifying(&fx.fleet, fx.node, "task/{slug}", &mut |_| {}).unwrap();
    assert!(!gate.clear(), "the real gate fails: not approved, behind: {:?}", gate.failing().map(|c| c.detail.clone()).collect::<Vec<_>>());
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(&outcome, Outcome::Waiting { what, .. } if what.contains("a review")), "{outcome:?}");
    // The gate reached directly (the run's hold on the review skipped: the
    // phase's entry ran first, or a look saw only API work) never stops on it.
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let reached = pilot.gate(&fx.fleet, &mut agent, &mut (), "pr_review", false).unwrap();
    assert!(matches!(&reached, Some(Outcome::Waiting { what, .. }) if what.contains("a review")), "{reached:?}");
    // The settling step itself returns the review wait it recorded (it used to
    // drop it in pr_review and let the gate stop the node).
    let settled = pilot.settle_pull_request(&fx.fleet, &mut agent, &mut (), "pr_review").unwrap();
    assert!(matches!(&settled, Some(Outcome::Waiting { what, .. }) if what.contains("a review")), "{settled:?}");
    // And the gate's own net, for the live shape: "not mergeable yet (state:
    // blocked)" with "behind its base" is a review to wait for, not a stop.
    let failing: Vec<String> = gate.failing().map(|c| c.detail.clone()).collect();
    assert!(failing.iter().any(|d| d.contains("(state: blocked)")), "{failing:?}");
    let net = pilot.review_wait_net(&fx.fleet, &mut (), "pr_review", &gate).unwrap();
    assert!(matches!(&net, Some(Outcome::Waiting { what, .. }) if what.contains("a review")), "{net:?}");
    assert!(pilot.review_wait_net(&fx.fleet, &mut (), "pr_draft", &gate).unwrap().is_none(), "only pr_review");
}

/// Gap 178 (verifier): `blocked` on a pull request a person already approved
/// (a required check that never reported, a code owner, a ruleset) is not a
/// review to wait for: the gate stops with its criteria.
#[test]
fn an_approved_but_blocked_pull_request_stops_with_the_gate_not_a_review_wait() {
    struct ApprovedBlocked;
    impl crate::pr_readiness::PrFeed for ApprovedBlocked {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            let mut snap = AwaitingReview.snapshot(pr)?;
            snap.status.mergeable_state = Some("blocked".into());
            snap.status.behind_by = Some(0);
            snap.reviews = vec![tod_store::github::PrReview {
                id: None,
                author_kind: None,
                author: Some("sunnyp06".into()),
                submitted_at: "2026-11-24T17:26:52Z".into(),
                state: "APPROVED".into(),
                body: String::new(),
            }];
            Ok(snap)
        }
    }
    let fx = setup();
    crate::pr_readiness::set_feed_override(Some(Arc::new(ApprovedBlocked)));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let gate = crate::phase::settle_gate_notifying(&fx.fleet, fx.node, "task/{slug}", &mut |_| {}).unwrap();
    assert!(!gate.clear());
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let net = pilot.review_wait_net(&fx.fleet, &mut (), "pr_review", &gate).unwrap();
    assert!(net.is_none(), "approved: no review to wait for: {net:?}");
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::FailingCriteria { .. } }), "{outcome:?}");
}

#[test]
fn a_silent_bot_is_asked_a_bounded_number_of_times_by_tod_then_the_user_is_asked_once() {
    let feed = BotFeed::new("2020-01-01T00:00:00Z", None);
    let (fx, mut agent) = bot_node(
        feed.clone(),
        "      rerun_after_minutes: 0\n      ask: \"@greptileai please review\"\n      ask_every_minutes: 0\n      max_asks: 3\n      on_silence: ask\n",
    );
    let run = |agent: &mut FakeAgent| {
        autopilot(&fx, Budget::default())
            .with_pr_poll_interval(Duration::ZERO)
            .run(&fx.fleet, agent)
            .unwrap()
    };
    let outcome = run(&mut agent);
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    // Parked, not polling: a recorded wait on the bot's review (a webhook for
    // it wakes the run), and the question is pending without stopping the run.
    let waits = fx.fleet.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node)).unwrap();
    assert!(waits.iter().any(|w| w.match_spec == crate::next_actor::bot_review_wake_spec(42)), "{waits:?}");
    // tod asked, three times and no more; the agent was never sent.
    assert_eq!(*feed.posted.lock().unwrap(), vec!["@greptileai please review"; 3]);
    assert_eq!(agent.turns, 0);
    let decisions = bot_decisions(&fx);
    assert_eq!(decisions.len(), 1);
    let d = &decisions[0];
    assert_eq!(d.reason, "broken");
    assert!(
        d.question.starts_with("greptile has not reviewed acme/app#42 after 3 asks for a review (last asked "),
        "{}",
        d.question
    );
    assert!(d.question.contains("its last activity none seen). It may be down or out of quota"), "{}", d.question);
    assert!(d.question.ends_with("Proceed without greptile, or keep waiting?"), "{}", d.question);
    assert_eq!(d.options, vec!["Proceed without greptile", "Keep waiting"]);

    // Run again: the same one request, nothing more posted or asked.
    assert!(matches!(run(&mut agent), Outcome::Waiting { .. }));
    assert_eq!(bot_decisions(&fx).len(), 1);
    assert_eq!(feed.posted.lock().unwrap().len(), 3);

    // "Proceed without greptile" is honored: the bot is no longer waited
    // for, asked, or required, and the pull request waits for its person.
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AnswerDecision { decision_id: d.id, option: Some(1), text: None },
        )
        .unwrap();
    let outcome = run(&mut agent);
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(feed.posted.lock().unwrap().len(), 3);
    assert_eq!(bot_decisions(&fx).len(), 1);
    assert_eq!(agent.turns, 0);
    let settings = crate::pr_readiness::settings_for_node(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(settings.bots.is_empty(), "{settings:?}");
}

/// While the silence question is pending the run is parked (a wait on the
/// bot's review, no turns, no polling); when the bot comes on a later look the
/// question is withdrawn with a note and the run goes on.
#[test]
fn a_parked_run_withdraws_the_silence_question_when_the_bot_comes() {
    let feed = BotFeed::new("2020-01-01T00:00:00Z", Some(12));
    let (fx, mut agent) = bot_node(feed.clone(), SILENT_BOT);
    let run = |agent: &mut FakeAgent| {
        autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, agent).unwrap()
    };
    assert!(matches!(run(&mut agent), Outcome::Waiting { .. }));
    assert_eq!(pending_requests(&fx).len(), 1);
    let reads = feed.reads.load(std::sync::atomic::Ordering::SeqCst);
    // Parked: each wake reads GitHub a few times and goes back to sleep.
    assert!(reads < 12, "the bot has not come yet: {reads}");
    for _ in 0..10 {
        run(&mut agent);
        if pending_requests(&fx).is_empty() {
            break;
        }
    }
    assert!(pending_requests(&fx).is_empty(), "the question is withdrawn once the bot has reviewed");
    assert_eq!(agent.turns, 0);
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.contains("is no longer silent")), "{notes:?}");
}

const SILENT_BOT: &str =
    "      rerun_after_minutes: 0\n      ask: \"@greptileai please review\"\n      ask_every_minutes: 0\n      max_asks: 3\n      on_silence: ask\n";

/// The same bot with the default: nobody is asked, tod goes on without it.
const SILENT_BOT_DEFAULT: &str =
    "      rerun_after_minutes: 0\n      ask: \"@greptileai please review\"\n      ask_every_minutes: 0\n      max_asks: 3\n";

/// Design 4.4: once `max_asks` are spent, tod proceeds without the bot by
/// itself, and the decision records that tod made it, and why.
#[test]
fn a_silent_bot_is_gone_on_without_by_tod_with_no_request_to_the_user() {
    let feed = BotFeed::new("2020-01-01T00:00:00Z", None);
    let (fx, mut agent) = bot_node(feed.clone(), SILENT_BOT_DEFAULT);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(!matches!(outcome, Outcome::NeedsHuman { .. }), "{outcome:?}");
    assert_eq!(*feed.posted.lock().unwrap(), vec!["@greptileai please review"; 3]);
    assert_eq!(agent.turns, 0);
    assert!(pending_requests(&fx).is_empty(), "nobody is asked");
    let decisions = bot_decisions(&fx);
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].status, "answered");
    let answers = fx.fleet.read(|conn| Ok(DecisionRepo::new(conn).get_with_answers(decisions[0].id)?.map(|d| d.answers).unwrap_or_default())).unwrap();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0].decided_by, tod_store::decisions::DECIDED_BY_TOD);
    assert_eq!(answers[0].actor, tod_store::decisions::SETTLED_BY);
    assert_eq!(answers[0].option, Some(1));
    let why = answers[0].rationale.clone().unwrap_or_default();
    assert!(why.contains("greptile") && why.contains("3"), "{why}");
    // The same standing as the user's "Proceed without": the bot is out.
    let settings = crate::pr_readiness::settings_for_node(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(settings.bots.is_empty(), "{settings:?}");
}

fn pending_requests(fx: &Fixture) -> Vec<tod_store::decisions::Decision> {
    fx.fleet.read(|conn| Ok(DecisionRepo::new(conn).list_pending_for_node(fx.node)?)).unwrap()
}

#[test]
fn a_bot_that_skips_drafts_is_not_asked_waited_for_or_questioned_on_a_draft() {
    let feed = BotFeed::drafted("2020-01-01T00:00:00Z", None, true, drafts_passed_over());
    let (fx, mut agent) = bot_node(feed.clone(), SILENT_BOT);
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    // Nothing asked the bot, no silence request, the agent never sent.
    assert!(feed.posted.lock().unwrap().is_empty(), "{:?}", feed.posted.lock().unwrap());
    assert!(bot_decisions(&fx).is_empty());
    assert!(pending_requests(&fx).is_empty());
    assert_eq!(agent.turns, 0);
    assert!(!matches!(outcome, Outcome::NeedsHuman { .. }), "{outcome:?}");
    // The truth is on the node's activity.
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(
        notes.iter().any(|e| e.detail.contains("reviews only ready pull requests")
            && e.detail.contains("required after you mark the pull request ready")),
        "{notes:?}"
    );
}

#[test]
fn the_same_bot_is_still_asked_on_a_draft_with_no_evidence_it_skips_them() {
    let feed = BotFeed::drafted("2020-01-01T00:00:00Z", None, true, Vec::new());
    let (fx, mut agent) = bot_node(feed.clone(), SILENT_BOT);
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(feed.posted.lock().unwrap().len(), 3);
    // A bot silent everywhere (no history to say it skips drafts) is the
    // silence question, and the run is parked on it: it neither stops nor
    // polls until its budget is gone.
    assert_eq!(bot_decisions(&fx).len(), 1);
    let waits = fx.fleet.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node)).unwrap();
    assert!(waits.iter().any(|w| w.match_spec == crate::next_actor::bot_review_wake_spec(42)), "{waits:?}");
    assert_eq!(agent.turns, 0);
}

/// The user's answer to the silence question lets the parked run go (its
/// wait is cancelled and the daemon sees an answer since the run began);
/// "Keep waiting" parks the run again instead of polling for hours.
#[test]
fn answering_the_silence_question_wakes_the_parked_run_and_keep_waiting_parks_it_again() {
    let feed = BotFeed::new("2020-01-01T00:00:00Z", None);
    let (fx, mut agent) = bot_node(feed.clone(), SILENT_BOT);
    // The run ends by parking (`Waiting`), never by its budget; the budget is
    // only a backstop, generous so a loaded machine cannot spend it first.
    let run = |agent: &mut FakeAgent| {
        autopilot(&fx, Budget { max_duration: Duration::from_secs(120), ..Budget::default() })
            .with_pr_poll_interval(Duration::ZERO)
            .run(&fx.fleet, agent)
            .unwrap()
    };
    assert!(matches!(run(&mut agent), Outcome::Waiting { .. }));
    let wait_specs = || {
        fx.fleet
            .read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node))
            .unwrap()
            .into_iter()
            .map(|w| w.match_spec)
            .collect::<Vec<_>>()
    };
    assert_eq!(wait_specs(), vec![crate::next_actor::bot_review_wake_spec(42)]);
    let d = bot_decisions(&fx).remove(0);
    let before = chrono::Utc::now().timestamp_millis() - 1;
    assert!(!fx.fleet.read(|conn| crate::bot_silence::answered_since(conn, fx.node, before)).unwrap());
    // "Keep waiting".
    crate::lifecycle::send_back::answer_decision(&fx.fleet, d.id, Some(2), None).unwrap();
    assert!(wait_specs().is_empty(), "the wait is released: {:?}", wait_specs());
    assert!(fx.fleet.read(|conn| crate::bot_silence::answered_since(conn, fx.node, before)).unwrap());
    // The woken run parks again (a bot held back by "Keep waiting" is still
    // silent), never BudgetExhausted from polling in place.
    let outcome = run(&mut agent);
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(wait_specs(), vec![crate::next_actor::bot_review_wake_spec(42)]);
    assert_eq!(agent.turns, 0);
}

#[test]
fn reviews_drafts_false_in_the_settings_skips_the_bot_on_a_draft_without_reading_history() {
    let feed = BotFeed::drafted("2020-01-01T00:00:00Z", None, true, Vec::new());
    let (fx, mut agent) = bot_node(feed.clone(), &format!("{SILENT_BOT}      reviews_drafts: false\n"));
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert!(!matches!(outcome, Outcome::NeedsHuman { .. }), "{outcome:?}");
    assert!(feed.posted.lock().unwrap().is_empty());
    assert!(bot_decisions(&fx).is_empty());
}

#[test]
fn a_bot_that_skips_drafts_is_still_required_once_the_pull_request_is_ready() {
    let feed = BotFeed::drafted("2020-01-01T00:00:00Z", None, false, drafts_passed_over());
    let (fx, mut agent) = bot_node(feed.clone(), SILENT_BOT);
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(feed.posted.lock().unwrap().len(), 3);
}

#[test]
fn names_a_pull_request_by_number_only_at_a_number_boundary() {
    use super::request_names_pr as names;
    assert!(names("Check why Greptile is not reviewing flagship pull request #6640, then pick an option.", 6640));
    assert!(names("Check why Greptile is not reviewing pull request #6680 (Cofactr/flagship), or decide", 6680));
    assert!(names("Check why the Greptile review bot is not responding on pull request #2885 (Cofactr/kb).", 2885));
    assert!(names("Trigger Greptile's review of flagship pull request #6679, or tell me", 6679));
    assert!(names("Fix GitHub so a comment can be posted on pull request #2866 (Cofactr/kb), then pick Fixed.", 2866));
    assert!(names("greptile has not reviewed Cofactr/flagship#6641 after 0 asks", 6641));
    assert!(names("see PR 12 and pull/12", 12));
    assert!(!names("Check why Greptile is not reviewing pull request #6640", 664));
    assert!(!names("Check why Greptile is not reviewing pull request #6640", 66400));
    assert!(!names("took 6640 ms", 6640));
}

#[test]
fn requests_about_a_bot_that_skips_drafts_are_withdrawn_with_a_note_and_the_run_goes_on() {
    let feed = BotFeed::drafted("2020-01-01T00:00:00Z", None, true, drafts_passed_over());
    let (fx, mut agent) = bot_node(feed.clone(), SILENT_BOT);
    let ask = |protocol: &str, reason: &str, question: &str, options: Vec<String>| {
        fx.fleet
            .interview(
                "autopilot",
                InterviewCommand::AskDecision {
                    node_id: fx.node,
                    conversation_id: None,
                    protocol: Some(protocol.into()),
                    decision: NewDecision {
                        question: question.into(),
                        options,
                        reason: reason.into(),
                        ..Default::default()
                    },
                },
            )
            .unwrap();
    };
    // The live wordings, with this node's pull request (#42).
    ask(
        "pr",
        "broken",
        "Check why Greptile is not reviewing flagship pull request #42, then pick an option.",
        vec!["Fixed, try again".into(), "Carry on without Greptile".into()],
    );
    ask(
        "pr",
        "broken",
        "Check why the Greptile review bot is not responding on pull request #42 (acme/app).",
        vec!["Fixed, try again".into()],
    );
    ask(
        "pr",
        "broken",
        "Trigger Greptile's review of flagship pull request #42, or tell me to proceed without it",
        vec!["Fixed, try again".into()],
    );
    ask(
        "pr",
        "broken",
        "Fix GitHub so a comment can be posted on pull request #42 (acme/app), then pick Fixed.",
        vec!["Fixed, try again".into()],
    );
    ask(
        crate::bot_silence::PROTOCOL,
        "broken",
        "greptile has not reviewed acme/app#42 after 0 asks for a review",
        crate::bot_silence::options("greptile"),
    );
    // Stays: no pull request named (a bad token), another pull request's
    // number (#4 is not #42), a comment failure that is not about a pull
    // request of the node's, and an unrelated request.
    ask("pr", "broken", "Greptile rejected the token: replace the credential", vec!["Fixed, try again".into()]);
    ask("pr", "broken", "Check why Greptile is not reviewing pull request #4", vec!["Fixed, try again".into()]);
    ask("pr", "broken", "Fix GitHub so a comment can be posted on pull request #7", vec!["Fixed, try again".into()]);
    ask("pr", "broken", "The build is broken on pull request #42", vec!["Fixed, try again".into()]);
    assert_eq!(pending_requests(&fx).len(), 9);

    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    let left = pending_requests(&fx);
    let mut left: Vec<&str> = left.iter().map(|d| d.question.as_str()).collect();
    left.sort_unstable();
    assert_eq!(
        left,
        vec![
            "Check why Greptile is not reviewing pull request #4",
            "Fix GitHub so a comment can be posted on pull request #7",
            "Greptile rejected the token: replace the credential",
            "The build is broken on pull request #42",
        ]
    );
    assert_eq!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 4 } });
    assert!(feed.posted.lock().unwrap().is_empty());
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert_eq!(notes.iter().filter(|e| e.title.starts_with("Request withdrawn: ")).count(), 5, "{notes:?}");
}

#[test]
fn keeping_waiting_holds_the_request_back_while_the_bot_stays_silent() {
    let feed = BotFeed::new("2020-01-01T00:00:00Z", Some(40));
    let (fx, mut agent) = bot_node(
        feed.clone(),
        "      rerun_after_minutes: 0\n      ask: \"@greptileai please review\"\n      ask_every_minutes: 0\n      max_asks: 1\n",
    );
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    assert!(matches!(
        pilot.run(&fx.fleet, &mut agent).unwrap(),
        Outcome::Waiting { .. }
    ));
    let d = bot_decisions(&fx).remove(0);
    fx.fleet
        .interview(ACTOR_USER, InterviewCommand::AnswerDecision { decision_id: d.id, option: Some(2), text: None })
        .unwrap();
    // The bot comes on a later read: the run waits on, asks nothing new, and
    // ends waiting for the person once the bot has reviewed.
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(bot_decisions(&fx).len(), 1, "no second request");
    assert_eq!(feed.posted.lock().unwrap().len(), 1);
}

/// Seen live: two nodes stopped `pr_stuck` ("two turns in a row changed
/// nothing") when the only work was a bot's missing review, which the agent
/// can only ask for.
#[test]
fn a_bot_that_is_only_slow_costs_no_agent_turn_and_never_makes_the_run_stuck() {
    let feed = BotFeed::new(&chrono::Utc::now().to_rfc3339(), Some(6));
    let (fx, mut agent) = bot_node(feed.clone(), "      rerun_after_minutes: 0\n");
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(agent.turns, 0, "no turn is spent on a bot that has not come");
    assert!(feed.reads.load(std::sync::atomic::Ordering::SeqCst) >= 6);
    assert!(bot_decisions(&fx).is_empty());
}

/// Seen live: `gh pr comment` failed twice, ten seconds apart, with GitHub's
/// "Something went wrong while executing your query", and the node asked the
/// user to fix GitHub.
#[test]
fn a_transient_failure_to_post_the_ask_is_retried_not_put_to_the_user() {
    let feed = BotFeed::new("2020-01-01T00:00:00Z", None);
    let (fx, mut agent) = bot_node(
        feed.clone(),
        "      rerun_after_minutes: 0\n      ask: \"@greptileai please review\"\n      ask_every_minutes: 0\n",
    );
    *feed.post_error.lock().unwrap() =
        Some("posting the comment on u: GitHub API error: Something went wrong while executing your query.".into());
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    let Outcome::Waiting { what, due_at_ms } = &outcome else { panic!("{outcome:?}") };
    assert!(what.contains("Something went wrong"), "{what}");
    assert!(*due_at_ms > chrono::Utc::now().timestamp_millis());
    assert!(bot_decisions(&fx).is_empty() && agent.turns == 0);
    let wait = read_wait(&fx).expect("the failure is recorded on the node, and retried");
    assert!(!wait.exhausted(), "{wait:?}");

    // GitHub recovers: the ask goes out and the wait for the failure ends.
    *feed.post_error.lock().unwrap() = None;
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    assert!(matches!(outcome, Outcome::NeedsHuman { .. } | Outcome::Waiting { .. }), "{outcome:?}");
    assert!(!feed.posted.lock().unwrap().is_empty());
    assert!(read_wait(&fx).is_none());
}

/// [`bot_node`] in `pr_draft` with the review steps on (and a finding from
/// before the pull request, so the mock reviewer finds this head clean).
fn bot_node_in_draft(feed: Arc<BotFeed>, bot_yaml: &str) -> (Fixture, FakeAgent) {
    let fx = bare();
    retire_outside_criteria(&fx);
    std::fs::write(fx.root.join("tod.yml"), format!("pr_readiness:\n  bots:\n    - name: greptile\n{bot_yaml}")).unwrap();
    crate::pr_readiness::set_feed_override(Some(feed));
    with_pr_draft_review(&fx);
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AddReviewFinding {
                node_id: fx.node,
                conversation_id: None,
                finding: tod_store::review::NewFinding {
                    importance: "minor".into(), impact: "low".into(), complexity: "simple".into(),
                    file: None,
                    line: None,
                    summary: "From the review before the pull request.".into(),
                    detail: None,
                    root_cause: None,
                    rule: None,
                },
            },
        )
        .unwrap();
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let agent = FakeAgent::new(&fx.fleet);
    (fx, agent)
}

const TRANSIENT: &str = "posting the comment on u: GitHub API error: Something went wrong while executing your query.";

/// A credit-limited bot is asked once per head, after tod's own review of that
/// head is clean: the ask is attempted only once the review has run, and the
/// one request to the user is still raised for a bot with no fallback.
#[test]
fn a_bot_is_asked_only_after_tods_own_review_of_the_head_is_clean() {
    let feed = BotFeed::new("2020-01-01T00:00:00Z", None);
    let (fx, mut agent) = bot_node_in_draft(
        feed.clone(),
        "      rerun_after_minutes: 0\n      ask: \"@greptileai please review\"\n      ask_every_minutes: 0\n      max_asks: 3\n",
    );
    // The ask cannot go out yet: whatever was attempted came after the review.
    *feed.post_error.lock().unwrap() = Some(TRANSIENT.into());
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1, "the own review ran before any ask was attempted");
    assert!(feed.posted.lock().unwrap().is_empty());
    let cleared = fx.fleet.read(|conn| crate::pr_draft_review::cleared_shas(conn, fx.node, false)).unwrap();
    assert_eq!(cleared, vec!["0000001".to_string()]);

    *feed.post_error.lock().unwrap() = None;
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    // Three asks, no more; the same head is not reviewed again; no fallback,
    // so the user is asked, once.
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(*feed.posted.lock().unwrap(), vec!["@greptileai please review"; 3]);
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1);
    assert_eq!(bot_decisions(&fx).len(), 1);
}

/// A bot with `fallback: own_review` that stays silent is given up on for the
/// head, with no question to the user, once tod's own review of it is clean:
/// the skip is a note on the node and in the wait's words.
#[test]
fn a_silent_bot_with_a_fallback_is_given_up_on_visibly_without_asking_the_user() {
    let feed = BotFeed::new("2020-01-01T00:00:00Z", None);
    let (fx, mut agent) = bot_node_in_draft(
        feed.clone(),
        "      rerun_after_minutes: 0\n      ask: \"@greptileai please review\"\n      ask_every_minutes: 0\n      max_asks: 3\n      silent_after_minutes: 0\n      fallback: own_review\n",
    );
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run(&fx.fleet, &mut agent)
        .unwrap();
    let Outcome::Waiting { what, .. } = &outcome else {
        panic!("{outcome:?} {:?} posted {:?}", bot_decisions(&fx).iter().map(|d| d.question.clone()).collect::<Vec<_>>(), feed.posted.lock().unwrap())
    };
    let note = "greptile did not review after 1 ask over 0 minutes; relying on tod's own review of 0000001";
    assert!(what.contains(note), "{what}");
    assert_eq!(*feed.posted.lock().unwrap(), vec!["@greptileai please review"], "asked once, then given up on");
    assert!(bot_decisions(&fx).is_empty(), "no question to the user");
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1);
    let timeline = fx.fleet.read(|conn| tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)).unwrap();
    let notes: Vec<_> = timeline.iter().filter(|e| e.kind == tod_store::node_timeline::KIND_NOTE).collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].title.contains("relying on tod's own review of 0000001"), "{}", notes[0].title);
    assert_eq!(notes[0].detail, note);

    // Run again: the same head is not noted twice, and nothing more is asked.
    let _ = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let again = fx.fleet.read(|conn| tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)).unwrap();
    assert_eq!(again.iter().filter(|e| e.kind == tod_store::node_timeline::KIND_NOTE).count(), 1);
    assert_eq!(feed.posted.lock().unwrap().len(), 1);

    // The waiver is read per head from this node's own review: another node
    // has no cleared head, so nothing is waived for it.
    let settings = crate::pr_readiness::settings_for_node(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(settings.own_review.cleared(Some("0000001")), "{settings:?}");
    assert!(settings.own_review.in_review);
    assert!(!settings.own_review.cleared(Some("2222222")), "a head pushed in pr_review is not cleared");
    assert!(!settings.own_review.ask_allowed(Some("2222222")));
    let other = crate::pr_readiness::settings_for_node(&fx.fleet, Uuid::new_v4(), &fx.root).unwrap();
    assert!(!other.own_review.cleared(Some("0000001")), "{other:?}");

    // Settings that fail validation are an error, never "no bots".
    std::fs::write(
        fx.root.join("tod.yml"),
        "pr_readiness:\n  bots:\n    - name: greptile\n      silent_after_minutes: 5\n",
    )
    .unwrap();
    let err = crate::pr_readiness::settings_for_node(&fx.fleet, fx.node, &fx.root).unwrap_err().to_string();
    assert!(err.contains("silent_after_minutes needs a fallback"), "{err}");
}

// ---- A failing check the agent says is not the change's ----

/// A pull request whose only problem is the failing check `terraform`, until
/// `fixed` is set.
struct FailingCheckFeed {
    fixed: std::sync::atomic::AtomicBool,
    /// The head commit, which a new commit changes.
    head: std::sync::Mutex<String>,
    /// Every agent turn says the check is not the change's, not only the first.
    repeats: std::sync::atomic::AtomicBool,
    /// How the check fails (`failure_signature`); empty is "not known".
    signature: std::sync::Mutex<String>,
    /// The proof, when there is one, that the base branch fails `terraform`
    /// the same way (what `Github::base_failures` reads).
    base_failure: std::sync::Mutex<Option<tod_store::github::BaseFailure>>,
    /// Why the failing check could not be compared with the base (`PrStatus::base_notes`).
    base_note: std::sync::Mutex<Option<String>>,
    /// Further failing checks that are the change's own (no standing).
    own_failing: std::sync::Mutex<Vec<String>>,
    /// `terraform` failed for the infrastructure's reasons (`PrStatus::infra_failures`).
    infra: std::sync::Mutex<Option<tod_store::github::InfraFailure>>,
    /// `terraform`'s failed Actions job, an ordinary failure (`PrStatus::failed_jobs`).
    failed_job: std::sync::Mutex<Option<tod_store::github::FailedJob>>,
    /// What rerunning a job does: `Some(true)` passes the check, `Some(false)`
    /// leaves it failing, `None` is refused by GitHub.
    rerun_result: std::sync::Mutex<Option<bool>>,
    /// The job ids tod asked to rerun.
    reruns: std::sync::Mutex<Vec<i64>>,
}

impl FailingCheckFeed {
    fn new_head(&self, head: &str) {
        *self.head.lock().unwrap() = head.to_string();
    }

    fn fails_as(&self, signature: &str) {
        *self.signature.lock().unwrap() = signature.to_string();
    }
}

impl crate::pr_readiness::PrFeed for FailingCheckFeed {

    fn viewer_login(&self) -> Result<String, String> {

        Ok("tod-test-user".to_string())

    }
    fn merge(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrMerge, String> {
        Ok(tod_store::github::PrMerge { title: "t".into(), merged: false, merged_at: None, merge_commit_sha: None })
    }

    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        use tod_store::github::{PrSnapshot, PrStatus};
        let fixed = self.fixed.load(std::sync::atomic::Ordering::SeqCst);
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some(if fixed { "blocked" } else { "unstable" }.into()),
                behind_by: Some(0),
                checks: Some(if fixed { "success" } else { "failure" }.into()),
                failing_checks: if fixed {
                    Vec::new()
                } else {
                    let mut all = vec!["terraform".to_string()];
                    all.extend(self.own_failing.lock().unwrap().iter().cloned());
                    all
                },
                failing_signatures: {
                    let sig = self.signature.lock().unwrap().clone();
                    if fixed || sig.is_empty() { Vec::new() } else { vec![("terraform".to_string(), sig)] }
                },
                head_sha: Some(self.head.lock().unwrap().clone()),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                open: true,
                reviewers: vec!["maria".into()],
                base_ref: Some("main".into()),
                base_failures: if fixed { Vec::new() } else { self.base_failure.lock().unwrap().iter().cloned().collect() },
                base_notes: if fixed { Vec::new() } else { self.base_note.lock().unwrap().iter().map(|w| ("terraform".to_string(), w.clone())).collect() },
                infra_failures: if fixed { Vec::new() } else { self.infra.lock().unwrap().iter().cloned().collect() },
                failed_jobs: if fixed { Vec::new() } else { self.failed_job.lock().unwrap().iter().cloned().collect() },
                ..Default::default()
            },
            threads: Vec::new(),
            comments: Vec::new(),
            reviews: vec![],
        })
    }

    fn rerun_job(&self, _: &tod_store::github::NodePr, job_id: i64) -> Result<(), String> {
        match *self.rerun_result.lock().unwrap() {
            None => Err("Resource not accessible by integration".to_string()),
            Some(passes) => {
                self.reruns.lock().unwrap().push(job_id);
                if passes {
                    self.fixed.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Ok(())
            }
        }
    }
}

fn unrelated_decisions(fx: &Fixture) -> Vec<tod_store::decisions::Decision> {
    fx.fleet
        .read(|conn| Ok(DecisionRepo::new(conn).list_for_node(fx.node)?))
        .unwrap()
        .into_iter()
        .filter(|d| d.protocol.as_deref() == Some(crate::check_unrelated::PROTOCOL))
        .collect()
}

/// A node in `pr_review` on a pull request whose `terraform` check fails. When
/// `says_unrelated`, the agent's first turn records that the check is not the
/// change's (what `tod-cli pr checks unrelated` does). Every prompt sent is
/// kept.
fn failing_check_node(says_unrelated: bool) -> (Fixture, Arc<FailingCheckFeed>, FakeAgent, Arc<std::sync::Mutex<Vec<String>>>) {
    let fx = bare();
    retire_outside_criteria(&fx);
    let (feed, agent, sent) = failing_check_on(&fx, says_unrelated);
    (fx, feed, agent, sent)
}

fn failing_check_on(fx: &Fixture, says_unrelated: bool) -> (Arc<FailingCheckFeed>, FakeAgent, Arc<std::sync::Mutex<Vec<String>>>) {
    std::fs::write(fx.root.join("tod.yml"), "pr_readiness:\n  max_rounds: 2\n").unwrap();
    let feed = Arc::new(FailingCheckFeed {
        fixed: std::sync::atomic::AtomicBool::new(false),
        head: std::sync::Mutex::new("abc1234".into()),
        repeats: std::sync::atomic::AtomicBool::new(false),
        signature: std::sync::Mutex::new(String::new()),
        base_failure: std::sync::Mutex::new(None),
        base_note: std::sync::Mutex::new(None),
        own_failing: std::sync::Mutex::new(Vec::new()),
        infra: std::sync::Mutex::new(None),
        failed_job: std::sync::Mutex::new(None),
        rerun_result: std::sync::Mutex::new(None),
        reruns: std::sync::Mutex::new(Vec::new()),
    });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let sent = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (fleet, node, log, feed_seen) = (fx.fleet.clone(), fx.node, sent.clone(), feed.clone());
    agent.pr_hook = Some(Arc::new(move |prompt: &str| {
        let first = {
            let mut log = log.lock().unwrap();
            log.push(prompt.to_string());
            log.len() == 1
        };
        if says_unrelated && (first || feed_seen.repeats.load(std::sync::atomic::Ordering::SeqCst)) {
            let claim = crate::check_unrelated::Claim {
                pr: "acme/app#42".into(),
                pr_url: "https://github.com/acme/app/pull/42".into(),
                check: "terraform".into(),
                head: feed_seen.head.lock().unwrap().clone(),
                signature: feed_seen.signature.lock().unwrap().clone(),
                reason: "the lock file in infra/ fails the same way on main".into(),
                raised: crate::check_unrelated::Raised::Agent,
            };
            fleet
                .interview(
                    ACTOR_USER,
                    InterviewCommand::AskDecision {
                        node_id: node,
                        conversation_id: None,
                        protocol: Some(crate::check_unrelated::PROTOCOL.to_string()),
                        decision: crate::check_unrelated::new_decision(&claim),
                    },
                )
                .unwrap();
        }
    }));
    (feed, agent, sent)
}

fn run_babysitter(fx: &Fixture, agent: &mut FakeAgent) -> Outcome {
    autopilot(fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, agent).unwrap()
}

#[test]
fn a_check_the_agent_says_is_unrelated_is_asked_once_and_costs_no_more_turns() {
    let (fx, _, mut agent, sent) = failing_check_node(true);
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(
        matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }),
        "{outcome:?}"
    );
    // The prompt named the failing check.
    assert!(sent.lock().unwrap()[0].contains("terraform"), "{}", sent.lock().unwrap()[0]);
    assert_eq!(agent.turns, 1);
    let decisions = unrelated_decisions(&fx);
    assert_eq!(decisions.len(), 1);
    let d = &decisions[0];
    assert_eq!(d.reason, "broken");
    assert!(d.question.contains("acme/app#42") && d.question.contains("terraform"), "{}", d.question);
    assert!(d.question.contains("the lock file in infra/ fails the same way on main"), "{}", d.question);
    assert_eq!(d.options.len(), 2);
    assert_eq!(d.options[1], "Fix it in this pull request");
    // Again and again: still one question, no further turns.
    for _ in 0..3 {
        let outcome = run_babysitter(&fx, &mut agent);
        assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }), "{outcome:?}");
    }
    assert_eq!(agent.turns, 1);
    assert_eq!(unrelated_decisions(&fx).len(), 1);
}

/// A pending question about one check must not stop the agent from working on
/// another failing check that is the change's own: it is sent for that one,
/// and when it cannot fix it, that is raised as a request of its own.
#[test]
fn a_pending_question_about_one_check_does_not_stop_work_on_another() {
    let (fx, feed, mut agent, sent) = failing_check_node(true);
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }), "{outcome:?}");
    assert_eq!(agent.turns, 1);
    // The change's own check starts failing too, with the question pending.
    *feed.own_failing.lock().unwrap() = vec!["containers".to_string()];
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(agent.turns >= 2, "the agent is sent for the other check: {outcome:?}");
    let prompts = sent.lock().unwrap().clone();
    assert!(prompts[1].contains("containers"), "{}", prompts[1]);
    // The agent cannot fix it (nothing changes): that is its own request, not
    // a silent wait on the first question.
    let all = unrelated_decisions(&fx);
    assert!(
        all.iter().any(|d| d.status == "pending" && d.question.contains("containers")),
        "{all:?} / {outcome:?}"
    );
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 2 } }), "{outcome:?}");
}

#[test]
fn carrying_on_without_the_check_leaves_the_pull_request_to_its_person() {
    let (fx, _, mut agent, _) = failing_check_node(true);
    run_babysitter(&fx, &mut agent);
    let d = unrelated_decisions(&fx).remove(0);
    fx.fleet
        .interview(ACTOR_USER, InterviewCommand::AnswerDecision { decision_id: d.id, option: Some(1), text: None })
        .unwrap();
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(agent.turns, 1, "no turn for a waived check");
    // The gate accepts GitHub's `unstable` for a waived check, so the node moves on.
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "approved");
    assert_eq!(unrelated_decisions(&fx).len(), 1, "never asked again");
    let settings = crate::pr_readiness::settings_for_node(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(
        crate::check_unrelated::all_waived(&settings, "acme/app#42", "abc1234", &["terraform".to_string()], &[]),
        "{settings:?}"
    );
}

#[test]
fn fixing_the_check_in_this_pull_request_makes_it_work_again() {
    let (fx, _, mut agent, sent) = failing_check_node(true);
    run_babysitter(&fx, &mut agent);
    let d = unrelated_decisions(&fx).remove(0);
    fx.fleet
        .interview(ACTOR_USER, InterviewCommand::AnswerDecision { decision_id: d.id, option: Some(2), text: None })
        .unwrap();
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(agent.turns >= 2, "the agent was sent back for the check: {outcome:?}");
    let sent = sent.lock().unwrap();
    assert!(sent[1].contains("terraform"), "{}", sent[1]);
    assert_eq!(unrelated_decisions(&fx).len(), 1, "the agent may not ask again");
}

#[test]
fn a_question_for_a_check_that_passes_again_is_withdrawn() {
    let (fx, feed, mut agent, _) = failing_check_node(true);
    run_babysitter(&fx, &mut agent);
    assert_eq!(pending_requests(&fx).len(), 1);
    feed.fixed.store(true, std::sync::atomic::Ordering::SeqCst);
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert!(pending_requests(&fx).is_empty());
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.starts_with("Request withdrawn: ")), "{notes:?}");
}

#[test]
fn github_wake_withdraws_a_cleared_check_request_without_running_the_agent() {
    let (fx, feed, mut agent, _) = failing_check_node(true);
    assert!(matches!(run_babysitter(&fx, &mut agent), Outcome::NeedsHuman { .. }));
    let ordinary = fx.fleet.interview(
        ACTOR_USER,
        InterviewCommand::AskDecision {
            node_id: fx.node,
            conversation_id: None,
            protocol: None,
            decision: tod_store::decisions::NewDecision {
                question: "Which design should we ship?".into(),
                options: vec!["A".into(), "B".into()],
                ..Default::default()
            },
        },
    ).unwrap();
    let due = record_ci_request_wait(&fx.fleet, fx.node, "pr_review").unwrap().unwrap();
    let waits = fx.fleet.read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node)).unwrap();
    assert!(waits.iter().any(|w| w.match_spec == "github:pr:42:checks" && w.due_at == due));

    let look = || check_github_as(&fx.fleet, fx.node, &fx.root, "pr_review", GithubLook::Act).unwrap();
    assert!(matches!(look(), GithubCheck::Waiting { .. }));
    assert_eq!(pending_requests(&fx).len(), 2, "an actual failure still needs an answer");

    feed.fixed.store(true, std::sync::atomic::Ordering::SeqCst);
    look();
    let left = pending_requests(&fx);
    assert_eq!(left.len(), 1, "the ordinary question stays open");
    assert_eq!(left[0].id.to_string(), ordinary["id"].as_str().unwrap());
    assert_eq!(unrelated_decisions(&fx)[0].status, "withdrawn");
    assert_eq!(agent.turns, 1);
}

#[test]
fn two_quiet_turns_on_a_failing_check_become_one_request_not_a_stop() {
    // Gap 73: this used to stop the run `pr_stuck` with "open the log". The
    // user is asked once, naming the check, and the run waits for the answer.
    let (fx, _, mut agent, _) = failing_check_node(false);
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(
        matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }),
        "{outcome:?}"
    );
    assert_eq!(agent.turns, 2);
    let decisions = unrelated_decisions(&fx);
    assert_eq!(decisions.len(), 1);
    let q = &decisions[0].question;
    assert!(q.contains("terraform") && q.contains("took two turns in a row on this check and changed nothing"), "{q}");
    // Asked again and again: one request, no more turns.
    for _ in 0..2 {
        run_babysitter(&fx, &mut agent);
    }
    assert_eq!(agent.turns, 2);
    assert_eq!(unrelated_decisions(&fx).len(), 1);
    // "Fix it here" with the agent still unable to: nothing is left to ask,
    // so that (the user's own instruction, not a base failure) is a stop.
    fx.fleet
        .interview(ACTOR_USER, InterviewCommand::AnswerDecision { decision_id: decisions[0].id, option: Some(2), text: None })
        .unwrap();
    match run_babysitter(&fx, &mut agent) {
        Outcome::NeedsHuman { reason: NeedsHuman::PrStuck { why } } => assert!(why.contains("terraform"), "{why}"),
        other => panic!("{other:?}"),
    }
}

fn ordinary_failure() -> tod_store::github::FailedJob {
    tod_store::github::FailedJob { check: "terraform".into(), job_id: 555 }
}

/// Gap 126: a test that failed once and passed on `gh run rerun --failed` cost
/// the user two requests. After two quiet turns tod reruns the failed job
/// itself, once, before asking: a pass is a flake and nobody is asked.
#[test]
fn a_failing_check_is_rerun_before_the_user_is_asked_and_a_pass_is_a_flake() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    *feed.failed_job.lock().unwrap() = Some(ordinary_failure());
    *feed.rerun_result.lock().unwrap() = Some(true);
    for _ in 0..3 {
        run_babysitter(&fx, &mut agent);
    }
    assert_eq!(agent.turns, 2, "the probe comes after the two quiet turns, not before and not another");
    assert_eq!(*feed.reruns.lock().unwrap(), vec![555], "rerun once");
    assert!(unrelated_decisions(&fx).is_empty(), "nobody is asked about a flake");
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.contains("flake probe")), "{notes:?}");
    assert!(notes.iter().any(|e| e.title.starts_with("Flake: \"terraform\"")), "{notes:?}");
}

/// The same failure on the rerun is still asked about, once, and not rerun again.
#[test]
fn a_failing_check_that_fails_again_on_the_probe_is_asked_about() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    *feed.failed_job.lock().unwrap() = Some(ordinary_failure());
    *feed.rerun_result.lock().unwrap() = Some(false);
    super::api_work::PROBE_SETTLE_TEST_MS.store(0, std::sync::atomic::Ordering::SeqCst);
    let mut asked = false;
    for _ in 0..4 {
        let outcome = run_babysitter(&fx, &mut agent);
        asked |= matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { .. } });
    }
    assert!(asked);
    assert_eq!(unrelated_decisions(&fx).len(), 1);
    assert_eq!(*feed.reruns.lock().unwrap(), vec![555], "one probe per check and head");
    assert_eq!(agent.turns, 2);
}

/// A rerun GitHub refuses is noted and the check is asked about as before.
#[test]
fn a_refused_probe_is_noted_and_the_check_is_asked_about() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    *feed.failed_job.lock().unwrap() = Some(ordinary_failure());
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }), "{outcome:?}");
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.contains("as a flake probe") && e.title.starts_with("Could not rerun")), "{notes:?}");
}

/// A check the base could not be compared with: the quiet-turn request says why.
#[test]
fn an_uncomparable_check_that_goes_quiet_raises_a_request_naming_the_compare_failure() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    *feed.base_note.lock().unwrap() = Some("main...abc changes 300 files: too large to compare".into());
    run_babysitter(&fx, &mut agent);
    let decisions = unrelated_decisions(&fx);
    assert_eq!(decisions.len(), 1);
    let q = &decisions[0].question;
    assert!(q.contains("could not compare it with the base branch") && q.contains("too large to compare"), "{q}");
}

fn base_proof_for_terraform(proof: tod_store::github::BaseProof) -> tod_store::github::BaseFailure {
    tod_store::github::BaseFailure {
        check: "terraform".into(),
        base_branch: "main".into(),
        base_sha: "9e05268aaaaaaa".into(),
        base_check: "update".into(),
        base_url: Some("https://github.com/acme/app/actions/runs/1/job/2".into()),
        proof,
    }
}

/// Design 4.2.2 (ENG-2504, ENG-2157): a check the base branch fails too is not
/// the change's. tod compares it with the base's latest run and waives it by
/// itself, noting it in the Activity; no request, no agent turn, and the run is
/// never stopped `pr_stuck` for it.
#[test]
fn a_check_the_base_fails_too_is_waived_by_tod_with_no_request_and_never_stops_the_run_stuck() {
    for proof in [
        tod_store::github::BaseProof::SameCheck,
        tod_store::github::BaseProof::SameErrors { paths: vec!["/w/inventory/ocr.py".into()] },
    ] {
        let (fx, feed, mut agent, _) = failing_check_node(false);
        feed.fails_as("0123456789abcdef");
        *feed.base_failure.lock().unwrap() = Some(base_proof_for_terraform(proof));
        // Even with a quiet turn already counted: no turn is spent on it.
        let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
        pilot.state.loops.pr_unchanged = 1;
        let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
        assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
        assert_eq!(agent.turns, 0, "the agent was not sent for a failure the base has");
        assert_eq!(pilot.state().loops.pr_rounds, 0, "not a round of fixing");
        assert!(pending_requests(&fx).is_empty(), "the user is not asked");
        let decisions = unrelated_decisions(&fx);
        assert_eq!(decisions.len(), 1);
        assert_eq!(decisions[0].status, "answered");
        let answers = fx.fleet.read(|conn| Ok(DecisionRepo::new(conn).get_with_answers(decisions[0].id)?.map(|d| d.answers).unwrap_or_default())).unwrap();
        assert_eq!(answers.len(), 1, "{answers:?}");
        assert_eq!(answers[0].decided_by, tod_store::decisions::DECIDED_BY_TOD);
        assert_eq!(answers[0].option, Some(1));
        let why = answers[0].rationale.clone().unwrap_or_default();
        assert!(why.contains("terraform") && why.contains("main"), "{why}");
        // The Activity says so, and a ticket is suggested (never a request).
        let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
        assert!(notes.iter().any(|e| e.title.contains("waived by tod")), "{notes:?}");
        assert!(notes.iter().any(|e| e.title.starts_with("Suggested a ticket")), "{notes:?}");
        let suggested = fx.fleet.read(|conn| Ok(tod_store::suggestions::list_for_node(conn, fx.node)?)).unwrap();
        assert_eq!(suggested.len(), 1, "{suggested:?}");
        assert_eq!(suggested[0].filed_by, tod_store::suggestions::FILED_BY_APP);
        assert!(suggested[0].title.contains("fails on main"), "{suggested:?}");
        // Read again and again: still one decision, still no turn.
        for _ in 0..3 {
            let outcome = run_babysitter(&fx, &mut agent);
            assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
        }
        assert_eq!(agent.turns, 0);
        assert_eq!(unrelated_decisions(&fx).len(), 1, "never asked again");
    }
}

fn lost_runner() -> tod_store::github::InfraFailure {
    tod_store::github::InfraFailure { check: "terraform".into(), job_id: 777, kind: "runner lost".into() }
}

/// Design 4.2.1: a job the infrastructure lost is run again by tod, with no
/// agent turn; passing on the rerun is recorded as a flake of that check.
#[test]
fn a_job_the_infrastructure_lost_is_rerun_by_tod_and_a_pass_is_noted_as_a_flake() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    *feed.infra.lock().unwrap() = Some(lost_runner());
    *feed.rerun_result.lock().unwrap() = Some(true);
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(agent.turns, 0, "no agent turn for the infrastructure's failure");
    assert_eq!(*feed.reruns.lock().unwrap(), vec![777]);
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.starts_with("Reran \"terraform\"")), "{notes:?}");
    assert!(notes.iter().any(|e| e.title.starts_with("Flake: \"terraform\"")), "{notes:?}");
    assert!(pending_requests(&fx).is_empty());
}

/// Gap 124: a failed LFS download in the "migration conflicts" job is the
/// infrastructure's (`infra_kind`), so tod reruns it with no agent turn and no
/// request to the user.
#[test]
fn a_failed_download_is_rerun_by_tod_with_no_agent_turn() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    *feed.infra.lock().unwrap() = Some(tod_store::github::InfraFailure {
        check: "terraform".into(),
        job_id: 999,
        kind: "download failed".into(),
    });
    *feed.rerun_result.lock().unwrap() = Some(true);
    run_babysitter(&fx, &mut agent);
    assert_eq!(agent.turns, 0);
    assert_eq!(*feed.reruns.lock().unwrap(), vec![999]);
    assert!(pending_requests(&fx).is_empty());
}

/// Gap 159: a missing mirrored container image is the registry's state, so tod
/// reruns the job with no agent turn and files no request; its rerun settles
/// for longer than a lost job's so the mirror can publish.
#[test]
fn a_missing_container_image_is_rerun_by_tod_with_no_agent_turn_and_no_request() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    *feed.infra.lock().unwrap() = Some(tod_store::github::InfraFailure {
        check: "terraform".into(),
        job_id: 4242,
        kind: tod_store::github::IMAGE_PULL_KIND.into(),
    });
    *feed.rerun_result.lock().unwrap() = Some(true);
    run_babysitter(&fx, &mut agent);
    assert_eq!(agent.turns, 0);
    assert_eq!(*feed.reruns.lock().unwrap(), vec![4242]);
    assert!(pending_requests(&fx).is_empty());
    assert!(unrelated_decisions(&fx).is_empty());
}

/// Design 4.2.1: a cancelled job is rerun whatever else is failing, bounded by
/// `max_infra_reruns`, and the other failure goes its usual way to the agent.
#[test]
fn a_cancelled_job_is_rerun_while_another_check_fails_and_the_other_goes_to_the_agent() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    // `terraform` is the real failure; "LV Slow" was cancelled and is not among the failing checks.
    *feed.infra.lock().unwrap() =
        Some(tod_store::github::InfraFailure { check: "LV Slow".into(), job_id: 888, kind: "cancelled".into() });
    *feed.rerun_result.lock().unwrap() = Some(false);
    run_babysitter(&fx, &mut agent);
    assert_eq!(*feed.reruns.lock().unwrap(), vec![888], "the cancelled job was rerun once, in the same stay");
    assert!(agent.turns >= 1, "the real failure still went to the agent");
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.starts_with("Reran \"LV Slow\"")), "{notes:?}");
}

/// A rerun GitHub refuses is counted, noted and bounded by `max_infra_reruns`,
/// and the failure is then the agent's like any other.
#[test]
fn a_refused_rerun_is_counted_and_the_failure_then_goes_to_the_agent() {
    let (fx, feed, mut agent, _) = failing_check_node(false);
    *feed.infra.lock().unwrap() = Some(lost_runner());
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(feed.reruns.lock().unwrap().is_empty());
    assert!(agent.turns >= 1, "the failure is the agent's once the reruns are spent: {outcome:?}");
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    let refused = notes.iter().filter(|e| e.title.starts_with("Could not rerun")).count();
    assert_eq!(refused, 2, "the default max_infra_reruns is 2: {notes:?}");
}

/// A deploy must not withdraw the agent's claim that a check is not the
/// change's: the rerun it caused changed nothing twice and stopped the run.
#[test]
fn a_deploy_keeps_a_check_unrelated_claim() {
    let (fx, _, mut agent, _) = failing_check_node(true);
    run_babysitter(&fx, &mut agent);
    assert_eq!(unrelated_decisions(&fx).len(), 1);
    let later = chrono::Utc::now().timestamp_millis() + 60_000;
    let withdrawn = crate::decision_recheck::sweep(&fx.fleet, later).unwrap();
    assert!(withdrawn.is_empty(), "{withdrawn:?}");
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }), "{outcome:?}");
    assert_eq!(agent.turns, 1, "no rerun after the deploy");
}

/// With one quiet turn already counted, the turn that records the check as
/// unrelated must stop for the question, not for "changed nothing": a turn
/// that asked the user is not a quiet turn.
#[test]
fn the_turn_that_records_a_check_as_unrelated_is_not_a_quiet_turn() {
    let (fx, _, mut agent, _) = failing_check_node(true);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    pilot.state.loops.pr_unchanged = 1;
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(
        matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }),
        "{outcome:?}"
    );
    assert_eq!(pilot.state().loops.pr_unchanged, 1, "the turn was not counted");
}

/// A carry-on given for one head must not excuse a later head on which the
/// same check fails again: the agent is sent back and judges it again.
#[test]
fn a_carry_on_for_one_head_does_not_excuse_a_new_head() {
    let (fx, feed, mut agent, sent) = failing_check_node(true);
    run_babysitter(&fx, &mut agent);
    let d = unrelated_decisions(&fx).remove(0);
    fx.fleet
        .interview(ACTOR_USER, InterviewCommand::AnswerDecision { decision_id: d.id, option: Some(1), text: None })
        .unwrap();
    // A commit lands before the next look: the waiver was for the old head.
    feed.new_head("def5678");
    run_babysitter(&fx, &mut agent);
    assert!(agent.turns >= 2, "a new head that fails the check is work again");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "pr_review", "and the gate does not pass");
    assert!(sent.lock().unwrap()[1].contains("terraform"));
}

/// The agent says again, on the new head, that the check is not the change's,
/// and the user already said to carry on: applied without asking again, with
/// a note. Nothing is carried unless the agent attests for the new head.
#[test]
fn a_carry_on_is_carried_to_a_new_head_only_when_the_agent_says_so_again() {
    let (fx, feed, mut agent, _) = failing_check_node(true);
    run_babysitter(&fx, &mut agent);
    let d = unrelated_decisions(&fx).remove(0);
    fx.fleet
        .interview(ACTOR_USER, InterviewCommand::AnswerDecision { decision_id: d.id, option: Some(1), text: None })
        .unwrap();
    feed.new_head("def5678");
    feed.repeats.store(true, std::sync::atomic::Ordering::SeqCst);
    run_babysitter(&fx, &mut agent);
    assert_eq!(agent.turns, 2, "sent back for the new head");
    let all = unrelated_decisions(&fx);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(pending_requests(&fx).is_empty(), "the user is not asked again");
    assert!(all.iter().all(|d| d.status == "answered"), "{all:?}");
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.starts_with("Carried on without")), "{notes:?}");
    let before = agent.turns;
    run_babysitter(&fx, &mut agent);
    assert_eq!(agent.turns, before, "no more turns on this head");
}

/// Seen live (ENG-2504, gap 48): the same failing check (a provider checksum
/// in a lock file, failing on main too) was asked about after every push,
/// because an answer counted for one commit. An answer holds across heads
/// while the check fails the same way.
#[test]
fn a_carry_on_holds_for_new_heads_while_the_check_fails_the_same_way() {
    let (fx, feed, mut agent, _) = failing_check_node(true);
    feed.fails_as("sig-a");
    run_babysitter(&fx, &mut agent);
    let d = unrelated_decisions(&fx).remove(0);
    assert!(crate::check_unrelated::signature_of(&d) == "sig-a", "{:?}", d.options);
    fx.fleet
        .interview(ACTOR_USER, InterviewCommand::AnswerDecision { decision_id: d.id, option: Some(1), text: None })
        .unwrap();
    // Several pushes, none of which changes how the check fails.
    for head in ["def5678", "0123abc", "fedcba9"] {
        feed.new_head(head);
        run_babysitter(&fx, &mut agent);
        assert_eq!(agent.turns, 1, "no turn for a check already carried on without ({head})");
        assert!(pending_requests(&fx).is_empty(), "the user is not asked again ({head})");
        assert_eq!(unrelated_decisions(&fx).len(), 1, "no second question ({head})");
    }
    // The gate's mergeable criterion accepts the carry-on for the later head too.
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "approved");
    let settings = crate::pr_readiness::settings_for_node(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(crate::check_unrelated::all_waived(
        &settings,
        "acme/app#42",
        "fedcba9",
        &["terraform".to_string()],
        &[("terraform".to_string(), "sig-a".to_string())]
    ));
}

/// ...and is asked again when the failure changes.
#[test]
fn a_carry_on_is_asked_again_when_the_check_starts_failing_differently() {
    let (fx, feed, mut agent, _) = failing_check_node(true);
    feed.fails_as("sig-a");
    run_babysitter(&fx, &mut agent);
    let d = unrelated_decisions(&fx).remove(0);
    fx.fleet
        .interview(ACTOR_USER, InterviewCommand::AnswerDecision { decision_id: d.id, option: Some(1), text: None })
        .unwrap();
    feed.new_head("def5678");
    feed.fails_as("sig-b");
    feed.repeats.store(true, std::sync::atomic::Ordering::SeqCst);
    let outcome = run_babysitter(&fx, &mut agent);
    assert!(agent.turns >= 2, "a different failure is work again");
    assert!(
        matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }),
        "{outcome:?}"
    );
    let all = unrelated_decisions(&fx);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all.iter().any(|d| crate::check_unrelated::signature_of(d) == "sig-b" && d.status == "pending"), "{all:?}");
}

/// A question the user has not answered survives a push that leaves the
/// failure as it was: it is neither withdrawn nor asked a second time.
#[test]
fn a_pending_question_survives_a_new_head_with_the_same_failure() {
    let (fx, feed, mut agent, _) = failing_check_node(true);
    feed.fails_as("sig-a");
    run_babysitter(&fx, &mut agent);
    feed.new_head("def5678");
    run_babysitter(&fx, &mut agent);
    let all = unrelated_decisions(&fx);
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0].status, "pending");
    assert_eq!(agent.turns, 1);
}

/// A question raised for an earlier head is withdrawn when a new commit
/// arrives: it is judged again, not answered for the wrong commit.
#[test]
fn a_question_for_an_earlier_head_is_withdrawn_by_a_new_commit() {
    let (fx, feed, mut agent, _) = failing_check_node(true);
    run_babysitter(&fx, &mut agent);
    assert_eq!(pending_requests(&fx).len(), 1);
    feed.new_head("def5678");
    run_babysitter(&fx, &mut agent);
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.contains("has a new head")), "{notes:?}");
    assert!(agent.turns >= 2);
}

/// Seen live (ENG-2504, gap 40): the agent asked about a failing check, a push
/// withdrew the question for the old head, the agent was sent back and asked
/// again, and so on; the rounds spent asking ran the budget out and the node
/// stopped `pr_stuck` with nothing for the user to answer. A round that ends in
/// a question is not a round of fixing.
#[test]
fn questions_withdrawn_for_new_heads_never_spend_the_round_budget() {
    let (fx, feed, mut agent, _) = failing_check_node(true);
    feed.repeats.store(true, std::sync::atomic::Ordering::SeqCst);
    // max_rounds is 2: more ask / new head / withdraw cycles than that.
    for n in 0..5 {
        let outcome = run_babysitter(&fx, &mut agent);
        assert!(
            matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::Decision { pending: 1 } }),
            "cycle {n}: {outcome:?}"
        );
        feed.new_head(&format!("def567{n}"));
    }
    let withdrawn = unrelated_decisions(&fx).iter().filter(|d| d.status == "withdrawn").count();
    assert!(withdrawn >= 3, "questions were withdrawn: {withdrawn}");
}

#[test]
fn the_round_limit_stops_a_review_however_new_the_findings_are() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = OwnReviewFeed::new(false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    for n in 0..REVIEW_ROUND_LIMIT as usize {
        seed_unclean_review(&fx, n);
    }
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::ReviewNotConverging { .. } }), "{outcome:?}");
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), REVIEW_ROUND_LIMIT as usize, "no review past the limit");
}

/// Seen live: a draft pull request on a busy repository got a full review of
/// every merge of the base into it (72 of them over a week), because any new
/// head, not a new change, made a review owed.
#[test]
fn a_head_that_only_merges_the_base_in_is_not_reviewed_again() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = Arc::new(MovingHeadFeed {
        inner: OwnReviewFeed::new(false),
        reads: Default::default(),
        moves: 8 * REVIEW_ROUND_LIMIT as usize,
        merge_only: true,
    });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    a_finding_before_the_pull_request(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let reviews = openings(&fx, ProtocolKind::Review).len();
    assert_eq!(reviews, 1, "one review covers every merge of the base: {outcome:?}");
}

/// Seen live: Start did nothing but fail the gate ("has not reviewed the
/// pull request's current head"). The review was called clear because only
/// the base had been merged in, while the gate compared heads exactly, so no
/// review was ever started. The cleared review now covers the new head.
#[test]
fn a_review_cleared_across_a_merge_of_the_base_passes_the_gate_on_the_new_head() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let feed = Arc::new(MovingHeadFeed {
        inner: OwnReviewFeed::new(false),
        reads: Default::default(),
        moves: 4,
        merge_only: true,
    });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    with_pr_draft_review(&fx);
    a_finding_before_the_pull_request(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1, "{outcome:?}");
    // By now the head has moved on, by merges of the base, and stays there.
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(openings(&fx, ProtocolKind::Review).len(), 1, "{outcome:?}");
    let heads = [("acme/app#42".to_string(), "head0004".to_string())].into();
    let gate = fx.fleet.read(|conn| crate::pr_draft_review::gate(conn, fx.node, &heads)).unwrap();
    assert!(gate.is_ok(), "{gate:?} {outcome:?}");
}

/// A base that moved is not work: no agent turn, no review, nothing woken.
#[test]
fn a_pull_request_only_behind_its_base_is_not_worked_on() {
    use Look::*;
    let (fx, _, mut agent) = scripted_pr(vec![Behind; 20]);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run_with(&fx.fleet, &mut agent, &mut StopAfter(40)).unwrap();
    assert_eq!(agent.turns, 0, "{outcome:?}");
}

/// ENG-3129: the agent pushed a prerequisite branch beside the pull request
/// and opened no pull request for it, so the main pull request's checks
/// failed on what only the prerequisite held and the user was asked about
/// them. A branch the node pushed with no pull request is the agent's work,
/// named in its turn, until the pull request exists.
#[test]
fn a_pushed_branch_without_a_pull_request_is_sent_to_the_agent_by_name() {
    let fx = setup();
    retire_outside_criteria(&fx);
    fx.fleet
        .enqueue(tod_store::fleet::FleetMutation::UpdateTaskTicket {
            id: fx.node.to_string(),
            ticket: Some("ENG-9".into()),
        })
        .unwrap();
    fx.fleet
        .enqueue(tod_store::fleet::FleetMutation::UpdateTaskBranch {
            id: fx.node.to_string(),
            branch: Some("task/ENG-9-main-change".into()),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().ok();

    struct Bare {
        open: Arc<std::sync::atomic::AtomicBool>,
        prefixes: std::sync::Mutex<Vec<String>>,
    }
    impl crate::pr_readiness::PrFeed for Bare {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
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
                    draft: true,
                    open: true,
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![],
            })
        }
        fn branches_without_pr(&self, _: &tod_store::github::NodePr, prefix: &str) -> Result<Vec<String>, String> {
            self.prefixes.lock().unwrap().push(prefix.to_string());
            Ok(if self.open.load(std::sync::atomic::Ordering::SeqCst) {
                vec!["task/ENG-9-mirror-images".to_string()]
            } else {
                Vec::new()
            })
        }
    }
    let open = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let feed = Arc::new(Bare { open: open.clone(), prefixes: Default::default() });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    // The agent opens the pull request when told which branch has none.
    agent.pr_hook = Some(Arc::new(move |sent: &str| {
        if sent.contains("task/ENG-9-mirror-images") {
            open.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }));
    let log = agent.log.clone();
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let told: Vec<String> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, sent)| sent.contains("acme/app:task/ENG-9-mirror-images") && sent.contains("no pull request"))
        .map(|(_, s)| s.clone())
        .collect();
    assert!(!told.is_empty(), "the agent was never told the branch has no pull request: {outcome:?}");
    // The siblings are found by the node's branch up to its ticket.
    assert!(feed.prefixes.lock().unwrap().iter().all(|p| p == "task/ENG-9"), "{:?}", feed.prefixes.lock().unwrap());
    assert!(!matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::PrBlocked { .. } }), "{outcome:?}");
}

/// A pull request behind its base, with a thread to answer: tod merges the
/// base in on GitHub itself (its Update branch button) before the agent's
/// turn, notes it on the node's Activity, and the agent is not told to merge
/// the base. A branch that conflicts is not updated: that is the agent's.
#[test]
fn a_branch_only_behind_is_updated_on_github_without_the_agent() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Behind {
        behind: std::sync::Mutex<bool>,
        conflict: bool,
        /// GitHub's snapshot shows no conflict, but its update-branch call
        /// answers "merge conflict between base and head" (ENG-3559).
        refuses: bool,
        updates: AtomicUsize,
        asked: AtomicUsize,
        turns: Arc<AtomicUsize>,
    }
    impl crate::pr_readiness::PrFeed for Behind {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            let mut snap = AwaitingReview.snapshot(pr)?;
            let behind = *self.behind.lock().unwrap();
            snap.status.behind_by = Some(if behind { 3 } else { 0 });
            if self.conflict {
                snap.status.mergeable = Some(false);
                snap.status.mergeable_state = Some("dirty".into());
            }
            snap.status.head_sha = Some(format!("head{}", self.updates.load(Ordering::SeqCst)));
            snap.status.base_ref = Some("main".into());
            if self.turns.load(Ordering::SeqCst) == 0 {
                snap.threads = vec![tod_store::github::ReviewThread {
                    id: "PRRT_1".into(),
                    resolved: false,
                    outdated: false,
                    path: Some("src/a.rs".into()),
                    line: Some(1),
                    comments: vec![],
                }];
            }
            Ok(snap)
        }
        fn update_branch(&self, _: &tod_store::github::NodePr) -> Result<crate::pr_readiness::BaseMerge, String> {
            assert!(!self.conflict, "a conflicting branch is the agent's to merge");
            assert_eq!(self.turns.load(Ordering::SeqCst), 0, "updated before the agent's turn");
            self.asked.fetch_add(1, Ordering::SeqCst);
            if self.refuses {
                return Ok(crate::pr_readiness::BaseMerge::Conflict("merge conflict between base and head".into()));
            }
            self.updates.fetch_add(1, Ordering::SeqCst);
            *self.behind.lock().unwrap() = false;
            Ok(crate::pr_readiness::BaseMerge::Merged)
        }
    }
    for (conflict, refuses) in [(false, false), (true, false), (false, true)] {
        let fx = bare();
        retire_outside_criteria(&fx);
        let turns = Arc::new(AtomicUsize::new(0));
        let feed = Arc::new(Behind {
            behind: std::sync::Mutex::new(true),
            conflict,
            refuses,
            updates: AtomicUsize::new(0),
            asked: AtomicUsize::new(0),
            turns: turns.clone(),
        });
        crate::pr_readiness::set_feed_override(Some(feed.clone()));
        linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
        let mut agent = FakeAgent::new(&fx.fleet);
        agent.shared_turns = Some(turns);
        let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent);
        let notes: Vec<String> = fx
            .fleet
            .read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?))
            .unwrap()
            .into_iter()
            .filter(|e| e.title.contains("with its base branch"))
            .map(|e| e.title)
            .collect();
        if refuses {
            // The run is not stopped, and GitHub is asked once for this head.
            assert!(!matches!(outcome, Ok(Outcome::Stopped { .. })), "{outcome:?}");
            assert_eq!(feed.asked.load(Ordering::SeqCst), 1, "asked again for a head it refused");
            assert!(agent.turns > 0, "the conflict goes to the agent");
            let told = agent.log.lock().unwrap().iter().any(|(_, sent)| sent.contains("conflicts with its base"));
            assert!(told, "the agent was not told of the conflict");
            let github_failed = fx
                .fleet
                .read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?))
                .unwrap()
                .into_iter()
                .any(|e| e.title.contains("could not be read"));
            assert!(!github_failed);
        } else if conflict {
            assert_eq!(feed.updates.load(Ordering::SeqCst), 0);
            assert!(agent.turns > 0, "the conflict goes to the agent");
            assert!(notes.is_empty(), "{notes:?}");
        } else {
            assert_eq!(feed.updates.load(Ordering::SeqCst), 1, "updated once, before the agent's turn");
            assert!(agent.turns > 0, "the thread still goes to the agent");
            assert_eq!(notes, ["Updated acme/app#42 with its base branch"]);
        }
    }
}

/// find-it-first 6h: every review round is two fresh sessions at once, the
/// main reviewer (the round's lead) and the risk reviewer, recording into
/// the node's one findings list; their openings are the same up to each
/// one's assignment. `--agent mock` plays both.
#[test]
fn every_review_round_runs_a_main_and_a_risk_reviewer_with_one_shared_opening() {
    use tod_store::review::Reviewer;
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(outcome, Outcome::Done);
    let steps: Vec<&str> = pilot.state().steps.iter().map(|s| s.step.as_str()).filter(|s| s.starts_with("review")).collect();
    // The mock finds one thing in the first round and nothing in the second.
    assert_eq!(steps.iter().filter(|s| **s == "review").count(), 2, "{steps:?}");
    assert_eq!(steps.iter().filter(|s| **s == "review (risk reviewer)").count(), 2, "{steps:?}");
    let reviews: Vec<_> = fx
        .fleet
        .read(|conn| Ok(ConversationRepo::new(conn).conversations_for_focus(Focus::Node(fx.node))?))
        .unwrap()
        .into_iter()
        .filter(|c| c.protocol == ProtocolKind::Review)
        .collect();
    let mains: Vec<_> = reviews.iter().filter(|c| c.reviewer == Some(Reviewer::Main)).collect();
    let risks: Vec<_> = reviews.iter().filter(|c| c.reviewer == Some(Reviewer::Risk)).collect();
    assert_eq!((mains.len(), risks.len(), reviews.len()), (2, 2, 4), "{reviews:#?}");
    for main in &mains {
        let partner: Vec<_> = risks.iter().filter(|r| r.review_round == Some(main.id)).collect();
        assert_eq!(partner.len(), 1, "each round has one risk reviewer");
        assert!(fx.fleet.read(|conn| tod_store::review::round::done(conn, main.id)).unwrap());
        // The same opening up to the assignment, byte for byte.
        let opening = |id| fx.fleet.read(|conn| ConversationRepo::new(conn).opening_context(id)).unwrap().unwrap();
        let (main_opening, risk_opening) = (opening(main.id), opening(partner[0].id));
        let (main_shared, main_assignment) = main_opening.split_once("# Your assignment").expect("the main reviewer's assignment");
        let (risk_shared, risk_assignment) = risk_opening.split_once("# Your assignment").expect("the risk reviewer's assignment");
        assert_eq!(main_shared, risk_shared, "the shared opening differs");
        assert_ne!(main_assignment, risk_assignment);
        assert!(risk_assignment.contains("(`data-writes`)"), "{risk_assignment}");
    }
    // One findings list, each finding naming the reviewer that recorded it.
    let findings = fx.fleet.read(|conn| Ok(tod_store::review::ReviewRepo::new(conn).list_for_node(fx.node)?)).unwrap();
    assert!(!findings.is_empty());
    assert!(findings.iter().all(|f| f.reviewer.is_some()), "{findings:#?}");
    fx.fleet.read(|conn| {
        for finding in findings {
            let lesson = tod_store::lessons::by_event(conn, &format!("finding:{}", finding.id))?
                .expect("leaving review captured its finding");
            assert_eq!(lesson.attribution.review_finding_id, Some(finding.id));
        }
        Ok(())
    }).unwrap();
}

/// Item 9: findings that share a root cause across three review rounds send
/// the task back to design, as the autopilot, with the findings as reason and
/// evidence, instead of a fourth round.
#[test]
fn a_root_cause_that_comes_back_in_three_rounds_sends_the_task_to_design() {
    let fx = setup();
    set_review_round_limit(&fx, 5);
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.review_never_clean = true;
    agent.review_root_cause = Some("The cache is trusted after a write".into());
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let rows = fx
        .fleet
        .read(|conn| Ok(tod_store::send_back::SendBackRepo::new(conn).list_for_node(fx.node)?))
        .unwrap();
    let first = rows.first().unwrap_or_else(|| panic!("no send-back: {outcome:?}"));
    assert_eq!((first.from_state.as_str(), first.to_state.as_str()), ("review", "design"), "{outcome:?}");
    assert!(first.moved(), "{first:?}");
    assert!(first.reason.contains("root cause \"The cache is trusted after a write\" across 3 review rounds"), "{}", first.reason);
    assert_eq!(first.evidence.len(), 3, "the three rounds' findings");
    assert!(first.evidence.iter().all(|e| e.kind == "finding"));
    // Three rounds, then design: no fourth review in that stay.
    let reviews_before: Vec<_> = pilot
        .state()
        .steps
        .iter()
        .filter(|s| s.at_ms <= first.created_at && s.step == "review")
        .collect();
    assert_eq!(reviews_before.len(), 3, "{:#?}", pilot.state().steps);
}

/// Item 9, the other trigger: fixes that add more findings than they close,
/// twice in a row, send the task back to design. A review that never comes
/// back clean but neither repeats a cause nor grows is left to the round limit
/// (`a_review_that_never_comes_back_clean_stops_for_the_user_after_the_round_limit`).
#[test]
fn fixes_that_keep_adding_findings_send_the_task_to_design() {
    let fx = setup();
    set_review_round_limit(&fx, 5);
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.review_never_clean = true;
    // Each review records one more finding than the one before.
    agent.review_growing = true;
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let rows = fx
        .fleet
        .read(|conn| Ok(tod_store::send_back::SendBackRepo::new(conn).list_for_node(fx.node)?))
        .unwrap();
    let first = rows.first().unwrap_or_else(|| panic!("no send-back: {outcome:?}"));
    assert_eq!((first.from_state.as_str(), first.to_state.as_str()), ("review", "design"));
    assert!(first.reason.contains("fix rounds in a row added more review findings than they closed"), "{}", first.reason);
}

/// Item 10's gap: with the review steps on, `pr_review` works like
/// `pr_draft`. The agent commits the feedback's change without pushing, tod's
/// Review → Fix → Review loop runs on the local head, and only then is it
/// pushed, as tod's own push, never an unreviewed one.
#[test]
fn pr_review_feedback_is_reviewed_before_it_is_pushed_and_not_flagged() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let dir = git_workspace(&fx);
    with_pr_draft_review(&fx);
    let feed = BranchFeed::new(&dir, vec![review_thread("PRRT_1", "src/lib.rs", 2, "Rename b.")], false);
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let mut agent = branch_agent(&fx, &dir, &feed, edit_and_commit);
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let steps = steps_of(&turn_labels(&agent));
    // The review is preceded by the stay's guidance selection against the
    // change (`crate::guidance`).
    assert_eq!(
        steps.get(..6),
        Some(&["pr:change", "guidance", "review", "fix", "review", "pr:push"].map(String::from)[..]),
        "{steps:?} {outcome:?}"
    );
    let head = git_in(&dir, &["rev-parse", "HEAD"]);
    assert_eq!(*feed.pushed.lock().unwrap(), head, "pushed once the review was clean");
    let pushes = pr_pushes(&fx);
    assert!(
        pushes.iter().any(|(verdict, protocol)| verdict == "pushed_by_tod" && protocol.as_deref() == Some("pr")),
        "the push turn's head is tod's own: {pushes:?}"
    );
    assert!(pushes.iter().all(|(verdict, _)| verdict != "unreviewed"), "{pushes:?}");
    assert!(failed_notes(&fx).is_empty(), "{:?}", failed_notes(&fx));
}

/// Seen live (2026-11-21): a supervisor failed before syncing, so the pull
/// request the agent had opened (`tod-cli pr link`) never reached the app and
/// nothing looked at it. A look that acts finds the node's pull request on
/// GitHub from its repository and branch, with no sandbox, and links it; the
/// supervisor's own look (observing) does not.
#[test]
fn a_pull_request_whose_link_never_arrived_is_found_on_github_by_the_nodes_branch() {
    use tod_store::github::{PrSnapshot, PrStatus, PullState, PullSummary};
    struct Feed;
    impl crate::pr_readiness::PrFeed for Feed {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(PrSnapshot {
                status: PrStatus {
                    mergeable: Some(true),
                    mergeable_state: Some("draft".into()),
                    behind_by: Some(0),
                    draft: true,
                    open: true,
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![],
            })
        }
        fn branch_prs(&self, owner: &str, repo: &str, branch: &str) -> Result<Vec<PullSummary>, String> {
            assert_eq!((owner, repo, branch), ("acme", "app", "task/x"));
            let pull = |number: i64, state| PullSummary {
                number,
                title: "t".into(),
                url: format!("https://github.com/acme/app/pull/{number}"),
                state,
                author: None,
                head: branch.into(),
                base: "main".into(),
                updated_at: "2026-11-21T10:00:00Z".into(),
            };
            Ok(vec![pull(3, PullState::Closed), pull(9, PullState::Open)])
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    crate::pr_readiness::set_feed_override(Some(Arc::new(Feed)));
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: fx.node, capabilities: vec![Capability::Ticket] })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet
        .enqueue(tod_store::fleet::FleetMutation::UpdateTaskBranch { id: fx.node.to_string(), branch: Some("task/x".into()) })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().ok();
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "pr_draft").unwrap();
    {
        let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        tod_store::cloud_nodes::upsert(&conn, fx.node, "tod-x-abc123", "alice", 1).unwrap();
        tod_store::cloud_nodes::set_ownership(
            &conn,
            fx.node,
            &tod_store::cloud_nodes::Ownership { workspace: None, owner_client: None, repo: Some("acme/app".into()) },
        )
        .unwrap();
    }
    fx.fleet.reload_if_stale().ok();
    let linked = |fx: &Fixture| {
        fx.fleet.read(|conn| tod_store::github::NodePrRepo::new(conn).read(fx.node)).unwrap().prs.len()
    };

    // The supervisor's own look never links.
    let found = super::check_github_as(&fx.fleet, fx.node, &fx.root, "pr_draft", super::GithubLook::Observe).unwrap();
    assert!(matches!(found, super::GithubCheck::NothingToWaitOn), "{found:?}");
    assert_eq!(linked(&fx), 0);

    // The look that acts links the open one (not the closed one), and goes on.
    let found = super::check_github_as(&fx.fleet, fx.node, &fx.root, "pr_draft", super::GithubLook::Act).unwrap();
    assert!(matches!(found, super::GithubCheck::Waiting { .. }), "{found:?}");
    let links = fx.fleet.read(|conn| tod_store::github::NodePrRepo::new(conn).read(fx.node)).unwrap();
    assert_eq!(links.prs.iter().map(|p| p.pr_number).collect::<Vec<_>>(), vec![9]);
    let notes = fx.fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)?)).unwrap();
    assert!(notes.iter().any(|e| e.title.starts_with("Linked https://github.com/acme/app/pull/9")), "{notes:?}");
    crate::pr_readiness::set_feed_override(None);
}

/// Shepherd gap 160 (ENG-3559): the merge tod makes when it brings origin's
/// branch into the checkout before a push became the pull request's head and
/// was flagged "Unreviewed push", though it holds only the reviewed head and
/// what origin already had. Anything else that looks like it (a change of its
/// own, a conflict resolved one way, a dropped side, a local-only second
/// parent with the same subject, a first parent nothing covered) is still
/// unreviewed.
#[test]
fn tods_bring_in_merge_of_origins_branch_is_not_an_unreviewed_push() {
    // (case, first parent told to tod, flagged)
    let cases = [
        ("clean", true, false),
        ("extra_file", true, true),
        ("uncovered", false, true),
        ("conflict_to_first", true, true),
        ("forged_local_second_parent", true, true),
        ("drops_origins_side", true, true),
        ("launders_a_flagged_head", true, true),
    ];
    for (case, told, flagged) in cases {
        let fx = setup();
        retire_outside_criteria(&fx);
        let dir = git_workspace(&fx);
        with_pr_draft_review(&fx);
        let feed = BranchFeed::new(&dir, Vec::new(), false);
        let feed_dyn: Arc<dyn crate::pr_readiness::PrFeed> = feed.clone();
        linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
        let check = |expected: &[String]| {
            crate::pr_pushes::check(&fx.fleet, feed_dyn.as_ref(), fx.node, None, expected).unwrap().unwrap()
        };
        assert!(check(&[]).is_empty(), "the first head is the baseline");
        let base = git_in(&dir, &["rev-parse", "HEAD"]);
        // Someone else's push (a merge of the base on GitHub): origin's tip.
        git_in(&dir, &["checkout", "-q", "-b", "side"]);
        if case == "conflict_to_first" {
            std::fs::write(dir.join("src/lib.rs"), "fn a() { 1 }\nfn b() {}\n").unwrap();
        } else {
            std::fs::write(dir.join("other.txt"), "origin's own change\n").unwrap();
        }
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-q", "-m", "origin moved"]);
        git_in(&dir, &["update-ref", "refs/remotes/origin/task", "HEAD"]);
        let origin_tip = git_in(&dir, &["rev-parse", "HEAD"]);
        if case == "launders_a_flagged_head" {
            // An agent pushed it: recorded unreviewed, and no review clears it.
            *feed.pushed.lock().unwrap() = origin_tip.clone();
            assert_eq!(check(&[]).len(), 1, "the agent's push is flagged");
        }
        // A commit only this checkout has.
        git_in(&dir, &["checkout", "-q", "-b", "localonly", &base]);
        std::fs::write(dir.join("local.txt"), "never on origin\n").unwrap();
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-q", "-m", "local only"]);
        git_in(&dir, &["checkout", "-q", "task"]);
        // The checkout's own reviewed commit, then the merge.
        let line = if case == "conflict_to_first" { "fn a() { 2 }" } else { "fn a() {}" };
        std::fs::write(dir.join("src/lib.rs"), format!("{line}\nfn b() {{}}\nfn c() {{}}\n")).unwrap();
        git_in(&dir, &["commit", "-q", "-am", "the reviewed change"]);
        let reviewed = git_in(&dir, &["rev-parse", "HEAD"]);
        match case {
            "extra_file" => {
                git_in(&dir, &["merge", "--no-edit", "--no-commit", "origin/task"]);
                std::fs::write(dir.join("smuggled.txt"), "unreviewed\n").unwrap();
                git_in(&dir, &["add", "-A"]);
                git_in(&dir, &["commit", "-q", "--no-edit"]);
            }
            "conflict_to_first" => {
                let merge = std::process::Command::new("git").arg("-C").arg(&dir).args(["merge", "--no-edit", "origin/task"]).output().unwrap();
                assert!(!merge.status.success(), "a conflict");
                git_in(&dir, &["checkout", "--ours", "src/lib.rs"]);
                git_in(&dir, &["add", "-A"]);
                git_in(&dir, &["commit", "-q", "--no-edit"]);
            }
            "forged_local_second_parent" => {
                git_in(&dir, &["merge", "--no-ff", "-m", "Merge remote-tracking branch 'origin/task' into task", "localonly"]);
            }
            "drops_origins_side" => {
                git_in(&dir, &["merge", "--no-edit", "-s", "ours", "origin/task"]);
            }
            _ => {
                git_in(&dir, &["merge", "--no-edit", "origin/task"]);
            }
        }
        let merge = git_in(&dir, &["rev-parse", "HEAD"]);
        // The push moves the remote-tracking branch to the merge.
        git_in(&dir, &["update-ref", "refs/remotes/origin/task", &merge]);
        *feed.pushed.lock().unwrap() = merge;
        // What tod holds: its own reviewed head, and origin's tip (its Update
        // branch's head, remembered when it called the API).
        let mut told_heads = vec![origin_tip];
        if told {
            told_heads.push(reviewed);
        }
        let unreviewed = check(&told_heads);
        assert_eq!(!unreviewed.is_empty(), flagged, "{case}: {unreviewed:?} {:?}", pr_pushes(&fx));
        assert_eq!(failed_notes(&fx).is_empty(), !flagged, "{case}: {:?}", failed_notes(&fx));
    }
}

/// Gap 174 (ENG-3557): an approved pull request that is only behind its base
/// (no conflict) is updated by tod at once, whatever the housekeeping gap, and
/// the node never waits for "a review" it already has nor stops for a person
/// over "behind its base".
#[test]
fn an_approved_pull_request_behind_its_base_is_updated_by_tod_not_waited_on() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct ApprovedBehind {
        behind: std::sync::Mutex<bool>,
        updates: AtomicUsize,
    }
    impl crate::pr_readiness::PrFeed for ApprovedBehind {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            let mut snap = AwaitingReview.snapshot(pr)?;
            snap.status.mergeable_state = Some("clean".into());
            snap.status.behind_by = Some(if *self.behind.lock().unwrap() { 4 } else { 0 });
            snap.status.head_sha = Some(format!("head{}", self.updates.load(Ordering::SeqCst)));
            snap.status.base_ref = Some("main".into());
            snap.reviews = vec![tod_store::github::PrReview {
                id: None,
                author_kind: None,
                author: Some("sunnyp06".into()),
                submitted_at: "2026-11-24T17:26:52Z".into(),
                state: "APPROVED".into(),
                body: String::new(),
            }];
            Ok(snap)
        }
        fn update_branch(&self, _: &tod_store::github::NodePr) -> Result<crate::pr_readiness::BaseMerge, String> {
            self.updates.fetch_add(1, Ordering::SeqCst);
            *self.behind.lock().unwrap() = false;
            Ok(crate::pr_readiness::BaseMerge::Merged)
        }
    }
    // The observing look (the run's own hold, Check now) is no wait for a review.
    let fx = bare();
    retire_outside_criteria(&fx);
    let feed = Arc::new(ApprovedBehind { behind: std::sync::Mutex::new(true), updates: AtomicUsize::new(0) });
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let found = super::check_now(&fx.fleet, fx.node, &fx.root).unwrap();
    assert!(!matches!(found, super::GithubCheck::Waiting { .. }), "approved, so no review to wait for: {found:?}");
    assert_eq!(feed.updates.load(Ordering::SeqCst), 0, "an observing look does not act");

    // The run updates it, though the last update was a moment ago.
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).with_housekeeping_gap(Duration::from_secs(3600));
    pilot.state.loops.pr_base_updated_at_ms = state::now_ms();
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(feed.updates.load(Ordering::SeqCst), 1, "{outcome:?}");
    assert!(!matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::FailingCriteria { .. } }), "{outcome:?}");
    assert!(!matches!(&outcome, Outcome::Waiting { what, .. } if what.contains("a review")), "{outcome:?}");
    assert_eq!(agent.turns, 0, "no agent turn for a base that only moved");
}

/// Gap 175: the gate's safety net for an approved pull request that is only
/// behind its base (`Autopilot::up_to_date_net`, shared by the local gate and
/// the workflow's): it waits and is bounded, a conflict skips it, and a
/// refused update surfaces as a failed look.
mod up_to_date_net {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Feed {
        approved: bool,
        conflict: bool,
        update_error: bool,
        updates: AtomicUsize,
    }
    impl Feed {
        fn new(approved: bool, conflict: bool, update_error: bool) -> Arc<Self> {
            Arc::new(Self { approved, conflict, update_error, updates: AtomicUsize::new(0) })
        }
    }
    impl crate::pr_readiness::PrFeed for Feed {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            let mut snap = AwaitingReview.snapshot(pr)?;
            // Once tod has updated the branch it shows as up to date (else tod waits two minutes for GitHub to show it).
            let updated = !self.update_error && self.updates.load(Ordering::SeqCst) > 0;
            snap.status.behind_by = Some(if updated { 0 } else { 4 });
            snap.status.head_sha = Some(format!("head{}", if self.update_error { 0 } else { self.updates.load(Ordering::SeqCst) }));
            snap.status.base_ref = Some("main".into());
            if self.conflict {
                snap.status.mergeable = Some(false);
                snap.status.mergeable_state = Some("dirty".into());
            } else if self.approved {
                snap.status.mergeable_state = Some("clean".into());
            }
            if self.approved {
                snap.reviews = vec![tod_store::github::PrReview {
                    id: None,
                    author_kind: None,
                    author: Some("sunnyp06".into()),
                    submitted_at: "2026-11-24T17:26:52Z".into(),
                    state: "APPROVED".into(),
                    body: String::new(),
                }];
            }
            Ok(snap)
        }
        fn update_branch(&self, _: &tod_store::github::NodePr) -> Result<crate::pr_readiness::BaseMerge, String> {
            self.updates.fetch_add(1, Ordering::SeqCst);
            if self.update_error {
                return Err("GitHub said 502 on update-branch".into());
            }
            Ok(crate::pr_readiness::BaseMerge::Merged)
        }
    }

    fn node(feed: Arc<Feed>) -> Fixture {
        let fx = bare();
        retire_outside_criteria(&fx);
        // Only the up-to-date criterion is live, as it alone is under test.
        let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        conn.execute(
            "UPDATE gate_criteria SET active = 1 WHERE slug = ?1",
            [tod_store::outline::repos::gate::PR_APPROVED_UP_TO_DATE_SLUG],
        )
        .unwrap();
        drop(conn);
        fx.fleet.reload_if_stale().ok();
        crate::pr_readiness::set_feed_override(Some(feed));
        linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
        fx
    }

    fn gate(fx: &Fixture) -> crate::phase::GateCheck {
        crate::phase::settle_gate_notifying(&fx.fleet, fx.node, "task/{slug}", &mut |_| {}).unwrap()
    }

    #[test]
    fn a_gate_failing_only_on_behind_waits_and_is_bounded() {
        let fx = node(Feed::new(true, false, false));
        let gate = gate(&fx);
        assert!(!gate.clear());
        let mut pilot = autopilot(&fx, Budget::default());
        // Another phase's gate is never this wait.
        assert!(pilot.up_to_date_net(&fx.fleet, &mut (), "pr_draft", &gate).unwrap().is_none());
        let first = pilot.up_to_date_net(&fx.fleet, &mut (), "pr_review", &gate).unwrap();
        assert!(matches!(&first, Some(Outcome::Waiting { what, .. }) if what.contains("up to date")), "{first:?}");
        // The same failure over and over stops, naming why.
        pilot.state.loops.up_to_date_waits = 20;
        let last = pilot.up_to_date_net(&fx.fleet, &mut (), "pr_review", &gate).unwrap();
        assert!(
            matches!(&last, Some(Outcome::NeedsHuman { reason: NeedsHuman::PrStuck { why } }) if why.contains("still behind")),
            "{last:?}"
        );
    }

    fn pr_change(made_at_ms: Option<i64>) -> super::super::state::PrChange {
        super::super::state::PrChange {
            started_ms: crate::autopilot::state::now_ms(),
            before: "Cofactr/flagship#6827=d7ac92".into(),
            made_at_ms,
            changed: false,
            conflict: false,
            held: false,
        }
    }

    /// Gap 179 (ENG-3557): a round that began and never recorded a change (a
    /// stop or a restart in its turn) stayed `pr_change` for hours and kept
    /// tod from updating an approved, behind branch.
    #[test]
    fn a_stale_empty_pr_change_does_not_stop_tod_updating_an_approved_behind_branch() {
        let feed = Feed::new(true, false, false);
        let fx = node(feed.clone());
        let mut agent = FakeAgent::new(&fx.fleet);
        let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
        pilot.state.pr_change = Some(pr_change(None));
        let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
        assert!(feed.updates.load(Ordering::SeqCst) >= 1, "{outcome:?}");
        assert!(pilot.state.pr_change.is_none(), "the empty round is dropped");
    }

    /// A change the agent made and tod has not reviewed or pushed does block
    /// the update, and the stop says so.
    #[test]
    fn a_pending_change_blocks_the_update_and_the_stuck_message_names_it() {
        let feed = Feed::new(true, false, false);
        let fx = node(feed.clone());
        let gate = gate(&fx);
        let mut pilot = autopilot(&fx, Budget::default());
        pilot.state.pr_change = Some(pr_change(Some(crate::autopilot::state::now_ms())));
        assert!(matches!(pilot.up_to_date_net(&fx.fleet, &mut (), "pr_review", &gate).unwrap(), Some(Outcome::Waiting { .. })));
        pilot.state.loops.up_to_date_waits = 20;
        let last = pilot.up_to_date_net(&fx.fleet, &mut (), "pr_review", &gate).unwrap();
        assert!(
            matches!(&last, Some(Outcome::NeedsHuman { reason: NeedsHuman::PrStuck { why } }) if why.contains("awaiting review or push")),
            "{last:?}"
        );
    }

    #[test]
    fn a_conflict_never_gets_the_wait() {
        let fx = node(Feed::new(true, true, false));
        let gate = gate(&fx);
        assert!(!gate.clear());
        let mut pilot = autopilot(&fx, Budget::default());
        assert!(pilot.up_to_date_net(&fx.fleet, &mut (), "pr_review", &gate).unwrap().is_none());
    }

    #[test]
    fn unapproved_and_behind_keeps_waiting_for_the_person() {
        let feed = Feed::new(false, false, false);
        let fx = node(feed.clone());
        let mut agent = FakeAgent::new(&fx.fleet);
        let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
        assert!(matches!(&outcome, Outcome::Waiting { what, .. } if what.contains("a review")), "{outcome:?}");
        assert_eq!(feed.updates.load(Ordering::SeqCst), 0, "a review not yet given: the base is not merged in");
        assert_eq!(agent.turns, 0);
    }

    #[test]
    fn a_refused_update_is_a_failed_look_not_a_stop_for_a_person() {
        let feed = Feed::new(true, false, true);
        let fx = node(feed.clone());
        let mut agent = FakeAgent::new(&fx.fleet);
        let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
        assert!(feed.updates.load(Ordering::SeqCst) >= 1);
        let text = format!("{outcome:?}");
        assert!(text.contains("502 on update-branch"), "{text}");
        assert!(!matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::FailingCriteria { .. } }), "{text}");
    }
}

/// GitHub where some pull requests are merged (at `at`) with a check failing
/// since, and the rest are open with the same check failing.
struct SomeMerged {
    merged: Vec<i64>,
    at: String,
}

impl SomeMerged {
    fn now(merged: &[i64]) -> Arc<Self> {
        Arc::new(Self { merged: merged.to_vec(), at: chrono::Utc::now().to_rfc3339() })
    }
}

impl crate::pr_readiness::PrFeed for SomeMerged {
    fn viewer_login(&self) -> Result<String, String> {
        Ok("tod-test-user".to_string())
    }
    fn snapshot(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        let mut snap = AwaitingReview.snapshot(pr)?;
        let merged = self.merged.contains(&pr.pr_number);
        snap.status.merged = merged;
        snap.status.open = !merged;
        snap.status.draft = !merged;
        snap.status.checks = Some("failure".into());
        snap.status.failing_checks = vec!["cleanup / cleanup".into()];
        Ok(snap)
    }
    fn merge(&self, pr: &tod_store::github::NodePr) -> Result<tod_store::github::PrMerge, String> {
        let merged = self.merged.contains(&pr.pr_number);
        Ok(tod_store::github::PrMerge {
            title: "Mock change".into(),
            merged,
            merged_at: merged.then(|| self.at.clone()),
            merge_commit_sha: None,
        })
    }
}

const PR_42: &str = "https://github.com/acme/app/pull/42";
const PR_43: &str = "https://github.com/acme/app/pull/43";

/// Whether an agent worked on the pull request: any turn of a `Pr`, `Fix`,
/// `QuickFix` or `Review` session.
fn pr_sessions(fx: &Fixture) -> usize {
    [ProtocolKind::Pr, ProtocolKind::Fix, ProtocolKind::QuickFix, ProtocolKind::Review]
        .into_iter()
        .map(|kind| openings(fx, kind).len())
        .sum()
}

/// The states the run moved the node through.
fn moves(pilot: &Autopilot) -> Vec<String> {
    pilot.state().steps.iter().map(|s| format!("{} {}->{}", s.step, s.from, s.to)).collect()
}

/// The pull request was merged while the node sat in `pr`, and a check that ran
/// on the merge fails. The real gates move the node to `merged` with no agent
/// on it, with no Files to run one in, and past a configured check.
#[test]
fn a_pull_request_merged_in_pr_moves_the_node_on_whatever_its_checks_say() {
    for state in ["pr", "pr_draft", "pr_review"] {
        let fx = setup();
        with_check(&fx, state, "never passes", "exit 1");
        linked_to_prs(&fx, state, &[PR_42]);
        fx.fleet
            .enqueue_outline(OutlineMutation::DisableCapability {
                node_id: fx.node,
                capability: Capability::Files,
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        crate::pr_readiness::set_feed_override(Some(SomeMerged::now(&[42])));
        let mut agent = FakeAgent::new(&fx.fleet);
        let mut pilot = autopilot(&fx, Budget::default());
        // What `merged` does next (its phase agent) is not this test's.
        let outcome = pilot.run(&fx.fleet, &mut agent);
        assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "merged", "{state}: {outcome:?}");
        assert_eq!(pr_sessions(&fx), 0, "{state}");
        assert!(moves(&pilot).iter().any(|m| m == "advance pr_review->approved"), "{:?}", moves(&pilot));
    }
}

/// One of two pull requests is merged: the node is not, and its agent still
/// works on the open one.
#[test]
fn one_merged_and_one_open_pull_request_is_not_merged() {
    let fx = setup();
    linked_to_prs(&fx, "pr", &[PR_42, PR_43]);
    crate::pr_readiness::set_feed_override(Some(SomeMerged::now(&[42])));
    let look = |state: &str| fx.fleet.read_detached(|conn| crate::merged_prs::look(conn, fx.node, state)).unwrap();
    for state in crate::merged_prs::STATES {
        assert_eq!(look(state), Merge::Unsettled, "{state}");
    }
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget { max_run_sessions: 1, ..Default::default() });
    pilot.run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(openings(&fx, ProtocolKind::Pr).len(), 1, "the agent works on the open one");
    let state = lifecycle::current_state(&fx.fleet, fx.node).unwrap();
    assert!(matches!(state.as_str(), "pr" | "pr_draft"), "{state}");

    crate::pr_readiness::set_feed_override(Some(SomeMerged::now(&[42, 43])));
    assert!(matches!(look("pr"), Merge::Merged(_)), "{:?}", look("pr"));
}

/// A node sent back after its pull request merged comes to `pr` with new work:
/// the old merge does not cover it, so the agent looks as before.
#[test]
fn a_merge_from_before_this_stay_in_pr_does_not_skip_the_agent() {
    let fx = setup();
    linked_to_prs(&fx, "pr", &[PR_42]);
    crate::pr_readiness::set_feed_override(Some(Arc::new(SomeMerged {
        merged: vec![42],
        at: "2026-03-01T00:00:00Z".into(),
    })));
    let mut agent = FakeAgent::new(&fx.fleet);
    autopilot(&fx, Budget { max_run_sessions: 1, ..Default::default() }).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(openings(&fx, ProtocolKind::Pr).len(), 1);
}

/// GitHub that cannot be read is said, never taken as "not merged".
#[test]
fn an_unreadable_merge_in_pr_is_reported_and_starts_no_agent() {
    let fx = setup();
    linked_to_prs(&fx, "pr", &[PR_42]);
    crate::pr_readiness::set_feed_override(Some(FailingGithub::new("401 Bad credentials")));
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert!(format!("{outcome:?}").contains("401 Bad credentials"), "{outcome:?}");
    assert_eq!(agent.turns, 0);
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "pr");
}
