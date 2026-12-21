//! The chat drawer: a collapsible strip under columns 2+ (never under the
//! node tree) that shows the freeform conversation about the unified view's
//! current focus — the focused column's target node, or the tree selection
//! when nothing is focused. See `doc/ui/unified-view.md` ("The chat
//! drawer").
//!
//! Expanded, its top edge is a thick line that drags to make it taller or
//! shorter (`resize::ChatDrawerEdge`, handled by `UnifiedView`, which saves
//! the height), and its one header line — "Chat — {about}" and a collapse
//! chevron — takes the focused-column tint while the drawer has focus.
//!
//! Freeform means the plain/default protocol (`ProtocolKind::Outline`), the
//! same one Ctrl+J opens everywhere else. A structured lifecycle
//! conversation (implement, verify, review, fix, pr, a phase agent or its
//! evaluator) — the sessions the lifecycle runner drives — never shows here;
//! the user reaches those from the task panel's requests, in a terminal
//! (`unified::requests`).
//!
//! The header's pen icon starts a new session (as Ctrl+N does), and its
//! history icon opens the **sessions** list at the drawer's left: every
//! freeform conversation about the current focus, newest first, one click to
//! reopen.
//!
//! Sending goes through the shared `ui::agent_runs::AgentRuns` registry
//! exactly as `conversation::ConversationView` does: this view only starts
//! and hands off turns, it never ticks a driver itself. The turn is
//! collected by whichever poll loop is already ticking `AgentRuns` — the app
//! keeps `ConversationView`'s alive for the app's whole lifetime — and this
//! view finds out through `cx.observe(&agent_runs, ..)`, not by polling on
//! its own.

use tod_store::outline::DisplayTitle as _;
use std::sync::Arc;

use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyBinding, MouseButton, MouseDownEvent, ParentElement, Pixels, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, actions, div,
    prelude::FluentBuilder, px, relative,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Icon, IconName, Selectable, Sizable};
use tod_core::conversation::context::focus_selection;
use tod_core::conversation::{ConversationConfig, ConversationDriver, ConversationService, ConversationStatus, SharedAgentAccess};
use tod_store::conversation::{
    ConversationRepo, ConversationSummary, Focus, ProtocolKind, Turn, TurnRole,
};
use tod_store::fleet::FleetStore;

use chrono::{Local, TimeZone};
use crate::interview::agent::SharedAgent;
use crate::interview::{TodPaths, TodSettings};
use crate::ui::agent_conversation::{bind_panel_host_keys, forward_panel_keys, AgentConversationEvent, AgentConversationPanel, Entry, EntryKind, NoticeTone, PanelAction, PanelNotice, PanelTool};
use crate::ui::agent_runs::AgentRuns;
use crate::ui::key_context;
use crate::ui::session_info::SessionInfo;
use crate::ui::style;
use crate::ui::terminal_handoff::{self, CONTINUE_IN_TERMINAL, OPEN_IN_ZED, OPEN_SHELL};

/// The journey tool's id in [`AgentConversationEvent::Action`].
const INSERT_JOURNEY: &str = "insert-journey";
use crate::unified::resize::{CHAT_START_HEIGHT, ChatDrawerEdge, DIVIDER_WIDTH, DividerDrag};
use uuid::Uuid;

pub const CHAT_DRAWER_CONTEXT: &str = "ChatDrawer";

/// How thick the expanded drawer's top edge is drawn, inside its
/// `DIVIDER_WIDTH` grab area.
const EDGE_LINE: f32 = 3.;

/// How wide the sessions list is, beside the transcript.
const SESSIONS_WIDTH: f32 = 220.;

/// The notice button that sends the last message again after it failed.
const RETRY: &str = "retry";

/// The one protocol the drawer holds.
const FREEFORM: ProtocolKind = ProtocolKind::Outline;

actions!(chat_drawer, [ChatDrawerNewConversation]);

/// Registers Ctrl+N ("new conversation") inside the drawer, from either the
/// navigation or the writing context — mirrors `conversation::keyboard`'s
/// `ConversationNew`.
pub fn register_chat_drawer_keyboard_bindings(cx: &mut App) {
    let nav = Some(key_context::excluding_input(CHAT_DRAWER_CONTEXT));
    let input = Some(key_context::including_input(CHAT_DRAWER_CONTEXT));
    cx.bind_keys([
        KeyBinding::new("ctrl-n", ChatDrawerNewConversation, nav),
        KeyBinding::new("ctrl-n", ChatDrawerNewConversation, input),
    ]);
    bind_panel_host_keys(cx, CHAT_DRAWER_CONTEXT);
}

fn entry_of(turn: &Turn, root: &std::path::Path) -> Entry {
    Entry {
        kind: match turn.role {
            TurnRole::User => EntryKind::User,
            TurnRole::Agent => EntryKind::Agent,
            TurnRole::Error => EntryKind::Error,
            TurnRole::Rotation | TurnRole::Continuation => EntryKind::Marker,
        },
        body: turn.body.clone(),
        parts: turn.parts.clone(),
        label: None,
        summary: None,
        live: false,
        images: turn.attachments.iter().map(|a| a.path(root)).collect(),
        context: turn.sent_context.clone().filter(|c| !c.trim().is_empty()),
    }
}

pub enum ChatDrawerEvent {
    /// The drawer collapsed; focus should go back to the columns.
    Collapsed,
}

pub struct ChatDrawer {
    fleet: Arc<FleetStore>,
    agent: SharedAgent,
    agent_runs: Entity<AgentRuns>,
    focus: Focus,
    /// What the header says this is about (a node's title, or "Project").
    about: SharedString,
    expanded: bool,
    /// The expanded height the user dragged it to; `None` is
    /// `CHAT_START_HEIGHT`.
    height: Option<Pixels>,
    conversation_id: Option<Uuid>,
    /// The protocol of the open conversation: freeform, or a triage session
    /// the user was sent here to discuss a request with.
    protocol: ProtocolKind,
    /// The focus's freeform conversations, newest first, preceded by the
    /// triage sessions of its requests (open ones first).
    sessions: Vec<ConversationSummary>,
    /// The list titles of the triage sessions (`Request: ...`), by
    /// conversation id, and whether each one's request is still open.
    request_sessions: std::collections::HashMap<Uuid, (String, bool)>,
    /// Whether the sessions list is showing.
    sessions_open: bool,
    /// Bumped on every sessions load so an older one never lands last.
    sessions_generation: u64,
    status: ConversationStatus,
    /// The line above the transcript: platform, model, effort, and tokens.
    session_info: SessionInfo,
    error: Option<SharedString>,
    transcript: Entity<AgentConversationPanel>,
    _transcript_events: Subscription,
    _agent_runs_sub: Subscription,
    focus_handle: FocusHandle,
}

impl ChatDrawer {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        fleet: Arc<FleetStore>,
        agent: SharedAgent,
        agent_runs: Entity<AgentRuns>,
        height: Option<Pixels>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let transcript = cx.new(|cx| {
            let mut panel = AgentConversationPanel::new(
                "Chat",
                "Give direction — Enter to write, Ctrl+Enter to send",
                window,
                cx,
            );
            // Escape while writing returns the keyboard to the drawer, where
            // the arrow keys walk the transcript.
            panel.set_return_focus(focus_handle.clone());
            panel.set_extra_hint("Ctrl+N new conversation");
            // The drawer's own header line shows the title, beside its
            // collapse chevron.
            panel.set_header_visible(false, cx);
            panel
        });
        let transcript_events = cx.subscribe_in(&transcript, window, Self::on_transcript_event);
        let agent_runs_sub = cx.observe(&agent_runs, |this, _, cx| this.on_agent_runs_changed(cx));
        let mut drawer = Self {
            fleet,
            agent,
            agent_runs,
            focus: Focus::Project,
            about: "Project".into(),
            expanded: false,
            height,
            conversation_id: None,
            protocol: FREEFORM,
            sessions: Vec::new(),
            request_sessions: std::collections::HashMap::new(),
            sessions_open: false,
            sessions_generation: 0,
            status: ConversationStatus::default(),
            session_info: SessionInfo::default(),
            error: None,
            transcript,
            _transcript_events: transcript_events,
            _agent_runs_sub: agent_runs_sub,
            focus_handle,
        };
        drawer.reload(cx);
        drawer.load_sessions(cx);
        drawer
    }

    #[cfg(any(test, feature = "agent-socket"))]
    pub fn expanded(&self) -> bool {
        self.expanded
    }

    #[cfg(test)]
    pub fn conversation_id(&self) -> Option<Uuid> {
        self.conversation_id
    }

    #[cfg(test)]
    pub fn sessions(&self) -> &[ConversationSummary] {
        &self.sessions
    }

    /// What the drawer is about.
    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// The expanded height, as dragged.
    pub fn height(&self) -> Option<Pixels> {
        self.height
    }

    pub fn set_height(&mut self, height: Pixels, cx: &mut Context<Self>) {
        if self.height != Some(height) {
            self.height = Some(height);
            cx.notify();
        }
    }

    /// Point the drawer at a new focus: swaps to that focus's latest
    /// freeform conversation (or an unsaved empty one).
    pub fn set_focus(&mut self, focus: Focus, cx: &mut Context<Self>) {
        if focus == self.focus {
            return;
        }
        self.focus = focus;
        // Only a freeform conversation: the focus's latest one may be a
        // lifecycle session, which this drawer never drives.
        self.conversation_id = self
            .fleet
            .read(|conn| ConversationRepo::new(conn).latest_for_focus_with_protocol(focus, FREEFORM))
            .ok()
            .flatten()
            .map(|c| c.id);
        self.protocol = FREEFORM;
        self.about = self.about_text();
        self.error = None;
        self.sessions = Vec::new();
        self.request_sessions.clear();
        self.transcript.update(cx, |panel, cx| panel.reset(cx));
        self.refresh_status(cx);
        self.reload(cx);
        self.load_sessions(cx);
    }

    /// Reopen one of the focus's freeform conversations.
    pub fn open_session(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        if self.conversation_id == Some(id) {
            return;
        }
        self.protocol = self
            .fleet
            .read(|conn| ConversationRepo::new(conn).get(id))
            .ok()
            .flatten()
            .map(|c| c.protocol)
            .filter(|p| *p == ProtocolKind::Triage)
            .unwrap_or(FREEFORM);
        self.conversation_id = Some(id);
        self.error = None;
        self.transcript.update(cx, |panel, cx| panel.reset(cx));
        self.refresh_status(cx);
        self.reload(cx);
        cx.notify();
    }

    /// The session a request's **Discuss** opens: the triage session that
    /// read it, in this node's drawer, expanded.
    pub fn discuss(
        &mut self,
        node_id: Uuid,
        conversation: Uuid,
        message: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_focus(Focus::Node(node_id), cx);
        self.open_session(conversation, window, cx);
        self.load_sessions(cx);
        self.expand(window, cx);
        if let Some(message) = message {
            self.send(message, Vec::new(), window, cx);
        }
    }

    /// The protocol of the open conversation.
    #[cfg(test)]
    pub fn protocol(&self) -> ProtocolKind {
        self.protocol
    }

    /// Show or hide the sessions list.
    pub fn toggle_sessions(&mut self, cx: &mut Context<Self>) {
        self.sessions_open = !self.sessions_open;
        if self.sessions_open {
            self.load_sessions(cx);
        }
        cx.notify();
    }

    /// Reload the focus's freeform conversations off the UI thread: each
    /// one's change count projects its action log.
    fn load_sessions(&mut self, cx: &mut Context<Self>) {
        self.sessions_generation += 1;
        let generation = self.sessions_generation;
        let fleet = self.fleet.clone();
        let focus = self.focus;
        cx.spawn(async move |this, cx| {
            let sessions = cx
                .background_executor()
                .spawn(async move {
                    fleet
                        .read(|conn| {
                            let repo = ConversationRepo::new(conn);
                            let mut all = repo.list_for_focus_with_protocol(focus, FREEFORM)?;
                            // A node's requests triage read: each one a
                            // session here, to discuss the request in.
                            let mut requests = Vec::new();
                            if matches!(focus, Focus::Node(_)) {
                                let decisions = tod_store::decisions::DecisionRepo::new(conn);
                                for summary in repo.list_for_focus_with_protocol(focus, ProtocolKind::Triage)? {
                                    let Some(decision) =
                                        decisions.for_triage_conversation(summary.conversation.id)?
                                    else {
                                        continue;
                                    };
                                    let open = tod_store::decisions::is_open(&decision.status);
                                    let title = tod_core::session_name::request_title(
                                        &tod_core::request_brief::headline(&decision),
                                    );
                                    requests.push((summary, title, open));
                                }
                                // Pending first, then newest first.
                                requests.sort_by_key(|(s, _, open)| (!*open, std::cmp::Reverse(s.conversation.updated_at)));
                            }
                            // An obligation's visual designs are listed with
                            // its chats, labelled; they open in the
                            // conversation view, which hosts their pane.
                            if matches!(focus, Focus::Obligation { .. }) {
                                all.extend(repo.list_for_focus_with_protocol(
                                    focus,
                                    ProtocolKind::VisualDesign,
                                )?);
                                all.sort_by(|a, b| {
                                    b.conversation.updated_at.cmp(&a.conversation.updated_at)
                                });
                            }
                            let mut listed = Vec::new();
                            let mut names = std::collections::HashMap::new();
                            for (summary, title, open) in requests {
                                names.insert(summary.conversation.id, (title, open));
                                listed.push(summary);
                            }
                            listed.append(&mut all);
                            Ok((listed, names))
                        })
                        .unwrap_or_default()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.sessions_generation == generation {
                    let (sessions, names) = sessions;
                    this.sessions = sessions;
                    this.request_sessions = names;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn about_text(&self) -> SharedString {
        self.fleet
            .read(|conn| focus_selection(conn, self.focus))
            // An obligation's or plan step's `title` is its kind and short
            // id; what it says is in `text`, and that is what names it.
            .map(|s| {
                s.text
                    .as_deref()
                    .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
                    .map(|line| line.trim().to_string())
                    .unwrap_or_else(|| s.display_title())
            })
            .unwrap_or_else(|_| "Project".to_string())
            .into()
    }

    /// Expand the drawer, if it is not already.
    pub fn expand(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.expanded {
            self.toggle(window, cx);
        }
    }

    /// Expand or collapse the drawer.
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.expanded = !self.expanded;
        if self.expanded {
            self.focus_handle.focus(window, cx);
            self.transcript.update(cx, |panel, cx| panel.set_active(true, cx));
        } else {
            cx.emit(ChatDrawerEvent::Collapsed);
        }
        cx.notify();
    }

    /// Start a fresh conversation about the current focus.
    pub fn new_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation_id = None;
        self.protocol = FREEFORM;
        self.error = None;
        self.expanded = true;
        self.transcript.update(cx, |panel, cx| panel.reset(cx));
        self.refresh_status(cx);
        self.reload(cx);
        self.transcript.update(cx, |panel, cx| panel.start_editing(window, cx));
        cx.notify();
    }

    fn on_transcript_event(
        &mut self,
        _: &Entity<AgentConversationPanel>,
        event: &AgentConversationEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AgentConversationEvent::Send(message) => {
                self.send(&message.text, message.images.clone(), window, cx)
            }
            AgentConversationEvent::Stop => self.stop_turn(cx),
            AgentConversationEvent::Activated | AgentConversationEvent::EditingChanged(_) => {
                cx.notify();
            }
            AgentConversationEvent::Action(id, _) if id.as_ref() == CONTINUE_IN_TERMINAL => {
                terminal_handoff::continue_in_terminal(
                    self.fleet.clone(),
                    self.agent.clone(),
                    self.driver_config(),
                    self.protocol,
                    self.focus,
                    self.conversation_id,
                    self.status.running,
                    window,
                    cx,
                )
            }
            AgentConversationEvent::Action(id, _) if id.as_ref() == OPEN_IN_ZED => {
                terminal_handoff::open_in_zed(self.fleet.clone(), self.focus.node_id(), window, cx)
            }
            AgentConversationEvent::Action(id, _) if id.as_ref() == OPEN_SHELL => {
                terminal_handoff::open_shell(self.fleet.clone(), self.focus.node_id(), window, cx)
            }
            AgentConversationEvent::Action(id, _) if id.as_ref() == INSERT_JOURNEY => {
                self.insert_journey(window, cx)
            }
            AgentConversationEvent::Action(id, _) if id.as_ref() == RETRY => {
                if let Some(text) = self.failed_message() {
                    self.send(&text, Vec::new(), window, cx);
                }
            }
            AgentConversationEvent::Action(..) => {}
        }
    }

    /// The user's last message, when the agent's turn on it ended in an error
    /// (other than the user stopping it): what Retry sends again.
    fn failed_message(&self) -> Option<String> {
        if self.status.running {
            return None;
        }
        let id = self.conversation_id?;
        let turns = self
            .fleet
            .read(|conn| ConversationRepo::new(conn).turns(id))
            .ok()?;
        let last = turns.last()?;
        if last.role != TurnRole::Error || last.body == "Stopped" {
            return None;
        }
        let user = turns.iter().rev().find(|t| t.role == TurnRole::User)?;
        let text = user.body.trim();
        (!text.is_empty()).then(|| text.to_string())
    }

    fn send(
        &mut self,
        text: &str,
        images: Vec<tod_agent::PromptImage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.trim().to_string();
        if text.is_empty() && images.is_empty() {
            return;
        }
        let ix = match self.ensure_current_driver(cx) {
            Ok(ix) => ix,
            Err(err) => {
                self.error = Some(err.into());
                cx.notify();
                return;
            }
        };
        let Some((slot, mut driver)) = self.agent_runs.update(cx, |runs, cx| {
            let taken = runs.take_to_send(ix);
            cx.notify();
            taken
        }) else {
            self.error = Some("the agent is still working on the previous message".into());
            cx.notify();
            return;
        };
        self.error = None;
        self.refresh_status(cx);
        cx.notify();
        self.transcript.update(cx, |panel, cx| panel.clear_input(window, cx));
        let fleet = self.fleet.clone();
        let agent = self.agent.clone();
        cx.spawn(async move |this, cx| {
            let (driver, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = ConversationService::send_driver(&mut driver, &fleet, &mut SharedAgentAccess(&agent), &text, images)
                        .map_err(|e| format!("{e:#}"));
                    (driver, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| this.sent(slot, driver, result, cx));
        })
        .detach();
    }

    fn sent(
        &mut self,
        slot: u64,
        driver: ConversationDriver,
        result: Result<i64, String>,
        cx: &mut Context<Self>,
    ) {
        let conversation = driver.conversation_id();
        self.agent_runs.update(cx, |runs, cx| {
            runs.put_back(slot, driver);
            if runs.take_cancel(slot) { runs.stop(slot, cx); }
            cx.notify();
        });
        match result {
            Ok(_) => {
                self.conversation_id = conversation;
                self.error = None;
            }
            Err(err) => self.error = Some(err.into()),
        }
        // A first send saves a new session; any send moves its own up.
        self.load_sessions(cx);
        self.reload(cx);
        self.refresh_status(cx);
        cx.notify();
    }

    fn stop_turn(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.current_index(cx) else {
            return;
        };
        self.agent_runs.update(cx, |runs, cx| {
            let Some(slot) = runs.slot_by_index(ix).map(|s| s.id) else {
                return;
            };
            runs.stop(slot, cx);
        });
        self.refresh_status(cx);
        cx.notify();
    }

    fn current_index(&self, cx: &App) -> Option<usize> {
        self.agent_runs
            .read(cx)
            .find_index(self.focus, self.protocol, self.conversation_id)
    }

    fn ensure_current_driver(&mut self, cx: &mut Context<Self>) -> Result<usize, String> {
        let config = self.driver_config();
        let focus = self.focus;
        let conversation_id = self.conversation_id;
        let protocol = self.protocol;
        let fleet = self.fleet.clone();
        self.agent_runs.update(cx, |runs, cx| {
            let result = if let Some(ix) = runs.find_index(focus, protocol, conversation_id) {
                Ok(ix)
            } else { config.and_then(|config| {
                runs.open(config, &fleet, focus, protocol, conversation_id)
                    .map_err(|e| format!("{e:#}"))?;
                runs.find_index(focus, protocol, conversation_id)
                    .ok_or_else(|| "conversation slot disappeared".to_string())
            }) };
            cx.notify();
            result
        })
    }

    fn driver_config(&self) -> Result<ConversationConfig, String> {
        let paths = TodPaths::discover().map_err(|e| format!("{e:#}"))?;
        let settings = TodSettings::load(&paths).unwrap_or_default();
        let media =
            tod_core::media::MediaPaths::discover().map_err(|e| format!("Media bundle: {e}"))?;
        Ok(ConversationConfig {
            data_root: self.fleet.paths().root().to_path_buf(),
            media,
            launch: settings.launch_options_for(tod_store::AgentRole::Default),
            settings_path: Some(paths.settings_path()),
            context: settings.interview_context.clone(),
        })
    }

    fn refresh_status(&mut self, cx: &mut Context<Self>) {
        let status = self
            .current_index(cx)
            .and_then(|ix| self.agent_runs.read(cx).status_at(ix))
            .unwrap_or_default();
        if status != self.status {
            // A turn ended: what it spent is in the session log now.
            if self.status.running && !status.running {
                self.session_info.mark_stale();
            }
            self.status = status;
        }
    }

    /// Read what the session line shows again when it is due (see
    /// [`SessionInfo::take_due`]), on the background executor: it reads the
    /// platforms' session logs and the settings.
    fn refresh_session_info(&mut self, cx: &mut Context<Self>) {
        self.session_info
            .show(self.focus, self.protocol, self.conversation_id);
        let Some(read) = self.session_info.take_due(self.status.running) else {
            return;
        };
        let fleet = self.fleet.clone();
        cx.spawn(async move |this, cx| {
            let (read, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = read.run(&fleet);
                    (read, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.session_info.apply(&read, result) {
                    let line = this.session_info.line(&this.status);
                    this.transcript.update(cx, |panel, cx| panel.set_usage(line, cx));
                }
            });
        })
        .detach();
    }

    /// Appends the reference to this focus's journey (a node's, else the
    /// user's recent activity), and how an agent reads it, to the message
    /// being written. Journeys are never in an agent's context, so the text
    /// carries the command (`tod_core::journey::reference`).
    fn insert_journey(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use tod_core::journey::reference::{PROJECT_REFERENCE, agent_snippet, node_reference};
        let reference = match self.focus.node_id() {
            Some(id) => match self.fleet.get_node(&id.to_string()) {
                Ok(Some(node)) => node_reference(&node.slug),
                _ => node_reference(&id.to_string()),
            },
            None => PROJECT_REFERENCE.to_string(),
        };
        let snippet = agent_snippet(&reference);
        let input = self.transcript.read(cx).input().clone();
        let current = input.read(cx).value().to_string();
        let text = if current.trim().is_empty() {
            snippet
        } else {
            format!("{}\n\n{snippet}", current.trim_end())
        };
        self.transcript.update(cx, |panel, cx| panel.set_input(&text, window, cx));
    }

    fn on_agent_runs_changed(&mut self, cx: &mut Context<Self>) {
        let was_running = self.status.running;
        self.refresh_status(cx);
        if was_running && !self.status.running {
            self.load_sessions(cx);
        }
        self.reload(cx);
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let turns = ConversationService::read_snapshot(&self.fleet, self.conversation_id, self.status.clone())
            .map(|(turns, _)| turns)
            .unwrap_or_default();
        let root = self.fleet.paths().root();
        let mut entries: Vec<Entry> = turns.iter().map(|turn| entry_of(turn, root)).collect();
        // The turn in flight, one line per step so far.
        if self.status.running && !self.status.parts.is_empty() {
            entries.push(Entry::live_reply(self.status.parts.clone()));
        }
        let mut tools = terminal_handoff::tools(self.focus.node_id(), self.status.running);
        tools.push(PanelTool::new(
            INSERT_JOURNEY,
            gpui_kit_assets::IconName::RotateCcwClock,
            if self.focus.node_id().is_some() {
                "Add this node's journey to your message"
            } else {
                "Add your recent activity to your message"
            },
        ));
        let notices = if self.failed_message().is_some() {
            let mut notice = PanelNotice::new(NoticeTone::Error, "The agent's turn failed.");
            notice.action = Some(PanelAction::new(RETRY, "Retry"));
            vec![notice]
        } else {
            Vec::new()
        };
        let running = self.status.running;
        let activity = self.status.activity.clone();
        let about = self.about.clone();
        let empty = format!("No conversation about {about} yet. Give direction below.");
        self.refresh_session_info(cx);
        let usage = self.session_info.line(&self.status);
        self.transcript.update(cx, |panel, cx| {
            panel.set_usage(usage, cx);
            panel.set_entries(entries, cx);
            panel.set_tools(tools, cx);
            panel.set_notices(notices, cx);
            panel.set_status(running, activity, cx);
            panel.set_empty_message(empty, cx);
        });
        cx.notify();
    }
}

impl EventEmitter<ChatDrawerEvent> for ChatDrawer {}

impl Focusable for ChatDrawer {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ChatDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted, accent, drag_border) =
            (theme.border, theme.muted_foreground, theme.accent, theme.drag_border);
        // Its header is in the `column-focused` state while it has focus, as
        // a focused column's is; only one of them shows it.
        let focused = self.focus_handle.contains_focused(window, cx);

        if !self.expanded {
            return div()
                .id("chat-drawer-collapsed")
                .key_context(CHAT_DRAWER_CONTEXT)
                .track_focus(&self.focus_handle)
                .flex_shrink_0()
                .w_full()
                .border_t_1()
                .border_color(border)
                .map(|el| style::header_focusable(el, focused))
                .px_2()
                .py_1()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, window, cx| this.toggle(window, cx)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().text_sm().child("Chat"))
                        .when(self.status.running, |el| {
                            el.child(div().text_xs().text_color(muted).child("Agent working…"))
                        }),
                )
                .into_any_element();
        }

        // The top edge: a thick line that drags to resize, in the accent
        // color while the drawer has focus, like a focused column's divider.
        let line = if focused { accent } else { muted.opacity(0.6) };
        let edge = div()
            .id("chat-drawer-edge")
            .flex_shrink_0()
            .w_full()
            .h(px(DIVIDER_WIDTH))
            .flex()
            .flex_col()
            .justify_center()
            .cursor_row_resize()
            .hover(move |el| el.bg(drag_border))
            .child(div().w_full().h(px(EDGE_LINE)).bg(line))
            .on_drag(ChatDrawerEdge, |_, _, _, cx| cx.new(|_| DividerDrag));

        // One header line: the title, any error, and the collapse chevron.
        // Clicking anywhere on it collapses the drawer.
        let error = self.error.clone();
        let header = div()
            .id("chat-drawer-header")
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(border)
            .map(|el| style::header_focusable(el, focused))
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| this.toggle(window, cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_sm()
                    .child(format!("Chat — {}", self.about)),
            )
            .when_some(error, |el, err| {
                el.child(style::text_error(div()).text_xs().child(err))
            })
            .child(
                // Its own clicks, not the header's collapse.
                div()
                    .flex()
                    .items_center()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("chat-drawer-sessions")
                            .icon(Icon::new(gpui_kit_assets::IconName::RotateCcwClock))
                            .ghost()
                            .xsmall()
                            .selected(self.sessions_open)
                            .tooltip(if self.sessions_open {
                                "Hide past sessions"
                            } else {
                                "Show past sessions"
                            })
                            .accessibility_label(if self.sessions_open {
                                "Hide past sessions"
                            } else {
                                "Show past sessions"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_sessions(cx))),
                    )
                    .child(
                        Button::new("chat-drawer-new-session")
                            .icon(Icon::new(gpui_kit_assets::IconName::SquarePen))
                            .ghost()
                            .xsmall()
                            .tooltip("New session (Ctrl+N)")
                            .accessibility_label("New session")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.new_conversation(window, cx)
                            })),
                    ),
            )
            .child(Icon::new(IconName::ChevronDown).small().text_color(muted));

        // The highlight shows only while the keyboard is in the drawer.
        self.transcript.update(cx, |panel, cx| panel.set_active(focused, cx));
        let transcript = self.transcript.clone();
        forward_panel_keys(div(), &transcript, false)
            .id("chat-drawer")
            .key_context(CHAT_DRAWER_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &ChatDrawerNewConversation, window, cx| {
                this.new_conversation(window, cx)
            }))
            .flex_shrink_0()
            .w_full()
            .h(self.height.unwrap_or(px(CHAT_START_HEIGHT)))
            // A window made shorter than the dragged height still shows
            // some of the tree.
            .max_h(relative(0.85))
            .flex()
            .flex_col()
            .child(edge)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(self.sessions_open, |el| el.child(self.render_sessions(cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(self.transcript.clone()),
                    ),
            )
            .into_any_element()
    }
}

impl ChatDrawer {
    /// The sessions list: the unsaved new session when that is what is
    /// open, then every freeform conversation about the focus, newest first.
    fn render_sessions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.conversation_id;
        let mut list = div()
            .id("chat-drawer-sessions")
            .flex_shrink_0()
            .w(px(SESSIONS_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(cx.theme().border)
            .p_1()
            .overflow_y_scroll();
        if current.is_none() {
            list = list.child(
                style::menu_item(div().id("chat-drawer-session-new"), true).child("New session"),
            );
        }
        for summary in &self.sessions {
            let id = summary.conversation.id;
            // A visual-design conversation has no view here.
            if summary.conversation.protocol == ProtocolKind::VisualDesign {
                continue;
            }
            let request = self.request_sessions.get(&id);
            let opening = match request {
                Some((title, _)) => title.clone(),
                None if summary.opening.is_empty() => "(no messages)".to_string(),
                None => summary.opening.clone(),
            };
            list = list.child(
                style::menu_item(
                    div().id(SharedString::from(format!("chat-drawer-session-{id}"))),
                    current == Some(id),
                )
                .flex()
                .items_center()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        this.open_session(id, window, cx)
                    }),
                )
                .when(request.is_some(), |el| {
                    el.child(Icon::new(IconName::Bell).size_3().flex_shrink_0().mr_1())
                })
                .child(
                    style::text_dense_muted(div())
                        .flex_shrink_0()
                        .child(format_time(summary.conversation.updated_at)),
                )
                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().child(opening)),
            );
        }
        list
    }
}

/// A timestamp as the session list shows it: the time today, else the date.
fn format_time(ms: i64) -> String {
    let Some(at) = Local.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    if at.date_naive() == Local::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%b %-d").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::agent_runs::AgentRuns;
    use crate::views::rows::fixture::Fixture;
    use gpui::{TestAppContext, VisualContext, VisualTestContext};
    use gpui_component::Root;
    use std::sync::Mutex;
    use tod_agent::MockAgentProvider;
    use tod_store::interview::{ACTOR_USER, InterviewCommand};
    use tod_store::outline::{CreatePosition, OutlineMutation};

    fn mock_agent() -> SharedAgent {
        Arc::new(Mutex::new(Box::new(MockAgentProvider::new())))
    }

    fn set_data_root() {
        let config_root = tod_test_util::scratch_dir(format!("tod-chat-drawer-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&config_root).unwrap();
        crate::interview::set_data_root(config_root);
    }

    fn open_drawer<'a>(
        fixture: &Fixture,
        agent: SharedAgent,
        cx: &'a mut TestAppContext,
    ) -> (Entity<ChatDrawer>, Entity<AgentRuns>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::ui::agent_conversation::register_agent_conversation_bindings(cx);
            register_chat_drawer_keyboard_bindings(cx);
        });
        set_data_root();
        // The mock agent's directives (`think`, `add obligation`, …) are
        // interpreted by the global handler installed here, the same call
        // the real app makes in `app::window::open` for `--agent mock`;
        // without it the mock provider never resolves the run.
        tod_core::interview::mock::install_mock_interview_handler(
            fixture.store.paths().root().to_path_buf(),
        );
        let store = fixture.store.clone();
        let runs_slot: std::rc::Rc<std::cell::RefCell<Option<Entity<AgentRuns>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let runs_slot_in = runs_slot.clone();
        let drawer_slot: std::rc::Rc<std::cell::RefCell<Option<Entity<ChatDrawer>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let drawer_slot_in = drawer_slot.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let agent_runs = cx.new(|_| AgentRuns::new(store.clone(), agent.clone()));
            let drawer = cx.new(|cx| {
                ChatDrawer::new(window, cx, store.clone(), agent.clone(), agent_runs.clone(), None)
            });
            *runs_slot_in.borrow_mut() = Some(agent_runs.clone());
            *drawer_slot_in.borrow_mut() = Some(drawer.clone());
            Root::new(drawer, window, cx)
        });
        let drawer = drawer_slot.borrow_mut().take().unwrap();
        let runs = runs_slot.borrow_mut().take().unwrap();
        draw(cx);
        (drawer, runs, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// Ticks every running slot in `runs` to completion, exactly as the
    /// app-wide poll loop (`ConversationView`'s, kept alive for the app's
    /// life) does for every conversation's driver, including this drawer's.
    fn drain(runs: &Entity<AgentRuns>, fleet: &Arc<FleetStore>, agent: &SharedAgent, cx: &mut VisualTestContext) {
        for _ in 0..50 {
            let away = runs.update(cx, |runs, cx| {
                let taken = runs.take_running();
                cx.notify();
                taken
            });
            if away.is_empty() {
                cx.run_until_parked();
                return;
            }
            let ticked: Vec<_> = away
                .into_iter()
                .map(|(id, mut driver)| {
                    let _ = driver.tick(fleet, &mut SharedAgentAccess(agent));
                    (id, driver)
                })
                .collect();
            runs.update(cx, |runs, cx| {
                for (id, driver) in ticked {
                    runs.put_back(id, driver);
                }
                cx.notify();
            });
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[gpui::test]
    fn toggling_expands_and_collapses(cx: &mut TestAppContext) {
        let fixture = Fixture::new();
        let (drawer, _runs, cx) = open_drawer(&fixture, mock_agent(), cx);
        assert!(!drawer.read_with(cx, |d, _| d.expanded()));

        cx.update_window(cx.window_handle(), |_, window, cx| {
            drawer.update(cx, |d, cx| d.toggle(window, cx));
        })
        .unwrap();
        draw(cx);
        assert!(drawer.read_with(cx, |d, _| d.expanded()));

        cx.update_window(cx.window_handle(), |_, window, cx| {
            drawer.update(cx, |d, cx| d.toggle(window, cx));
        })
        .unwrap();
        draw(cx);
        assert!(!drawer.read_with(cx, |d, _| d.expanded()));
    }

    #[gpui::test]
    fn changing_focus_swaps_to_that_focus_latest_conversation(cx: &mut TestAppContext) {
        let fixture = Fixture::new();
        let list_id = fixture.store.list_outline_lists().unwrap()[0].id;
        let other_node = Uuid::new_v4();
        fixture
            .store
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(other_node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Other".into(),
            })
            .unwrap();
        fixture.store.writer().flush().unwrap();

        let conv_a = Uuid::new_v4();
        fixture
            .store
            .interview(
                ACTOR_USER,
                InterviewCommand::CreateConversation {
                    id: conv_a,
                    protocol: ProtocolKind::Outline,
                    focus: Focus::Node(fixture.node_id),
                    platform: None,
                    model: None,
                    effort: None,
                },
            )
            .unwrap();
        let conv_b = Uuid::new_v4();
        fixture
            .store
            .interview(
                ACTOR_USER,
                InterviewCommand::CreateConversation {
                    id: conv_b,
                    protocol: ProtocolKind::Outline,
                    focus: Focus::Node(other_node),
                    platform: None,
                    model: None,
                    effort: None,
                },
            )
            .unwrap();

        let (drawer, _runs, cx) = open_drawer(&fixture, mock_agent(), cx);
        drawer.update(cx, |d, cx| d.set_focus(Focus::Node(fixture.node_id), cx));
        assert_eq!(drawer.read_with(cx, |d, _| d.conversation_id()), Some(conv_a));

        drawer.update(cx, |d, cx| d.set_focus(Focus::Node(other_node), cx));
        assert_eq!(drawer.read_with(cx, |d, _| d.conversation_id()), Some(conv_b));
    }

    /// The lifecycle's conversations on a node never show in the drawer,
    /// even when one is the node's most recent.
    #[gpui::test]
    fn only_freeform_sessions_show(cx: &mut TestAppContext) {
        let fixture = Fixture::new();
        let create = |protocol| {
            let id = Uuid::new_v4();
            fixture
                .store
                .interview(
                    ACTOR_USER,
                    InterviewCommand::CreateConversation {
                        id,
                        protocol,
                        focus: Focus::Node(fixture.node_id),
                        platform: None,
                        model: None,
                        effort: None,
                    },
                )
                .unwrap();
            id
        };
        let freeform = create(ProtocolKind::Outline);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let _implement = create(ProtocolKind::Implementation);

        let (drawer, _runs, cx) = open_drawer(&fixture, mock_agent(), cx);
        drawer.update(cx, |d, cx| d.set_focus(Focus::Node(fixture.node_id), cx));
        cx.run_until_parked();
        let (current, sessions) = drawer.read_with(cx, |d, _| {
            (
                d.conversation_id(),
                d.sessions().iter().map(|s| s.conversation.id).collect::<Vec<_>>(),
            )
        });
        assert_eq!(current, Some(freeform));
        assert_eq!(sessions, vec![freeform]);

        // A new session leaves the old one listed, to come back to.
        cx.update_window(cx.window_handle(), |_, window, cx| {
            drawer.update(cx, |d, cx| d.new_conversation(window, cx));
        })
        .unwrap();
        assert_eq!(drawer.read_with(cx, |d, _| d.conversation_id()), None);
        cx.update_window(cx.window_handle(), |_, window, cx| {
            drawer.update(cx, |d, cx| d.open_session(freeform, window, cx));
        })
        .unwrap();
        assert_eq!(drawer.read_with(cx, |d, _| d.conversation_id()), Some(freeform));
    }

    /// A request triage escalated is a session in the node's drawer, titled
    /// "Request: ..." and listed ahead of the freeform ones; **Discuss** opens
    /// it, driven as a triage session.
    #[gpui::test]
    fn a_requests_triage_session_is_listed_first_and_discuss_opens_it(cx: &mut TestAppContext) {
        use tod_store::triage::Op;
        let fixture = Fixture::new();
        let freeform = Uuid::new_v4();
        fixture
            .store
            .interview(
                ACTOR_USER,
                InterviewCommand::CreateConversation {
                    id: freeform,
                    protocol: ProtocolKind::Outline,
                    focus: Focus::Node(fixture.node_id),
                    platform: None,
                    model: None,
                    effort: None,
                },
            )
            .unwrap();
        let ask = fixture
            .store
            .interview(
                "autopilot",
                InterviewCommand::AskDecision {
                    node_id: fixture.node_id,
                    conversation_id: None,
                    protocol: Some("implementation".into()),
                    decision: tod_store::decisions::NewDecision {
                        question: "Keep the old name?".into(),
                        options: vec!["Keep it".into(), "Drop it".into()],
                        reason: "intent".into(),
                        guard_reask: true,
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        let decision = Uuid::parse_str(ask.get("id").and_then(|v| v.as_str()).unwrap()).unwrap();
        let triage = Uuid::new_v4();
        fixture
            .store
            .interview("autopilot", InterviewCommand::Triage(Op::Start { decision, conversation: triage }))
            .unwrap();
        fixture
            .store
            .interview(
                &tod_store::conversation::actor_for(triage),
                InterviewCommand::Triage(Op::Escalate {
                    decision,
                    conversation: triage,
                    brief: "Brief: the old name or a new one?".into(),
                    options: None,
                    recommended: None,
                }),
            )
            .unwrap();

        let (drawer, _runs, cx) = open_drawer(&fixture, mock_agent(), cx);
        drawer.update(cx, |d, cx| d.set_focus(Focus::Node(fixture.node_id), cx));
        cx.run_until_parked();
        let (current, protocol, ids, title) = drawer.read_with(cx, |d, _| {
            (
                d.conversation_id(),
                d.protocol(),
                d.sessions().iter().map(|s| s.conversation.id).collect::<Vec<_>>(),
                d.request_sessions.get(&triage).cloned(),
            )
        });
        // The drawer still opens on the freeform chat; the request is listed first.
        assert_eq!(current, Some(freeform));
        assert_eq!(protocol, FREEFORM);
        assert_eq!(ids, vec![triage, freeform]);
        let (title, open) = title.expect("the triage session is titled");
        assert!(title.starts_with("Request: "), "{title}");
        assert!(open);

        cx.update_window(cx.window_handle(), |_, window, cx| {
            drawer.update(cx, |d, cx| d.discuss(fixture.node_id, triage, None, window, cx));
        })
        .unwrap();
        assert_eq!(drawer.read_with(cx, |d, _| (d.conversation_id(), d.protocol(), d.expanded())), (Some(triage), ProtocolKind::Triage, true));
    }

    #[gpui::test]
    fn sending_with_the_mock_agent_produces_a_reply(cx: &mut TestAppContext) {
        let fixture = Fixture::new();
        let agent = mock_agent();
        let (drawer, runs, cx) = open_drawer(&fixture, agent.clone(), cx);
        drawer.update(cx, |d, cx| d.set_focus(Focus::Node(fixture.node_id), cx));

        cx.update_window(cx.window_handle(), |_, window, cx| {
            drawer.update(cx, |d, cx| d.send("think Hello there", Vec::new(), window, cx));
        })
        .unwrap();
        cx.run_until_parked();
        drain(&runs, &fixture.store, &agent, cx);

        let has_reply = drawer.read_with(cx, |d, cx| {
            d.transcript
                .read(cx)
                .entries()
                .iter()
                .any(|e| e.kind == EntryKind::Agent)
        });
        assert!(has_reply, "the mock agent's reply should be in the transcript");
    }

    #[gpui::test]
    fn the_journey_tool_adds_the_nodes_reference_to_the_message(cx: &mut TestAppContext) {
        let fixture = Fixture::new();
        let agent = mock_agent();
        let (drawer, _runs, cx) = open_drawer(&fixture, agent, cx);
        drawer.update(cx, |d, cx| d.set_focus(Focus::Node(fixture.node_id), cx));
        let panel = drawer.read_with(cx, |d, _| d.transcript.clone());
        cx.update_window(cx.window_handle(), |_, window, cx| {
            panel.update(cx, |p, cx| p.set_input("How did it go?", window, cx));
            drawer.update(cx, |d, cx| d.insert_journey(window, cx));
        })
        .unwrap();
        let text = panel.read_with(cx, |p, cx| p.input().read(cx).value().to_string());
        assert!(text.starts_with("How did it go?\n\nJourney (a node's): journey:node/"), "{text}");
        assert!(text.contains("tod-cli journey show"), "{text}");
    }

    #[gpui::test]
    fn a_pasted_image_goes_out_with_the_message(cx: &mut TestAppContext) {
        let fixture = Fixture::new();
        let agent = mock_agent();
        let (drawer, runs, cx) = open_drawer(&fixture, agent.clone(), cx);
        drawer.update(cx, |d, cx| d.set_focus(Focus::Node(fixture.node_id), cx));
        cx.update_window(cx.window_handle(), |_, window, cx| {
            drawer.update(cx, |d, cx| {
                d.toggle(window, cx);
                d.transcript
                    .update(cx, |panel, cx| panel.start_editing(window, cx));
            });
        })
        .unwrap();
        draw(cx);
        cx.run_until_parked();
        draw(cx);

        // A 1×1 PNG, as a screenshot tool would put it on the clipboard.
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(1, 1))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let panel = drawer.read_with(cx, |d, _| d.transcript.clone());
        // What the panel does on the next frame, which tests do not run.
        cx.update(|window, cx| {
            let input = panel.read(cx).input().clone();
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        // Text still pastes as text.
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("typed".into())));
        cx.dispatch_action(gpui_component::input::Paste);
        cx.run_until_parked();
        assert_eq!(panel.read_with(cx, |p, cx| p.input().read(cx).value().to_string()), "typed");
        assert!(panel.read_with(cx, |p, _| p.images().is_empty()));
        cx.update_window(cx.window_handle(), |_, window, cx| {
            panel.update(cx, |p, cx| p.set_input("", window, cx));
        })
        .unwrap();

        cx.update(|_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem {
                entries: vec![gpui::ClipboardEntry::Image(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    png.clone(),
                ))],
            })
        });
        cx.dispatch_action(gpui_component::input::Paste);
        cx.run_until_parked();

        // Attached, not sent, and not pasted into the text.
        assert_eq!(panel.read_with(cx, |p, _| p.images().len()), 1);
        assert_eq!(panel.read_with(cx, |p, cx| p.input().read(cx).value().to_string()), "");
        assert!(drawer.read_with(cx, |d, _| d.conversation_id()).is_none());

        cx.update_window(cx.window_handle(), |_, window, cx| {
            panel.update(cx, |p, cx| p.set_input("think What is this?", window, cx));
        })
        .unwrap();
        panel.update(cx, |p, cx| p.submit(cx));
        cx.run_until_parked();
        drain(&runs, &fixture.store, &agent, cx);

        assert!(panel.read_with(cx, |p, _| p.images().is_empty()), "sent with the message");
        let id = drawer.read_with(cx, |d, _| d.conversation_id()).unwrap();
        let user = fixture
            .store
            .read(|conn| ConversationRepo::new(conn).turns(id))
            .unwrap()
            .into_iter()
            .find(|t| t.role == TurnRole::User)
            .unwrap();
        assert_eq!(user.body, "think What is this?");
        assert_eq!(user.attachments.len(), 1);
        assert_eq!(
            user.attachments[0].read(fixture.store.paths().root()).unwrap(),
            png
        );
        let shown = panel.read_with(cx, |p, _| {
            p.entries()
                .iter()
                .find(|e| e.kind == EntryKind::User)
                .map(|e| e.images.len())
        });
        assert_eq!(shown, Some(1), "the transcript shows the image");
    }
}
