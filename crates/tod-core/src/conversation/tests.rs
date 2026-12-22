use super::context::{
    DELTA_HEADING, RESUME_HEADING, ReportedStale, delta, focus_selection, opening, situational_cli,
};
use super::driver::*;
use super::protocol::RunNotice;
use super::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV, TestRun};
use super::mock::{Direct, reply};
use crate::interview::test_support::{Fixture, fixture};
use crate::media::MediaPaths;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tod_agent::{
    AgentLaunchOptions, AgentPlatform, AgentProvider, AgentRunHandle, AgentRunState, RunId,
    SessionPurpose, SessionTurn,
};
use tod_store::conversation::ProtocolKind;
use tod_store::conversation::{
    ActionActor, ActionKind, ConversationRepo, Focus, NetOp, ReverseOutcome, TurnRole, actor_for,
    net_changes,
};
use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_ENV, ACTOR_USER, InterviewCommand, short_id};
use tod_store::outline::OutlineMutation;
use tod_store::outline::repos::{NodeRepo, ObligationRepo};
use tod_store::settings::InterviewContextSettings;
use uuid::Uuid;

/// Plays the mock conversation agent synchronously against the fixture's
/// open store; every run finishes at once.
pub(crate) struct FakeAgent {
    fleet: Arc<FleetStore>,
    pub(crate) turns: Vec<SessionTurn>,
    runs: HashMap<RunId, AgentRunState>,
    sessions: HashMap<String, String>,
    chars: HashMap<String, u64>,
    parts: HashMap<String, Vec<tod_agent::ReplyPart>>,
    /// Refuse to resume a recorded session (as after it expired).
    fail_resume: bool,
    refuse_images: bool,
    /// Refuse every turn before it starts.
    pub(crate) refuse_all: bool,
    refuse_codex: bool,
    fail_cancel: bool,
}

impl FakeAgent {
    pub(crate) fn new(fleet: &Arc<FleetStore>) -> Self {
        Self {
            fleet: fleet.clone(),
            turns: Vec::new(),
            runs: HashMap::new(),
            sessions: HashMap::new(),
            chars: HashMap::new(),
            parts: HashMap::new(),
            fail_resume: false,
            refuse_images: false,
            refuse_all: false,
            refuse_codex: false,
            fail_cancel: false,
        }
    }

    pub(crate) fn last(&self) -> &SessionTurn {
        self.turns.last().expect("a turn was sent")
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
        if self.refuse_all {
            anyhow::bail!("the agent is down");
        }
        if self.refuse_codex && turn.options.platform == AgentPlatform::OpenAi {
            anyhow::bail!("codex-acp not found on PATH");
        }
        if self.refuse_images && !turn.images.is_empty() {
            anyhow::bail!("this agent does not accept images; send the message without them");
        }
        let id = RunId::new();
        let state = if self.fail_resume
            && turn.resume_session_id.is_some()
            && !self.sessions.contains_key(&turn.key)
        {
            AgentRunState::Failure("no conversation found with that session id".into())
        } else {
            let session = turn
                .resume_session_id
                .clone()
                .unwrap_or_else(|| format!("agent-side-{}", Uuid::new_v4()));
            self.sessions.entry(turn.key.clone()).or_insert(session);
            let blocks = turn.prompt_blocks();
            *self.chars.entry(turn.key.clone()).or_default() +=
                blocks.iter().map(|b| b.len() as u64).sum::<u64>();
            let env = |name: &str| {
                turn.env
                    .iter()
                    .find(|(k, _)| k == name)
                    .map(|(_, v)| v.clone())
            };
            // An implementation or verification turn carries its node and
            // conversation, not a conversation actor.
            let implementing = env(IMPLEMENT_NODE_ENV).zip(env(IMPLEMENT_CONVERSATION_ENV));
            let client = Direct {
                fleet: &self.fleet,
                actor: env(ACTOR_ENV).unwrap_or_else(|| ACTOR_USER.to_string()),
            };
            let reply = match implementing {
                Some((node, conversation)) => super::mock::plan_turn(
                    &client,
                    node.parse().unwrap(),
                    conversation.parse().unwrap(),
                    super::mock::Place {
                        cwd: Some(&turn.cwd),
                        env: &turn.env,
                    },
                )
                .map(|text| tod_agent::MockReply::from(text)),
                None => reply(&client, &blocks),
            };
            match reply {
                Ok(reply) => {
                    self.parts
                        .insert(turn.key.clone(), reply.parts.unwrap_or_default());
                    AgentRunState::Success(Some(reply.text))
                }
                Err(err) => AgentRunState::Failure(format!("{err:#}")),
            }
        };
        self.runs.insert(id, state);
        self.turns.push(turn);
        Ok(AgentRunHandle { id })
    }

    fn session_id(&self, key: &str) -> Option<String> {
        self.sessions.get(key).cloned()
    }

    fn fleet_run_session_id(&self, _: RunId) -> Option<String> {
        None
    }


    fn session_context_chars(&self, key: &str) -> Option<u64> {
        self.chars.get(key).copied()
    }

    fn session_reply_parts(&self, key: &str) -> Option<Vec<tod_agent::ReplyPart>> {
        self.parts.get(key).cloned()
    }

    fn close_session(&mut self, key: &str) {
        self.sessions.remove(key);
        self.chars.remove(key);
    }

    fn poll_run(&mut self, id: RunId) -> Option<AgentRunState> {
        self.runs.get(&id).cloned()
    }

    fn respond_to_permission(&mut self, _: RunId, _: &str) -> anyhow::Result<()> {
        anyhow::bail!("not used")
    }

    fn cancel_run(&mut self, _: RunId) -> anyhow::Result<()> {
        if self.fail_cancel { anyhow::bail!("cancel failed"); }
        Ok(())
    }

}

fn media() -> MediaPaths {
    MediaPaths::from_media_root(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("tod")
            .join("media"),
    )
    .unwrap()
}

pub(crate) fn config(fx: &Fixture, budget: u64) -> ConversationConfig {
    ConversationConfig {
        data_root: fx.root.clone(),
        media: media(),
        launch: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
        settings_path: None,
        context: InterviewContextSettings {
            context_budget_tokens: budget,
            ..Default::default()
        },
    }
}

fn slug(fx: &Fixture) -> String {
    fx.fleet
        .read(|conn| NodeRepo::new(conn).get(fx.node))
        .unwrap()
        .unwrap()
        .slug
}

fn turns(fx: &Fixture, id: Uuid) -> Vec<(TurnRole, String)> {
    fx.fleet
        .read(|conn| ConversationRepo::new(conn).turns(id))
        .unwrap()
        .into_iter()
        .map(|t| (t.role, t.body))
        .collect()
}

/// Send `text` and collect the finished turn.
fn say(
    driver: &mut ConversationDriver,
    fx: &Fixture,
    agent: &mut FakeAgent,
    text: &str,
) -> Vec<ConversationEvent> {
    driver.send(&fx.fleet, agent, text).unwrap();
    assert!(driver.status().running);
    let mut events = driver.tick(&fx.fleet, agent);
    // A failed resume rotates and resends; collect that turn too.
    if events.contains(&ConversationEvent::Rotated) {
        events.extend(driver.tick(&fx.fleet, agent));
    }
    assert!(!driver.status().running);
    events
}

const DONE: ConversationEvent = ConversationEvent::TurnFinished { error: None };

fn leases(fx: &Fixture) -> Vec<tod_store::activity::Lease> {
    fx.fleet.writer().flush().unwrap();
    fx.fleet
        .read(|conn| tod_store::activity::ActivityRepo::new(conn).list_for_nodes(&[fx.node]))
        .unwrap()
}

#[test]
fn a_turn_in_flight_holds_a_lease_of_its_protocol_and_the_end_of_the_turn_lets_it_go() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Phase,
    );
    driver.send(&fx.fleet, &mut agent, "go").unwrap();
    let held = leases(&fx);
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0].kind, "protocol:phase");
    assert!(held[0].is_lifecycle());

    driver.tick(&fx.fleet, &mut agent);
    assert!(!driver.status().running);
    assert!(leases(&fx).is_empty(), "{:?}", leases(&fx));
}

#[test]
fn a_plain_chat_turn_holds_a_chat_lease_and_a_stopped_turn_lets_it_go() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    driver.send(&fx.fleet, &mut agent, "go").unwrap();
    let held = leases(&fx);
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].kind, tod_store::activity::KIND_CHAT);
    assert!(!held[0].is_lifecycle());

    driver.cancel(&fx.fleet, &mut agent).unwrap();
    assert!(leases(&fx).is_empty());
}

#[test]
fn a_first_send_opens_the_session_and_records_actions_with_an_empty_reply() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    assert_eq!(
        driver.conversation_id(),
        None,
        "nothing is stored before a send"
    );

    let events = say(
        &mut driver,
        &fx,
        &mut agent,
        &format!("add obligation {}: Passwords are hashed.", slug(&fx)),
    );
    assert_eq!(events, [DONE]);
    let id = driver.conversation_id().unwrap();

    let turn = agent.last();
    assert_eq!(turn.purpose, SessionPurpose::Conversation);
    assert_eq!(turn.key, format!("conversation-{id}"));
    assert_eq!(turn.env, [(ACTOR_ENV.to_string(), actor_for(id))]);
    assert_eq!(turn.resume_session_id, None);
    assert!(
        turn.title.starts_with("Conversation · Interview node · "),
        "{}",
        turn.title
    );
    let opening = turn.opening.as_ref().unwrap();
    let context = opening.context.as_deref().unwrap();
    assert!(
        context.contains("This surface: the conversation view"),
        "{context}"
    );
    assert!(context.contains("## Focus"), "{context}");
    assert!(context.contains(&fx.node.to_string()), "{context}");
    assert!(context.contains("## `tod-cli changeset`"), "{context}");
    assert_eq!(
        turn.message,
        format!("add obligation {}: Passwords are hashed.", slug(&fx))
    );

    assert_eq!(
        turns(&fx, id),
        [
            (TurnRole::User, turn.message.clone()),
            (TurnRole::Agent, String::new()),
        ]
    );
    let (conversation, actions) = fx
        .fleet
        .read(|conn| {
            let repo = ConversationRepo::new(conn);
            Ok((repo.get(id)?.unwrap(), repo.actions(id)?))
        })
        .unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].actor, ActionActor::Agent);
    assert_eq!(actions[0].kind, ActionKind::Create);
    assert_eq!(actions[0].turn_seq, 1);
    assert_eq!(conversation.focus, Focus::Node(fx.node));
    assert_eq!(conversation.platform.as_deref(), Some("claude"));
    assert_eq!(conversation.agent_session_id, agent.session_id(&turn.key));
    // The name the session was given is the one recorded.
    assert_eq!(
        conversation.session_name.as_deref(),
        Some(turn.title.as_str())
    );
}

/// With a journey recorder installed, a plain send-and-reply turn shows up in
/// the node's journey as `AgentTurn::Started`, `AgentTurn::Replied`, and a
/// `ProtocolDecision` recording the loop's stop.
#[test]
fn a_turn_is_recorded_to_the_node_journey() {
    let fx = fixture();
    let journeys_dir = fx.root.join("journeys");
    let recorder = crate::journey::recorder::spawn(journeys_dir.clone(), 1024);
    crate::journey::recorder::install(recorder);

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    say(&mut driver, &fx, &mut agent, "hello");

    // The recorder's writer thread appends asynchronously; give it a moment.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let reader =
        tod_journey::JourneyReader::open(&journeys_dir, tod_journey::JourneyKey::Node(fx.node))
            .unwrap();
    let records = reader.all();
    assert!(
        records.iter().any(|r| matches!(
            &r.event,
            tod_journey::Event::AgentTurn {
                phase: tod_journey::TurnPhase::Started { .. },
                ..
            }
        )),
        "{records:?}"
    );
    assert!(
        records.iter().any(|r| matches!(
            &r.event,
            tod_journey::Event::AgentTurn {
                phase: tod_journey::TurnPhase::Replied { .. },
                ..
            }
        )),
        "{records:?}"
    );
    assert!(
        records
            .iter()
            .any(|r| matches!(&r.event, tod_journey::Event::ProtocolDecision { .. })),
        "{records:?}"
    );
}

#[test]
fn the_opening_context_is_recorded_as_sent() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    say(&mut driver, &fx, &mut agent, "hello");
    let id = driver.conversation_id().unwrap();
    let sent = agent.last().opening.as_ref().unwrap().context.clone();
    let recorded = || {
        fx.fleet
            .read(|conn| ConversationRepo::new(conn).opening_context(id))
            .unwrap()
    };
    assert!(sent.is_some());
    assert_eq!(recorded(), sent);

    // A later turn sends no context and leaves the recorded one alone.
    say(&mut driver, &fx, &mut agent, "again");
    assert!(agent.last().opening.is_none());
    assert_eq!(recorded(), sent);
}

#[test]
fn a_fresh_session_stamps_applied_project_guidance_without_refreshing_a_continuation() -> anyhow::Result<()> {
    use tod_store::fleet::{FilesLocation, FilesPlace, FleetMutation, Workdir};
    use tod_store::outline::Capability;

    let fx = fixture();
    let project_path = fx.root.join("project");
    std::fs::create_dir(&project_path)?;
    let project = Workdir::host(&project_path);
    project.git(&["init", "--initial-branch=main"])?;
    std::fs::write(project_path.join("CLAUDE.md"), "Project guidance")?;
    project.git(&["add", "CLAUDE.md"])?;
    project.git(&["-c", "user.name=Test", "-c", "user.email=test@example.com",
        "-c", "commit.gpgsign=false", "commit", "-m", "Fixture"])?;
    project.git(&["remote", "add", "origin", "https://github.com/acme/fixture.git"])?;
    let location = fx.root.join("worktree");
    project.git(&["worktree", "add", "-b", "fixture", location.to_str().unwrap()])?;
    let overlay = tod_store::overlay::seed(&fx.root, &project, None)?;
    std::fs::write(overlay.path().join("CLAUDE.md"), "First overlay guidance")?;
    let first = overlay.commit("First overlay")?;

    let node = fx.node.to_string();
    fx.outline(OutlineMutation::EnableCapabilities {
        node_id: fx.node,
        capabilities: vec![Capability::Files],
    });
    let place_id = Uuid::new_v4().to_string();
    let repo = project_path.to_string_lossy().into_owned();
    fx.fleet.enqueue(FleetMutation::SaveFilesPlace {
        place: FilesPlace {
            id: place_id.clone(), name: "Overlay fixture".into(), repo: Some(repo.clone()),
            use_worktree: true, ..Default::default()
        },
    })?;
    fx.fleet.enqueue(FleetMutation::SetNodeFilesPlace { node_id: node.clone(), place_id: Some(place_id) })?;
    fx.fleet.writer().flush()?;
    fx.fleet.reload_if_stale()?;
    let files = fx.fleet.resolve_files_for_node(&node)?.unwrap();
    fx.fleet.enqueue(FleetMutation::RecordFilesLocation {
        location: FilesLocation {
            node_id: node.clone(), source_node_id: node, recipe: files.recipe_key(), repo: Some(repo),
            container: None, worktree_path: Some(location.to_string_lossy().into_owned()),
            worktree_lease_id: None, worktree_lease_holder: None, sandbox: None,
            created_at: tod_store::outline::now_ms(),
        },
    })?;
    fx.fleet.writer().flush()?;
    fx.fleet.reload_if_stale()?;
    let stamped = |id| {
        fx.fleet.read(|conn| {
            let version = tod_store::context_versions::opening_version(conn, id)?.unwrap();
            Ok(conn.query_row("SELECT overlay_commit FROM context_versions WHERE hash = ?1", [version],
                |row| row.get::<_, String>(0))?)
        })
    };
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "hello");
    assert_eq!(stamped(driver.conversation_id().unwrap())?, first);
    assert_eq!(std::fs::read_to_string(location.join("CLAUDE.md"))?, "First overlay guidance");

    std::fs::write(overlay.path().join("CLAUDE.md"), "Second overlay guidance")?;
    let second = overlay.commit("Second overlay")?;
    say(&mut driver, &fx, &mut agent, "continue");
    assert_eq!(std::fs::read_to_string(location.join("CLAUDE.md"))?, "First overlay guidance");

    let mut next = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut next, &fx, &mut agent, "new session");
    assert_eq!(stamped(next.conversation_id().unwrap())?, second);
    assert_eq!(std::fs::read_to_string(location.join("CLAUDE.md"))?, "Second overlay guidance");

    let worktree = Workdir::host(&location);
    std::fs::write(location.join("app.rs"), "Ordinary work")?;
    worktree.git(&["add", "-A"])?;
    assert_eq!(worktree.git(&["diff", "--cached", "--name-only"])?, "app.rs");
    worktree.git(&["-c", "user.name=Test", "-c", "user.email=test@example.com",
        "-c", "commit.gpgsign=false", "commit", "-m", "Fixture work"])?;
    assert_eq!(worktree.git(&["diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD"])?, "app.rs");
    Ok(())
}

#[test]
fn a_fresh_session_opens_with_what_the_user_answered_on_the_node() {
    use tod_store::decisions::{DecisionRepo, NewDecision};
    let fx = fixture();
    fx.user(InterviewCommand::AskDecision {
        node_id: fx.node,
        conversation_id: None,
        protocol: None,
        decision: NewDecision {
            question: "Judge the terraform plan step by the PR checks?".into(),
            ..Default::default()
        },
    });
    let decision = fx
        .fleet
        .read(|conn| DecisionRepo::new(conn).list_pending_for_node(fx.node))
        .unwrap()
        .remove(0);
    fx.user(InterviewCommand::AnswerDecision {
        decision_id: decision.id,
        option: None,
        text: Some("mark it implemented, the PR checks judge it".into()),
    });
    // The driver adds it to any protocol's first turn, not only a loop's
    // continuation (an Implement run needs Files; Outline stands for them).
    for kind in [ProtocolKind::Outline] {
        let mut agent = FakeAgent::new(&fx.fleet);
        let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), kind);
        say(&mut driver, &fx, &mut agent, "go");
        let sent = agent.last().opening.as_ref().unwrap().context.clone().unwrap();
        assert!(sent.contains("Act on the answers"), "{kind:?}: {sent}");
        assert!(sent.contains("the PR checks judge it"), "{kind:?}: {sent}");
    }
}

/// The user answers `question` on the node, as the task panel records it.
fn answer_on_node(fx: &Fixture, question: &str, text: &str) {
    use tod_store::decisions::NewDecision;
    let asked = fx.user(InterviewCommand::AskDecision {
        node_id: fx.node,
        conversation_id: None,
        protocol: None,
        decision: NewDecision { question: question.into(), ..Default::default() },
    });
    let decision_id = Uuid::parse_str(asked["id"].as_str().unwrap()).unwrap();
    fx.user(InterviewCommand::AnswerDecision { decision_id, option: None, text: Some(text.into()) });
}

/// Everything the agent was sent on `turn`: the opening context, then the message.
fn everything_sent(turn: &SessionTurn) -> String {
    let context = turn.opening.as_ref().and_then(|o| o.context.clone()).unwrap_or_default();
    format!("{context}\n{}", turn.message)
}

/// A node with Files and two plan steps, so an Implementation conversation can run.
fn implementation_fixture() -> Fixture {
    let fx = fixture();
    let workspace = fx.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![tod_store::outline::Capability::Files],
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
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

const ANSWER_TEXT: &str = "mark it implemented, the PR checks judge it";
const ANSWER_QUESTION: &str = "Judge the terraform plan step by the PR checks?";

#[test]
fn a_rotated_session_opens_with_the_answer_exactly_once() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    let id = driver.conversation_id().unwrap();
    answer_on_node(&fx, ANSWER_QUESTION, ANSWER_TEXT);

    // The recorded session cannot be resumed: the driver rotates to a fresh one.
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_resume = true;
    let mut driver = ConversationDriver::open(config(&fx, 100_000), &fx.fleet, id).unwrap();
    say(&mut driver, &fx, &mut agent, "ask Are you back?");
    let rotated = agent.last();
    assert!(rotated.opening.is_some(), "a fresh session");
    let sent = everything_sent(rotated);
    assert_eq!(sent.matches(ANSWER_TEXT).count(), 1, "{sent}");
}

#[test]
fn a_session_that_goes_on_is_told_a_new_answer_once() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    // Answered with nothing sent to the agent (as in the cloud, or by `tod-cli`).
    answer_on_node(&fx, ANSWER_QUESTION, ANSWER_TEXT);

    say(&mut driver, &fx, &mut agent, "ask Anything new?");
    let resumed = agent.last();
    assert!(resumed.opening.is_none(), "the live session is reused");
    assert_eq!(everything_sent(resumed).matches(ANSWER_TEXT).count(), 1, "{}", resumed.message);

    say(&mut driver, &fx, &mut agent, "ask And now?");
    assert_eq!(everything_sent(agent.last()).matches(ANSWER_TEXT).count(), 0, "told once only");
}

/// The autopilot reopens the conversation from the store and sends its
/// resume message: the answer is in that turn when the session is resumed by
/// id, not live.
#[test]
fn a_session_resumed_by_id_is_told_the_answer_once() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    let id = driver.conversation_id().unwrap();
    answer_on_node(&fx, ANSWER_QUESTION, ANSWER_TEXT);

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::open(config(&fx, 100_000), &fx.fleet, id).unwrap();
    say(&mut driver, &fx, &mut agent, "Continue where you left off.");
    let resumed = agent.last();
    assert!(resumed.resume_session_id.is_some(), "resumed by id");
    assert!(resumed.opening.is_none());
    assert_eq!(everything_sent(resumed).matches(ANSWER_TEXT).count(), 1, "{}", resumed.message);

    let mut driver = ConversationDriver::open(config(&fx, 100_000), &fx.fleet, id).unwrap();
    say(&mut driver, &fx, &mut agent, "Continue where you left off.");
    assert_eq!(everything_sent(agent.last()).matches(ANSWER_TEXT).count(), 0, "told once only");
}

/// An answer delivered to the session as a message (the app's own path) is
/// not told again by the next turn.
#[test]
fn an_answer_already_delivered_as_a_message_is_not_repeated() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    answer_on_node(&fx, ANSWER_QUESTION, ANSWER_TEXT);
    say(&mut driver, &fx, &mut agent, &format!("Decision answered: {ANSWER_QUESTION} {ANSWER_TEXT}"));
    say(&mut driver, &fx, &mut agent, "ask Next?");
    assert_eq!(everything_sent(agent.last()).matches(ANSWER_TEXT).count(), 0);
}

#[test]
fn an_implementation_session_opens_and_continues_with_the_answer_once() {
    let fx = implementation_fixture();
    answer_on_node(&fx, ANSWER_QUESTION, ANSWER_TEXT);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Implementation);
    driver.send(&fx.fleet, &mut agent, "Implement the plan.").unwrap();
    let opening = everything_sent(agent.last());
    assert_eq!(opening.matches(ANSWER_TEXT).count(), 1, "{opening}");

    // Answered while the run goes on: the continuation carries it once.
    answer_on_node(&fx, "Is the key in the vault?", "yes, in the vault");
    assert_eq!(driver.tick(&fx.fleet, &mut agent), [ConversationEvent::Continued]);
    let continuation = agent.last().message.clone();
    assert_eq!(continuation.matches("yes, in the vault").count(), 1, "{continuation}");
    assert_eq!(continuation.matches(ANSWER_TEXT).count(), 0, "{continuation}");
}

/// A credential request answered with the user's own words: the asking
/// conversation is told those words, not "cannot provide", and a fresh
/// Implement or Verify session (the asking one is gone) opens with them, once.
#[test]
fn a_text_answer_to_a_credential_request_reaches_the_asker_and_every_next_session() {
    use tod_store::decisions::NewDecision;
    let fx = implementation_fixture();
    let words = "No credential needed; use the digikey-api skill instead";
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut asker = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut asker, &fx, &mut agent, "ask Hello?");
    let asked = fx.user(InterviewCommand::AskDecision {
        node_id: fx.node,
        conversation_id: asker.conversation_id(),
        protocol: Some(crate::environment_request::PROTOCOL.into()),
        decision: NewDecision {
            question: crate::environment_request::question("digikey_client_id", "to replay the live API"),
            options: crate::environment_request::options(),
            ..Default::default()
        },
    });
    let decision_id = Uuid::parse_str(asked["id"].as_str().unwrap()).unwrap();
    let (to, message) =
        crate::lifecycle::answer::record_decision_answer(&fx.fleet, decision_id, None, Some(words.into()))
            .unwrap()
            .unwrap();
    assert_eq!(Some(to), asker.conversation_id());
    assert!(message.contains(words), "{message}");
    assert!(!message.contains("cannot provide"), "{message}");

    // The asker is gone: the next sessions are fresh ones of their own.
    for kind in [ProtocolKind::Implementation, ProtocolKind::Verification] {
        let mut agent = FakeAgent::new(&fx.fleet);
        let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), kind);
        driver.send(&fx.fleet, &mut agent, "Go.").unwrap();
        let opening = everything_sent(agent.last());
        assert_eq!(opening.matches(words).count(), 1, "{kind:?}: {opening}");
    }
}

/// An option answer to a credential request reaches a fresh session as well.
#[test]
fn an_option_answer_to_a_credential_request_reaches_the_next_session() {
    use tod_store::decisions::NewDecision;
    let fx = implementation_fixture();
    let asked = fx.user(InterviewCommand::AskDecision {
        node_id: fx.node,
        conversation_id: None,
        protocol: Some(crate::environment_request::PROTOCOL.into()),
        decision: NewDecision {
            question: crate::environment_request::question("digikey_client_id", "to replay the live API"),
            options: crate::environment_request::options(),
            ..Default::default()
        },
    });
    let decision_id = Uuid::parse_str(asked["id"].as_str().unwrap()).unwrap();
    fx.user(InterviewCommand::AnswerDecision { decision_id, option: Some(2), text: None });
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Verification);
    driver.send(&fx.fleet, &mut agent, "Go.").unwrap();
    let opening = everything_sent(agent.last());
    assert!(opening.contains("digikey_client_id"), "{opening}");
    assert!(opening.contains("\"I can't provide it\""), "{opening}");
}

/// An answer to a plan step the agent handed back is recorded like any
/// request's answer, so a later fresh session reads it, once.
#[test]
fn an_answer_to_a_handed_back_plan_step_reaches_the_next_session() {
    use super::implement::HandoffAnswer;
    use tod_store::outline::repos::PlanStepRepo;
    use tod_store::outline::repos::plan_steps::HandoffReason;
    let fx = fixture();
    let step_id = Uuid::new_v4();
    fx.fleet
        .enqueue_outline(OutlineMutation::CreatePlanStep {
            step_id: Some(step_id),
            node_id: fx.node,
            after_id: None,
            before: false,
            body: "Apply the terraform plan".into(),
        })
        .unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
            step_id,
            status: "blocked".into(),
            note: Some("Needs the AWS key".into()),
            reason: Some(HandoffReason::Access { needs: "the AWS key".into(), tried: "plan, got 403".into() }),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let step = fx.fleet.read(|conn| PlanStepRepo::new(conn).get(step_id)).unwrap().unwrap();
    let message =
        crate::lifecycle::answer::record_plan_step_handoff_answer(&fx.fleet, &step, &HandoffAnswer::Retry).unwrap();
    assert!(message.contains("the access it needed is in place now"), "{message}");

    // A new run starts a session of its own (no conversation to resume).
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "go");
    let sent = everything_sent(agent.last());
    assert_eq!(sent.matches("the access it needed is in place now").count(), 1, "{sent}");
    assert!(sent.contains("Apply the terraform plan"), "{sent}");
}

/// The answer is recorded before its message goes out, and the turn that
/// delivers it must not tell it a second time as "already answered": in a
/// session that goes on, and in one resumed by id.
#[test]
fn an_answer_is_in_the_turn_that_delivers_it_exactly_once() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    let id = driver.conversation_id().unwrap();
    answer_on_node(&fx, ANSWER_QUESTION, ANSWER_TEXT);
    // The app's own delivery message for a decision.
    let message = format!("Decision answered: {ANSWER_QUESTION}\n\nThe user answered \"{ANSWER_TEXT}\".");
    say(&mut driver, &fx, &mut agent, &message);
    let sent = everything_sent(agent.last());
    assert_eq!(sent.matches(ANSWER_TEXT).count(), 1, "{sent}");
    assert!(!sent.contains("already answered"), "{sent}");

    // A session resumed by id.
    answer_on_node(&fx, "Is it ready?", "ready since noon");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::open(config(&fx, 100_000), &fx.fleet, id).unwrap();
    let message = "Decision answered: Is it ready?\n\nThe user answered \"ready since noon\".";
    say(&mut driver, &fx, &mut agent, message);
    let sent = everything_sent(agent.last());
    assert_eq!(sent.matches("ready since noon").count(), 1, "{sent}");
}

/// A plan step's handoff answer is recorded with its own message as the
/// answer text; the message that delivers it carries it once, to a session
/// that goes on and to one that starts fresh.
#[test]
fn a_handoff_answer_is_in_the_message_that_delivers_it_exactly_once() {
    use super::implement::HandoffAnswer;
    use tod_store::outline::repos::PlanStepRepo;
    use tod_store::outline::repos::plan_steps::HandoffReason;
    let fx = fixture();
    let step_id = Uuid::new_v4();
    fx.fleet
        .enqueue_outline(OutlineMutation::CreatePlanStep {
            step_id: Some(step_id),
            node_id: fx.node,
            after_id: None,
            before: false,
            body: "Apply the terraform plan".into(),
        })
        .unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
            step_id,
            status: "blocked".into(),
            note: Some("Needs the AWS key".into()),
            reason: Some(HandoffReason::Access { needs: "the AWS key".into(), tried: "plan, got 403".into() }),
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let step = fx.fleet.read(|conn| PlanStepRepo::new(conn).get(step_id)).unwrap().unwrap();

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    let message =
        crate::lifecycle::answer::record_plan_step_handoff_answer(&fx.fleet, &step, &HandoffAnswer::Retry).unwrap();
    say(&mut driver, &fx, &mut agent, &message);
    let sent = everything_sent(agent.last());
    assert_eq!(sent.matches("the access it needed is in place now").count(), 1, "{sent}");
    assert!(!sent.contains("already answered"), "{sent}");

    // A fresh session whose first message is the delivery.
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, &message);
    let sent = everything_sent(agent.last());
    assert_eq!(sent.matches("the access it needed is in place now").count(), 1, "{sent}");
}

#[test]
fn after_a_reversal_the_next_send_carries_a_delta_and_resumes_the_session() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    say(
        &mut driver,
        &fx,
        &mut agent,
        &format!("add obligation {}: Sessions expire.", slug(&fx)),
    );
    let id = driver.conversation_id().unwrap();
    let session = agent.session_id(&format!("conversation-{id}")).unwrap();

    let change = fx
        .fleet
        .read(|conn| net_changes(conn, id))
        .unwrap()
        .remove(0);
    let outcome: ReverseOutcome =
        serde_json::from_value(fx.user(InterviewCommand::ReverseConversationActions {
            conversation_id: id,
            action_ids: change.action_ids.clone(),
            include_dependents: false,
            force: false,
        }))
        .unwrap();
    assert!(
        matches!(outcome, ReverseOutcome::Applied { .. }),
        "{outcome:?}"
    );

    let events = say(&mut driver, &fx, &mut agent, "ask Why did that go?");
    assert_eq!(events, [DONE]);
    let turn = agent.last();
    assert!(
        turn.opening.is_none(),
        "the session already has its context"
    );
    let name = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).get(id))
        .unwrap()
        .unwrap()
        .session_name
        .unwrap();
    assert_eq!(turn.title, name, "later turns keep the session's name");
    assert_eq!(turn.resume_session_id, None, "the live process is reused");
    assert!(turn.message.starts_with(DELTA_HEADING), "{}", turn.message);
    assert!(
        turn.message.contains(&format!(
            "The user reversed creating obligation {}",
            short_id(change.id)
        )),
        "{}",
        turn.message
    );
    assert!(
        turn.message.ends_with("# Message\n\nask Why did that go?"),
        "{}",
        turn.message
    );
    assert_eq!(agent.session_id(&turn.key), Some(session.clone()));
    assert_eq!(
        turns(&fx, id).last().unwrap(),
        &(TurnRole::Agent, "Why did that go?".to_string())
    );

    // Nothing new since: the next message goes out alone.
    say(&mut driver, &fx, &mut agent, "ask Still there?");
    assert_eq!(agent.last().message, "ask Still there?");

    // A later process has no live session: it resumes the recorded one.
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::open(config(&fx, 100_000), &fx.fleet, id).unwrap();
    assert_eq!(driver.focus(), Focus::Node(fx.node));
    say(&mut driver, &fx, &mut agent, "ask Again?");
    let turn = agent.last();
    assert_eq!(turn.resume_session_id.as_deref(), Some(session.as_str()));
    assert!(turn.opening.is_none());
    assert_eq!(turn.message, "ask Again?");
}

/// `ask <question> | <option> | <option>` records a decision on the
/// conversation's focus node instead of just echoing the question back, so
/// `--agent mock` can exercise the whole decisions loop.
#[test]
fn ask_with_pipes_records_a_decision_plain_ask_still_just_asks() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    say(
        &mut driver,
        &fx,
        &mut agent,
        "ask Round per line or per invoice? | per line | per invoice",
    );
    let id = driver.conversation_id().unwrap();
    let decisions = fx
        .fleet
        .read(|conn| tod_store::decisions::DecisionRepo::new(conn).list_pending_for_node(fx.node))
        .unwrap();
    assert_eq!(decisions.len(), 1);
    let decision = &decisions[0];
    assert_eq!(decision.question, "Round per line or per invoice?");
    assert_eq!(decision.options, ["per line", "per invoice"]);
    assert_eq!(decision.conversation_id, Some(id));
    assert_eq!(decision.status, tod_store::decisions::DECISION_PENDING);

    // Plain ask, with no pipes, keeps the old behaviour: no decision.
    say(&mut driver, &fx, &mut agent, "ask Still there?");
    let decisions = fx
        .fleet
        .read(|conn| tod_store::decisions::DecisionRepo::new(conn).list_pending_for_node(fx.node))
        .unwrap();
    assert_eq!(decisions.len(), 1, "plain ask must not add a decision");

    // A pipe with no options asks for a free-text answer.
    say(&mut driver, &fx, &mut agent, "ask What is this node for? |");
    let decisions = fx
        .fleet
        .read(|conn| tod_store::decisions::DecisionRepo::new(conn).list_pending_for_node(fx.node))
        .unwrap();
    assert_eq!(decisions.len(), 2);
    assert_eq!(decisions[1].question, "What is this node for?");
    assert!(decisions[1].options.is_empty());
}

#[test]
fn a_send_with_a_delta_stores_it_as_sent_context_on_the_user_turn() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    say(
        &mut driver,
        &fx,
        &mut agent,
        &format!("add obligation {}: Sessions expire.", slug(&fx)),
    );
    let id = driver.conversation_id().unwrap();

    // The first turn carries the opening context, not a delta.
    let first = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).turns(id))
        .unwrap()
        .into_iter()
        .find(|t| t.role == TurnRole::User)
        .unwrap();
    assert!(first.sent_context.is_some_and(|c| !c.is_empty()));

    let change = fx
        .fleet
        .read(|conn| net_changes(conn, id))
        .unwrap()
        .remove(0);
    let outcome: ReverseOutcome =
        serde_json::from_value(fx.user(InterviewCommand::ReverseConversationActions {
            conversation_id: id,
            action_ids: change.action_ids.clone(),
            include_dependents: false,
            force: false,
        }))
        .unwrap();
    assert!(
        matches!(outcome, ReverseOutcome::Applied { .. }),
        "{outcome:?}"
    );

    say(&mut driver, &fx, &mut agent, "ask Why did that go?");
    let sent = agent.last().message.clone();
    // What the mock actually received is the delta plus the message, joined
    // as `driver::join` does.
    let (delta, _) = sent.split_once("\n\n# Message\n\n").unwrap();

    let stored = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).turns(id))
        .unwrap()
        .into_iter()
        .filter(|t| t.role == TurnRole::User)
        .next_back()
        .unwrap();
    assert_eq!(stored.body, "ask Why did that go?");
    // `join` trims trailing whitespace off the delta before appending the
    // message; the stored context is the untrimmed delta.
    assert_eq!(stored.sent_context.as_deref().map(str::trim_end), Some(delta));
}

#[test]
fn a_session_over_budget_rotates_to_a_snapshot() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    // Any opening already exceeds this budget.
    let mut driver =
        ConversationDriver::new(config(&fx, 1), Focus::Node(fx.node), ProtocolKind::Outline);
    say(
        &mut driver,
        &fx,
        &mut agent,
        &format!("add obligation {}: Logins are rate limited.", slug(&fx)),
    );
    let id = driver.conversation_id().unwrap();
    let key = format!("conversation-{id}");
    let first_session = agent.session_id(&key).unwrap();

    let events = say(&mut driver, &fx, &mut agent, "ask Anything else?");
    assert_eq!(events, [DONE]);
    let roles: Vec<TurnRole> = turns(&fx, id).into_iter().map(|(r, _)| r).collect();
    assert_eq!(
        roles,
        [
            TurnRole::User,
            TurnRole::Agent,
            TurnRole::User,
            TurnRole::Rotation,
            TurnRole::Agent,
        ]
    );
    assert_eq!(turns(&fx, id)[3].1, ROTATION_NOTE);
    let turn = agent.last();
    assert_eq!(turn.resume_session_id, None);
    assert_eq!(turn.message, "ask Anything else?");
    let context = turn.opening.as_ref().unwrap().context.as_deref().unwrap();
    assert!(
        context.contains("This surface: the conversation view"),
        "{context}"
    );
    assert!(
        context.contains("added obligation"),
        "the change set: {context}"
    );
    assert!(context.contains(RESUME_HEADING), "{context}");
    assert!(
        !context.contains("Anything else?"),
        "the message being sent is not repeated in the snapshot: {context}"
    );
    let second_session = agent.session_id(&key).unwrap();
    assert_ne!(first_session, second_session);
    let stored = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).get(id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.agent_session_id, Some(second_session));
    fx.fleet.read(|conn| {
        let version = tod_store::context_versions::current(conn, id)?.expect("rotated context version");
        let parts = tod_store::context_versions::parts(conn, &version)?;
        assert!(parts.iter().any(|part| part.name == "stance/interactive-chat"));
        let mut query = conn.prepare(
            "SELECT context_version, context_manifest FROM conversation_turns
             WHERE conversation_id = ?1 AND context_manifest IS NOT NULL ORDER BY seq",
        )?;
        let stamps = query.query_map([id.as_bytes()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(stamps.len(), 2);
        assert_eq!(stamps[0].0, stamps[1].0, "live state does not change the version");
        assert_ne!(stamps[0].1, stamps[1].1, "the rotation kept the parts it sent");
        Ok(())
    }).unwrap();
}

#[test]
fn a_session_that_cannot_be_resumed_rotates_and_resends() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Project, ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    let id = driver.conversation_id().unwrap();

    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_resume = true;
    let mut driver = ConversationDriver::open(config(&fx, 100_000), &fx.fleet, id).unwrap();
    let events = say(&mut driver, &fx, &mut agent, "ask Are you back?");
    // The session's log is nowhere (this one never existed): the user is told.
    assert!(events.iter().any(|e| matches!(e, ConversationEvent::Notice(RunNotice::Error(_)))), "{events:?}");
    let events: Vec<_> = events.into_iter().filter(|e| !matches!(e, ConversationEvent::Notice(_))).collect();
    assert_eq!(events, [ConversationEvent::Rotated, DONE]);
    assert_eq!(agent.turns.len(), 2);
    assert!(agent.turns[0].resume_session_id.is_some());
    assert_eq!(agent.turns[1].resume_session_id, None);
    assert!(agent.turns[1].opening.is_some());
    let roles: Vec<TurnRole> = turns(&fx, id).into_iter().map(|(r, _)| r).collect();
    assert_eq!(
        roles,
        [
            TurnRole::User,
            TurnRole::Agent,
            TurnRole::User,
            TurnRole::Error,
            TurnRole::Rotation,
            TurnRole::Agent,
        ]
    );
    assert_eq!(turns(&fx, id)[5].1, "Are you back?");
    assert_eq!(driver.status().last_error, None);
}

#[test]
fn attached_images_are_kept_with_the_turn_and_sent_again_after_a_failed_resume() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Project, ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    let id = driver.conversation_id().unwrap();
    let image = tod_agent::PromptImage {
        mime_type: "image/png".into(),
        data: b"not really a png".to_vec(),
    };

    // An image alone is a message.
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_resume = true;
    let mut driver = ConversationDriver::open(config(&fx, 100_000), &fx.fleet, id).unwrap();
    driver
        .send_with_images(&fx.fleet, &mut agent, "  ", vec![image.clone()])
        .unwrap();
    assert_eq!(agent.last().images, [image.clone()]);
    let events: Vec<_> = driver
        .tick(&fx.fleet, &mut agent)
        .into_iter()
        .filter(|e| !matches!(e, ConversationEvent::Notice(RunNotice::Error(_))))
        .collect();
    assert_eq!(
        events,
        [ConversationEvent::Rotated]
    );
    // The fresh session is sent the image again.
    assert_eq!(agent.turns.len(), 2);
    assert_eq!(agent.turns[1].images, [image.clone()]);

    let user = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).turns(id))
        .unwrap()
        .into_iter()
        .filter(|t| t.role == TurnRole::User)
        .last()
        .unwrap();
    assert_eq!(user.body, "");
    let [attachment] = user.attachments.as_slice() else {
        panic!("one attachment: {:?}", user.attachments);
    };
    assert_eq!(attachment.mime_type, "image/png");
    assert_eq!(attachment.read(fx.fleet.paths().root()).unwrap(), image.data);
}

#[test]
fn an_agent_that_refuses_images_still_gets_the_message_with_one_user_turn() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.refuse_images = true;
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::VisualDesign,
    );
    let image = tod_agent::PromptImage {
        mime_type: "image/png".into(),
        data: b"not really a png".to_vec(),
    };
    driver
        .send_with_images(&fx.fleet, &mut agent, "ask Is this the card?", vec![image])
        .unwrap();
    assert_eq!(driver.tick(&fx.fleet, &mut agent), [DONE]);
    let id = driver.conversation_id().unwrap();
    let roles: Vec<TurnRole> = turns(&fx, id).into_iter().map(|(r, _)| r).collect();
    assert_eq!(roles, [TurnRole::User, TurnRole::Agent], "no duplicate, no error turn");
    assert_eq!(turns(&fx, id)[0].1, "ask Is this the card?");
    assert_eq!(agent.turns.len(), 1);
    assert!(agent.last().images.is_empty());
    assert!(
        agent.last().message.contains("does not accept images"),
        "{}",
        agent.last().message
    );
}

#[test]
fn a_rotation_keeps_the_conversation_a_later_image_turn_goes_to() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    // Any opening already exceeds this budget.
    let mut driver = ConversationDriver::new(
        config(&fx, 1),
        Focus::Node(fx.node),
        ProtocolKind::VisualDesign,
    );
    say(&mut driver, &fx, &mut agent, "ask First?");
    let id = driver.conversation_id().unwrap();
    let image = tod_agent::PromptImage {
        mime_type: "image/png".into(),
        data: b"not really a png".to_vec(),
    };
    driver
        .send_with_images(&fx.fleet, &mut agent, "ask Page feedback", vec![image.clone()])
        .unwrap();
    assert_eq!(driver.tick(&fx.fleet, &mut agent), [DONE]);
    assert_eq!(driver.conversation_id(), Some(id), "same conversation after rotating");
    let roles: Vec<TurnRole> = turns(&fx, id).into_iter().map(|(r, _)| r).collect();
    assert!(roles.contains(&TurnRole::Rotation), "{roles:?}");
    assert_eq!(agent.last().images, [image]);
    let stored = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).get(id))
        .unwrap()
        .unwrap();
    assert_eq!(stored.protocol, ProtocolKind::VisualDesign);
}

#[test]
fn a_failed_turn_is_an_error_turn() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Project, ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hi?");
    let id = driver.conversation_id().unwrap();
    // Refuse the next run outright.
    agent.runs.clear();
    driver.send(&fx.fleet, &mut agent, "ask Again?").unwrap();
    let run = *agent.runs.keys().next().unwrap();
    agent
        .runs
        .insert(run, AgentRunState::Failure("rate limited".into()));
    let events = driver.tick(&fx.fleet, &mut agent);
    assert_eq!(
        events,
        [ConversationEvent::TurnFinished {
            error: Some("rate limited".into())
        }]
    );
    assert_eq!(
        turns(&fx, id).last().unwrap(),
        &(TurnRole::Error, "rate limited".to_string())
    );
    assert_eq!(driver.status().last_error.as_deref(), Some("rate limited"));
    assert!(
        driver.send(&fx.fleet, &mut agent, "  ").is_err(),
        "an empty message is refused"
    );
}

#[test]
fn an_item_changed_elsewhere_is_reported_once() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    say(
        &mut driver,
        &fx,
        &mut agent,
        &format!("add obligation {}: Tokens rotate.", slug(&fx)),
    );
    let obligation = fx
        .fleet
        .read(|conn| ObligationRepo::new(conn).list_for_node(fx.node))
        .unwrap()[0]
        .id;
    // Edited in the Tasks view, outside the conversation.
    fx.outline(OutlineMutation::UpdateObligationBody {
        obligation_id: obligation,
        body: "Tokens rotate daily.".into(),
    });

    say(&mut driver, &fx, &mut agent, "ask Ok?");
    let message = &agent.last().message;
    assert!(
        message.contains(&format!(
            "obligation {} on {} changed outside this conversation. It is now requirement \"Tokens rotate daily.\"",
            short_id(obligation),
            slug(&fx)
        )),
        "{message}"
    );
    say(&mut driver, &fx, &mut agent, "ask Ok again?");
    assert_eq!(agent.last().message, "ask Ok again?", "reported once");
}

#[test]
fn delta_lists_user_edits_and_is_empty_without_them() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    say(
        &mut driver,
        &fx,
        &mut agent,
        &format!("add obligation {}: Old wording.", slug(&fx)),
    );
    let id = driver.conversation_id().unwrap();
    let head = |fx: &Fixture| {
        fx.fleet
            .read(|conn| Ok(ConversationRepo::new(conn).actions(id)?.last().unwrap().id))
            .unwrap()
    };
    let since = head(&fx);
    let text = |fx: &Fixture, since| {
        fx.fleet
            .read(|conn| delta(conn, id, since, &mut ReportedStale::new()))
            .unwrap()
    };
    assert_eq!(text(&fx, since), "");

    let obligation = net_changes_first(&fx, id);
    fx.user(InterviewCommand::ConversationEdit {
        conversation_id: id,
        mutation: OutlineMutation::UpdateObligationBody {
            obligation_id: obligation,
            body: "New wording.".into(),
        },
    });
    let delta = text(&fx, since);
    assert!(
        delta.contains(&format!(
            "The user edited obligation {} on {}: was requirement \"Old wording.\"; now requirement \"New wording.\".",
            short_id(obligation),
            slug(&fx)
        )),
        "{delta}"
    );
    assert_eq!(text(&fx, head(&fx)), "");
}

fn net_changes_first(fx: &Fixture, id: Uuid) -> Uuid {
    fx.fleet.read(|conn| net_changes(conn, id)).unwrap()[0].id
}

#[test]
fn the_mock_writes_the_visual_design_draft() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Project, ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, r"draft <h1>One</h1>\n<p>two</p>");
    let id = driver.conversation_id().unwrap();
    let path = super::context::visual_design_draft_path(fx.fleet.paths().root(), id);
    assert_eq!(std::fs::read_to_string(path).unwrap(), "<h1>One</h1>
<p>two</p>");
}

#[test]
fn the_mock_carries_out_every_directive() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Project, ProtocolKind::Outline);
    let root = slug(&fx);
    say(
        &mut driver,
        &fx,
        &mut agent,
        &format!(
            "add node {root}: Child one\nadd node {root}: Child two\nadd obligation {root}: First.\nadd plan {root}: Build it."
        ),
    );
    let id = driver.conversation_id().unwrap();
    assert_eq!(turns(&fx, id).last().unwrap().1, "");
    let (child_one, child_two) = fx
        .fleet
        .read(|conn| {
            let nodes = NodeRepo::new(conn).list_all()?;
            let find = |t: &str| nodes.iter().find(|n| n.title == t).unwrap().slug.clone();
            Ok((find("Child one"), find("Child two")))
        })
        .unwrap();
    let child_one_id = fx
        .fleet
        .read(|conn| NodeRepo::new(conn).get_by_slug(&child_one))
        .unwrap()
        .unwrap()
        .id;
    // Obligations can only live on a node with the Spec capability.
    fx.outline(OutlineMutation::EnableCapabilities {
        node_id: child_one_id,
        capabilities: vec![tod_store::outline::Capability::Spec],
    });
    fx.fleet.writer().flush().unwrap();
    let changes = fx.fleet.read(|conn| net_changes(conn, id)).unwrap();
    assert_eq!(changes.len(), 4);
    assert!(changes.iter().all(|c| c.op == NetOp::Added));
    let obligation = short_id(
        changes
            .iter()
            .find(|c| c.entity == tod_store::conversation::Entity::Obligation)
            .unwrap()
            .id,
    );
    let step = short_id(
        changes
            .iter()
            .find(|c| c.entity == tod_store::conversation::Entity::PlanStep)
            .unwrap()
            .id,
    );

    say(
        &mut driver,
        &fx,
        &mut agent,
        &format!(
            "rename {obligation}: First, reworded.\nmove {obligation} under {child_one}\n\
             move {child_two} under {child_one}\nrename {child_one}: Child uno\n\
             flag {obligation}: Not sure it belongs here\ndelete {step}\n\
             ask Which one?\nmake it better\nrename nothing-here: x"
        ),
    );
    let reply = turns(&fx, id).last().unwrap().1.clone();
    // One markdown paragraph per note.
    let lines: Vec<&str> = reply.split("\n\n").collect();
    assert_eq!(lines.len(), 3, "{reply}");
    assert_eq!(lines[0], "Which one?");
    assert_eq!(lines[1], "Mock: I don't understand `make it better`.");
    assert!(
        lines[2].starts_with("Mock: could not do `rename nothing-here: x`"),
        "{reply}"
    );

    let changes = fx.fleet.read(|conn| net_changes(conn, id)).unwrap();
    let find = |entity| changes.iter().find(|c| c.entity == entity).unwrap();
    use tod_store::conversation::{Entity, EntitySnapshot};
    let ob = find(Entity::Obligation);
    assert_eq!(ob.op, NetOp::Added);
    assert_eq!(ob.flag.as_deref(), Some("Not sure it belongs here"));
    let Some(EntitySnapshot::Obligation { body, node_id, .. }) = &ob.current else {
        panic!("{ob:?}");
    };
    assert_eq!(body, "First, reworded.");
    let uno = fx
        .fleet
        .read(|conn| NodeRepo::new(conn).get_by_slug(&child_one))
        .unwrap()
        .unwrap();
    assert_eq!(*node_id, uno.id);
    assert_eq!(uno.title, "Child uno");
    assert!(
        changes.iter().all(|c| c.entity != Entity::PlanStep),
        "a step added then deleted is hidden: {changes:?}"
    );
}

#[test]
fn the_focus_block_describes_each_kind() {
    let fx = fixture();
    let obligation = fx.obligation("Every request is logged.");
    let media = media();
    let (project, node, item) = fx
        .fleet
        .read(|conn| {
            Ok((
                focus_selection(conn, Focus::Project)?,
                focus_selection(conn, Focus::Node(fx.node))?,
                focus_selection(
                    conn,
                    Focus::Obligation {
                        node: fx.node,
                        id: obligation,
                    },
                )?,
            ))
        })
        .unwrap();
    assert_eq!(project.sections[0].0, "Top-level nodes");
    assert!(project.sections[0].1[0].contains(&fx.node.to_string()));
    assert_eq!(node.title, "Interview node");
    assert!(node.sections[0].1[0].contains("Every request is logged."));
    assert_eq!(node.sections[1].1.len(), 0);
    assert_eq!(item.path, ["Interview node"]);
    assert_eq!(item.text.as_deref(), Some("Every request is logged."));

    // The opening renders it under the recipe's fragments.
    let id = Uuid::new_v4();
    fx.user(InterviewCommand::CreateConversation {
        id,
        focus: Focus::Obligation {
            node: fx.node,
            id: obligation,
        },
        protocol: ProtocolKind::Outline,
        platform: None,
        model: None,
        effort: None,
    });
    let text = fx
        .fleet
        .read(|conn| opening(conn, &media, &fx.root, id))
        .unwrap();
    let focus_at = text.find("## Focus").unwrap();
    assert!(text.find("This surface: the conversation view").unwrap() < focus_at);
    assert!(text[focus_at..].contains("**Kind:** obligation"), "{text}");
    assert!(
        text[focus_at..].contains("Every request is logged."),
        "{text}"
    );
    assert!(
        text.contains(&format!("`{}`", fx.root.display())),
        "data root: {text}"
    );
}

#[test]
fn a_reply_keeps_its_parts_and_its_body_is_the_answer() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Outline,
    );
    let message = format!(
        "think Which node?\nadd obligation {}: Passwords are hashed.\nask Anything else?",
        slug(&fx)
    );
    assert_eq!(say(&mut driver, &fx, &mut agent, &message), [DONE]);
    let id = driver.conversation_id().unwrap();

    let turns = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).turns(id))
        .unwrap();
    let reply = turns.last().unwrap();
    assert_eq!(reply.role, TurnRole::Agent);
    // The narration before the work is not the answer.
    assert_eq!(reply.body, "Anything else?");
    let kinds: Vec<&str> = reply
        .parts
        .iter()
        .map(|part| match part {
            tod_agent::ReplyPart::Text { .. } => "text",
            tod_agent::ReplyPart::Thought { .. } => "thought",
            tod_agent::ReplyPart::Tool { .. } => "tool",
        })
        .collect();
    assert_eq!(kinds, ["text", "thought", "tool", "text"]);
    // The user's turn has none.
    assert!(turns[0].parts.is_empty());
}

/// The implementation loop end to end: the mock closes one plan step a turn
/// and records a green test run, so a two-step plan takes one continuation.
/// Its replies are empty — the steps and the test run are the report — and
/// nothing is parsed out of them.
#[test]
fn an_implementation_loops_on_recorded_state_until_the_plan_is_done() {
    let fx = fixture();
    let workspace = fx.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![tod_store::outline::Capability::Files],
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

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Implementation,
    );
    driver.send(&fx.fleet, &mut agent, "Implement the plan.").unwrap();
    let id = driver.conversation_id().unwrap();
    assert!(
        agent
            .last()
            .env
            .contains(&(IMPLEMENT_CONVERSATION_ENV.to_string(), id.to_string())),
        "the agent is told which conversation to record its tests against"
    );

    // One step closed and green tests: the other step is still open.
    assert_eq!(
        driver.tick(&fx.fleet, &mut agent),
        [ConversationEvent::Continued]
    );
    let continuation = agent.last().message.clone();
    assert!(continuation.contains("Step 1"), "{continuation}");
    // Both closed and green tests, recorded this turn: done.
    assert_eq!(driver.tick(&fx.fleet, &mut agent), [DONE]);

    assert_eq!(
        turns(&fx, id),
        [
            (TurnRole::User, "Implement the plan.".to_string()),
            (TurnRole::Agent, String::new()),
            // What was sent, verbatim.
            (TurnRole::Continuation, continuation),
            (TurnRole::Agent, String::new()),
        ]
    );
    let run = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).latest_report(id))
        .unwrap()
        .and_then(|value| TestRun::from_report(&value))
        .expect("a recorded test run");
    assert!(run.green(), "{run:?}");
}

/// The verification loop end to end: the mock verifies one plan step a turn
/// and records a test run, so a two-step plan takes one continuation, and
/// every step ends `verified`.
#[test]
fn a_verification_loops_until_every_step_has_a_verdict() {
    use tod_store::outline::repos::PlanStepRepo;
    use tod_store::outline::repos::plan_steps::{STATUS_IMPLEMENTED, STATUS_VERIFIED};
    let fx = fixture();
    let workspace = fx.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![tod_store::outline::Capability::Files],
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
    let steps = || {
        fx.fleet
            .read(|conn| Ok(PlanStepRepo::new(conn).list_for_node(fx.node)?))
            .unwrap()
    };
    for step in steps() {
        fx.fleet
            .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: step.id,
                status: STATUS_IMPLEMENTED.to_string(),
                note: None,
                reason: None,
            })
            .unwrap();
    }
    fx.fleet.writer().flush().unwrap();

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Verification,
    );
    driver.send(&fx.fleet, &mut agent, "Verify the requirements.").unwrap();
    let id = driver.conversation_id().unwrap();
    let opening = agent.last().prompt_blocks().join("
");
    assert!(opening.contains("verification session"), "{opening}");
    assert!(opening.contains("Lifecycle state: verifying"), "{opening}");
    assert!(
        agent.last().env.contains(&(
            ACTOR_ENV.to_string(),
            tod_store::conversation::agent_actor_for(id)
        )),
        "a verification agent writes as `agent:<conversation>`, so the writer applies the \
         verification protocol's own retag rule"
    );

    assert_eq!(
        driver.tick(&fx.fleet, &mut agent),
        [ConversationEvent::Continued]
    );
    let continuation = agent.last().message.clone();
    assert!(
        continuation.starts_with("Verification is not done yet."),
        "{continuation}"
    );
    assert!(
        continuation.contains("1 plan step with no verdict"),
        "{continuation}"
    );
    assert_eq!(driver.tick(&fx.fleet, &mut agent), [DONE]);
    assert!(steps().iter().all(|s| s.status == STATUS_VERIFIED));
    assert_eq!(turns(&fx, id).len(), 4);
}

/// The review loop end to end: the mock records a finding and stops without
/// finishing, the app sends it back, and the next turn records the review
/// done. The finding is on the node, filed under the conversation.
#[test]
fn a_review_loops_until_it_is_recorded_done() {
    use tod_store::review::ReviewRepo;
    let fx = fixture();
    let workspace = fx.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![tod_store::outline::Capability::Files],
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

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 100_000),
        Focus::Node(fx.node),
        ProtocolKind::Review,
    );
    driver.send(&fx.fleet, &mut agent, "Review the change.").unwrap();
    let id = driver.conversation_id().unwrap();
    let opening = agent.last().prompt_blocks().join("
");
    assert!(opening.contains("code review session"), "{opening}");
    assert!(opening.contains("# State: `review`"), "{opening}");

    assert_eq!(
        driver.tick(&fx.fleet, &mut agent),
        [ConversationEvent::Continued]
    );
    let continuation = agent.last().message.clone();
    assert!(
        continuation.starts_with("The review is not recorded as finished"),
        "{continuation}"
    );
    assert_eq!(driver.tick(&fx.fleet, &mut agent), [DONE]);
    let findings = fx
        .fleet
        .read(|conn| ReviewRepo::new(conn).list_for_node(fx.node))
        .unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].conversation_id, Some(id));
    assert_eq!(turns(&fx, id).len(), 4);
}

/// `--agent mock` gets through a round with both reviewers: the main one
/// records a finding and finishes on its continuation, the risk one sweeps
/// its own lenses and finishes at once, and the round is done only once both
/// have recorded done.
#[test]
fn the_mock_gets_through_a_round_with_both_reviewers() {
    use tod_store::review::{ReviewRepo, Reviewer};
    let fx = fixture();
    let workspace = fx.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![tod_store::outline::Capability::Files],
        })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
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

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut main = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Review)
        .with_reviewer(Reviewer::Main, None);
    main.send(&fx.fleet, &mut agent, "Review the change.").unwrap();
    let lead = main.conversation_id().unwrap();
    let mut risk = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Review)
        .with_reviewer(Reviewer::Risk, Some(lead));
    risk.send(&fx.fleet, &mut agent, "Review the change.").unwrap();
    let partner = risk.conversation_id().unwrap();
    let fleet = fx.fleet.clone();
    let done = move || fleet.read(|conn| tod_store::review::round::done(conn, lead)).unwrap();

    assert_eq!(risk.tick(&fx.fleet, &mut agent), [DONE]);
    assert!(!done(), "the main reviewer has not recorded done yet");
    assert_eq!(main.tick(&fx.fleet, &mut agent), [ConversationEvent::Continued]);
    assert_eq!(main.tick(&fx.fleet, &mut agent), [DONE]);
    assert!(done());
    let members = fx.fleet.read(|conn| tod_store::review::round::conversations(conn, lead)).unwrap();
    assert_eq!(members.len(), 2, "{members:?}");
    assert!(members.contains(&partner));
    let findings = fx.fleet.read(|conn| ReviewRepo::new(conn).list_for_node(fx.node)).unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].reviewer, Some(Reviewer::Main));
}

/// The fix loop end to end: the agent is given only the open findings, the
/// mock fixes one per turn with a green test run, and the app sends it back
/// until none is open.
#[test]
fn a_fix_loops_until_no_finding_is_open() {
    use tod_store::review::{FINDING_DECLINED, FINDING_FIXED, NewFinding, ReviewRepo};
    let fx = fixture();
    let workspace = fx.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: fx.node,
            capabilities: vec![tod_store::outline::Capability::Files],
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
    let mut ids = Vec::new();
    for summary in ["Empty input panics", "Unused import", "Already declined"] {
        let result = fx
            .fleet
            .interview(
                tod_store::interview::ACTOR_AGENT,
                InterviewCommand::AddReviewFinding {
                    node_id: fx.node,
                    conversation_id: None,
                    finding: NewFinding {
                        importance: "blocker".into(), impact: "high".into(), complexity: "simple".into(),
                        file: Some("src/lib.rs".into()),
                        line: Some(3),
                        summary: summary.into(),
                        detail: Some("Reproduce with an empty string.".into()),
                        root_cause: None,
                        rule: None,
                    },
                },
            )
            .unwrap();
        ids.push(Uuid::parse_str(result["id"].as_str().unwrap()).unwrap());
    }
    fx.fleet
        .interview(
            tod_store::interview::ACTOR_USER,
            InterviewCommand::RespondReviewFinding {
                finding_id: ids[2],
                status: FINDING_DECLINED.into(),
                response: None,
            },
        )
        .unwrap();

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Fix);
    driver
        .send(&fx.fleet, &mut agent, "Resolve the open review findings.")
        .unwrap();
    let id = driver.conversation_id().unwrap();
    let opening = agent.last().prompt_blocks().join("\n");
    assert!(opening.contains("review fix session"), "{opening}");
    assert!(opening.contains("## Open review findings"), "{opening}");
    assert!(opening.contains("Empty input panics"), "{opening}");
    assert!(opening.contains("Reproduce with an empty string."), "{opening}");
    assert!(opening.contains("Unused import"), "{opening}");
    assert!(!opening.contains("Already declined"), "{opening}");
    assert!(opening.contains("## Plan steps"), "{opening}");

    assert_eq!(
        driver.tick(&fx.fleet, &mut agent),
        [ConversationEvent::Continued]
    );
    let continuation = agent.last().message.clone();
    assert!(
        continuation.starts_with("1 review finding is still open"),
        "{continuation}"
    );
    assert!(continuation.contains("Unused import"), "{continuation}");
    assert_eq!(driver.tick(&fx.fleet, &mut agent), [DONE]);
    let statuses: Vec<String> = fx
        .fleet
        .read(|conn| ReviewRepo::new(conn).list_for_node(fx.node))
        .unwrap()
        .into_iter()
        .map(|f| f.status)
        .collect();
    assert_eq!(statuses, [FINDING_FIXED, FINDING_FIXED, FINDING_DECLINED]);
    assert_eq!(turns(&fx, id).len(), 4);
}

/// The session's id is stored as soon as the agent reports it, so a turn
/// that never finishes still leaves the session to resume.
#[test]
fn the_session_id_is_stored_while_the_first_turn_runs() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver =
        ConversationDriver::new(config(&fx, 100_000), Focus::Project, ProtocolKind::Outline);
    driver.send(&fx.fleet, &mut agent, "ask Hi?").unwrap();
    let run = *agent.runs.keys().next().unwrap();
    agent.runs.insert(run, AgentRunState::InFlight(None));
    assert!(driver.tick(&fx.fleet, &mut agent).is_empty());
    assert!(driver.status().running);

    let id = driver.conversation_id().unwrap();
    let conversation = fx
        .fleet
        .read(|conn| ConversationRepo::new(conn).get(id))
        .unwrap()
        .unwrap();
    let key = ConversationDriver::session_key(id);
    assert!(agent.session_id(&key).is_some());
    assert_eq!(conversation.agent_session_id, agent.session_id(&key));
    assert_eq!(
        conversation.session_name.as_deref(),
        Some(agent.last().title.as_str())
    );
}

#[test]
fn the_cli_docs_follow_the_focus() {
    let fx = fixture();
    let obligation = fx.obligation("Every request is logged.");
    let picks = |focus| fx.fleet.read(|conn| situational_cli(conn, focus)).unwrap();
    assert!(picks(Focus::Project).is_empty());
    assert_eq!(picks(Focus::Node(fx.node)), ["cli/obligations", "cli/content"]);
    assert_eq!(
        picks(Focus::Obligation { node: fx.node, id: obligation }),
        ["cli/obligations"]
    );

    // The recipe itself carries only what every conversation needs.
    let media = media();
    let id = Uuid::new_v4();
    fx.user(InterviewCommand::CreateConversation {
        id,
        focus: Focus::Project,
        protocol: ProtocolKind::Outline,
        platform: None,
        model: None,
        effort: None,
    });
    let text = fx
        .fleet
        .read(|conn| opening(conn, &media, &fx.root, id))
        .unwrap();
    assert!(text.contains("tod-cli help"), "{text}");
    assert!(!text.contains("obligations add"), "{text}");
}

/// A node with a decision pending that a given conversation asked, for the
/// hand-back-on-pending-decision tests below.
mod pending_decision_hand_back {
    use super::*;
    use crate::conversation::protocol::{
        Next, ProtocolEnv, Stop, TurnContext, hand_back_for_pending_decision, protocol_for,
    };
    use tod_store::decisions::NewDecision;

    fn ask(fx: &Fixture, conversation_id: Uuid, kind: ProtocolKind) {
        fx.user(InterviewCommand::CreateConversation {
            id: conversation_id,
            focus: Focus::Node(fx.node),
            protocol: kind,
            platform: None,
            model: None,
            effort: None,
        });
        fx.user(InterviewCommand::AskDecision {
            node_id: fx.node,
            conversation_id: Some(conversation_id),
            protocol: Some(kind.as_str().to_string()),
            decision: NewDecision {
                question: "Round per line or per invoice?".to_string(),
                options: vec!["per line".to_string(), "per invoice".to_string()],
                evidence: Vec::new(),
                ..Default::default()
            },
        });
    }

    fn turn<'a>(env: &'a ProtocolEnv<'a>) -> TurnContext<'a> {
        TurnContext {
            env,
            report: None,
            continuations: 0,
            progressed: true,
        }
    }

    /// The shared helper itself: no pending decision asked by this
    /// conversation means no hand-back; one asked by a different
    /// conversation on the same node does not count either.
    #[test]
    fn the_helper_only_hands_back_for_a_decision_this_conversation_asked() {
        let fx = fixture();
        let conversation_id = Uuid::new_v4();
        let other_conversation = Uuid::new_v4();
        let media = media();
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id,
            focus: Focus::Node(fx.node),
        };
        assert!(hand_back_for_pending_decision(&turn(&env)).unwrap().is_none());

        ask(&fx, other_conversation, ProtocolKind::Implementation);
        assert!(
            hand_back_for_pending_decision(&turn(&env)).unwrap().is_none(),
            "a decision another conversation asked is not this one's to wait on"
        );

        ask(&fx, conversation_id, ProtocolKind::Implementation);
        match hand_back_for_pending_decision(&turn(&env)).unwrap() {
            Some(Next::Done(Stop::HandBack(_))) => {}
            _ => panic!("expected a hand-back"),
        }
    }

    /// Every looping protocol (implement, verify, review, fix) hands back
    /// instead of continuing once its own conversation has a pending
    /// decision on the node it is about.
    #[test]
    fn every_looping_protocol_hands_back_on_its_own_pending_decision() {
        let fx = fixture();
        let media = media();
        for kind in [
            ProtocolKind::Implementation,
            ProtocolKind::Verification,
            ProtocolKind::Review,
            ProtocolKind::Fix,
        ] {
            let conversation_id = Uuid::new_v4();
            ask(&fx, conversation_id, kind);
            let env = ProtocolEnv {
                fleet: &fx.fleet,
                media: &media,
                data_root: &fx.root,
                conversation_id,
                focus: Focus::Node(fx.node),
            };
            let protocol = protocol_for(kind);
            match protocol.next(&turn(&env)).unwrap() {
                Next::Done(Stop::HandBack(_)) => {}
                _ => panic!("{kind:?}: expected a hand-back"),
            }
        }
    }
}

fn set_workspace(fx: &Fixture, dir: &std::path::Path, first: bool) {
    if first {
        fx.fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: fx.node,
                capabilities: vec![tod_store::outline::Capability::Files],
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
    }
    tod_store::fleet::places::pick_matching(
        &fx.fleet,
        &fx.node.to_string(),
        &tod_store::fleet::FilesPlace {
            repo: Some(dir.display().to_string()),
            use_worktree: false,
            ..Default::default()
        },
    )
    .unwrap();
    fx.fleet.writer().flush().unwrap();
}

/// A live agent session stays where it started, so when the node's files
/// move the driver ends it and resumes the same session id in the new place,
/// and tells the user (here no log exists to bring, which is told too).
#[test]
fn a_node_that_moves_resumes_its_session_in_the_new_place_and_says_so() {
    let fx = fixture();
    let (a, b) = (fx.root.join("place-a"), fx.root.join("place-b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    set_workspace(&fx, &a, true);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "think hello");
    let id = driver.conversation_id().unwrap();
    let session = agent.session_id(&format!("conversation-{id}")).unwrap();
    assert_eq!(agent.last().resume_session_id, None);

    set_workspace(&fx, &b, false);
    let events = say(&mut driver, &fx, &mut agent, "think again");
    assert_eq!(agent.last().resume_session_id.as_deref(), Some(session.as_str()), "the same session, resumed");
    assert!(agent.last().cwd.ends_with("place-b"), "{:?}", agent.last().cwd);
    assert!(
        events.iter().any(|e| matches!(e, ConversationEvent::Notice(RunNotice::Error(m)) if m.contains("no copy"))),
        "the user is told the log could not be brought: {events:?}"
    );
}

/// A node with files set up that cannot be reached is an error the user
/// sees, never a quiet change of where the agent works.
#[test]
fn a_node_whose_files_are_missing_is_an_error_not_a_scratch_directory() {
    let fx = fixture();
    set_workspace(&fx, &fx.root.join("not-there"), true);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    let err = driver.send(&fx.fleet, &mut agent, "think hello").unwrap_err();
    assert!(format!("{err:#}").contains("not-there"), "{err:#}");
    assert!(agent.turns.is_empty(), "nothing was sent");
    let id = driver.conversation_id().unwrap();
    assert!(turns(&fx, id).iter().any(|(role, body)| *role == TurnRole::Error && body.contains("not-there")));
    assert!(driver.status().last_error.is_some());
}

/// A copy of the session's log that fails after its turn is written into the
/// node's conversation (so an unattended run shows it), once.
#[test]
fn a_background_failure_is_recorded_in_the_nodes_conversation_once() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "think hello");
    let id = driver.conversation_id().unwrap();
    let message = format!("test problem {id}");
    tod_store::fleet::session_log::report_problem(&fx.node.to_string(), message.clone());
    // Whoever polls first takes it (a parallel test's driver may); it is
    // recorded either way, and not again.
    super::problems::record_pending(&fx.fleet);
    super::problems::record_pending(&fx.fleet);
    let errors = turns(&fx, id).into_iter().filter(|(role, body)| *role == TurnRole::Error && *body == message).count();
    assert_eq!(errors, 1);
}

/// A visual-design opening on an obligation carries the tag context (the
/// node's tag's description, never its parent's summary) and the mockup block
/// with the draft path.
#[test]
fn a_visual_design_opening_carries_its_tags_and_the_draft() {
    use tod_store::outline::CreatePosition;
    let fx = fixture();
    fx.outline(OutlineMutation::SetExtraContent {
        node_id: fx.node,
        content_type: "summary".into(),
        body: "Parent summary, not received.".into(),
    });
    fx.user(InterviewCommand::Relationships(tod_store::relationships::Op::DescribeTag {
        tag: "Dark".into(),
        description: "Tag scope: dark theme only.".into(),
        at: 0,
    }));
    let child = Uuid::new_v4();
    fx.outline(OutlineMutation::CreateNode {
        node_id: Some(child),
        list_id: fx.fleet.list_outline_lists().unwrap()[0].id,
        parent_id: Some(fx.node),
        anchor_id: None,
        position: CreatePosition::Child,
        title: "Child".into(),
    });
    fx.outline(OutlineMutation::EnableCapabilities {
        node_id: child,
        capabilities: vec![tod_store::outline::Capability::Spec, tod_store::outline::Capability::Tags],
    });
    fx.fleet.writer().flush().unwrap();
    fx.outline(OutlineMutation::SetNodeTags { node_id: child, tags: vec!["Dark".into()] });
    fx.fleet.writer().flush().unwrap();
    let obligation = Uuid::new_v4();
    fx.outline(OutlineMutation::CreateObligation {
        obligation_id: Some(obligation),
        node_id: child,
        kind: tod_store::outline::KIND_REQUIREMENT.into(),
        after_id: None,
        before: false,
        section: None,
        body: "A settings screen.".into(),
        phase: tod_store::interview::PHASE_DESIGN.into(),
    });
    let id = Uuid::new_v4();
    fx.user(InterviewCommand::CreateConversation {
        id,
        focus: Focus::Obligation {
            node: child,
            id: obligation,
        },
        protocol: ProtocolKind::VisualDesign,
        platform: None,
        model: None,
        effort: None,
    });
    let text = fx
        .fleet
        .read(|conn| {
            super::context::opening_with(
                conn,
                &media(),
                &fx.root,
                id,
                &crate::context_recipes::VISUAL_DESIGN,
            )
        })
        .unwrap();
    assert!(text.contains("Tag scope: dark theme only."), "{text}");
    assert!(!text.contains("Parent summary, not received."), "{text}");
    assert!(text.contains("A settings screen."), "{text}");
    assert!(text.contains("## Mockup"), "{text}");
    assert!(text.contains("mockup.html"), "{text}");
    assert!(text.contains("none linked yet"), "{text}");
}

#[test]
fn a_rotation_followed_by_an_image_refusal_retry_marks_one_fresh_session() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(
        config(&fx, 1),
        Focus::Node(fx.node),
        ProtocolKind::VisualDesign,
    );
    say(&mut driver, &fx, &mut agent, "ask First?");
    let id = driver.conversation_id().unwrap();
    agent.refuse_images = true;
    let image = tod_agent::PromptImage {
        mime_type: "image/png".into(),
        data: b"not really a png".to_vec(),
    };
    driver
        .send_with_images(&fx.fleet, &mut agent, "ask Page feedback", vec![image])
        .unwrap();
    assert_eq!(driver.tick(&fx.fleet, &mut agent), [DONE]);
    let rotations = turns(&fx, id)
        .into_iter()
        .filter(|(r, _)| *r == TurnRole::Rotation)
        .count();
    assert_eq!(rotations, 1);
}

/// A rotation (cold resume) whose working directory waits on a worktree lock
/// another node holds is a wait: the event says so, no error is remembered,
/// and the transcript gets no error row.
#[test]
fn a_rotation_that_finds_the_files_lock_busy_is_a_wait_not_an_error() {
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Project, ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, "ask Hello?");
    let id = driver.conversation_id().unwrap();

    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_resume = true;
    let mut driver = ConversationDriver::open(config(&fx, 100_000), &fx.fleet, id).unwrap();
    driver.send(&fx.fleet, &mut agent, "ask Are you back?").unwrap();
    let before = turns(&fx, id).len();
    // The resume fails; the fresh session's start finds the lock busy.
    let busy: anyhow::Error = tod_store::fleet::worktree::WorktreeLockBusy {
        repo: "/repo".into(),
        holder: "tod-x on branch task/x, adding the worktree".into(),
        waited: std::time::Duration::from_secs(1200),
    }
    .into();
    super::driver::set_cwd_error(busy.context("find the files"));
    let events = driver.tick(&fx.fleet, &mut agent);
    let busy_events: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, ConversationEvent::FilesBusy { message } if message.contains("tod-x on branch task/x")))
        .collect();
    assert_eq!(busy_events.len(), 1, "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, ConversationEvent::TurnFinished { .. })), "{events:?}");
    assert_eq!(driver.status().last_error, None);
    // The only error row is the cold resume's own note about the missing
    // session log; the busy lock adds none.
    let all = turns(&fx, id);
    let errors: Vec<_> = all.iter().filter(|(r, _)| *r == TurnRole::Error).collect();
    assert_eq!(errors.len(), 1, "{all:?}");
    assert!(!errors[0].1.contains("tod-x"), "{all:?}");
    // And only the rotation marker joined what was there.
    assert_eq!(all.len(), before + 1, "{all:?}");

    // The chat drawer has no loop to wait in: its consumer records the busy
    // lock as a failed turn naming the holder, so the message does not vanish
    // and the drawer's Retry resends it.
    driver.record_files_busy(&fx.fleet, "tod-x on branch task/x").unwrap();
    let all = turns(&fx, id);
    let (role, body) = all.last().unwrap();
    assert_eq!(*role, TurnRole::Error, "{all:?}");
    assert!(body.contains("tod-x on branch task/x") && body.contains("Send it again"), "{body}");
    assert!(driver.status().last_error.is_some());
}

#[test]
fn service_sends_polls_reopens_and_preserves_transcript_order() {
    use super::ConversationService;
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let focus = Focus::Node(fx.node);
    let mut service = ConversationService::default();
    let id = service.open(config(&fx, 100_000), &fx.fleet, focus, ProtocolKind::Outline, None).unwrap();
    assert!(service.snapshot(id, &fx.fleet).unwrap().0.is_empty());
    service.send(id, &fx.fleet, &mut agent, "Hello", vec![]).unwrap();
    let (turns, status) = service.snapshot(id, &fx.fleet).unwrap();
    assert!(status.running);
    assert_eq!(turns.last().unwrap().role, TurnRole::User);
    assert!(service.send(id, &fx.fleet, &mut agent, "again", vec![]).is_err());
    let events = service.poll(&fx.fleet, &mut agent);
    assert!(events[0].1.contains(&DONE));
    let (turns, status) = service.snapshot(id, &fx.fleet).unwrap();
    assert!(!status.running);
    assert_eq!(turns.iter().map(|t| t.role).collect::<Vec<_>>(), vec![TurnRole::User, TurnRole::Agent]);
    let id = service.slot_by_id(id).unwrap().conversation_id.unwrap();
    let mut reopened = ConversationService::default();
    let slot = reopened.open(config(&fx, 100_000), &fx.fleet, focus, ProtocolKind::Outline, Some(id)).unwrap();
    assert_eq!(reopened.snapshot(slot, &fx.fleet).unwrap().0.len(), 2);
    reopened.send(slot, &fx.fleet, &mut agent, "Follow up", vec![]).unwrap();
    reopened.cancel(slot, &fx.fleet, &mut agent).unwrap();
    let (turns, status) = reopened.snapshot(slot, &fx.fleet).unwrap();
    assert!(!status.running);
    assert_eq!(turns.last().unwrap().body, "Stopped");
}

#[test]
fn service_preserves_exclusive_ownership_while_a_driver_is_away() {
    use super::ConversationService;
    let fx = fixture();
    let focus = Focus::Node(fx.node);
    let mut service = ConversationService::default();
    let other = service.host_elsewhere(Focus::Project, ProtocolKind::Chat, Uuid::new_v4(), ConversationStatus::default()).unwrap();
    let slot = service.open(config(&fx, 100_000), &fx.fleet, focus, ProtocolKind::Outline, None).unwrap();
    let ix = service.find_index(focus, ProtocolKind::Outline, None).unwrap();
    let (id, driver) = service.take_to_send(ix).unwrap();
    assert!(service.take_to_send(ix).is_none());
    assert_eq!(service.open(config(&fx, 100_000), &fx.fleet, focus, ProtocolKind::Outline, None).unwrap(), slot);
    service.set_cancel(id);
    assert!(service.take_cancel(id));
    assert!(!service.take_cancel(id));
    service.put_back(id, driver);
    assert!(!service.status_at(ix).unwrap().running);

    service.release_elsewhere(other);
    assert!(service.snapshot(slot, &fx.fleet).is_ok());
}

#[test]
fn service_keeps_a_run_when_provider_cancellation_fails() {
    use super::ConversationService;
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut service = ConversationService::default();
    let slot = service.open(config(&fx, 100_000), &fx.fleet, Focus::Node(fx.node), ProtocolKind::Outline, None).unwrap();
    service.send(slot, &fx.fleet, &mut agent, "Hello", vec![]).unwrap();
    agent.fail_cancel = true;
    assert!(service.cancel(slot, &fx.fleet, &mut agent).is_err());
    assert!(service.snapshot(slot, &fx.fleet).unwrap().1.running);
    assert!(service.poll(&fx.fleet, &mut agent)[0].1.contains(&DONE));
}

#[test]
fn switching_provider_carries_history_and_resumes_the_new_session_after_reopen() {
    use tod_store::{AgentRole, TodPaths, TodSettings};

    let fx = fixture();
    let paths = TodPaths::at(&fx.root);
    let mut settings = TodSettings::default();
    settings.set_platform_for(AgentRole::Chat, AgentPlatform::Claude);
    settings.save(&paths).unwrap();
    let mut config = config(&fx, 100_000);
    config.settings_path = Some(paths.settings_path());
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config.clone(), Focus::Project, ProtocolKind::Chat);
    say(&mut driver, &fx, &mut agent, "Remember the copper notebook");
    let id = driver.conversation_id().unwrap();
    let key = agent.last().key.clone();
    let claude_session = agent.session_id(&key).unwrap();

    settings.set_platform_for(AgentRole::Chat, AgentPlatform::OpenAi);
    settings.save(&paths).unwrap();
    say(&mut driver, &fx, &mut agent, "What should you remember?");
    let turn = agent.last();
    assert_eq!(turn.key, key);
    assert_eq!(turn.options.platform, AgentPlatform::OpenAi);
    assert_eq!(turn.resume_session_id, None);
    let context = turn.opening.as_ref().unwrap().context.as_ref().unwrap();
    assert!(context.contains("Remember the copper notebook"));
    assert!(turns(&fx, id).contains(&(TurnRole::Rotation, "Switched from Claude to Codex".into())));
    let openai_session = agent.session_id(&key).unwrap();
    assert_ne!(openai_session, claude_session);

    let saved = fx.fleet.read(|db| ConversationRepo::new(db).get(id)).unwrap().unwrap();
    assert_eq!(saved.platform.as_deref(), Some("open_ai"));
    assert_eq!(saved.agent_session_id.as_deref(), Some(openai_session.as_str()));
    let handoff = super::handoff::terminal_handoff(
        &fx.fleet, &config.media, &settings, AgentPlatform::Claude, ProtocolKind::Chat, Focus::Project, Some(id),
    ).unwrap();
    assert_eq!(handoff.command, format!("codex resume {openai_session}"));

    let mut agent = FakeAgent::new(&fx.fleet);
    let mut reopened = ConversationDriver::open(config, &fx.fleet, id).unwrap();
    say(&mut reopened, &fx, &mut agent, "Continue with OpenAI");
    assert_eq!(agent.last().resume_session_id.as_deref(), Some(openai_session.as_str()));
    assert!(agent.last().opening.is_none());
}

#[test]
fn a_failed_provider_switch_leaves_the_previous_session_resumable() {
    let fx = fixture();
    let mut config = config(&fx, 100_000);
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config.clone(), Focus::Project, ProtocolKind::Chat);
    say(&mut driver, &fx, &mut agent, "My first turn");
    let id = driver.conversation_id().unwrap();
    let previous = agent.session_id(&agent.last().key).unwrap();

    config.launch = AgentLaunchOptions::for_platform(AgentPlatform::Google);
    let mut switched = ConversationDriver::open(config.clone(), &fx.fleet, id).unwrap();
    super::driver::set_cwd_error(anyhow::anyhow!("working directory unavailable"));
    let error = switched.send(&fx.fleet, &mut agent, "My next turn").unwrap_err();
    assert!(error.to_string().contains("working directory unavailable"));

    config.launch = AgentLaunchOptions::for_platform(AgentPlatform::Claude);
    let mut restored = ConversationDriver::open(config, &fx.fleet, id).unwrap();
    say(&mut restored, &fx, &mut agent, "Back on Claude");
    assert_eq!(agent.last().resume_session_id.as_deref(), Some(previous.as_str()));
}

#[test]
fn quota_failure_switches_the_in_flight_turn_and_future_conversations() {
    let fx = fixture();
    let mut config = config(&fx, 100_000);
    config.launch = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "sonnet", "high");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config.clone(), Focus::Project, ProtocolKind::Chat);
    say(&mut driver, &fx, &mut agent, "Keep the earlier context");
    agent.runs.clear();
    driver.send(&fx.fleet, &mut agent, "Finish the report").unwrap();
    let id = driver.conversation_id().unwrap();
    let run = *agent.runs.keys().next().unwrap();
    let now = tod_store::outline::uuid_blob::now_ms();
    agent.runs.insert(run, AgentRunState::Failure(format!("Weekly limit reached|{}", now + 600_000)));
    assert_eq!(driver.tick(&fx.fleet, &mut agent), vec![ConversationEvent::Rotated]);
    let fallback = agent.last();
    assert_eq!(fallback.options, AgentLaunchOptions::from_settings(AgentPlatform::OpenAi, "tier:opus", "medium"));
    assert!(fallback.resume_session_id.is_none());
    assert!(fallback.opening.as_ref().unwrap().context.as_ref().unwrap().contains("Keep the earlier context"));
    assert!(fallback.message.contains("Preserve completed work"));
    assert!(fallback.message.contains("Finish the report"));
    assert!(driver.tick(&fx.fleet, &mut agent).contains(&DONE));
    assert_eq!(turns(&fx, id).iter().filter(|(role, _)| *role == TurnRole::User).count(), 2);

    let mut another = ConversationDriver::new(config, Focus::Project, ProtocolKind::Chat);
    agent.runs.clear();
    another.send(&fx.fleet, &mut agent, "Start another conversation").unwrap();
    assert_eq!(agent.last().options.platform, AgentPlatform::OpenAi);
    let run = *agent.runs.keys().next().unwrap();
    agent.runs.insert(run, AgentRunState::Success(Some(format!("You've hit your usage limit|{}", now + 1_200_000))));
    let events = another.tick(&fx.fleet, &mut agent);
    assert!(events.iter().any(|event| matches!(event, ConversationEvent::TurnFinished { error: Some(message) }
        if message.contains("usage limit reached") && message.ends_with(&(now + 600_000).to_string()))));
    assert!(!another.status().running);
    assert_eq!(agent.turns.len(), 4);
}

#[test]
fn provider_order_applies_to_an_existing_chat_and_removal_blocks_quota_fallback() {
    use tod_store::{AgentRole, TodPaths, TodSettings};

    let fx = fixture();
    let paths = TodPaths::at(&fx.root);
    let mut settings = TodSettings::default();
    settings.set_model_for(AgentRole::Chat, "opus");
    settings.set_effort_for(AgentRole::Chat, "high");
    settings.agent_provider_order = Some(vec![AgentPlatform::Claude, AgentPlatform::OpenAi]);
    settings.save(&paths).unwrap();
    let mut config = config(&fx, 100_000);
    config.settings_path = Some(paths.settings_path());
    let mut driver = ConversationDriver::new(config, Focus::Project, ProtocolKind::Chat);
    let mut agent = FakeAgent::new(&fx.fleet);
    say(&mut driver, &fx, &mut agent, "Remember this context");
    assert_eq!(agent.last().options.platform, AgentPlatform::Claude);
    agent.runs.clear();

    settings.agent_provider_order = Some(vec![AgentPlatform::OpenAi, AgentPlatform::Claude]);
    settings.save(&paths).unwrap();
    driver.send(&fx.fleet, &mut agent, "Continue").unwrap();
    assert_eq!(agent.last().options, AgentLaunchOptions::from_settings(AgentPlatform::OpenAi, "tier:opus", "high"));
    assert!(agent.last().resume_session_id.is_none());
    assert!(agent.last().opening.as_ref().unwrap().context.as_ref().unwrap().contains("Remember this context"));

    settings.agent_provider_order = Some(vec![AgentPlatform::OpenAi]);
    settings.save(&paths).unwrap();
    let reset = tod_store::outline::uuid_blob::now_ms() + 600_000;
    let run = *agent.runs.keys().next().unwrap();
    agent.runs.insert(run, AgentRunState::Failure(format!("Usage limit reached|{reset}")));
    let events = driver.tick(&fx.fleet, &mut agent);
    assert!(events.iter().any(|event| matches!(event, ConversationEvent::TurnFinished { error: Some(message) }
        if message == &format!("Codex usage limit reached|{reset}"))), "{events:?}");
    assert_eq!(agent.turns.len(), 2);
    assert!(driver.send(&fx.fleet, &mut agent, "Try again").is_err());
    assert_eq!(agent.turns.len(), 2);
}

#[test]
fn ordered_quota_fallback_keeps_the_node_model_level_and_effort() {
    use tod_store::{TodPaths, TodSettings, fleet::FleetMutation, outline::Capability};

    let fx = fixture();
    fx.fleet.enqueue_outline(OutlineMutation::EnableCapabilities {
        node_id: fx.node,
        capabilities: vec![Capability::Agent],
    }).unwrap();
    fx.fleet.enqueue(FleetMutation::UpsertNodeAgent {
        node_id: fx.node.to_string(),
        platform: Some("claude".into()),
        model: Some("fable".into()),
        effort: Some("high".into()),
    }).unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().unwrap();
    let paths = TodPaths::at(&fx.root);
    let mut settings = TodSettings {
        agent_provider_order: Some(vec![AgentPlatform::OpenAi, AgentPlatform::Claude]),
        ..TodSettings::default()
    };
    settings.save(&paths).unwrap();
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Chat);
    let mut agent = FakeAgent::new(&fx.fleet);
    driver.send(&fx.fleet, &mut agent, "Start").unwrap();
    assert_eq!(agent.last().options, AgentLaunchOptions::from_settings(AgentPlatform::OpenAi, "tier:fable", "high"));
    let run = *agent.runs.keys().next().unwrap();
    let reset = tod_store::outline::uuid_blob::now_ms() + 60_000;
    agent.runs.insert(run, AgentRunState::Failure(format!("Usage limit reached|{reset}")));
    assert!(driver.tick(&fx.fleet, &mut agent).contains(&ConversationEvent::Rotated));
    assert_eq!(agent.last().options, AgentLaunchOptions::from_settings(AgentPlatform::Claude, "fable", "high"));
    assert!(driver.tick(&fx.fleet, &mut agent).contains(&DONE));

    settings.agent_provider_order = Some(vec![]);
    settings.save(&paths).unwrap();
    let error = driver.send(&fx.fleet, &mut agent, "Nothing is enabled").unwrap_err();
    assert!(error.to_string().contains("No providers enabled"), "{error}");
    assert_eq!(agent.turns.len(), 2);
}

#[test]
fn a_usage_limit_that_resets_within_the_threshold_waits_instead_of_falling_back() {
    let fx = fixture();
    let mut config = config(&fx, 100_000);
    config.launch = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "sonnet", "high");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config, Focus::Project, ProtocolKind::Chat);
    driver.send(&fx.fleet, &mut agent, "Finish the report").unwrap();
    let run = *agent.runs.keys().next().unwrap();
    let reset = tod_store::outline::uuid_blob::now_ms() + 60_000;
    agent.runs.insert(run, AgentRunState::Failure(format!("Weekly limit reached|{reset}")));
    let events = driver.tick(&fx.fleet, &mut agent);
    assert!(!events.contains(&ConversationEvent::Rotated), "{events:?}");
    let retry_at = reset + 5_000;
    assert!(events.iter().any(|event| matches!(event, ConversationEvent::TurnFinished { error: Some(message) }
        if crate::autopilot::Outcome::acp_quota_wait(message).and_then(|outcome| outcome.acp_quota_due_at()) == Some(retry_at))),
        "{events:?}");
}

#[test]
fn a_refused_failover_model_is_remembered_and_never_launched_again() {
    // Gap 167: Claude's limit failed over to a model OpenAI does not offer.
    let fx = fixture();
    let mut config = config(&fx, 100_000);
    config.launch = AgentLaunchOptions::from_settings(AgentPlatform::Claude, "sonnet", "high");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config.clone(), Focus::Project, ProtocolKind::Chat);
    driver.send(&fx.fleet, &mut agent, "Finish the report").unwrap();
    let first = *agent.runs.keys().next().unwrap();
    let reset = tod_store::outline::uuid_blob::now_ms() + 3_600_000;
    agent.runs.insert(first, AgentRunState::Failure(format!("Weekly limit reached|{reset}")));
    assert!(driver.tick(&fx.fleet, &mut agent).contains(&ConversationEvent::Rotated));
    let fallback = *agent.runs.keys().find(|run| **run != first).unwrap();
    agent.runs.insert(fallback, AgentRunState::Failure(
        "OpenAI does not offer model `tier:opus` for this session".into()));
    let events = driver.tick(&fx.fleet, &mut agent);
    // The refusal reaches the autopilot with the time the fallen-back-from
    // provider is back, so the incident it parks on probes then.
    assert!(events.iter().any(|event| matches!(event, ConversationEvent::TurnFinished { error: Some(message) }
        if message.contains("does not offer model `tier:opus`")
            && super::quota::refusal_resume_at(message) == Some(reset))), "{events:?}");
    let root = fx.fleet.paths().root();
    assert!(super::quota::is_refused(root, AgentPlatform::OpenAi, "tier:opus", tod_store::outline::uuid_blob::now_ms()).unwrap());

    // Another conversation is not launched on it: no run starts, and the
    // error names the refused model.
    let runs = agent.runs.len();
    let mut another = ConversationDriver::new(config, Focus::Project, ProtocolKind::Chat);
    let error = another.send(&fx.fleet, &mut agent, "Start another conversation").unwrap_err().to_string();
    assert!(error.contains("does not offer model `tier:opus`"), "{error}");
    assert_eq!(super::quota::refusal_resume_at(&error), Some(reset));
    assert_eq!(agent.runs.len(), runs, "no session was started on the refused model");
}

#[test]
fn unavailable_codex_leaves_the_original_quota_retry_in_place() {
    for sync_failure in [true, false] {
        let fx = fixture();
        let mut agent = FakeAgent::new(&fx.fleet);
        let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Project, ProtocolKind::Chat);
        driver.send(&fx.fleet, &mut agent, "Finish the report").unwrap();
        let first = *agent.runs.keys().next().unwrap();
        let reset = tod_store::outline::uuid_blob::now_ms() + 3_600_000;
        agent.runs.insert(first, AgentRunState::Failure(format!("Weekly limit reached|{reset}")));
        agent.refuse_codex = sync_failure;
        let mut events = driver.tick(&fx.fleet, &mut agent);
        if !sync_failure {
            assert!(events.contains(&ConversationEvent::Rotated));
            let fallback = *agent.runs.keys().find(|run| **run != first).unwrap();
            agent.runs.insert(fallback, AgentRunState::Failure("Codex is not signed in".into()));
            events = driver.tick(&fx.fleet, &mut agent);
        }
        assert!(events.iter().any(|event| matches!(event, ConversationEvent::TurnFinished { error: Some(message) }
            if crate::autopilot::Outcome::acp_quota_wait(message).and_then(|outcome| outcome.acp_quota_due_at()) == Some(reset))));
        let expected = if sync_failure { "codex-acp not found" } else { "Codex is not signed in" };
        assert!(turns(&fx, driver.conversation_id().unwrap()).iter()
            .any(|(role, text)| *role == TurnRole::Error && text.contains(expected)));
    }
}

#[test]
fn an_agents_change_is_an_activity_item_that_can_be_reversed_from_it() {
    use crate::collection::activity;
    use crate::self_improvement::detail::Action;
    let fx = fixture();
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut driver = ConversationDriver::new(config(&fx, 100_000), Focus::Node(fx.node), ProtocolKind::Outline);
    say(&mut driver, &fx, &mut agent, &format!("add obligation {}: Sessions expire.", slug(&fx)));
    let conversation = driver.conversation_id().unwrap();

    let items = fx.fleet.read(activity::items_of).unwrap();
    let edit = items
        .iter()
        .find(|item| item.kind == activity::KIND_EDIT && item.name.contains("Sessions expire"))
        .unwrap_or_else(|| panic!("the agent's obligation is an Edit: {:?}", items.iter().map(|i| &i.name).collect::<Vec<_>>()));
    assert_eq!(edit.status, "Applied");
    assert!(edit.tags.iter().any(|tag| tag == "Agent") && edit.tags.iter().any(|tag| tag == "Reversible"));
    assert!(edit.at > 0);
    assert_eq!(edit.parent.as_deref(), Some(format!("session:{}:{conversation}", fx.node).as_str()), "the session is its parent");
    assert!(items.iter().any(|item| item.id.as_ref() == format!("session:{}:{conversation}", fx.node) && item.kind == activity::KIND_SESSION));
    assert!(edit.id.contains(&fx.node.to_string()), "the item's id carries its node, so a Text criterion finds a node's activity");

    let detail = fx.fleet.read(|conn| activity::detail(conn, &edit.id)).unwrap().unwrap();
    let Some(Action::Reverse(action)) = detail.actions.first().cloned() else { panic!("a conversation's change offers Reverse: {detail:?}") };
    let before_after = &detail.sections.iter().find(|s| s.heading == "Before and after").unwrap().lines;
    assert_eq!(before_after[0].text, "(nothing)");
    assert_eq!(before_after[1].text, "Sessions expire.");

    let outcome: ReverseOutcome = serde_json::from_value(fx.user(InterviewCommand::ReverseConversationActions {
        conversation_id: conversation,
        action_ids: vec![action],
        include_dependents: false,
        force: false,
    }))
    .unwrap();
    assert!(matches!(outcome, ReverseOutcome::Applied { .. }), "{outcome:?}");

    let items = fx.fleet.read(activity::items_of).unwrap();
    let edit = items.iter().find(|item| item.id == edit.id).unwrap();
    assert_eq!(edit.status, "Reversed");
    assert!(edit.tags.iter().any(|tag| tag == "Not reversible"));
    assert!(items.iter().any(|item| item.name.starts_with("Reversed a change to")), "the reversal is an entry of its own");
    let detail = fx.fleet.read(|conn| activity::detail(conn, &edit.id)).unwrap().unwrap();
    assert!(detail.actions.is_empty(), "nothing offers a second reversal");
}

#[test]
fn a_secret_change_is_an_activity_item_with_no_value_and_no_reversal() {
    use crate::collection::activity;
    let fx = fixture();
    fx.user(InterviewCommand::MachineSettings(tod_store::machine_settings::Op::RecordSecretChange {
        field: "GitHub token for acme/*".into(),
        change: "set".into(),
        at: tod_store::outline::now_ms(),
    }));
    let items = fx.fleet.read(activity::items_of).unwrap();
    let item = items.iter().find(|item| item.kind == activity::KIND_SETTING).expect("the change is an item");
    assert_eq!(item.name.as_ref(), "Set secret: GitHub token for acme/*");
    assert!(item.id.starts_with("secret:"));
    let detail = fx.fleet.read(|conn| activity::detail(conn, &item.id)).unwrap().unwrap();
    assert!(detail.actions.is_empty(), "a secret change cannot be undone");
    assert!(detail.sections.iter().flat_map(|s| &s.lines).any(|l| l.label == "Value" && l.text == "Never recorded"));
}
