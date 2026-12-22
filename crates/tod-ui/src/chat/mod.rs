//! A slot panel for Zeron's session view and composer, backed by local ACP.

mod acp;
mod bridge;
mod stubs;

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use std::cell::RefCell;

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zgx::{
    compose::{NodeHandle, prelude::*},
    reactive::{Runtime, Signal},
};
use zgx_desktop::{Application, FontData, WindowContext};
use zgx_script::ScriptHost;

use crate::{control, text_box::Number};
pub(crate) use acp::Harness;

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Context {
    pub key: String,
    pub title: String,
    pub description: String,
    pub cwd: Option<PathBuf>,
    pub note: Option<String>,
    pub decision_discussion: bool,
    pub preferred_harness: Option<Harness>,
    /// Open this session of the conversation, when it has it (a lesson's
    /// evidence leads to the session it was captured in).
    pub session: Option<Uuid>,
    /// Scroll the open session to this message (1-based, as a lesson's
    /// `turn` counts them) once it is shown.
    pub focus_turn: Option<i64>,
    /// A read-only window (`--read-only`): the conversation can be read, never
    /// continued, so no agent is started and the composer is closed.
    pub read_only: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Session {
    id: Uuid,
    harness: acp::Harness,
    updated: i64,
    messages: Vec<bridge::Message>,
}

impl Session {
    fn new(preferred_harness: Option<Harness>) -> Self {
        Self {
            id: Uuid::new_v4(),
            harness: preferred_harness.unwrap_or(Harness::Claude),
            updated: 0,
            messages: Vec::new(),
        }
    }

    fn title(&self) -> String {
        self.messages
            .iter()
            .find_map(bridge::Message::opening)
            .map(|message| message.lines().next().unwrap_or_default())
            .filter(|line| !line.is_empty())
            .map(|line| line.chars().take(90).collect())
            .unwrap_or_else(|| "New chat".into())
    }
}

#[cfg(feature = "live")]
impl Session {
    pub(crate) fn from_tod(
        conversation: tod_store::conversation::Conversation,
        turns: Vec<tod_store::conversation::Turn>,
    ) -> Self {
        let harness = match conversation.platform.as_deref() {
            Some("open_ai" | "openai" | "codex") => acp::Harness::Codex,
            _ => acp::Harness::Claude,
        };
        Self {
            id: conversation.id,
            harness,
            updated: conversation.updated_at,
            messages: turns
                .into_iter()
                .map(|turn| bridge::Message::from_tod(harness, conversation.model.as_deref(), turn))
                .collect(),
        }
    }
}

fn folder(root: &Path, key: &str) -> PathBuf {
    let name: String = key
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    root.join(name)
}

fn save(root: &Path, key: &str, session: &Session) -> io::Result<()> {
    let dir = folder(root, key);
    fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{}.json", session.id));
    let temporary = dir.join(format!("{}.tmp", Uuid::new_v4()));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(&temporary)?;
        serde_json::to_writer(&mut output, session)?;
        output.flush()?;
        output.sync_all()?;
        drop(output);
        fs::rename(&temporary, file)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

fn history(root: &Path, key: &str) -> io::Result<Vec<Session>> {
    let entries = match fs::read_dir(folder(root, key)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut sessions = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            sessions.push(serde_json::from_reader::<_, Session>(fs::File::open(
                path,
            )?)?);
        }
    }
    sessions.sort_by_key(|session| std::cmp::Reverse((session.updated, session.id)));
    Ok(sessions)
}

/// Records a lesson captured in a conversation; the answer is the new lesson's item id.
/// An agent session a chat message opened.
pub(crate) struct StartedSession {
    pub harness: acp::Harness,
    pub agent_session_id: String,
    /// tod's key for it, `chat-<conversation id>`.
    pub key: String,
    pub title: String,
    pub cwd: PathBuf,
}

/// Records an agent session in the data root.
pub(crate) type RecordSession = Rc<dyn Fn(StartedSession) -> crate::collection::draft::Pending<()>>;

pub(crate) type ChatImprove = Rc<dyn Fn(crate::collection::improve::Capture) -> crate::collection::draft::Pending<String>>;

#[derive(Clone, PartialEq, Eq)]
struct Placement {
    context: Context,
    session: Uuid,
    archived: bool,
}

#[derive(Clone)]
pub(crate) struct Slot {
    host: Rc<ScriptHost>,
    bridge: Rc<bridge::Chat>,
    path: PathBuf,
    placement: Signal<Option<Placement>>,
    visible: Signal<bool>,
    expanded: Signal<bool>,
    problem: Signal<String>,
    updated: Signal<u64>,
    scroll: Signal<f32>,
    runtime: Runtime,
    tasks: zgx_desktop::TaskSpawner,
    /// The mounted chat, for reaching its window.
    root: Rc<RefCell<Option<NodeHandle>>>,
    /// How many times a message has been asked for (`tod.chat.focus`).
    focus_count: std::cell::Cell<u64>,
    /// Records a lesson from this conversation (Improve this).
    improve: Rc<RefCell<Option<ChatImprove>>>,
    improving: Signal<bool>,
    improve_text: Signal<String>,
    improve_notice: Signal<String>,
    #[cfg(feature = "live")]
    previous: Rc<RefCell<Vec<Session>>>,
}

impl Slot {
    pub fn decision_discussion_open(&self) -> bool {
        self.visible.get()
            && self.placement.with(|placement| {
                placement.as_ref().is_some_and(|item| item.context.decision_discussion)
            })
    }

    /// Whether the open conversation's composer holds an unsent message.
    pub fn has_unsent(&self) -> bool {
        self.bridge.has_unsent()
    }

    /// Smoke checks: an archived conversation of `turns` messages (odd ones the
    /// user's), as the tod store's sessions arrive, to open at a message. An
    /// archived session starts no agent.
    #[cfg(feature = "live")]
    pub fn archived_session_for_smoke(turns: usize) -> Session {
        let mut session = Session::new(None);
        session.updated = 1;
        session.messages = (1..=turns)
            .map(|n| bridge::Message::plain(n, format!("Message {n}. {}", "It carries enough words to take a few lines in the transcript. ".repeat(4))))
            .collect();
        session
    }

    #[cfg(feature = "live")]
    pub fn session_id(session: &Session) -> Uuid {
        session.id
    }

    /// Smoke checks: put `text` in the composer as typing would.
    pub fn set_draft_for_smoke(&self, text: &str) {
        self.host.shared("chat.composer.text", "").set(zgx_script::Value::from(text));
    }

    pub fn new(
        cx: &WindowContext,
        runtime: tokio::runtime::Handle,
        path: PathBuf,
    ) -> Result<Self, String> {
        static UI: zgx_script::Bundle = zgx_script::include_bundle!("tod-chat");
        let host = Rc::new(
            ScriptHost::bundled(&cx.ui.runtime, &UI, "panel.luau")
                .storage(path.join("panel-state"))
                .large_heap_goal(150),
        );
        host.window_size(cx.viewport.clone());
        host.shared("platform", std::env::consts::OS);
        stubs::install(&host);
        let updated = cx.ui.signal(0);
        let bridge = bridge::install(
            &host,
            cx.tasks.clone(),
            runtime,
            path.clone(),
            updated.clone(),
        );
        // A text box of the chat's asks for its scrollbar as it mounts
        // (chat/ds/text_scrollbar.luau).
        let root: Rc<RefCell<Option<NodeHandle>>> = Rc::default();
        let (shares, within, tasks) = (Rc::downgrade(&host), root.clone(), cx.tasks.clone());
        host.action("text_box.follow", move |id| {
            let zgx_script::Value::Str(id) = id else { return };
            let (shares, within) = (shares.clone(), within.clone());
            // Once what is mounting is all there.
            tasks.spawn(async move {
                let (Some(host), Some(root)) = (shares.upgrade(), within.borrow().clone()) else { return };
                let number = |name: &str| Number::Shared(Rc::new(host.shared(&format!("{id}.{name}"), 0.)));
                if let Err(error) = crate::text_box::follow_id(&id, &root, number("offset"), number("limit")) {
                    eprintln!("The text box {id} has no scrollbar: {error}");
                }
            });
        });
        host.reload()?;
        Ok(Self {
            root,
            host,
            bridge,
            path,
            placement: cx.ui.signal(None),
            visible: cx.ui.signal(false),
            expanded: cx.ui.signal(false),
            problem: cx.ui.signal(String::new()),
            updated,
            scroll: cx.ui.signal(0.),
            runtime: cx.ui.runtime.clone(),
            tasks: cx.tasks.clone(),
            focus_count: Default::default(),
            improve: Default::default(),
            improving: cx.ui.signal(false),
            improve_text: cx.ui.signal(String::new()),
            improve_notice: cx.ui.signal(String::new()),
            #[cfg(feature = "live")]
            previous: Default::default(),
        })
    }

    /// Whether the conversation's panel has the keyboard: the composer takes
    /// it only then.
    pub fn set_has_keys(&self, has: bool) {
        self.host
            .shared("tod.chat.has_keys", true)
            .set(zgx_script::Value::Bool(has));
    }

    /// Where the chat's agent sessions are recorded.
    pub fn set_recorder(&self, recorder: RecordSession) {
        self.bridge.set_recorder(recorder);
    }

    /// What Improve this does with a lesson written in the conversation.
    pub fn set_improve(&self, improve: ChatImprove) {
        *self.improve.borrow_mut() = Some(improve);
    }

    /// Record the lesson in the box under the title, about the conversation's
    /// item, with the session and the message it was written at.
    fn save_lesson(&self, placement: &Placement) {
        let Some(improve) = self.improve.borrow().clone() else {
            self.improve_notice.set("Recording lessons is not available here.".into());
            return;
        };
        let words = self.improve_text.get();
        if words.trim().is_empty() {
            self.improve_notice.set("Write what should be different first.".into());
            return;
        }
        let (turn, excerpt) = self.bridge.capture_point();
        let capture = crate::collection::improve::Capture {
            item: placement.context.key.clone(),
            text: words,
            surface: "chat".into(),
            key: placement.context.key.clone(),
            session: placement.session.to_string(),
            turn: Some(turn as i64),
            excerpt: excerpt.chars().take(400).collect(),
        };
        self.improve_notice.set("Recording the lesson…".into());
        let pending = improve(capture);
        let slot = self.clone();
        self.tasks.spawn(async move {
            match pending.await {
                Ok(_) => {
                    slot.improve_text.set(String::new());
                    slot.improving.set(false);
                    slot.improve_notice.set("Lesson recorded. Find it under Lessons, with this message as its evidence.".into());
                }
                Err(error) => {
                    slot.improve_notice.set(error);
                }
            }
        });
    }

    pub fn can_open(&self, key: &str) -> bool {
        if self.bridge.running()
            && self.placement.with(|placement| {
                placement
                    .as_ref()
                    .is_some_and(|item| item.context.key != key)
            })
        {
            self.visible.set(true);
            self.problem
                .set("Stop the current turn or let it finish before opening another item.".into());
            return false;
        }
        true
    }

    pub fn open(&self, mut context: Context, #[cfg(feature = "live")] previous: Vec<Session>) {
        if !self.can_open(&context.key) {
            return;
        }
        if context.cwd.is_none() && !context.read_only {
            let working = folder(&self.path.join("work"), &context.key);
            match fs::create_dir_all(&working).and_then(|()| working.canonicalize()) {
                Ok(path) => context.cwd = Some(path),
                Err(error) => {
                    context.note = Some(format!(
                        "Could not create a chat working directory. {error}"
                    ));
                }
            }
        }
        #[cfg(feature = "live")]
        self.previous.replace(previous);
        self.visible.set(true);
        if self.placement.with(|placement| {
            placement
                .as_ref()
                .is_some_and(|item| item.context == context)
        }) {
            self.ask_focus(context.focus_turn);
            self.updated.update(|revision| *revision += 1);
            return;
        }
        self.expanded.set(false);
        self.scroll.set(0.);
        let initial = match history(&self.path, &context.key) {
            Ok(sessions) => {
                let wanted = context.session.and_then(|id| sessions.iter().find(|session| session.id == id).cloned());
                wanted
                    .or_else(|| sessions.into_iter().next())
                    .unwrap_or_else(|| Session::new(context.preferred_harness))
            }
            Err(error) => {
                let session = Session::new(context.preferred_harness);
                self.select(context, session, false);
                self.problem
                    .set(format!("Could not read chat history. {error}"));
                return;
            }
        };
        #[cfg(feature = "live")]
        if let Some(id) = context.session
            && let Some(wanted) = self.previous.borrow().iter().find(|session| session.id == id).cloned()
        {
            self.select(context, wanted, true);
            return;
        }
        #[cfg(feature = "live")]
        if initial.updated == 0 && !context.decision_discussion {
            let previous = self.previous.borrow().first().cloned();
            if let Some(previous) = previous {
                self.select(context, previous, true);
                return;
            }
        }
        self.select(context, initial, false);
    }

    fn select(&self, context: Context, session: Session, archived: bool) {
        if self.bridge.running() {
            self.problem
                .set("Stop the current turn or let it finish before switching sessions.".into());
            return;
        }
        self.problem.set(String::new());
        let id = session.id;
        self.host
            .shared("tod.chat.writable", false)
            .set(zgx_script::Value::Bool(!archived && !context.read_only && context.cwd.is_some()));
        let mut launch = context.clone();
        if archived || context.read_only {
            launch.cwd = None;
        }
        self.bridge.select(launch, session);
        let focus = context.focus_turn;
        self.placement.set(Some(Placement {
            context,
            session: id,
            archived,
        }));
        self.ask_focus(focus);
    }

    /// Ask the transcript to scroll to message `turn` (1-based); the
    /// transcript clears the ask when it has.
    fn ask_focus(&self, turn: Option<i64>) {
        let Some(turn) = turn.filter(|turn| *turn >= 1) else { return };
        let count = self.focus_count.get() + 1;
        self.focus_count.set(count);
        self.host
            .shared("tod.chat.focus", zgx_script::Value::Nil)
            .set(bridge::value(serde_json::json!({ "n": count, "row": turn })));
    }

    fn sessions(&self, key: &str) -> io::Result<Vec<(Uuid, String, bool)>> {
        let result: Vec<_> = history(&self.path, key)?
            .into_iter()
            .map(|session| (session.id, session.title(), false))
            .collect();
        #[cfg(feature = "live")]
        let result = result
            .into_iter()
            .chain(
                self.previous
                    .borrow()
                    .iter()
                    .map(|session| (session.id, session.title(), true)),
            )
            .collect();
        Ok(result)
    }

    fn restore(&self, context: Context, id: Uuid, archived: bool) {
        if archived {
            #[cfg(feature = "live")]
            {
                let session = self
                    .previous
                    .borrow()
                    .iter()
                    .find(|session| session.id == id)
                    .cloned();
                if let Some(session) = session {
                    self.select(context, session, true);
                }
            }
            return;
        }
        match history(&self.path, &context.key) {
            Ok(sessions) => match sessions.into_iter().find(|session| session.id == id) {
                Some(session) => self.select(context, session, false),
                None => {
                    self.problem
                        .set("That saved chat is no longer available.".into());
                }
            },
            Err(error) => {
                self.problem
                    .set(format!("Could not read chat history. {error}"));
            }
        }
    }

    /// Whether a conversation is open, for the shell to reveal its panel.
    pub fn visible_signal(&self) -> Signal<bool> {
        self.visible.clone()
    }

    pub fn view(&self) -> View {
        let slot = self.clone();
        let root = self.root.clone();
        let visible = self.visible.clone();
        let placement = self.placement.clone();
        let body = self.clone();
        let message = self.problem.clone();
        let empty = self.visible.clone();
        let chat = column()
            .id("chat-slot")
            .on_mount(move |node| {
                root.replace(Some(node));
            })
            .w_full()
            .min_w(0.)
            .h_full()
            .gap(6.)
            .rounded(7.)
            .bg(zgx::theme::tok::SURFACE_BASE)
            .reactive_style(move || {
                if visible.get() {
                    Styles::new()
                } else {
                    Styles::new().hidden()
                }
            })
            .child(switch_or_none(
                move || placement.get(),
                move |placement, _| placement.map(|placement| slot.header(placement)),
            ))
            .child(switch(
                move || message.get(),
                |message, _| {
                    if message.is_empty() {
                        div()
                    } else {
                        text(message).px(10.).text_wrap(true)
                    }
                },
            ))
            .child(overlay().w_full().grow().min_h(0.).child(body.host.view()));
        // Until a conversation is opened the slot says how to start one.
        overlay()
            .w_full()
            .h_full()
            .child(
                column()
                    .id("chat-empty")
                    .w_full()
                    .h_full()
                    .p(16.)
                    .gap(6.)
                    .items_center()
                    .justify_center()
                    .reactive_style(move || if empty.get() { Styles::new().hidden() } else { Styles::new() })
                    .child(text("No conversation open").text_size(20.).font_weight(600))
                    .child(
                        text(if {
                            #[cfg(feature = "live")]
                            let read_only = crate::live::read_only();
                            #[cfg(not(feature = "live"))]
                            let read_only = false;
                            read_only
                        } {
                            "This window is read-only: select a task to read its conversation."
                        } else {
                            "Choose Chat with an agent about this in a task's actions (⇧Enter in Search), or Discuss (D) on a blocker."
                        })
                            .text_size(12.)
                            .text_wrap(true)
                            .text_align(zgx::text_layout::TextAlign::Center)
                            .text_color(zgx::theme::tok::TEXT_SECONDARY),
                    ),
            )
            .child(chat)
    }

    /// The conversation slot's title bar (`ChatIcon`, `Window`): the
    /// conversation's name, then its past sessions, a new one, and close.
    pub fn title_view(&self) -> View {
        let read = self.clone();
        let chat = self.clone();
        switch(
            move || (read.visible.get(), read.placement.get()),
            move |(visible, placement), _| {
                let (true, Some(placement)) = (visible, placement) else {
                    return text("Conversation").text_size(13.).text_color(zgx::theme::tok::TEXT_SECONDARY);
                };
                // The title follows the conversation; the buttons beside it stay.
                let (said, updated, about) = (chat.bridge.clone(), chat.updated.clone(), placement.context.title.clone());
                let title = move || {
                    updated.get();
                    if said.has_messages() { about.clone() } else { "New conversation".into() }
                };
                let icon_button = |id: &str, icon: &'static str, label: &str| {
                    button()
                        .id(id.to_string())
                        .accessible_label(label.to_string())
                        .w(24.)
                        .h(24.)
                        .rounded(5.)
                        .items_center()
                        .justify_center()
                        .bg(rgba(0))
                        .hover(|style| style.bg(zgx::theme::tok::HOVER))
                        .text_color(zgx::theme::tok::TEXT_SECONDARY)
                        .child(crate::icons::icon(icon, 14.))
                        .tooltip(zgx::compose::Tooltip::from(label.to_string()))
                };
                let toggle = chat.expanded.clone();
                let close = chat.visible.clone();
                let create = chat.clone();
                let context = placement.context.clone();
                let expanded = chat.expanded.clone();
                row()
                    .w_full()
                    .min_w(0.)
                    .gap(2.)
                    .items_center()
                    .child(
                        text_signal(title)
                            .grow()
                            .min_w(0.)
                            .text_size(13.)
                            .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                    )
                    .child(
                        icon_button("chat-sessions", "clock-circle", "Past conversations")
                            .expanded_when(move || expanded.get())
                            .on_click(move || {
                                toggle.update(|value| *value = !*value);
                            }),
                    )
                    .children(chat.improve.borrow().is_some().then(|| {
                        let improving = chat.improving.clone();
                        icon_button("chat-improve", "lightbulb-minimalistic", "Improve this").on_click(move || {
                            improving.update(|value| *value = !*value);
                        })
                    }))
                    .children(placement.context.cwd.is_some().then(|| {
                        icon_button("chat-new", "chat-add", "New conversation").on_click(move || {
                            create.select(context.clone(), Session::new(context.preferred_harness), false);
                        })
                    }))
                    .child(icon_button("chat-close", "close", "Close").on_click(move || {
                        close.set(false);
                    }))
            },
        )
    }

    /// Under the title: what the conversation is about, its notes, and the
    /// past sessions when asked for. A conversation with nothing said yet
    /// says what the agent can do (`Conversation` panel's empty state).
    fn header(&self, placement: Placement) -> View {
        let expanded = self.expanded.clone();
        let list = self.clone();
        let empty = self.clone();
        let title = placement.context.title.clone();
        let heading = title.clone();
        let placement_for_improve = placement.clone();
        column()
            .px(10.)
            .pt(8.)
            .gap(6.)
            .child(
                row()
                    .gap(6.)
                    .items_center()
                    .text_color(zgx::theme::tok::TEXT_TERTIARY)
                    .child(crate::icons::icon("info-circle", 13.))
                    .child(text("About").text_size(12.).text_color(zgx::theme::tok::TEXT_TERTIARY))
                    .child(
                        text(title)
                            .min_w(0.)
                            .text_size(12.)
                            .text_color(zgx::theme::tok::ACCENT)
                            .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                    ),
            )
            .children(
                placement
                    .context
                    .note
                    .clone()
                    .map(|notice| text(notice).text_size(12.).text_wrap(true).text_color(zgx::theme::tok::TEXT_SECONDARY)),
            )
            .children(
                placement
                    .archived
                    .then(|| text("Saved TOD conversation · Read only").text_size(12.).text_wrap(true)),
            )
            .child(switch_or_none(
                move || expanded.get(),
                move |expanded, _| expanded.then(|| list.session_list(&placement)),
            ))
            .child(self.improve_block(&placement_for_improve))
            .child(switch_or_none(
                move || {
                    empty.updated.get();
                    empty.bridge.has_messages()
                },
                move |has, _| {
                    (!has).then(|| {
                        column()
                            .id("chat-ask-about")
                            .w_full()
                            .pt(40.)
                            .gap(8.)
                            .items_center()
                            .child(
                                text(format!("Ask about {heading}"))
                                    .w_full()
                                    .text_wrap(true)
                                    .text_align(zgx::text_layout::TextAlign::Center)
                                    .text_size(20.)
                                    .font_weight(600),
                            )
                            .child(
                                text("The agent gets this item's context. It can answer, decide with you, or change things; every change is reversible.")
                                    .w_full()
                                    .text_wrap(true)
                                    .text_align(zgx::text_layout::TextAlign::Center)
                                    .text_size(12.)
                                    .text_color(zgx::theme::tok::TEXT_SECONDARY),
                            )
                    })
                },
            ))
    }

    /// Improve this: a short lesson editor under the title, that keeps the
    /// words and the message they were written at.
    fn improve_block(&self, placement: &Placement) -> View {
        let open = self.improving.clone();
        let notice = self.improve_notice.clone();
        let slot = self.clone();
        let placement = placement.clone();
        let editor = switch_or_none(
            move || open.get(),
            move |open, _| open.then(|| slot.improve_editor(&placement)),
        );
        column().w_full().gap(6.).child(editor).child(switch_or_none(
            move || notice.get(),
            |notice, _| {
                (!notice.is_empty()).then(|| {
                    text(notice).id("chat-improve-notice").text_size(12.).text_wrap(true).selectable(true)
                })
            },
        ))
    }

    fn improve_editor(&self, placement: &Placement) -> View {
        let save = self.clone();
        let cancel = self.clone();
        let on_save = placement.clone();
        column()
            .w_full()
            .gap(6.)
            .child(
                text("What should be different? Your words are kept with this message as their evidence.")
                    .text_size(12.)
                    .text_wrap(true)
                    .text_color(zgx::theme::tok::TEXT_SECONDARY),
            )
            .child(
                zgx::compose::prelude::text_input("What should be different?", self.improve_text.clone())
                    .id("chat-improve-text")
                    .w_full()
                    .h(32.)
                    .px(8.)
                    .border(1.)
                    .border_color(zgx::theme::tok::ACCENT)
                    .rounded(5.)
                    .on_mount(|node| {
                        node.focus();
                    }),
            )
            .child(
                row()
                    .gap(6.)
                    .child(
                        button()
                            .id("chat-improve-save")
                            .h(28.)
                            .px(10.)
                            .rounded(6.)
                            .items_center()
                            .bg(zgx::theme::tok::BUTTON_BG)
                            .child(text("Save lesson").text_size(12.))
                            .on_click(move || save.save_lesson(&on_save)),
                    )
                    .child(
                        button()
                            .id("chat-improve-cancel")
                            .h(28.)
                            .px(10.)
                            .rounded(6.)
                            .items_center()
                            .bg(zgx::theme::tok::BUTTON_BG)
                            .child(text("Cancel").text_size(12.))
                            .on_click(move || {
                                cancel.improving.set(false);
                            }),
                    ),
            )
    }

    /// The past sessions: the viewport stays while the list is open, so a turn
    /// landing changes its rows and leaves it where it was scrolled to.
    fn session_list(&self, placement: &Placement) -> View {
        let runtime = self.runtime.clone();
        let held = runtime.signal(Vec::new());
        let (read, key, updated, found) = (
            self.clone(),
            placement.context.key.clone(),
            self.updated.clone(),
            held.clone(),
        );
        let slot = self.clone();
        let placement = placement.clone();
        switch(
            move || {
                updated.get();
                match read.sessions(&key) {
                    Ok(items) if items.is_empty() => Some("No saved sessions yet.".to_string()),
                    Ok(items) => {
                        found.set(items);
                        None
                    }
                    Err(error) => Some(format!("Could not read chat history. {error}")),
                }
            },
            move |message, _| {
                if let Some(message) = message {
                    return text(message).text_wrap(true);
                }
                let held = held.clone();
                let slot = slot.clone();
                let (context, shown) = (placement.context.clone(), placement.session);
                crate::list::scrolled(slot.scroll.clone())
                    .id("chat-history")
                    .max_h(160.)
                    .child(
                        crate::list::rows(
                            &runtime,
                            move || {
                                held.with(|items| {
                                    items
                                        .iter()
                                        .map(|(id, title, archived)| (*id, (title.clone(), *archived)))
                                        .collect()
                                })
                            },
                            move |id, (title, archived): (String, bool)| {
                                let slot = slot.clone();
                                let context = context.clone();
                                let selected = id == shown;
                                let label = if selected {
                                    format!("✓  {title}")
                                } else {
                                    title
                                };
                                control(label)
                                    .id(format!("chat-session-{id}"))
                                    .w_full()
                                    .on_click(move || {
                                        if !selected {
                                            slot.restore(context.clone(), id, archived);
                                        }
                                    })
                            },
                        )
                        .flex_col()
                        .w_full()
                        .gap(3.),
                    )
            },
        )
    }
}

pub(crate) fn with_fonts(mut app: Application) -> Result<Application, Box<dyn std::error::Error>> {
    for bytes in [
        &include_bytes!("../../chat/fonts/Geist.ttf")[..],
        include_bytes!("../../chat/fonts/Geist-Italic.ttf"),
        include_bytes!("../../chat/fonts/Geist-Medium.ttf"),
        include_bytes!("../../chat/fonts/Geist-SemiBold.ttf"),
        include_bytes!("../../chat/fonts/Geist-Bold.ttf"),
        include_bytes!("../../chat/fonts/GeistMono.ttf"),
        include_bytes!("../../chat/fonts/GeistMono-Medium.ttf"),
    ] {
        app = app.font(FontData::new(Arc::<[u8]>::from(bytes))?);
    }
    Ok(app)
}
