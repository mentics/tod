//! The conversation panels: each shows one of core's conversations
//! (`tod_core::chat`) and passes on what the user does. The conversations run
//! in `tod-agentd`, any number at once, whether or not a panel shows them;
//! nothing here starts an agent, keeps a transcript or knows a provider.

mod changes;
mod marks;
mod opening;
mod page;
mod picker;
mod pictures;
#[cfg(feature = "live")]
pub(crate) mod smoke;
mod source;
mod stubs;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use serde_json::{Value as Json, json};
use tod_agent::AgentLaunchOptions;
use tod_core::chat::{Mark, Overview, Page, images::Picture};
use tod_store::{
    chats::{Live, QueueOp, Send},
    conversation::{Focus, TurnAttachment, TurnRole},
};
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;
use zgx::{
    compose::{NodeHandle, prelude::*},
    platform::PlatformService,
    reactive::Signal,
};
use zgx_desktop::{Application, FontData, WindowContext};
use zgx_script::{ScriptHost, Value};

pub(crate) use marks::bubble;
pub(crate) use source::{Memory, Source};

use crate::{shell::layout::SlotId, text_box::Number};

/// What a conversation is about: an item, or one request on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct About {
    pub node: Uuid,
    pub request: Option<Uuid>,
}

/// A conversation to show.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Ask {
    pub about: About,
    /// This one (a lesson's evidence leads to the one it was captured in),
    /// else the one last open for `about`, else its latest.
    pub conversation: Option<Uuid>,
    /// Scroll to this message (1-based, as a lesson's `turn` counts them).
    pub turn: Option<i64>,
    /// Why it was opened here.
    pub note: Option<String>,
}

impl Ask {
    pub fn about(node: Uuid) -> Self {
        Self { about: About { node, request: None }, conversation: None, turn: None, note: None }
    }
}

/// Records a lesson captured in a conversation; the answer is the new lesson's item id.
pub(crate) type ChatImprove = Rc<dyn Fn(crate::collection::improve::Capture) -> crate::collection::draft::Pending<String>>;

/// The slots that show a conversation now. Reading it follows the layout.
type OnScreen = Rc<dyn Fn() -> Vec<SlotId>>;

/// A window's conversations: what is happening in every one, and the panels.
#[derive(Clone)]
pub(crate) struct Chats(Rc<Inner>);

struct Inner {
    source: Rc<dyn Source>,
    live: Signal<HashMap<Uuid, Live>>,
    overview: Signal<Overview>,
    /// Why the marks and agents could not be read.
    problem: Signal<String>,
    reading: Rounds,
    panels: RefCell<HashMap<SlotId, Panel>>,
    /// The conversation last open for each thing.
    last: RefCell<HashMap<About, Uuid>>,
    improve: RefCell<Option<ChatImprove>>,
    /// What opens code and terminals.
    opens: RefCell<Option<crate::collection::open_work::Opens>>,
    on_screen: RefCell<Option<OnScreen>>,
    active: Signal<bool>,
    runtime: zgx::reactive::Runtime,
    viewport: Signal<(f32, f32)>,
    tasks: zgx_desktop::TaskSpawner,
    /// Whose clipboard an image is pasted from.
    platform: RefCell<Option<Rc<PlatformService>>>,
    path: PathBuf,
}

/// Reads that must end with the newest state: asked again while one runs, it
/// runs once more.
#[derive(Default)]
struct Rounds {
    running: Cell<bool>,
    again: Cell<bool>,
}

impl Rounds {
    /// Whether the caller is the one to read now.
    fn start(&self) -> bool {
        if self.running.replace(true) {
            self.again.set(true);
            return false;
        }
        true
    }

    /// Whether to read once more.
    fn more(&self) -> bool {
        let again = self.again.replace(false);
        self.running.set(again);
        again
    }
}

impl Chats {
    pub fn new(cx: &WindowContext, source: Rc<dyn Source>, path: PathBuf) -> Self {
        let chats = Self(Rc::new(Inner {
            source,
            live: cx.ui.signal(HashMap::new()),
            overview: cx.ui.signal(Overview { marks: HashMap::new(), providers: Vec::new() }),
            problem: cx.ui.signal(String::new()),
            reading: Rounds::default(),
            panels: RefCell::default(),
            last: RefCell::default(),
            improve: RefCell::default(),
            opens: RefCell::default(),
            on_screen: RefCell::default(),
            active: cx.ui.observe_window_active(),
            runtime: cx.ui.runtime.clone(),
            viewport: cx.viewport.clone(),
            tasks: cx.tasks.clone(),
            platform: RefCell::default(),
            path,
        }));
        chats.read_overview();
        chats
    }

    /// Follow what the running conversations do, and the store.
    pub fn follow(&self, mut live: UnboundedReceiver<Live>, mut changes: UnboundedReceiver<Result<(), String>>) {
        let chats = self.clone();
        self.0.tasks.spawn(async move {
            while let Some(first) = live.recv().await {
                // Replies stream in small pieces: take all that are waiting at once.
                let mut news = HashMap::from([(first.conversation, first)]);
                while let Ok(next) = live.try_recv() {
                    news.insert(next.conversation, next);
                }
                chats.take(news);
            }
        });
        let chats = self.clone();
        self.0.tasks.spawn(async move {
            while let Some(change) = changes.recv().await {
                match change {
                    Ok(()) => {
                        chats.read_overview();
                        for panel in chats.panels() {
                            panel.refresh();
                        }
                    }
                    Err(error) => {
                        chats.0.problem.set(error);
                    }
                }
            }
        });
    }

    fn take(&self, news: HashMap<Uuid, Live>) {
        let mut remark = false;
        self.0.live.update(|all| {
            for (id, live) in &news {
                let before = all.insert(*id, live.clone());
                remark |= before.as_ref().and_then(Mark::of_live) != Mark::of_live(live);
            }
        });
        if remark {
            self.read_overview();
        }
        for panel in self.panels() {
            panel.take(&news);
        }
    }

    fn read_overview(&self) {
        if !self.0.reading.start() {
            return;
        }
        let chats = self.clone();
        self.0.tasks.spawn(async move {
            loop {
                let live = chats.0.live.with_untracked(|live| live.values().cloned().collect());
                match chats.0.source.overview(live).await {
                    Ok(overview) => {
                        if chats.0.overview.with_untracked(|old| *old != overview) {
                            chats.0.overview.set(overview);
                            for panel in chats.panels() {
                                panel.publish();
                            }
                        }
                        chats.0.problem.set(String::new());
                    }
                    Err(error) => {
                        chats.0.problem.set(error);
                    }
                }
                if !chats.0.reading.more() {
                    return;
                }
            }
        });
    }

    /// An item's bubble. Reading it follows the item.
    pub fn mark(&self, node: &str) -> Option<Mark> {
        let node = Uuid::parse_str(node).ok()?;
        self.0.overview.with(|overview| overview.marks.get(&node).copied())
    }

    fn panels(&self) -> Vec<Panel> {
        self.0.panels.borrow().values().cloned().collect()
    }

    /// The panel of `slot`, made when first asked for.
    pub fn panel(&self, slot: SlotId) -> Panel {
        if let Some(panel) = self.0.panels.borrow().get(&slot) {
            return panel.clone();
        }
        let panel = Panel::new(self.clone(), slot);
        self.0.panels.borrow_mut().insert(slot, panel.clone());
        panel
    }

    /// Say which slots show a conversation, and which one has the keyboard.
    /// Panels of slots that are gone are let go; their conversations run on.
    pub fn follow_layout(&self, layout: Rc<dyn Fn() -> crate::shell::layout::Layout>) -> zgx::reactive::Effect {
        let shows = |layout: &crate::shell::layout::Layout, slot: SlotId| {
            layout.panel(slot) == Some(&crate::shell::layout::Panel::Conversation)
        };
        let read = layout.clone();
        *self.0.on_screen.borrow_mut() = Some(Rc::new(move || {
            let layout = read();
            layout.slots().filter(|slot| shows(&layout, *slot)).collect()
        }));
        let (chats, active) = (self.clone(), self.0.active.clone());
        self.0.runtime.effect(move || {
            let layout = layout();
            active.get();
            let slots: Vec<SlotId> = layout.slots().collect();
            chats.0.panels.borrow_mut().retain(|slot, _| slots.contains(slot));
            for panel in chats.panels() {
                panel.set_has_keys(layout.focus() == panel.slot && shows(&layout, panel.slot));
                panel.tell_seen();
            }
        })
    }

    fn is_on_screen(&self, slot: SlotId) -> bool {
        let read = self.0.on_screen.borrow().clone();
        read.is_some_and(|read| read().contains(&slot))
    }

    /// Whether a request is being discussed in a panel on screen.
    pub fn decision_discussion_open(&self) -> bool {
        let read = self.0.on_screen.borrow().clone();
        read.is_some_and(|read| {
            read().into_iter().any(|slot| {
                self.panel(slot).shown.with(|shown| shown.as_ref().is_some_and(|shown| shown.ask.about.request.is_some()))
            })
        })
    }

    /// What Improve this does with a lesson written in a conversation.
    pub fn set_improve(&self, improve: ChatImprove) {
        *self.0.improve.borrow_mut() = Some(improve);
    }
}

/// What a panel shows.
#[derive(Clone, PartialEq)]
struct Shown {
    ask: Ask,
    /// `None` until the first read says which is the latest.
    id: Option<Uuid>,
    page: Option<Page>,
    live: Option<Live>,
    sending: Option<Sending>,
    /// The page's own ids of turns it sent, by sequence.
    sent: HashMap<i64, String>,
    /// What the user picked since the last message; `Some(None)` is the default.
    pick: Option<Option<AgentLaunchOptions>>,
    error: Option<String>,
    /// The turn already reported as seen.
    told: i64,
}

#[derive(Clone, PartialEq)]
struct Sending {
    row: page::Sending,
    /// The last stored turn when it was sent: its own turn comes after.
    after: i64,
    /// The queued message it was.
    queued: Option<Uuid>,
}

impl Shown {
    fn new(ask: Ask, id: Option<Uuid>) -> Self {
        Self { ask, id, page: None, live: None, sending: None, sent: HashMap::new(), pick: None, error: None, told: 0 }
    }

    fn chat(&self) -> Option<&tod_core::chat::Chat> {
        self.page.as_ref()?.chat.as_ref()
    }

    fn running(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.running)
    }

    fn has_messages(&self) -> bool {
        self.sending.is_some() || self.running() || self.chat().is_some_and(|chat| !chat.turns.is_empty())
    }

    /// What the user chose for it, unsent or sent; `None` is the default.
    fn chosen(&self) -> Option<AgentLaunchOptions> {
        self.pick.clone().unwrap_or_else(|| self.chat()?.chosen.clone())
    }

    /// What the next message runs on.
    fn launch(&self) -> Option<AgentLaunchOptions> {
        let page = self.page.as_ref()?;
        if let Some(chat) = &page.chat
            && !chat.writable
        {
            return Some(chat.used.clone().unwrap_or_else(|| page.default_launch.clone()));
        }
        Some(self.chosen().unwrap_or_else(|| page.default_launch.clone()))
    }

    fn last_seq(&self) -> i64 {
        self.chat().map_or(0, tod_core::chat::Chat::last_seq)
    }

    /// What it is doing now. A turn whose reply is stored is over.
    fn set_live(&mut self, live: Option<Live>) {
        self.live = match self.page.as_mut().and_then(|page| page.chat.as_mut()) {
            Some(chat) => {
                chat.set_live(live);
                chat.live.clone()
            }
            None => live,
        };
        self.follow_queued();
    }

    /// A queued message whose turn began leaves the queue for the transcript.
    /// Its row keeps the message's id, which the page follows it by; one that
    /// did not get there is back in the queue.
    fn follow_queued(&mut self) {
        let on_its_way = self.live.as_ref().filter(|live| live.running).and_then(|live| Some((live.queued?, live.started_at)));
        self.sending = self.sending.take().filter(|sending| sending.queued.is_none() || sending.queued == on_its_way.map(|(item, _)| item));
        let Some((item, started)) = on_its_way else { return };
        let Some(chat) = self.page.as_ref().and_then(|page| page.chat.as_ref()) else { return };
        if let Some(turn) = chat.turns.iter().find(|turn| turn.role == TurnRole::User && turn.created_at >= started) {
            self.sent.insert(turn.seq, item.to_string());
            self.sending = None;
        } else if self.sending.is_none()
            && let Some(queued) = chat.queue.iter().find(|queued| queued.id == item)
        {
            self.sending = Some(Sending {
                row: page::Sending { id: item.to_string(), text: queued.send.text.clone(), attachments: queued.send.attachments.clone(), at: started },
                after: chat.last_seq(),
                queued: Some(item),
            });
        }
    }
}

/// One slot's conversation.
#[derive(Clone)]
pub(crate) struct Panel {
    chats: Chats,
    slot: SlotId,
    host: Rc<ScriptHost>,
    /// The mounted chat, for reaching its window.
    root: Rc<RefCell<Option<NodeHandle>>>,
    /// Why the page could not be loaded.
    broken: Option<String>,
    shown: Signal<Option<Shown>>,
    reading: Rc<Rounds>,
    expanded: Signal<bool>,
    scroll: Signal<f32>,
    focus_count: Rc<Cell<u64>>,
    improving: Signal<bool>,
    improve_text: Signal<String>,
    improve_notice: Signal<String>,
    /// The queued message being edited here.
    editing: Rc<Cell<Option<Uuid>>>,
    /// Who this panel is to the queue's edit holds.
    editor: Uuid,
    changes: changes::Changes,
    pictures: pictures::Pictures,
    /// What was last opened outside tod from here (`opening`).
    said: Signal<Option<crate::collection::open_work::Said>>,
    /// Follows the message being written, for its images.
    drafts: Rc<RefCell<Option<zgx::reactive::Effect>>>,
}

impl Panel {
    fn new(chats: Chats, slot: SlotId) -> Self {
        static UI: zgx_script::Bundle = zgx_script::include_bundle!("tod-chat");
        let runtime = chats.0.runtime.clone();
        let host = Rc::new(
            ScriptHost::bundled(&runtime, &UI, "panel.luau")
                .storage(chats.0.path.join("panel-state"))
                .large_heap_goal(150),
        );
        host.window_size(chats.0.viewport.clone());
        host.shared("platform", std::env::consts::OS);
        host.shared("tod.chat.slot", f64::from(slot));
        stubs::install(&host);
        // A text box of the chat's asks for its scrollbar as it mounts
        // (chat/ds/text_scrollbar.luau).
        let root: Rc<RefCell<Option<NodeHandle>>> = Rc::default();
        let (shares, within, tasks) = (Rc::downgrade(&host), root.clone(), chats.0.tasks.clone());
        host.action("text_box.follow", move |id| {
            let Value::Str(id) = id else { return };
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
        let mut panel = Self {
            root,
            chats,
            slot,
            host,
            broken: None,
            shown: runtime.signal(None),
            reading: Rc::default(),
            expanded: runtime.signal(false),
            scroll: runtime.signal(0.),
            focus_count: Rc::default(),
            improving: runtime.signal(false),
            improve_text: runtime.signal(String::new()),
            improve_notice: runtime.signal(String::new()),
            editing: Rc::default(),
            editor: Uuid::new_v4(),
            changes: changes::Changes::new(&runtime),
            pictures: Default::default(),
            said: runtime.signal(None),
            drafts: Rc::default(),
        };
        panel.publish();
        panel.answer_page();
        panel.answer_opening();
        panel.broken = panel.host.reload().err();
        panel.follow_draft();
        panel
    }

    /// The page's calls.
    fn answer_page(&self) {
        // Weak: the host holds these, and the panel holds the host.
        let handle = self.handle();
        for name in ["chat.open", "chat.catalog", "chat.catalog_on"] {
            let handle = handle.clone();
            self.host.action(name, move |_| {
                if let Some(panel) = handle.panel() {
                    panel.publish();
                }
            });
        }
        self.host.async_action("chat.invocations", |_| async { Ok(page::value(json!({ "state": "ready", "rows": [] }))) });
        self.host.async_action("chat.refs", |_| async { Ok(page::value(json!([]))) });
        let send = handle.clone();
        self.host.async_action("chat.send", move |request| {
            let panel = send.panel();
            async move {
                let request = page::args(&request);
                let text = request["text"].as_str().unwrap_or_default().trim().to_string();
                let panel = panel.ok_or("This conversation's panel is closed.")?;
                let attachments = page::attached(&panel.chats.0.source.root(), &request)?;
                if text.is_empty() && attachments.is_empty() {
                    return Err("Enter a message first.".into());
                }
                panel.send(request["session"].as_str(), request["message_id"].as_str(), text, attachments).await?;
                Ok(Value::Nil)
            }
        });
        let paste = handle.clone();
        self.host.async_action("chat.paste_image", move |_| {
            let panel = paste.panel();
            async move { panel.ok_or("This conversation's panel is closed.")?.paste_image().await.map(page::value) }
        });
        let attach = handle.clone();
        self.host.async_action("chat.attach_images", move |paths| {
            let panel = attach.panel();
            async move {
                let paths = page::args(&paths);
                let files = paths.as_array().into_iter().flatten().filter_map(Json::as_str).map(|path| Picture::File(path.into())).collect();
                panel.ok_or("This conversation's panel is closed.")?.attach(files).await.map(page::value)
            }
        });
        let stop = handle.clone();
        self.host.async_action("chat.interrupt", move |request| {
            let panel = stop.panel();
            async move {
                let panel = panel.ok_or("This conversation's panel is closed.")?;
                let id = panel.accepts(page::args(&request).as_str())?;
                panel.chats.0.source.stop(id).await?;
                Ok(Value::Nil)
            }
        });
        let queue = handle.clone();
        self.host.async_action("chat.queue", move |request| {
            let panel = queue.panel();
            async move {
                let request = page::args(&request);
                let panel = panel.ok_or("This conversation's panel is closed.")?;
                let id = panel.accepts(request["id"].as_str())?;
                let item = page::item(&request)?;
                let op = match request["op"].as_str() {
                    Some("send") => QueueOp::SendNow { item },
                    Some("remove") => QueueOp::Remove { item },
                    Some("move") => {
                        // The page's numbers are floats.
                        let to = request["to"].as_f64().filter(|to| *to >= 1.).ok_or("The message's new place is missing.")?;
                        QueueOp::Move { item, to: to as usize }
                    }
                    other => return Err(format!("{other:?} is not something the queue does.")),
                };
                let result = panel.chats.0.source.queue(id, op).await;
                panel.queue_result(result)?;
                Ok(Value::Nil)
            }
        });
        let edit = handle.clone();
        self.host.async_action("chat.queue_edit", move |request| {
            let (panel, handle) = (edit.panel(), edit.clone());
            async move {
                let request = page::args(&request);
                let panel = panel.ok_or("This conversation's panel is closed.")?;
                let id = panel.accepts(request["id"].as_str())?;
                let item = page::item(&request)?;
                panel.chats.0.source.queue(id, QueueOp::Edit { item, by: panel.editor }).await?;
                let send = panel
                    .shown
                    .with_untracked(|shown| Some(shown.as_ref()?.chat()?.queue.iter().find(|queued| queued.id == item)?.send.clone()));
                let Some(send) = send else {
                    panel.chats.0.source.queue(id, QueueOp::Release { item, by: panel.editor }).await?;
                    return Err("Another conversation was opened here. Try again.".into());
                };
                panel.editing.set(Some(item));
                panel.publish();
                handle.hold_edit(id, item);
                Ok(page::value(json!({
                    "text": send.text,
                    "attachments": page::attachments(&panel.chats.0.source.root(), &send.attachments),
                })))
            }
        });
        let finish = handle.clone();
        self.host.async_action("chat.queue_finish", move |request| {
            let panel = finish.panel();
            async move {
                let request = page::args(&request);
                let panel = panel.ok_or("This conversation's panel is closed.")?;
                // The conversation edited, which the panel may have left since.
                let id = request["id"].as_str().and_then(|id| id.parse().ok()).ok_or("The conversation is missing.")?;
                let item = page::item(&request)?;
                let by = panel.editor;
                let op = match request["action"].as_str() {
                    Some("commit") => {
                        let text = request["text"].as_str().unwrap_or_default().trim().to_string();
                        let attachments = page::attached(&panel.chats.0.source.root(), &request)?;
                        QueueOp::Save { item, by, text, attachments }
                    }
                    Some("cancel") => QueueOp::Release { item, by },
                    other => return Err(format!("{other:?} does not end an edit.")),
                };
                panel.editing.set(None);
                panel.publish();
                panel.chats.0.source.queue(id, op).await?;
                Ok(Value::Nil)
            }
        });
        let respond = handle;
        self.host.async_action("chat.respond", move |request| {
            let panel = respond.panel();
            async move {
                let request = page::args(&request);
                let panel = panel.ok_or("This conversation's panel is closed.")?;
                let id = panel.accepts(request["id"].as_str())?;
                let ask = panel
                    .shown
                    .with_untracked(|shown| shown.as_ref()?.live.as_ref()?.permission.clone())
                    .filter(|ask| request["request"] == json!(ask.run))
                    .ok_or("That request was already answered.")?;
                let option = page::option(&ask, request["decision"].as_str().unwrap_or_default())?;
                panel.chats.0.source.respond(id, ask.run, option).await?;
                Ok(Value::Nil)
            }
        });
        // The agent and its settings are picked above the page.
        self.host.async_action("chat.configure", |_| async { Ok(Value::Nil) });
        for name in ["chat.warm", "chat.retry"] {
            self.host.async_action(name, move |_| async move { Err(format!("{name} is unavailable in this panel")) });
        }
    }

    /// The image on the clipboard, kept for the message being written.
    pub(crate) async fn paste_image(&self) -> Result<Json, String> {
        let platform = self.chats.0.platform.borrow().clone().ok_or("The clipboard cannot be read here.")?;
        let image = platform.0.clipboard_image().await.ok_or("There is no image on the clipboard.")?;
        self.attach(vec![Picture::Pixels { width: image.width(), height: image.height(), rgba: image.pixels().to_vec() }]).await
    }

    /// Keep `pictures` for the message being written: what the page attaches.
    async fn attach(&self, pictures: Vec<Picture>) -> Result<Json, String> {
        let source = &self.chats.0.source;
        if let Some(why) = source.closed() {
            return Err(why);
        }
        let id = self.accepts(None)?;
        let kept = source.attach(id, pictures).await?;
        Ok(page::attachments(&source.root(), &kept))
    }

    /// The open conversation, when `session` (the page's) is still it.
    fn accepts(&self, session: Option<&str>) -> Result<Uuid, String> {
        let id = self.shown.with_untracked(|shown| shown.as_ref()?.id).ok_or("No conversation is open.")?;
        match session {
            Some(session) if session != id.to_string() => Err("Another conversation was opened here. Try again.".into()),
            _ => Ok(id),
        }
    }

    async fn send(&self, session: Option<&str>, message: Option<&str>, text: String, attachments: Vec<TurnAttachment>) -> Result<(), String> {
        let id = self.accepts(session)?;
        if let Some(why) = self.chats.0.source.closed() {
            return Err(why);
        }
        let mut send = None;
        self.shown.update(|shown| {
            let Some(shown) = shown else { return };
            send = Some(Send {
                conversation: id,
                focus: Focus::Node(shown.ask.about.node),
                text: text.clone(),
                attachments: attachments.clone(),
                launch: shown.chosen(),
                request: shown.ask.about.request,
            });
            if shown.running() {
                // It goes to the queue, which the store then shows.
                return;
            }
            shown.error = None;
            shown.sending = Some(Sending {
                row: page::Sending {
                    id: message.map_or_else(|| Uuid::new_v4().to_string(), str::to_string),
                    text,
                    attachments,
                    at: chrono::Utc::now().timestamp_millis(),
                },
                after: shown.last_seq(),
                queued: None,
            });
        });
        let send = send.ok_or("No conversation is open.")?;
        self.publish();
        let result = self.chats.0.source.send(send).await;
        if !matches!(result, Ok(false)) {
            // Refused, and the page keeps the words; or queued, since the agent
            // had begun another reply that was not shown here yet.
            self.shown.update(|shown| {
                if let Some(shown) = shown.as_mut().filter(|shown| shown.id == Some(id)) {
                    shown.sending = shown.sending.take().filter(|sending| sending.queued.is_some());
                }
            });
            self.publish();
        }
        result.map(drop)
    }

    /// Show why the queue did not change; the page says so only for a send.
    fn queue_result(&self, result: Result<(), String>) -> Result<(), String> {
        if let Err(error) = &result {
            self.shown.update(|shown| {
                if let Some(shown) = shown {
                    shown.error = Some(error.clone());
                }
            });
            self.publish();
        }
        result
    }

    /// The conversation shown, if any.
    pub fn conversation(&self) -> Option<Uuid> {
        self.shown.with_untracked(|shown| shown.as_ref()?.id)
    }

    /// Smoke checks: whether the next message runs on `platform`.
    pub fn runs_on(&self, platform: tod_agent::AgentPlatform) -> bool {
        self.shown.with_untracked(|shown| shown.as_ref().and_then(Shown::launch).is_some_and(|launch| launch.platform == platform))
    }

    /// Smoke checks: whether the item's conversations are listed.
    pub fn lists_conversations(&self) -> bool {
        self.expanded.with_untracked(|expanded| *expanded)
    }

    /// Whether the panel has the keyboard: the composer takes it only then.
    fn set_has_keys(&self, has: bool) {
        self.host.shared("tod.chat.has_keys", true).set(Value::Bool(has));
    }

    /// Show the conversation `ask` names. What the panel showed runs on.
    pub fn open(&self, ask: Ask) {
        let id = ask.conversation.or_else(|| self.chats.0.last.borrow().get(&ask.about).copied());
        let same = self.shown.with_untracked(|shown| {
            shown.as_ref().is_some_and(|shown| shown.ask.about == ask.about && (ask.conversation.is_none() || shown.id == id))
        });
        if same {
            let turn = ask.turn;
            self.shown.update(|shown| {
                if let Some(shown) = shown {
                    shown.ask = ask;
                }
            });
            self.focus_turn(turn);
        } else {
            self.expanded.set(false);
            self.show(Shown::new(ask, id));
        }
        self.refresh();
    }

    /// Say `text` in the conversation `ask` names, for the user. A refusal is
    /// shown in the conversation, with what was to be said.
    pub fn say(&self, ask: Ask, text: String) {
        let id = ask.conversation;
        self.open(ask);
        let panel = self.clone();
        self.chats.0.tasks.spawn(async move {
            let id = id.map(|id| id.to_string());
            if let Err(error) = panel.send(id.as_deref(), None, text.clone(), Vec::new()).await {
                panel.shown.update(|shown| {
                    if let Some(shown) = shown {
                        shown.error = Some(format!("{error} This was not sent: {text}"));
                    }
                });
                panel.publish();
            }
        });
    }

    /// Start another conversation about the same thing. No agent starts until
    /// its first message.
    fn start_new(&self) {
        let next = self.shown.with_untracked(|shown| {
            let shown = shown.as_ref().filter(|shown| shown.has_messages())?;
            let mut next = Shown::new(Ask { conversation: None, turn: None, note: None, ..shown.ask.clone() }, Some(Uuid::new_v4()));
            next.page = shown.page.clone().map(|page| Page { chat: None, id: next.id, ..page });
            Some(next)
        });
        if let Some(next) = next {
            self.expanded.set(false);
            self.show(next);
            self.refresh();
        }
    }

    /// Show `page` as it stands: any transcript, wherever it was read from.
    pub fn show_page(&self, ask: Ask, page: Page) {
        let turn = ask.turn;
        self.chats.0.source.hold(ask.about, &page);
        let mut shown = Shown::new(ask, page.id);
        shown.page = Some(page);
        self.show(shown);
        self.focus_turn(turn);
    }

    fn switch_to(&self, id: Uuid) {
        let next = self.shown.with_untracked(|shown| {
            let shown = shown.as_ref()?;
            Some(Shown::new(Ask { conversation: None, turn: None, note: None, ..shown.ask.clone() }, Some(id)))
        });
        if let Some(next) = next {
            self.show(next);
            self.refresh();
        }
    }

    fn show(&self, mut next: Shown) {
        if let Some(id) = next.id {
            self.chats.0.last.borrow_mut().insert(next.ask.about, id);
            next.set_live(self.chats.0.live.with_untracked(|live| live.get(&id).cloned()));
        }
        self.improving.set(false);
        self.improve_notice.set(String::new());
        self.changes.clear();
        self.said.set(None);
        self.shown.set(Some(next));
        self.publish();
    }

    /// Read what is shown again.
    pub(crate) fn refresh(&self) {
        if self.shown.with_untracked(Option::is_none) || !self.reading.start() {
            return;
        }
        let panel = self.clone();
        self.chats.0.tasks.spawn(async move {
            loop {
                let Some((about, id)) = panel.shown.with_untracked(|shown| shown.as_ref().map(|shown| (shown.ask.about, shown.id))) else {
                    panel.reading.running.set(false);
                    panel.reading.again.set(false);
                    return;
                };
                let live: Vec<Live> = panel.chats.0.live.with_untracked(|live| live.values().cloned().collect());
                let result = panel.chats.0.source.page(about, id, live.clone()).await;
                panel.arrived(about, id, &live, result);
                if !panel.reading.more() {
                    return;
                }
            }
        });
    }

    fn arrived(&self, about: About, id: Option<Uuid>, read_with: &[Live], result: Result<Page, String>) {
        let current = self.shown.with_untracked(|shown| shown.as_ref().is_some_and(|shown| shown.ask.about == about && shown.id == id));
        if !current {
            self.reading.again.set(true);
            return;
        }
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                self.shown.update(|shown| {
                    if let Some(shown) = shown {
                        shown.error = Some(error);
                    }
                });
                self.publish();
                return;
            }
        };
        let id = id.or(page.id).unwrap_or_else(Uuid::new_v4);
        let now = self.chats.0.live.with_untracked(|live| live.get(&id).cloned());
        let was_running = read_with.iter().any(|live| live.conversation == id && live.running);
        if was_running && now.as_ref().is_some_and(|live| !live.running) {
            // It ended while this was read: only the next read has its reply.
            self.reading.again.set(true);
        } else if let Some(live) = &now
            && read_with.iter().any(|old| old.conversation == id && old.started_at != live.started_at)
        {
            // So did a reply before a queued message's.
            self.reading.again.set(true);
            return;
        }
        let mut first_turn = None;
        self.shown.update(|shown| {
            let Some(shown) = shown else { return };
            if shown.page.is_none() {
                first_turn = shown.ask.turn;
            }
            shown.error = None;
            shown.id = Some(id);
            // One the lifecycle runs says itself what it is doing.
            let live = now.or_else(|| page.chat.as_ref().and_then(|chat| chat.live.clone()));
            shown.page = Some(page);
            shown.set_live(live);
            let stored = shown.sending.as_ref().and_then(|sending| {
                shown.chat()?.turns.iter().find(|turn| turn.role == TurnRole::User && turn.seq > sending.after).map(|turn| turn.seq)
            });
            if let Some(seq) = stored
                && let Some(sending) = shown.sending.take()
            {
                shown.sent.insert(seq, sending.row.id);
            }
        });
        self.chats.0.last.borrow_mut().insert(about, id);
        self.publish();
        self.focus_turn(first_turn);
        self.tell_seen();
    }

    /// What a running conversation did, when it is the one shown.
    fn take(&self, news: &HashMap<Uuid, Live>) {
        let Some(id) = self.shown.with_untracked(|shown| shown.as_ref()?.id) else { return };
        let Some(live) = news.get(&id) else { return };
        // A queued message's turn follows the one shown: its reply is in the
        // store too, and stays on screen until it is read.
        let next = self
            .shown
            .with_untracked(|shown| shown.as_ref()?.live.as_ref().map(|shown| shown.running && shown.started_at != live.started_at))
            .unwrap_or(false);
        if live.running && !next {
            self.shown.update(|shown| {
                if let Some(shown) = shown {
                    shown.set_live(Some(live.clone()));
                }
            });
            self.publish();
        } else {
            // Its reply is in the store now; the one on screen stays until it is read.
            self.refresh();
        }
    }

    fn handle(&self) -> PanelHandle {
        PanelHandle { chats: Rc::downgrade(&self.chats.0), slot: self.slot }
    }

    /// Give the page the images of the message being written as it changes.
    fn follow_draft(&self) {
        let cargo = self.host.shared("chat.composer.cargo", page::value(json!([])));
        let panel = self.handle();
        let effect = self.chats.0.runtime.effect(move || {
            cargo.get();
            if let Some(panel) = panel.panel() {
                panel.show_pictures();
            }
        });
        *self.drafts.borrow_mut() = Some(effect);
    }

    /// The images of the messages shown and of the one being written.
    fn show_pictures(&self) {
        let mut wanted = std::collections::BTreeSet::new();
        for rows in ["chat.messages", "chat.composer.cargo"] {
            self.host.shared(rows, page::value(json!([]))).signal().with_untracked(|rows| pictures::wanted(&page::args(rows), &mut wanted));
        }
        let panel = self.handle();
        self.pictures.show(&self.host, &self.chats.0.tasks, &wanted, move || {
            if let Some(panel) = panel.panel() {
                panel.publish();
            }
        });
    }

    /// Give the page what is shown.
    fn publish(&self) {
        let closed = self.chats.0.source.closed();
        let (session, messages, writable, active, title) = self.shown.with_untracked(|shown| {
            let Some(shown) = shown else { return (Value::Nil, json!([]), false, String::new(), String::new()) };
            let Some(id) = shown.id else { return (Value::Nil, json!([]), false, String::new(), String::new()) };
            let title = shown.page.as_ref().map_or_else(String::new, |page| page.title.clone());
            let session = match shown.launch() {
                None => json!({ "id": id, "state": "loading" }),
                Some(launch) => {
                    let notice = shown
                        .error
                        .clone()
                        .or_else(|| shown.chat()?.error.clone())
                        .or_else(|| self.pictures.failure())
                        .or_else(|| if shown.chat().is_none() { shown.live.as_ref()?.error.clone() } else { None });
                    let sending = shown.sending.as_ref().and_then(|sending| sending.queued).or_else(|| shown.live.as_ref()?.queued);
                    let queue = page::queue(shown.chat().map_or(&[], |chat| &chat.queue), sending, self.editing.get());
                    page::session(id, &title, &launch, shown.live.as_ref(), notice.as_deref(), queue)
                }
            };
            let messages = page::messages(
                &self.chats.0.source.root(),
                shown.chat(),
                shown.live.as_ref(),
                shown.sending.as_ref().map(|sending| &sending.row),
                |seq| shown.sent.get(&seq).cloned(),
            );
            let writable = closed.is_none() && shown.page.is_some() && shown.chat().is_none_or(|chat| chat.writable);
            (page::value(session), messages, writable, id.to_string(), title)
        });
        let set = |name: &str, value: Value| {
            self.host.shared(name, Value::Nil).set(value);
        };
        set("chat.catalog", page::value(self.chats.0.overview.with_untracked(|overview| page::catalog(&overview.providers))));
        set("chat.session", session);
        set("chat.messages", page::value(messages));
        self.show_pictures();
        set("tod.chat.writable", Value::Bool(writable));
        set("app.cwd", Value::from(""));
        set("tod.chat.title", Value::from(title.as_str()));
        set("tod.chat.active", Value::from(active.as_str()));
    }

    /// Ask the transcript to scroll to message `turn`; it clears the ask when it has.
    fn focus_turn(&self, turn: Option<i64>) {
        let Some(turn) = turn.filter(|turn| *turn >= 1) else { return };
        self.focus_count.set(self.focus_count.get() + 1);
        self.host
            .shared("tod.chat.focus", Value::Nil)
            .set(page::value(json!({ "n": self.focus_count.get(), "row": turn })));
    }

    /// Record that the finished turns were seen: the panel is on screen in the
    /// window in front.
    fn tell_seen(&self) {
        if self.chats.0.source.closed().is_some()
            || !self.chats.0.active.with_untracked(|active| *active)
            || !self.chats.is_on_screen(self.slot)
        {
            return;
        }
        let mut seen = None;
        self.shown.update(|shown| {
            let Some(shown) = shown else { return };
            let (Some(id), Some(page)) = (shown.id, &shown.page) else { return };
            let unread = page.entries.iter().any(|entry| entry.id == id && entry.mark == Some(Mark::Unread));
            let seq = shown.last_seq();
            if unread && !shown.running() && seq > shown.told {
                shown.told = seq;
                seen = Some((id, seq));
            }
        });
        let Some((id, seq)) = seen else { return };
        let panel = self.clone();
        self.chats.0.tasks.spawn(async move {
            if let Err(error) = panel.chats.0.source.seen(id, seq).await {
                panel.chats.0.problem.set(error);
            }
        });
    }

    fn pick(&self, launch: Option<AgentLaunchOptions>) {
        self.shown.update(|shown| {
            if let Some(shown) = shown {
                shown.pick = Some(launch);
            }
        });
        self.publish();
    }

    /// Record the lesson in the box under the title, about the conversation's
    /// item, with the conversation and the message it was written at.
    fn save_lesson(&self) {
        let Some(improve) = self.chats.0.improve.borrow().clone() else {
            self.improve_notice.set("Recording lessons is not available here.".into());
            return;
        };
        let words = self.improve_text.get();
        if words.trim().is_empty() {
            self.improve_notice.set("Write what should be different first.".into());
            return;
        }
        let Some((node, id, turn, excerpt)) = self.shown.with_untracked(|shown| {
            let shown = shown.as_ref()?;
            let turns = shown.chat().map_or(&[][..], |chat| &chat.turns);
            let excerpt = turns.iter().rev().find(|turn| turn.role == TurnRole::Agent).map(|turn| turn.body.clone());
            Some((shown.ask.about.node.to_string(), shown.id?, turns.len(), excerpt.unwrap_or_default()))
        }) else {
            return;
        };
        let pending = improve(crate::collection::improve::Capture {
            item: node.clone(),
            text: words,
            surface: "chat".into(),
            key: node,
            session: id.to_string(),
            turn: Some(turn as i64),
            excerpt: excerpt.chars().take(400).collect(),
        });
        self.improve_notice.set("Recording the lesson…".into());
        let panel = self.clone();
        self.chats.0.tasks.spawn(async move {
            match pending.await {
                Ok(_) => {
                    panel.improve_text.set(String::new());
                    panel.improving.set(false);
                    panel.improve_notice.set("Lesson recorded. Find it under Lessons, with this message as its evidence.".into());
                }
                Err(error) => {
                    panel.improve_notice.set(error);
                }
            }
        });
    }
}

/// What the page's calls hold of their panel.
#[derive(Clone)]
struct PanelHandle {
    chats: std::rc::Weak<Inner>,
    slot: SlotId,
}

impl PanelHandle {
    fn panel(&self) -> Option<Panel> {
        self.chats.upgrade()?.panels.borrow().get(&self.slot).cloned()
    }

    /// Keep the message `item` from being sent while it is edited here.
    fn hold_edit(&self, conversation: Uuid, item: Uuid) {
        let (Some(panel), handle) = (self.panel(), self.clone()) else { return };
        panel.chats.0.tasks.spawn(async move {
            loop {
                let Some(wait) = handle.panel().map(|panel| panel.chats.0.source.after(tod_core::chat::host::EDIT_HOLD / 3)) else { return };
                let waited = wait.await;
                let Some(panel) = handle.panel().filter(|panel| panel.editing.get() == Some(item)) else { return };
                let held = match waited {
                    Ok(()) => panel.chats.0.source.queue(conversation, QueueOp::Edit { item, by: panel.editor }).await,
                    Err(error) => Err(error),
                };
                if panel.editing.get() == Some(item) && panel.queue_result(held).is_err() {
                    return;
                }
            }
        });
    }
}

/// What the panel's own parts read of the open conversation.
#[derive(Clone, PartialEq)]
struct Head {
    title: String,
    question: Option<String>,
    note: Option<String>,
    closed: Option<String>,
    foreign: bool,
}

impl Panel {
    /// `read` of the open conversation; it follows it.
    fn head(&self) -> Option<Head> {
        self.shown.with(|shown| {
            let shown = shown.as_ref()?;
            let page = shown.page.as_ref();
            Some(Head {
                title: page.map_or_else(String::new, |page| page.title.clone()),
                question: page.and_then(|page| page.question.clone()),
                note: shown.ask.note.clone(),
                closed: self.chats.0.source.closed(),
                foreign: shown.chat().is_some_and(|chat| !chat.writable),
            })
        })
    }

    pub fn view(&self) -> View {
        if let Some(error) = &self.broken {
            return text(format!("The conversation could not be shown. {error}")).p(12.).text_wrap(true).selectable(true);
        }
        let (visible, empty, open) = (self.shown.clone(), self.shown.clone(), self.clone());
        let read = self.clone();
        let (problem, root) = (self.chats.0.problem.clone(), self.root.clone());
        let shown_when = |shown: bool| if shown { Styles::new() } else { Styles::new().hidden() };
        let chat = column()
            .id(self.id("chat-slot"))
            .on_mount(move |node| {
                root.replace(Some(node));
            })
            .w_full()
            .min_w(0.)
            .h_full()
            .gap(6.)
            .rounded(7.)
            .bg(zgx::theme::tok::SURFACE_BASE)
            .reactive_style(move || shown_when(visible.with(Option::is_some)))
            .child(switch_or_none(move || read.head(), move |head, _| head.map(|head| open.header(head))))
            .child(switch_or_none(
                move || problem.get(),
                |problem, _| (!problem.is_empty()).then(|| text(problem).px(10.).text_size(12.).text_wrap(true).selectable(true)),
            ))
            .child(overlay().w_full().grow().min_h(0.).child(self.host.view()));
        // Until a conversation is opened the slot says how to start one.
        let view = overlay()
            .w_full()
            .h_full()
            .child(
                column()
                    .id(self.id("chat-empty"))
                    .w_full()
                    .h_full()
                    .p(16.)
                    .gap(6.)
                    .items_center()
                    .justify_center()
                    .reactive_style(move || shown_when(empty.with(Option::is_none)))
                    .child(text("No conversation open").text_size(20.).font_weight(600))
                    .child(
                        text(if self.chats.0.source.closed().is_some() {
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
            .child(chat);
        let chats = self.chats.clone();
        component(move |cx| {
            // (Kept once found: a smoke check puts a stand-in here.)
            let mut platform = chats.0.platform.borrow_mut();
            if platform.is_none() {
                *platform = cx.try_service::<PlatformService>();
            }
            view
        })
    }

    /// `name`, for this slot's own part.
    pub(crate) fn id(&self, name: &str) -> String {
        format!("{name}-{}", self.slot)
    }

    /// The slot's title bar (`ChatIcon`, `Window`): the conversation's name,
    /// then the item's conversations, a new one, and close.
    pub fn title_view(&self) -> View {
        let (read, panel) = (self.clone(), self.clone());
        switch(
            move || read.head().map(|head| head.closed.is_some()),
            move |closed, _| {
                let Some(closed) = closed else {
                    return text("Conversation").text_size(13.).text_color(zgx::theme::tok::TEXT_SECONDARY);
                };
                let shown = panel.shown.clone();
                let title = move || {
                    shown.with(|shown| {
                        let Some(shown) = shown else { return String::new() };
                        let title = shown.page.as_ref().map_or("", |page| page.title.as_str());
                        match (shown.has_messages(), shown.ask.about.request) {
                            (true, Some(_)) => format!("Discuss · {title}"),
                            (true, None) => title.to_string(),
                            (false, _) => "New conversation".into(),
                        }
                    })
                };
                let ids = panel.clone();
                let icon_button = Rc::new(move |id: &str, icon: &'static str, label: &str, open: Option<Signal<bool>>, click: Box<dyn Fn()>| {
                    let control = button()
                        .id(ids.id(id))
                        .accessible_label(label.to_string())
                        .w(24.)
                        .h(24.)
                        .rounded(5.)
                        .items_center()
                        .justify_center()
                        .bg(rgba(0))
                        .hover(|style| style.bg(zgx::theme::tok::HOVER))
                        .text_color(zgx::theme::tok::TEXT_SECONDARY)
                        .child(crate::icons::icon(icon, 14.));
                    let control = match open {
                        Some(open) => control.expanded_when(move || open.get()),
                        None => control,
                    };
                    // Last: it wraps the button, and a wrapper takes no click.
                    control.on_click(move || click()).tooltip(zgx::compose::Tooltip::from(label.to_string()))
                });
                let terminal_button = icon_button.clone();
                let (toggle, expanded) = (panel.expanded.clone(), panel.expanded.clone());
                let (create, close) = (panel.clone(), panel.clone());
                let (started, terminal) = (panel.shown.clone(), panel.clone());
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
                        icon_button(
                            "chat-sessions",
                            "clock-circle",
                            "This item's conversations",
                            Some(expanded),
                            Box::new(move || {
                                toggle.update(|value| *value = !*value);
                            }),
                        ),
                    )
                    .children(panel.chats.0.improve.borrow().is_some().then(|| {
                        let improving = panel.improving.clone();
                        let click = move || {
                            improving.update(|value| *value = !*value);
                        };
                        icon_button("chat-improve", "lightbulb-minimalistic", "Improve this", None, Box::new(click))
                    }))
                    .child(switch_or_none(
                        move || started.with(|shown| shown.as_ref().is_some_and(Shown::has_messages)),
                        move |started, _| {
                            let panel = terminal.clone();
                            started.then(|| terminal_button("chat-terminal", "terminal", "Continue in a terminal", None, Box::new(move || panel.continue_in_terminal())))
                        },
                    ))
                    .children((!closed).then(|| {
                        icon_button("chat-new", "chat-add", "New conversation", None, Box::new(move || create.start_new()))
                    }))
                    .child(icon_button("chat-close", "close", "Close", None, Box::new(move || {
                        close.shown.set(None);
                        close.publish();
                    })))
            },
        )
    }

    /// Under the title: what the conversation is about, what it runs on, its
    /// notes, and the item's conversations when asked for. One with nothing
    /// said yet says what the agent can do (`Conversation`'s empty state).
    fn header(&self, head: Head) -> View {
        let quiet = |words: String| text(words).text_size(12.).text_wrap(true).selectable(true).text_color(zgx::theme::tok::TEXT_SECONDARY);
        let (expanded, list) = (self.expanded.clone(), self.clone());
        let empty = self.shown.clone();
        let heading = head.title.clone();
        let fixed = head.foreign || head.closed.is_some();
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
                        crate::links::text(head.title)
                            .min_w(0.)
                            .text_size(12.)
                            .text_color(zgx::theme::tok::ACCENT)
                            .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                    ),
            )
            .children(head.question.map(quiet))
            .children(head.note.map(quiet))
            .children(head.foreign.then(|| quiet("A session the task's own runner works in. It can be read here, not continued.".into())))
            .children((!head.foreign && head.closed.is_none()).then(|| self.picker()))
            .children(head.closed.map(quiet))
            .child(self.neighbours())
            .child(switch_or_none(move || expanded.get(), move |expanded, _| expanded.then(|| list.session_list())))
            .child(self.opening_view())
            .child(self.change_list(fixed))
            .child(self.improve_block())
            .child(switch_or_none(
                move || empty.with(|shown| shown.as_ref().is_some_and(|shown| shown.page.is_some() && !shown.has_messages())),
                move |empty, _| {
                    empty.then(|| {
                        column()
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

    /// Says when other conversations about this item are working: they share
    /// its files. Nothing is held back for it.
    fn neighbours(&self) -> View {
        let (shown, live) = (self.shown.clone(), self.chats.0.live.clone());
        switch_or_none(
            move || {
                let (node, id) = shown.with(|shown| shown.as_ref().map(|shown| (shown.ask.about.node, shown.id))).unzip();
                live.with(|live| {
                    live.values()
                        .filter(|live| live.running && live.focus.node_id() == node && Some(live.conversation) != id.flatten())
                        .count()
                })
            },
            |others, _| {
                let words = match others {
                    0 => return None,
                    1 => "Another conversation is working on this item, in the same files.".to_string(),
                    n => format!("{n} other conversations are working on this item, in the same files."),
                };
                Some(text(words).text_size(12.).text_wrap(true).text_color(zgx::theme::tok::TEXT_SECONDARY))
            },
        )
    }

    /// Improve this: a short lesson editor under the title, that keeps the
    /// words and the message they were written at.
    fn improve_block(&self) -> View {
        let open = self.improving.clone();
        let notice = self.improve_notice.clone();
        let panel = self.clone();
        let editor = switch_or_none(
            move || open.get(),
            move |open, _| open.then(|| panel.improve_editor()),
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

    fn improve_editor(&self) -> View {
        let save = self.clone();
        let cancel = self.clone();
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
                            .on_click(move || save.save_lesson()),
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

    /// The item's conversations, each with its bubble. The viewport stays
    /// while the list is open, so a turn landing leaves it where it was.
    fn session_list(&self) -> View {
        let (read, live, panel) = (self.shown.clone(), self.chats.0.live.clone(), self.clone());
        let rows = move || {
            let entries = read.with(|shown| {
                let Some(shown) = shown else { return Vec::new() };
                let entries = shown.page.as_ref().map_or(&[][..], |page| &page.entries);
                entries.iter().map(|entry| (entry.id, entry.title.clone(), entry.mark, Some(entry.id) == shown.id)).collect::<Vec<_>>()
            });
            live.with(|live| {
                entries
                    .into_iter()
                    .map(|(id, title, mark, selected)| {
                        // What it does now, else what is unread of it.
                        let now = live.get(&id).and_then(Mark::of_live);
                        (id, (title, now.or(mark.filter(|mark| *mark == Mark::Unread)), selected))
                    })
                    .collect()
            })
        };
        let none = {
            let shown = self.shown.clone();
            switch_or_none(
                move || shown.with(|shown| shown.as_ref().and_then(|shown| shown.page.as_ref()).is_some_and(|page| page.entries.is_empty())),
                |none, _| none.then(|| text("No conversations about this yet.").text_size(12.)),
            )
        };
        crate::list::scrolled(self.scroll.clone()).id(self.id("chat-history")).max_h(160.).child(
            column().w_full().child(none).child(
                crate::list::rows(&self.chats.0.runtime, rows, move |id, (title, mark, selected): (String, Option<Mark>, bool)| {
                    let panel = panel.clone();
                    button()
                        .id(format!("chat-session-{id}"))
                        .accessible_label(match mark {
                            Some(mark) => format!("{title}. {}", mark.label()),
                            None => title.clone(),
                        })
                        .w_full()
                        .h(28.)
                        .px(8.)
                        .gap(6.)
                        .items_center()
                        .rounded(5.)
                        .bg(rgba(0))
                        .hover(|style| style.bg(zgx::theme::tok::HOVER))
                        .child(div().w(14.).shrink_0().children(mark.map(|mark| bubble(mark, 13.))))
                        .child(
                            crate::links::text(title)
                                .grow()
                                .min_w(0.)
                                .text_size(12.)
                                .font_weight(if selected { 600 } else { 400 })
                                .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                        )
                        .on_click(move || {
                            if !selected {
                                panel.switch_to(id);
                            }
                        })
                })
                .flex_col()
                .w_full()
                .gap(1.),
            ),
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
