//! Runs chats: any number at once, each on a thread of its own while its
//! agent takes a turn. The daemon owns the one host of a data root, so a chat
//! goes on with every window closed.
//!
//! Nothing is started for a chat until a message is sent to it, and then only
//! the provider that message runs on.

use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};
use tod_agent::agent_launch::platform_storage;
use tod_agent::{RunId, SharedAgent};
use tod_store::chats::{self, Live, Op, Send};
use tod_store::conversation::{ConversationRepo, ProtocolKind};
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
}

struct Hosted {
    live: Live,
    /// Kept between turns; away on the turn's thread while one runs.
    driver: Option<ConversationDriver>,
    stop: Option<&'static str>,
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
            }),
        }
    }

    /// Before any chat runs: say so in every chat the last host left waiting.
    pub fn recover(&self) -> Result<()> {
        self.inner.write(Op::CloseInterrupted { body: INTERRUPTED.into() }).map(drop)
    }

    /// Send a message and return at once; the turn's progress is the
    /// conversation's [`Live`]. Refused only while this same conversation is
    /// still replying.
    pub fn send(&self, send: Send) -> Result<()> {
        if self.inner.draining.load(Ordering::SeqCst) {
            bail!("tod's background service is restarting; send again in a moment");
        }
        if send.text.trim().is_empty() {
            bail!("nothing to send");
        }
        let existing = self.inner.store.read(|conn| ConversationRepo::new(conn).get(send.conversation))?;
        if let Some(row) = &existing
            && !super::writable(row.protocol)
        {
            bail!("this is a {} session, which only the task's runner continues", row.protocol.as_str().replace('_', " "));
        }
        let focus = existing.as_ref().map_or(send.focus, |row| row.focus);
        let driver = {
            let mut chats = self.inner.chats();
            let hosted = chats.entry(send.conversation).or_insert_with(|| Hosted {
                live: idle(send.conversation, focus),
                driver: None,
                stop: None,
            });
            if hosted.live.running {
                bail!("the agent is still replying in this conversation");
            }
            hosted.stop = None;
            hosted.live = Live {
                running: true,
                started_at: now_ms(),
                activity: Some("Starting the agent…".into()),
                launch: send.launch.clone(),
                ..idle(send.conversation, focus)
            };
            self.inner.publish(&hosted.live);
            hosted.driver.take()
        };
        let id = send.conversation;
        let turn = Turn { inner: self.inner.clone(), id, done: false };
        let spawned = std::thread::Builder::new()
            .name(format!("chat-{}", &id.simple().to_string()[..8]))
            .spawn(move || turn.run(send, existing.is_some(), driver));
        if let Err(error) = spawned {
            self.inner.finish(id, None, Some(format!("could not start the turn: {error}")));
            return Err(error).context("starting the turn");
        }
        Ok(())
    }

    /// Stop the turn in flight.
    pub fn cancel(&self, conversation: Uuid) -> Result<()> {
        self.inner.stop(conversation, "Stopped")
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

    fn finish(&self, id: Uuid, driver: Option<ConversationDriver>, error: Option<String>) {
        let mut chats = self.chats();
        let Some(chat) = chats.get_mut(&id) else { return };
        chat.driver = driver;
        chat.stop = None;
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
            self.inner.finish(self.id, None, Some("The turn ended unexpectedly inside tod. See the daemon's log.".into()));
        }
    }
}

impl Turn {
    fn run(mut self, send: Send, exists: bool, driver: Option<ConversationDriver>) {
        let mut problem = None;
        let driver = match driver.map_or_else(|| self.driver(&send, exists), Ok) {
            Ok(mut driver) => {
                if let Err(error) = self.turn(&send, &mut driver, &mut problem) {
                    problem = Some(format!("{error:#}"));
                }
                problem = problem.or(driver.status().last_error);
                Some(driver)
            }
            Err(error) => {
                problem = Some(format!("{error:#}"));
                None
            }
        };
        if let Some(problem) = &problem {
            tracing::warn!(conversation = %self.id, "a chat's turn failed: {problem}");
        }
        self.done = true;
        self.inner.finish(self.id, driver, problem);
    }

    fn driver(&self, send: &Send, exists: bool) -> Result<ConversationDriver> {
        let store = &self.inner.store;
        let config = (self.inner.config)().map_err(anyhow::Error::msg)?;
        let driver = if exists {
            ConversationDriver::open(config, store, self.id)?
        } else {
            ConversationDriver::new(config, send.focus, ProtocolKind::Outline).with_new_id(self.id)
        };
        let about = store.read(|conn| {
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
        inner.write(Op::Sent { conversation: id, launch: send.launch.clone(), request: send.request })?;
        ConversationService::send_driver(driver, &inner.store, &mut agent, &send.text, Vec::new())?;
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
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
