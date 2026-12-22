//! Runs chats: any number at once, each on a thread of its own while its
//! agent takes a turn. The daemon owns the one host of a data root, so a chat
//! goes on with every window closed.
//!
//! One conversation takes one message at a time: those sent while its agent
//! replies are queued in the store and go one by one as each reply ends, also
//! after a restart. A reply that fails or is stopped holds the queue, so
//! nothing is sent on top of a problem, until the user sends something there.
//!
//! Nothing is started for a chat until a message is sent to it, and then only
//! the provider that message runs on.

use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};
use tod_agent::agent_launch::platform_storage;
use tod_agent::{RunId, SharedAgent};
use tod_store::chats::{self, Live, Op, QueueOp, Queued, Send};
use tod_store::conversation::{ConversationRepo, ProtocolKind, TurnAttachment};
use tod_store::decisions::DecisionRepo;
use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use uuid::Uuid;

use crate::conversation::{
    AgentAccess, ConversationConfig, ConversationDriver, ConversationEvent, ConversationService, RunNotice,
    SharedAgentAccess,
};

/// How often a turn in flight is looked at.
const TICK: Duration = Duration::from_millis(120);
/// What the transcript says of a turn the host was stopped in the middle of.
const INTERRUPTED: &str = "Interrupted: tod's background service stopped before the agent replied. Send again to go on.";
const STOPPED: &str = "Stopped";
const CUT_IN: &str = "Stopped to send your next message";
/// How long an editor keeps a queued message from being sent, unless it asks
/// again: an app that went away never blocks the queue for good.
pub const EDIT_HOLD: Duration = Duration::from_secs(30);
/// How long a message waits for the conversation it queues in to be saved.
const SAVE_PATIENCE: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct ChatHost {
    inner: Arc<Inner>,
}

struct Inner {
    store: Arc<FleetStore>,
    agent: SharedAgent,
    config: Box<dyn Fn() -> Result<ConversationConfig, String> + std::marker::Send + Sync>,
    chats: Mutex<HashMap<Uuid, Hosted>>,
    listeners: Mutex<Vec<mpsc::Sender<Live>>>,
    draining: AtomicBool,
    /// Held while deciding what a conversation sends next, so a message is
    /// queued or sent, never neither. Taken before `chats`.
    order: Mutex<()>,
    /// Queued messages being edited: by whom, and until when.
    edits: Mutex<HashMap<Uuid, (Uuid, Instant)>>,
    /// Conversations whose queue waits for an edit to end.
    waiting: Mutex<HashSet<Uuid>>,
}

struct Hosted {
    live: Live,
    /// Kept between turns; away on the turn's thread while one runs.
    driver: Option<ConversationDriver>,
    stop: Option<&'static str>,
    /// The queue waits for the user: the last turn failed or was stopped.
    held: bool,
    /// The reply is being stopped to send a queued message, not to end there.
    cut_in: bool,
}

impl Hosted {
    fn new(live: Live) -> Self {
        Self { live, driver: None, stop: None, held: false, cut_in: false }
    }
}

impl ChatHost {
    /// `config` is read for each new conversation, so settings and docs are
    /// the current ones.
    pub fn new(
        store: Arc<FleetStore>,
        agent: SharedAgent,
        config: impl Fn() -> Result<ConversationConfig, String> + std::marker::Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                agent,
                config: Box::new(config),
                chats: Default::default(),
                listeners: Default::default(),
                draining: AtomicBool::new(false),
                order: Default::default(),
                edits: Default::default(),
                waiting: Default::default(),
            }),
        }
    }

    /// Before any chat runs: say so in every chat the last host left waiting.
    pub fn recover(&self) -> Result<()> {
        self.inner.write(Op::CloseInterrupted { body: INTERRUPTED.into() }).map(drop)
    }

    /// After [`Self::recover`]: go on with the messages the last host left
    /// queued. A conversation whose reply was cut off waits for the user.
    pub fn resume_queues(&self) -> Result<()> {
        let left = self.inner.store.read(|conn| {
            let mut left = Vec::new();
            for id in chats::queued_conversations(conn)? {
                if let Some(row) = ConversationRepo::new(conn).get(id)? {
                    left.push((id, row.focus, chats::ended_badly(conn, id)?));
                }
            }
            Ok(left)
        })?;
        for (id, focus, held) in left {
            self.inner.chats().entry(id).or_insert_with(|| Hosted { held, ..Hosted::new(idle(id, focus)) });
            self.inner.advance(id);
        }
        Ok(())
    }

    /// Send a message and return at once; the turn's progress is the
    /// conversation's [`Live`]. While the agent is still replying in this same
    /// conversation the message is queued instead (`true`).
    pub fn send(&self, send: Send) -> Result<bool> {
        if self.inner.draining.load(Ordering::SeqCst) {
            bail!("tod's background service is restarting; send again in a moment");
        }
        if send.text.trim().is_empty() && send.attachments.is_empty() {
            bail!("nothing to send");
        }
        self.inner.kept(&send.attachments)?;
        let _order = self.inner.order();
        if self.inner.running(send.conversation) {
            self.inner.enqueue(send)?;
            return Ok(true);
        }
        self.inner.begin(send, None)?;
        Ok(false)
    }

    /// Change what is queued in `conversation`.
    pub fn queue(&self, conversation: Uuid, op: QueueOp) -> Result<()> {
        let inner = &self.inner;
        {
            let _order = inner.order();
            let queue = inner.store.read(|conn| chats::queue(conn, conversation))?;
            let (QueueOp::SendNow { item }
            | QueueOp::Move { item, .. }
            | QueueOp::Remove { item }
            | QueueOp::Edit { item, .. }
            | QueueOp::Save { item, .. }
            | QueueOp::Release { item, .. }) = op;
            let sending = inner.chats().get(&conversation).and_then(|chat| chat.live.queued);
            if sending == Some(item) || !queue.iter().any(|queued| queued.id == item) {
                bail!("that message is no longer queued");
            }
            let to_place = |place: usize| {
                let mut ids: Vec<Uuid> = queue.iter().map(|queued| queued.id).filter(|id| *id != item).collect();
                ids.insert(place.min(ids.len()), item);
                inner.write(Op::OrderQueue { ids })
            };
            match op {
                QueueOp::SendNow { .. } => {
                    if inner.draining.load(Ordering::SeqCst) {
                        bail!("tod's background service is restarting; send again in a moment");
                    }
                    if inner.edited(item).is_some() {
                        bail!("that message is being edited");
                    }
                    to_place(0)?;
                    let running = {
                        let mut chats = inner.chats();
                        let chat = chats
                            .entry(conversation)
                            .or_insert_with(|| Hosted::new(idle(conversation, queue[0].send.focus)));
                        chat.held = false;
                        chat.cut_in = chat.live.running;
                        chat.live.running
                    };
                    if running {
                        inner.stop(conversation, CUT_IN)?;
                    }
                }
                QueueOp::Move { to, .. } => {
                    to_place(to.saturating_sub(1))?;
                }
                QueueOp::Remove { .. } => {
                    inner.write(Op::Unqueue { id: item })?;
                    inner.edits().remove(&item);
                }
                QueueOp::Edit { by, .. } => {
                    if inner.edited(item).is_some_and(|other| other != by) {
                        bail!("that message is being edited in another panel");
                    }
                    inner.edits().insert(item, (by, Instant::now() + EDIT_HOLD));
                }
                QueueOp::Save { by, text, attachments, .. } => {
                    if inner.edited(item).is_some_and(|other| other != by) {
                        bail!("that message is being edited in another panel");
                    }
                    if text.trim().is_empty() && attachments.is_empty() {
                        bail!("an empty message cannot be queued; remove it instead");
                    }
                    inner.kept(&attachments)?;
                    inner.write(Op::Requeue { id: item, text, attachments })?;
                    inner.edits().remove(&item);
                }
                QueueOp::Release { by, .. } => {
                    if inner.edited(item) == Some(by) {
                        inner.edits().remove(&item);
                    }
                }
            }
        }
        // It may have been this message the queue waited for.
        inner.advance(conversation);
        Ok(())
    }

    /// Let go of the conversation's agent session, so a terminal can go on
    /// with it. The next message here resumes it by its recorded id.
    pub fn release(&self, conversation: Uuid) -> Result<()> {
        let inner = &self.inner;
        let _order = inner.order();
        if inner.running(conversation) {
            bail!("the agent is still replying in this conversation; stop it first");
        }
        // (The last turn here may have only just let go of its lease.)
        inner.store.flush_on_quit().context("save what the last reply left")?;
        let runs = inner.store.read(|conn| {
            let row = ConversationRepo::new(conn).get(conversation)?.context("nothing has been said in this conversation yet")?;
            super::runner_is_replying(conn, &row, now_ms())
        })?;
        if runs {
            bail!("the task's runner is working in this conversation; pause or stop it first");
        }
        crate::conversation::handoff::release_session(&mut SharedAgentAccess(&inner.agent), conversation);
        Ok(())
    }

    /// Stop the turn in flight. What is queued waits.
    pub fn cancel(&self, conversation: Uuid) -> Result<()> {
        if let Some(chat) = self.inner.chats().get_mut(&conversation) {
            chat.cut_in = false;
        }
        self.inner.stop(conversation, STOPPED)
    }

    /// Answer the permission request `run` waits on with the option `option`.
    pub fn respond(&self, conversation: Uuid, run: RunId, option: &str) -> Result<()> {
        {
            let chats = self.inner.chats();
            let asked = chats.get(&conversation).and_then(|chat| chat.live.permission.as_ref());
            if asked.is_none_or(|request| request.run != run) {
                bail!("the agent is no longer waiting for this permission");
            }
        }
        SharedAgentAccess(&self.inner.agent).with(|agent| agent.respond_to_permission(run, option))?;
        self.inner.update(conversation, |live| live.permission = None);
        Ok(())
    }

    /// Every chat this host has run, as it is now.
    pub fn snapshot(&self) -> Vec<Live> {
        self.inner.chats().values().map(|chat| chat.live.clone()).collect()
    }

    /// Every chat as it is now, then each change.
    pub fn subscribe(&self) -> mpsc::Receiver<Live> {
        let (tx, rx) = mpsc::channel();
        // Held across both, so no change falls between them.
        let chats = self.inner.chats();
        for chat in chats.values() {
            let _ = tx.send(chat.live.clone());
        }
        self.inner.listeners.lock().unwrap_or_else(|e| e.into_inner()).push(tx);
        rx
    }

    /// Whether a reply is running or a queued message is about to go.
    pub fn has_work(&self) -> bool {
        self.has_running() || !self.inner.waiting().is_empty()
    }

    pub fn has_running(&self) -> bool {
        self.inner.chats().values().any(|chat| chat.live.running)
    }

    /// Take no more messages, give the turns in flight `patience` to end, then
    /// stop them, each saying so in its transcript.
    pub fn drain(&self, patience: Duration) {
        self.inner.draining.store(true, Ordering::SeqCst);
        if self.wait_idle(patience) {
            return;
        }
        for chat in self.snapshot().into_iter().filter(|chat| chat.running) {
            if let Err(error) = self.inner.stop(chat.conversation, INTERRUPTED) {
                tracing::error!(conversation = %chat.conversation, "stopping a chat to shut down failed: {error:#}");
            }
        }
        if !self.wait_idle(Duration::from_secs(5)) {
            tracing::error!("a chat did not stop in time; its transcript says so at the next start");
        }
    }

    #[cfg(test)]
    pub(super) fn inner_draining_for_test(&self) {
        self.inner.draining.store(true, Ordering::SeqCst);
    }

    pub fn wait_idle(&self, patience: Duration) -> bool {
        let until = Instant::now() + patience;
        while self.has_running() {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }
}

impl Inner {
    fn chats(&self) -> MutexGuard<'_, HashMap<Uuid, Hosted>> {
        self.chats.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn order(&self) -> MutexGuard<'_, ()> {
        self.order.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn edits(&self) -> MutexGuard<'_, HashMap<Uuid, (Uuid, Instant)>> {
        self.edits.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Who is editing the queued message `item`.
    fn edited(&self, item: Uuid) -> Option<Uuid> {
        self.edits().get(&item).filter(|(_, until)| *until > Instant::now()).map(|(by, _)| *by)
    }

    /// Whether every image a message carries is still there to send.
    fn kept(&self, attachments: &[TurnAttachment]) -> Result<()> {
        for attachment in attachments {
            let path = attachment.path(self.store.paths().root());
            std::fs::metadata(&path).with_context(|| format!("an attached image is gone ({})", path.display()))?;
        }
        Ok(())
    }
    fn running(&self, id: Uuid) -> bool {
        self.chats().get(&id).is_some_and(|chat| chat.live.running)
    }

    /// Start a turn. The caller holds `order`; `queued` is the queued message
    /// it is for.
    fn begin(self: &Arc<Self>, send: Send, queued: Option<Uuid>) -> Result<()> {
        // (The last turn here may have only just let go of its lease.)
        self.store.flush_on_quit().context("save what the last reply left")?;
        let (existing, open, runs) = self.store.read(|conn| {
            let row = ConversationRepo::new(conn).get(send.conversation)?;
            let (open, runs) = match &row {
                Some(row) => (super::takes_messages(conn, row)?, !super::writable(row.protocol) && super::runner_is_replying(conn, row, now_ms())?),
                None => (true, false),
            };
            Ok((row, open, runs))
        })?;
        if let Some(row) = existing.as_ref().filter(|_| !open) {
            bail!("this is a {} session, which only the task's runner continues", row.protocol.as_str().replace('_', " "));
        }
        if runs {
            bail!("the task's runner is still working in this conversation. Send it again once it has finished");
        }
        let focus = existing.as_ref().map_or(send.focus, |row| row.focus);
        let driver = {
            let mut chats = self.chats();
            let hosted = chats.entry(send.conversation).or_insert_with(|| Hosted::new(idle(send.conversation, focus)));
            if hosted.live.running {
                bail!("the agent is still replying in this conversation");
            }
            (hosted.stop, hosted.held, hosted.cut_in) = (None, false, false);
            hosted.live = Live {
                running: true,
                started_at: now_ms(),
                activity: Some("Starting the agent…".into()),
                launch: send.launch.clone(),
                queued,
                ..idle(send.conversation, focus)
            };
            self.publish(&hosted.live);
            hosted.driver.take()
        };
        let id = send.conversation;
        let turn = Turn { inner: self.clone(), id, done: false };
        let spawned = std::thread::Builder::new()
            .name(format!("chat-{}", &id.simple().to_string()[..8]))
            .spawn(move || turn.run(send, existing.is_some(), driver));
        if let Err(error) = spawned {
            self.finish(id, None, Some(format!("could not start the turn: {error}")), true);
            return Err(error).context("starting the turn");
        }
        Ok(())
    }

    /// Queue a message in a conversation that is replying. The caller holds
    /// `order`.
    fn enqueue(&self, send: Send) -> Result<()> {
        let id = send.conversation;
        // A new conversation's first turn saves it as it starts.
        let until = Instant::now() + SAVE_PATIENCE;
        while self.store.read(|conn| ConversationRepo::new(conn).get(id))?.is_none() {
            if !self.running(id) || Instant::now() >= until {
                bail!("the conversation has not started yet; send again in a moment");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.write(Op::Enqueue { id: Uuid::new_v4(), send, at: now_ms() }).map(drop)
    }

    /// Send the conversation's next queued message, when nothing keeps it.
    fn advance(self: &Arc<Self>, id: Uuid) {
        if let Err(error) = self.try_advance(id) {
            tracing::error!(conversation = %id, "sending the next queued message failed: {error:#}");
            if let Some(chat) = self.chats().get_mut(&id) {
                chat.held = true;
            }
            self.update(id, |live| live.error = Some(format!("The next queued message was not sent: {error:#}")));
        }
    }

    fn try_advance(self: &Arc<Self>, id: Uuid) -> Result<()> {
        let _order = self.order();
        if self.draining.load(Ordering::SeqCst)
            || self.chats().get(&id).is_some_and(|chat| chat.live.running || chat.held)
        {
            return Ok(());
        }
        let Some(Queued { id: item, send, .. }) = self.store.read(|conn| chats::queue(conn, id))?.into_iter().next() else {
            return Ok(());
        };
        if self.edited(item).is_some() {
            return self.wait_for_edit(id, item);
        }
        self.begin(send, Some(item))
    }

    /// Go on once `item` is no longer being edited, also when its editor went
    /// away without saying so.
    fn wait_for_edit(self: &Arc<Self>, id: Uuid, item: Uuid) -> Result<()> {
        if !self.waiting().insert(id) {
            return Ok(());
        }
        let inner = self.clone();
        let spawned = std::thread::Builder::new().name("chat-queue-wait".into()).spawn(move || {
            while inner.edited(item).is_some() && !inner.draining.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(250));
            }
            inner.waiting().remove(&id);
            inner.advance(id);
        });
        if let Err(error) = spawned {
            self.waiting().remove(&id);
            return Err(error).context("waiting for the edit to end");
        }
        Ok(())
    }

    fn waiting(&self) -> MutexGuard<'_, HashSet<Uuid>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self, op: Op) -> Result<serde_json::Value> {
        Ok(self.store.interview(ACTOR_USER, InterviewCommand::Chats(op))?)
    }

    fn publish(&self, live: &Live) {
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|listener| listener.send(live.clone()).is_ok());
    }

    fn update(&self, id: Uuid, change: impl FnOnce(&mut Live)) {
        let mut chats = self.chats();
        let Some(chat) = chats.get_mut(&id) else { return };
        let before = chat.live.clone();
        change(&mut chat.live);
        if chat.live != before {
            self.publish(&chat.live);
        }
    }

    fn stop(&self, id: Uuid, why: &'static str) -> Result<()> {
        {
            let mut chats = self.chats();
            let chat = chats.get_mut(&id).filter(|chat| chat.live.running).context("no reply is running in this conversation")?;
            chat.stop.get_or_insert(why);
        }
        self.update(id, |live| live.activity = Some("Stopping…".into()));
        Ok(())
    }

    fn stop_asked(&self, id: Uuid) -> Option<&'static str> {
        self.chats().get_mut(&id).and_then(|chat| chat.stop.take())
    }

    /// `failed`: the queue waits for the user, unless the turn was stopped to
    /// send the next message.
    fn finish(&self, id: Uuid, driver: Option<ConversationDriver>, error: Option<String>, failed: bool) {
        let mut chats = self.chats();
        let Some(chat) = chats.get_mut(&id) else { return };
        chat.driver = driver;
        chat.stop = None;
        chat.held = failed && !std::mem::take(&mut chat.cut_in);
        chat.live = Live { error, launch: chat.live.launch.clone(), ..idle(id, chat.live.focus) };
        self.publish(&chat.live);
    }
}

/// One turn on its own thread. Dropped before it finished (a panic), the
/// conversation is left idle with an error rather than running for ever.
struct Turn {
    inner: Arc<Inner>,
    id: Uuid,
    done: bool,
}

impl Drop for Turn {
    fn drop(&mut self) {
        if !self.done {
            tracing::error!(conversation = %self.id, "a chat's turn ended unexpectedly");
            self.inner.finish(self.id, None, Some("The turn ended unexpectedly inside tod. See the daemon's log.".into()), true);
        }
    }
}

impl Turn {
    fn run(mut self, send: Send, exists: bool, driver: Option<ConversationDriver>) {
        let (mut problem, mut failed) = (None, false);
        let driver = match driver.map_or_else(|| self.driver(&send, exists), Ok) {
            Ok(mut driver) => {
                if let Err(error) = self.turn(&send, &mut driver, &mut problem) {
                    problem = Some(format!("{error:#}"));
                    failed = true;
                }
                problem = problem.or(driver.status().last_error);
                Some(driver)
            }
            Err(error) => {
                problem = Some(format!("{error:#}"));
                failed = true;
                None
            }
        };
        if let Some(problem) = &problem {
            tracing::warn!(conversation = %self.id, "a chat's turn failed: {problem}");
        }
        failed = failed
            || self.inner.store.read(|conn| chats::ended_badly(conn, self.id)).unwrap_or_else(|error| {
                problem.get_or_insert(format!("{error:#}"));
                true
            });
        self.done = true;
        self.inner.finish(self.id, driver, problem, failed);
        self.inner.advance(self.id);
    }

    fn driver(&self, send: &Send, exists: bool) -> Result<ConversationDriver> {
        let store = &self.inner.store;
        let config = (self.inner.config)().map_err(anyhow::Error::msg)?;
        let driver = if exists {
            ConversationDriver::open(config, store, self.id)?
        } else {
            ConversationDriver::new(config, send.focus, ProtocolKind::Outline).with_new_id(self.id)
        };
        // The session that read a request was opened with it.
        let read_it = driver.protocol().kind() == ProtocolKind::Triage;
        let about = store.read(|conn| {
            if read_it {
                return Ok(None);
            }
            let request = chats::state(conn, self.id)?.and_then(|state| state.request).or(send.request);
            let Some(decision) = request.map(|id| DecisionRepo::new(conn).get(id)).transpose()?.flatten() else {
                return Ok(None);
            };
            Ok(Some(format!(
                "# The request this conversation is about\n\nHelp the user understand this request and compare what each option leads to. They record their answer in tod themselves: keep the discussion advisory, and change nothing unless they ask you to.\n\n{}",
                crate::conversation::triage::render_discussion(conn, &decision)?
            )))
        })?;
        Ok(match about {
            Some(about) => driver.with_about(about),
            None => driver,
        })
    }

    fn turn(&self, send: &Send, driver: &mut ConversationDriver, problem: &mut Option<String>) -> Result<()> {
        let (inner, id) = (&self.inner, self.id);
        let mut agent = SharedAgentAccess(&inner.agent);
        driver.set_chosen_launch(send.launch.clone());
        driver.ensure_saved(&inner.store)?;
        let queued = inner.chats().get(&id).and_then(|chat| chat.live.queued);
        inner.write(Op::Sent { conversation: id, queued: queued.is_some(), launch: send.launch.clone(), request: send.request })?;
        driver.send_with_attachments(&inner.store, &mut agent, &send.text, send.attachments.clone())?;
        // Only now is it in the transcript: until here a failure leaves it queued.
        if let Some(item) = queued {
            inner.write(Op::Unqueue { id: item })?;
        }
        loop {
            if let Some(why) = inner.stop_asked(id) {
                driver.cancel_saying(&inner.store, &mut agent, why)?;
            }
            let status = driver.status();
            if !status.running {
                break;
            }
            inner.update(id, |live| {
                // A stop just asked for keeps saying so until it is done.
                if live.activity.as_deref() != Some("Stopping…") {
                    live.activity = status.activity;
                }
                live.parts = status.parts;
                live.permission = status.permission;
                live.launch = status.launch.or(live.launch.take());
            });
            std::thread::sleep(TICK);
            for event in ConversationService::poll_driver(driver, &inner.store, &mut agent) {
                match event {
                    ConversationEvent::Notice(RunNotice::Error(text)) => {
                        tracing::error!(conversation = %id, "{text}");
                        *problem = Some(text);
                    }
                    ConversationEvent::Notice(RunNotice::Warning(text)) => {
                        tracing::warn!(conversation = %id, "{text}");
                        problem.get_or_insert(text);
                    }
                    _ => {}
                }
            }
        }
        self.remember_models(driver, &mut agent)
    }

    /// Keep what the provider offered, for the next chat's model list.
    fn remember_models(&self, driver: &ConversationDriver, agent: &mut SharedAgentAccess<'_>) -> Result<()> {
        let Some(launch) = driver.status().launch else { return Ok(()) };
        let key = ConversationDriver::session_key(self.id);
        let Some(offered) = agent.with(|agent| agent.session_catalog(&key)).filter(|c| !c.models.is_empty()) else {
            return Ok(());
        };
        let platform = platform_storage(launch.platform);
        let known = self.inner.store.read(|conn| chats::models(conn, platform))?;
        if known.is_none_or(|(models, efforts)| models != offered.models || efforts != offered.efforts) {
            self.inner.write(Op::Models {
                platform: platform.into(),
                models: offered.models,
                efforts: offered.efforts,
                at: now_ms(),
            })?;
        }
        Ok(())
    }
}

fn idle(conversation: Uuid, focus: tod_store::conversation::Focus) -> Live {
    Live {
        conversation,
        focus,
        running: false,
        started_at: 0,
        activity: None,
        parts: Vec::new(),
        permission: None,
        error: None,
        launch: None,
        queued: None,
        runner: false,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
