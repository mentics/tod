//! Run the local autopilot in a fresh root with the replay write guard on.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tod_agent::{AgentLaunchOptions, AgentPlatform, MockAgentProvider, MockReply};
use tod_store::{
    fleet::{
        FleetStore, Workdir,
        node_actions::resolve_files_for_node,
        repos::files_place::{FilesPlace, FilesPlaceRepo},
    },
    improvement_cases::{Evidence, Pin},
    improvement_changes,
    interview::{ACTOR_ENV, InterviewCommand},
    outline::{
        Capability, EXTRA_CONTENT_DETAILS, OutlineMutation,
        repos::{NodeRepo, ObligationRepo, PlanStepRepo, obligations::NodeObligation},
    },
    send_back::SendBackRepo,
};
use uuid::Uuid;

use super::{Checkout, DEFAULT_IMAGE, Model, Provider, prepare};
use crate::{
    autopilot::{Autopilot, Boundary, Budget, Outcome, StepHook},
    conversation::{ConversationConfig, mock},
    media::MediaPaths,
};

#[derive(Debug, Serialize, Deserialize)]
struct Obligation {
    kind: String,
    ordinal: i32,
    section: Option<String>,
    body: String,
    phase: String,
    acts_in: String,
    code_only: Option<String>,
    authority: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    original: Uuid,
    title: String,
    details: String,
    obligations: Vec<Obligation>,
    plan: Vec<String>,
    evidence: Evidence,
    sources: BTreeMap<String, PathBuf>,
    image: String,
    guidance: String,
    phase: String,
    original_kickbacks: usize,
    mock: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Comparison {
    pub original: Uuid,
    pub original_kickbacks: usize,
    pub replay_kickbacks: usize,
    pub stopped_in: String,
    pub outcome: Outcome,
}

pub fn capture(
    conn: &rusqlite::Connection,
    root: &Path,
    node: Uuid,
    change: Uuid,
    phase: &str,
    guidance: Option<&str>,
    mock: bool,
) -> Result<Request> {
    ensure!(
        matches!(phase, "design" | "active" | "review"),
        "replay phase must be design, active, or review"
    );
    let nodes = NodeRepo::new(conn);
    let saved = nodes.get(node)?.context("the original task disappeared")?;
    ensure!(
        matches!(
            nodes.get_lifecycle(node)?.as_deref(),
            Some("done" | "merged")
        ),
        "choose a finished task for replay"
    );
    let files = resolve_files_for_node(conn, &node.to_string())?
        .context("the original task has no Files")?;
    let branch = files
        .branch()
        .context("the original task has no recorded branch")?;
    let work = files
        .ready_directory()
        .context("the original task's repository is not available")?;
    let checkout = work
        .host_path()
        .context("replay needs a local source checkout")?;
    let born = tod_store::branch_starts::get(conn, &node.to_string(), branch)?.born;
    ensure!(
        !born.is_empty(),
        "the original task has no recorded repository base"
    );
    let settings = tod_store::TodSettings::load(&tod_store::TodPaths::at(root))?.process_review;
    let mut sources = settings.replay_sources;
    let mut repositories = BTreeMap::new();
    for (relative, base) in born {
        let dir = checkout.join(&relative);
        let repo = Workdir::host(&dir);
        let remote = repo.git(&["remote", "get-url", "origin"])?;
        let project = tod_store::github::parse_remote_url(&remote)
            .context("unsupported source repository origin")?;
        let project = project.to_string();
        sources.entry(project.clone()).or_insert(dir);
        repositories.insert(
            relative,
            Pin {
                repository: project,
                head: base.clone(),
                base,
            },
        );
    }
    let change =
        improvement_changes::get(conn, change)?.context("the requested change does not exist")?;
    let candidate = candidate_guidance(conn, &change, guidance)?;
    let evidence = Evidence {
        repositories,
        platform: None,
        brief: saved.title.clone(),
        expected: Vec::new(),
    };
    evidence.validate()?;
    let obligations = ObligationRepo::new(conn)
        .list_for_node(node)?
        .into_iter()
        .map(|row| Obligation {
            kind: row.kind,
            ordinal: row.ordinal,
            section: row.section,
            body: row.body,
            phase: row.phase,
            acts_in: row.acts_in,
            code_only: row.code_only,
            authority: row.authority,
        })
        .collect();
    let plan = PlanStepRepo::new(conn)
        .list_for_node(node)?
        .into_iter()
        .map(|step| step.body)
        .collect();
    Ok(Request {
        original: node,
        title: saved.title,
        details: nodes
            .get_extra_content(node, EXTRA_CONTENT_DETAILS)?
            .unwrap_or_default(),
        obligations,
        plan,
        evidence,
        sources,
        image: settings
            .replay_image
            .unwrap_or_else(|| DEFAULT_IMAGE.into()),
        guidance: candidate,
        phase: phase.into(),
        original_kickbacks: SendBackRepo::new(conn).list_for_node(node)?.len(),
        mock,
    })
}

fn candidate_guidance(
    conn: &rusqlite::Connection,
    change: &improvement_changes::Change,
    tuning: Option<&str>,
) -> Result<String> {
    let target = &change.draft.target;
    let omitted = tuning.and_then(|option| option.strip_prefix("without:"));
    ensure!(
        tuning.is_none_or(|option| option == "half" || omitted.is_some()),
        "guidance must be half or without:<item>"
    );
    if omitted == Some(target.as_str()) {
        return Ok(String::new());
    }
    ensure!(
        tod_store::improvement_cases::safe_path(target),
        "the change does not name a checkout-relative replay target"
    );
    ensure!(
        tod_store::improvement_cases::full_commit(&change.draft.commit),
        "replay needs an exact candidate commit"
    );
    let files = resolve_files_for_node(conn, &change.draft.run.to_string())?
        .context("the change has no Files")?;
    let dir = files
        .ready_directory()
        .context("the candidate checkout is missing")?;
    let body = dir.git(&["show", &format!("{}:{target}", change.draft.commit)])?;
    if tuning == Some("half") {
        return Ok(body.chars().take(body.chars().count() / 2).collect());
    }
    if let Some(heading) = omitted {
        let mut skipping = false;
        let mut found = false;
        let mut lines = Vec::new();
        for line in body.lines() {
            if line.starts_with('#') {
                skipping = line.trim_start_matches('#').trim() == heading;
                found |= skipping;
            }
            if !skipping {
                lines.push(line);
            }
        }
        ensure!(found, "guidance section {heading:?} was not present");
        return Ok(lines.join("\n"));
    }
    Ok(body)
}

fn seed(request: &Request, root: &Path, checkout: &Checkout) -> Result<Uuid> {
    ensure!(
        !root.join("tod.db").exists(),
        "replay requires a fresh data root"
    );
    std::fs::create_dir_all(root)?;
    let conn = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
    let node = Uuid::new_v4();
    let nodes = NodeRepo::new(&conn);
    nodes.create_with_id(node, "replay", &request.title)?;
    nodes.enable_capabilities(node, &[Capability::Files])?;
    nodes.set_extra_content(node, EXTRA_CONTENT_DETAILS, &request.details)?;
    nodes.set_lifecycle(node, &request.phase)?;
    let place = FilesPlaceRepo::new(&conn).save(&FilesPlace {
        id: Uuid::new_v4().to_string(),
        name: "Replay checkout".into(),
        repo: Some(checkout.path().to_string_lossy().into()),
        use_worktree: false,
        dev_container: None,
    })?;
    nodes.set_fields(node, None, Some("replay"), None, None, &[])?;
    let files = tod_store::fleet::repos::node_files::NodeFilesRepo::new(&conn);
    files.set_place(&node.to_string(), Some(&place.id))?;
    files.set_agent_docs(
        &node.to_string(),
        tod_store::fleet::repos::node_files::AgentDocs::Project,
    )?;
    Workdir::host(checkout.path()).git(&["config", "user.name", "tod replay"])?;
    Workdir::host(checkout.path()).git(&["config", "user.email", "replay@tod.invalid"])?;
    let bases = request
        .evidence
        .repositories
        .iter()
        .map(|(repo, pin)| (repo.clone(), pin.base.clone()))
        .collect();
    tod_store::branch_starts::record(&conn, &node.to_string(), "replay", &bases)?;
    for row in &request.obligations {
        ObligationRepo::new(&conn).insert(&NodeObligation {
            id: Uuid::new_v4(),
            node_id: node,
            kind: row.kind.clone(),
            ordinal: row.ordinal,
            section: row.section.clone(),
            body: row.body.clone(),
            phase: row.phase.clone(),
            acts_in: row.acts_in.clone(),
            visual_design_path: None,
            code_only: row.code_only.clone(),
            authority: row.authority.clone(),
        })?;
    }
    for (index, body) in request.plan.iter().enumerate() {
        PlanStepRepo::new(&conn).insert_at(Uuid::new_v4(), node, index, body)?;
    }
    Ok(node)
}

struct StopBeforePublish(Uuid);

impl StepHook for StopBeforePublish {
    fn at(&mut self, fleet: &FleetStore, boundary: Boundary) -> Result<Option<String>> {
        let phase = crate::lifecycle::current_state(fleet, self.0)?;
        Ok((boundary == Boundary::Step
            && matches!(
                phase.as_str(),
                "pr" | "pr_draft" | "pr_review" | "merged" | "done"
            ))
        .then(|| format!("Replay reached the publishing boundary at {phase}")))
    }
}

#[derive(Deserialize)]
struct Actions {
    #[serde(default)]
    commands: Vec<InterviewCommand>,
    patch: Option<String>,
    reply: String,
}

fn permitted(command: &InterviewCommand) -> bool {
    matches!(
        command,
        InterviewCommand::PhaseReady { .. }
            | InterviewCommand::PhaseCertify { .. }
            | InterviewCommand::PhaseReject { .. }
            | InterviewCommand::AddReviewFinding { .. }
            | InterviewCommand::RecordReviewCoverage { .. }
            | InterviewCommand::RecordReviewDone { .. }
            | InterviewCommand::RecordObligationVerdict { .. }
            | InterviewCommand::Outline {
                mutation: OutlineMutation::UpdatePlanStepStatus { .. }
            }
    )
}

pub fn run(request: Request, root: &Path) -> Result<Comparison> {
    ensure!(
        tod_store::replay_guard::active(),
        "lifecycle replay must run in its guarded child"
    );
    let checkout = Arc::new(prepare(
        &request.evidence,
        &request.sources,
        &request.image,
    )?);
    let node = seed(&request, root, &checkout)?;
    let fleet = Arc::new(FleetStore::open_without_reattach(root)?);
    let for_agent = Arc::clone(&fleet);
    let agent_checkout = Arc::clone(&checkout);
    let is_mock = request.mock;
    let guidance = request.guidance;
    let config = ConversationConfig {
        data_root: root.into(),
        media: MediaPaths::discover()?,
        launch: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
        settings_path: None,
        context: Default::default(),
    };
    tod_agent::set_mock_interview_handler(Arc::new(move |turn| {
        let actor = turn
            .env
            .iter()
            .find(|(key, _)| key == ACTOR_ENV)
            .map(|(_, value)| value.clone())
            .context("replay turn has no actor")?;
        let conversation = tod_store::conversation::actor_conversation(&actor)
            .context("replay turn has no conversation")?;
        let direct = mock::Direct {
            fleet: &for_agent,
            actor,
        };
        if is_mock {
            return Ok(MockReply::from(mock::plan_turn(
                &direct,
                node,
                conversation,
                mock::Place {
                    cwd: Some(&turn.cwd),
                    env: &turn.env,
                },
            )?));
        }
        let launch = Provider::for_platform(Some("claude"))?;
        let listing = agent_checkout.git("", &["ls-files"])?;
        let mut prompt = format!(
            "Lifecycle replay of a local fixture. You have no tools. Return JSON with reply, optional Git patch, and commands.             Allowed interview commands are add-review-finding, record-review-coverage, record-review-done,             record-obligation-verdict, and outline update-plan-step-status using the IDs in the context.             Use no external action. Patch is permitted during implementation and fixes only.\n\n            # Candidate guidance\n{guidance}\n\n# Files\n{}\n\n{}",
            String::from_utf8_lossy(&listing.stdout),
            turn.blocks.join("\n\n")
        );
        let tracked = agent_checkout.git("", &["ls-files", "-z"])?;
        for path in tracked
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|path| std::str::from_utf8(path).ok())
            .take(16)
        {
            if !tod_store::improvement_cases::safe_path(path) || prompt.len() > 128 * 1024 {
                continue;
            }
            let file = agent_checkout.git("", &["show", &format!("HEAD:{path}")]);
            if let Ok(file) = file
                && file.stdout.len() <= 8 * 1024
                && let Ok(text) = std::str::from_utf8(&file.stdout)
            {
                prompt.push_str(&format!("\n## {path}\n{text}"));
            }
        }
        let mut launch = launch;
        let reply = launch.respond(&prompt, false)?;
        let response: Actions = super::review::response_json(&reply)?;
        ensure!(
            response.commands.iter().all(permitted),
            "replay model requested a command outside its lifecycle allowlist"
        );
        let protocol = for_agent.read(|conn| {
            Ok(tod_store::conversation::ConversationRepo::new(conn)
                .get(conversation)?
                .context("replay conversation disappeared")?
                .protocol)
        })?;
        if let Some(patch) = response.patch {
            ensure!(
                matches!(
                    protocol,
                    tod_store::conversation::ProtocolKind::Implementation
                        | tod_store::conversation::ProtocolKind::Fix
                ),
                "this replay phase cannot edit files"
            );
            agent_checkout.apply_patch(&patch)?;
        }
        for command in response.commands {
            mock::Access::interview(&direct, command)?;
        }
        Ok(MockReply::from(response.reply))
    }));
    let mut autopilot = Autopilot::new(
        config,
        node,
        Budget {
            max_sessions: 12,
            max_run_sessions: 24,
            max_duration: Duration::from_secs(30 * 60),
            max_run_duration: Duration::from_secs(60 * 60),
        },
    )?;
    let outcome = autopilot.run_with(
        &fleet,
        &mut MockAgentProvider::new(),
        &mut StopBeforePublish(node),
    );
    tod_agent::set_mock_interview_handler(Arc::new(|_| anyhow::bail!("the replay ended")));
    let outcome = outcome?;
    let replay_kickbacks =
        fleet.read(|conn| Ok(SendBackRepo::new(conn).list_for_node(node)?.len()))?;
    Ok(Comparison {
        original: request.original,
        original_kickbacks: request.original_kickbacks,
        replay_kickbacks,
        stopped_in: crate::lifecycle::current_state(&fleet, node)?,
        outcome,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a locally cached replay container image"]
    fn fixture_lifecycle_replay_compares_kickbacks_and_refuses_all_transports() -> Result<()> {
        const CHILD: &str = "TOD_REPLAY_FIXTURE_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args(["--ignored", "--exact", "replay::lifecycle::tests::fixture_lifecycle_replay_compares_kickbacks_and_refuses_all_transports"])
                .env(CHILD, "1").env(tod_store::replay_guard::ENV, "1").output()?;
            ensure!(
                output.status.success(),
                "guarded replay fixture failed: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        }
        let source = tempfile::tempdir()?;
        let git = Workdir::host(source.path());
        git.git(&["init", "-q", "-b", "main"])?;
        git.git(&["config", "user.name", "Fixture"])?;
        git.git(&["config", "user.email", "fixture@example.invalid"])?;
        git.git(&["commit", "--allow-empty", "-qm", "base"])?;
        let head = git.git(&["rev-parse", "HEAD"])?;
        assert!(
            git.git_output(&["push", "origin", "main"])
                .unwrap_err()
                .to_string()
                .contains("disabled in lifecycle replay")
        );
        let gh =
            tod_store::github::Github::new(tod_store::github::GithubAuth::Token("unused".into()));
        assert!(
            gh.create_pr("fixture", "unused", "work", "main", "Fixture", "")
                .unwrap_err()
                .to_string()
                .contains("disabled in lifecycle replay")
        );
        assert!(
            tod_store::linear::create_issue_in_team_of("unused", "TEST-1", "Fixture", "")
                .unwrap_err()
                .to_string()
                .contains("disabled in lifecycle replay")
        );
        let scratch = tempfile::tempdir()?;
        let original = Uuid::new_v4();
        let result = run(
            Request {
                original,
                title: "Fixture lifecycle review".into(),
                details: "Check the fixture".into(),
                obligations: Vec::new(),
                plan: Vec::new(),
                evidence: Evidence {
                    repositories: BTreeMap::from([(
                        "".into(),
                        Pin {
                            repository: "fixture/repo".into(),
                            head: head.clone(),
                            base: head,
                        },
                    )]),
                    platform: None,
                    brief: "Fixture lifecycle review".into(),
                    expected: Vec::new(),
                },
                sources: BTreeMap::from([("fixture/repo".into(), source.path().into())]),
                image: DEFAULT_IMAGE.into(),
                guidance: String::new(),
                phase: "review".into(),
                original_kickbacks: 2,
                mock: true,
            },
            scratch.path(),
        )?;
        assert_eq!(result.original, original);
        assert_eq!((result.original_kickbacks, result.replay_kickbacks), (2, 0));
        assert!(scratch.path().join("tod.db").exists());
        Ok(())
    }
}
