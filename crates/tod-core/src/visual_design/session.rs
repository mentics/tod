//! An obligation's visual-design conversation, as an app runs it beside the
//! design window: open the latest one (or a new one), send it what the user
//! writes and what the page posts, one turn at a time, and accept the draft.
//! It knows nothing of the browser (`tod-visual-design`) or of any UI.
//!
//! Everything but the queueing blocks (git, `tod-cli`, the store): run it off
//! the UI thread.

use super::{accept_draft, draft_differs};
use crate::conversation::context::visual_design_draft_path;
use crate::interview::{TodPaths, TodSettings};
use crate::media::MediaPaths;
use crate::conversation::{AgentAccess, ConversationConfig, ConversationDriver, ConversationEvent, RunNotice};
use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use tod_agent::{PermissionRequest, PromptImage};
use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
use tod_store::fleet::FleetStore;
use tod_store::outline::repos::ObligationRepo;
use uuid::Uuid;

/// How an app's own conversations run on a data root: its settings, media and
/// default agent. Settings that do not load are an error, never the defaults.
pub fn config_at(data_root: &Path) -> Result<ConversationConfig> {
    let paths = TodPaths::at(data_root);
    let settings = TodSettings::load(&paths)?;
    Ok(ConversationConfig {
        data_root: data_root.to_path_buf(),
        media: MediaPaths::discover().context("the media bundle was not found")?,
        launch: settings.launch_options_for(tod_store::AgentRole::Default),
        settings_path: Some(paths.settings_path()),
        context: settings.interview_context.clone(),
    })
}

/// An obligation a mockup can be designed for: one written on the node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Designable {
    pub id: Uuid,
    /// The kind and place an inspector lists it by (`requirement-2`, as
    /// `collection::detail::Detail::obligations`).
    pub label: String,
    pub text: String,
    /// The accepted mockup's file.
    pub accepted: Option<String>,
}

/// The node's own obligations, in order.
pub fn designable(conn: &rusqlite::Connection, node: Uuid) -> Result<Vec<Designable>> {
    Ok(ObligationRepo::new(conn)
        .list_for_node(node)?
        .into_iter()
        .enumerate()
        .map(|(n, o)| Designable { id: o.id, label: format!("{}-{}", o.kind, n + 1), text: o.body, accepted: o.visual_design_path })
        .collect())
}

/// A message to the agent: the user's words, or feedback from the page.
#[derive(Debug, Clone)]
pub struct Message {
    pub text: String,
    pub images: Vec<PromptImage>,
}

/// Where the session stands, for a view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesignState {
    /// The agent is working on a turn.
    pub running: bool,
    /// What it is doing now, when it says.
    pub activity: Option<String>,
    /// Messages waiting for the agent to be free.
    pub queued: usize,
    pub permission: Option<PermissionRequest>,
    /// The agent's last reply. Empty is normal: the draft is the answer.
    pub reply: String,
    /// Why the last turn failed, or what the run warned of, until the next one.
    pub error: Option<String>,
    /// The failed message can be sent again ([`DesignSession::retry`]).
    pub can_retry: bool,
    /// The agent has written a draft.
    pub draft: bool,
    /// The draft is not the accepted mockup.
    pub differs: bool,
    /// The accepted mockup's file.
    pub accepted: Option<String>,
}

impl DesignState {
    pub fn can_accept(&self) -> bool {
        self.draft && self.differs && !self.running
    }
}

pub struct DesignSession {
    driver: ConversationDriver,
    obligation: Uuid,
    data_root: PathBuf,
    queue: VecDeque<Message>,
    /// The turn being answered, kept until it ends well.
    sent: Option<Message>,
    failed: Option<Message>,
    error: Option<String>,
}

impl DesignSession {
    /// The obligation's latest visual-design conversation, else a new one
    /// (stored by its first message). Starts no agent.
    pub fn open(config: ConversationConfig, fleet: &FleetStore, obligation: Uuid) -> Result<Self> {
        let (focus, latest) = fleet.read(|conn| {
            let found = ObligationRepo::new(conn)
                .get(obligation)?
                .with_context(|| format!("obligation {obligation} not found"))?;
            let focus = Focus::Obligation { node: found.node_id, id: obligation };
            Ok((focus, ConversationRepo::new(conn).latest_for_focus_with_protocol(focus, ProtocolKind::VisualDesign)?))
        })?;
        let data_root = config.data_root.clone();
        let driver = match latest {
            Some(conversation) => ConversationDriver::open(config, fleet, conversation.id)?,
            None => ConversationDriver::new(config, focus, ProtocolKind::VisualDesign),
        };
        Ok(Self { driver, obligation, data_root, queue: VecDeque::new(), sent: None, failed: None, error: None })
    }

    pub fn obligation(&self) -> Uuid {
        self.obligation
    }

    pub fn conversation_id(&self) -> Option<Uuid> {
        self.driver.conversation_id()
    }

    /// The file the agent writes and the window shows, once there is a conversation.
    pub fn draft_path(&self) -> Option<PathBuf> {
        self.conversation_id().map(|id| visual_design_draft_path(&self.data_root, id))
    }

    /// Queue a message; [`Self::step`] sends it when the agent is free. A
    /// message that failed goes again ahead of it, so nothing is lost.
    pub fn say(&mut self, text: impl Into<String>, images: Vec<PromptImage>) {
        self.retry();
        self.queue.push_back(Message { text: text.into(), images });
    }

    /// Send the message that failed again, before anything queued since.
    pub fn retry(&mut self) {
        if let Some(message) = self.failed.take() {
            self.queue.push_front(message);
        }
    }

    pub fn is_running(&self) -> bool {
        self.driver.status().running
    }

    /// Whether the next [`Self::step`] starts a turn (which can take a while).
    pub fn will_send(&self) -> bool {
        !self.is_running() && self.failed.is_none() && !self.queue.is_empty()
    }

    /// Collect the turn in flight, then send the next queued message if the
    /// agent is free. A failure is in [`DesignState::error`]; what is queued
    /// waits for the user's retry, next message or stop.
    pub fn step<A: AgentAccess + ?Sized>(&mut self, fleet: &FleetStore, agent: &mut A) {
        for event in self.driver.tick(fleet, agent) {
            match event {
                ConversationEvent::TurnFinished { error: None } => self.sent = None,
                ConversationEvent::TurnFinished { error: Some(error) } => self.fail(error),
                ConversationEvent::FilesBusy { message } => self.busy(fleet, &message),
                ConversationEvent::Notice(RunNotice::Warning(text) | RunNotice::Error(text)) => self.error = Some(text),
                ConversationEvent::Rotated | ConversationEvent::Continued => {}
            }
        }
        if !self.will_send() {
            return;
        }
        let Some(message) = self.queue.pop_front() else { return };
        self.error = None;
        self.sent = Some(message.clone());
        if let Err(err) = self.driver.send_with_images(fleet, agent, &message.text, message.images) {
            let text = format!("{err:#}");
            if tod_store::fleet::worktree::is_lock_busy(&err) {
                self.busy(fleet, &text);
            } else {
                self.fail(text);
            }
        }
    }

    fn fail(&mut self, error: String) {
        self.error = Some(error);
        self.failed = self.sent.take();
    }

    fn busy(&mut self, fleet: &FleetStore, holder: &str) {
        let recorded = self.driver.record_files_busy(fleet, holder);
        self.fail(match recorded {
            Ok(()) => format!("The message did not reach the agent: {holder}"),
            Err(err) => format!("The message did not reach the agent: {holder} ({err:#})"),
        });
    }

    /// Stop the turn in flight and drop what is queued.
    pub fn stop<A: AgentAccess + ?Sized>(&mut self, fleet: &FleetStore, agent: &mut A) -> Result<()> {
        self.queue.clear();
        self.failed = None;
        self.driver.cancel(fleet, agent)?;
        self.sent = None;
        Ok(())
    }

    /// Answer the permission the agent is waiting on.
    pub fn answer_permission<A: AgentAccess + ?Sized>(&mut self, agent: &mut A, option: &str) -> Result<()> {
        let request = self.driver.status().permission.context("the agent is not waiting for a permission any more")?;
        agent.with(|agent| agent.respond_to_permission(request.run, option))
    }

    /// Link the draft to the obligation as its mockup ([`accept_draft`]).
    pub fn accept(&self, fleet: &FleetStore) -> Result<PathBuf> {
        let conversation = self.conversation_id().context("there is no draft yet: tell the agent what to design first")?;
        accept_draft(fleet, &self.data_root, conversation, self.obligation)
    }

    pub fn state(&self, fleet: &FleetStore) -> Result<DesignState> {
        let status = self.driver.status();
        let conversation = self.conversation_id();
        let (accepted, reply) = fleet.read(|conn| {
            let accepted = ObligationRepo::new(conn).get(self.obligation)?.and_then(|o| o.visual_design_path);
            let reply = match conversation {
                Some(id) => ConversationRepo::new(conn)
                    .turns(id)?
                    .into_iter()
                    .rev()
                    .find(|turn| matches!(turn.role, TurnRole::Agent | TurnRole::User))
                    .filter(|turn| turn.role == TurnRole::Agent)
                    .map(|turn| turn.body)
                    .unwrap_or_default(),
                None => String::new(),
            };
            Ok((accepted, reply))
        })?;
        let draft = self.draft_path().filter(|path| path.is_file());
        Ok(DesignState {
            running: status.running,
            activity: status.activity,
            queued: self.queue.len(),
            permission: status.permission,
            reply,
            error: self.error.clone(),
            can_retry: self.failed.is_some(),
            differs: draft.as_deref().is_some_and(|draft| draft_differs(draft, accepted.as_deref())),
            draft: draft.is_some(),
            accepted,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::tests::{FakeAgent, config};
    use crate::interview::test_support::{Fixture, fixture};
    use tod_store::outline::{KIND_REQUIREMENT, OutlineMutation};

    fn setup() -> (Fixture, FakeAgent, Uuid) {
        let fx = fixture();
        let id = Uuid::new_v4();
        fx.fleet
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(id),
                node_id: fx.node,
                kind: KIND_REQUIREMENT.into(),
                after_id: None,
                before: false,
                section: None,
                body: "A settings screen.".into(),
                phase: tod_store::interview::PHASE_DESIGN.into(),
            })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        let agent = FakeAgent::new(&fx.fleet);
        (fx, agent, id)
    }

    fn open(fx: &Fixture, id: Uuid) -> DesignSession {
        DesignSession::open(config(fx, 100_000), &fx.fleet, id).unwrap()
    }

    /// Step until nothing runs and nothing waits to be sent.
    fn settle(session: &mut DesignSession, fx: &Fixture, agent: &mut FakeAgent) {
        for _ in 0..10 {
            session.step(&fx.fleet, agent);
            if !session.is_running() && !session.will_send() {
                return;
            }
        }
        panic!("the session did not settle");
    }

    #[test]
    fn a_message_makes_a_draft_that_can_be_accepted_and_the_session_opens_again() {
        let (fx, mut agent, id) = setup();
        let mut session = open(&fx, id);
        assert_eq!(session.state(&fx.fleet).unwrap(), DesignState::default());
        assert!(session.accept(&fx.fleet).is_err());

        session.say("draft <h1>One</h1>", Vec::new());
        assert_eq!(session.state(&fx.fleet).unwrap().queued, 1);
        settle(&mut session, &fx, &mut agent);
        let state = session.state(&fx.fleet).unwrap();
        assert!(state.draft && state.differs && state.can_accept(), "{state:?}");
        assert_eq!(state.error, None);
        assert!(session.draft_path().unwrap().is_file());

        session.accept(&fx.fleet).unwrap();
        let state = session.state(&fx.fleet).unwrap();
        assert!(!state.differs && !state.can_accept());
        let listed = fx.fleet.read(|conn| designable(conn, fx.node)).unwrap();
        let own = listed.iter().find(|o| o.id == id).unwrap();
        assert_eq!(own.accepted, state.accepted);
        assert!(own.accepted.is_some() && own.label.starts_with("requirement-"));

        assert_eq!(open(&fx, id).conversation_id(), session.conversation_id());
    }

    #[test]
    fn feedback_waits_its_turn_and_carries_its_screenshot() {
        let (fx, mut agent, id) = setup();
        let mut session = open(&fx, id);
        session.say("draft <p>one</p>", Vec::new());
        session.say("draft <p>two</p>", vec![PromptImage { mime_type: "image/png".into(), data: vec![1, 2] }]);
        session.step(&fx.fleet, &mut agent);
        assert_eq!(agent.turns.len(), 1);
        assert_eq!(session.state(&fx.fleet).unwrap().queued, 1);
        settle(&mut session, &fx, &mut agent);
        assert_eq!(agent.turns.len(), 2);
        assert_eq!(agent.last().images.len(), 1);
        assert_eq!(std::fs::read_to_string(session.draft_path().unwrap()).unwrap(), "<p>two</p>");
    }

    #[test]
    fn a_message_the_agent_never_got_is_shown_and_sent_again() {
        let (fx, mut agent, id) = setup();
        let mut session = open(&fx, id);
        agent.refuse_all = true;
        session.say("draft <p>one</p>", Vec::new());
        settle(&mut session, &fx, &mut agent);
        let state = session.state(&fx.fleet).unwrap();
        assert!(state.can_retry && state.error.unwrap().contains("agent is down"));
        assert!(agent.turns.is_empty());

        agent.refuse_all = false;
        session.retry();
        settle(&mut session, &fx, &mut agent);
        let state = session.state(&fx.fleet).unwrap();
        assert!(state.draft && !state.can_retry && state.error.is_none(), "{state:?}");
    }

    #[test]
    fn stopping_drops_what_was_queued() {
        let (fx, mut agent, id) = setup();
        let mut session = open(&fx, id);
        session.say("draft <p>one</p>", Vec::new());
        session.say("draft <p>two</p>", Vec::new());
        session.step(&fx.fleet, &mut agent);
        session.stop(&fx.fleet, &mut agent).unwrap();
        settle(&mut session, &fx, &mut agent);
        assert_eq!(agent.turns.len(), 1);
        assert!(!session.state(&fx.fleet).unwrap().running);
    }

    #[test]
    fn broken_settings_are_an_error() {
        let root = tod_test_util::scratch_dir("design-config");
        std::fs::write(TodPaths::at(&root).settings_path(), "{ not: [valid").unwrap();
        assert!(config_at(&root).is_err());
    }
}
