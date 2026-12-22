//! The visual design flow's worker (`doc/ui/visual-design-browser.md`): one
//! thread for the whole app that owns the design window (`tod_visual_design`),
//! the obligation's conversation (`tod_core::visual_design::session`) and the
//! agent it talks to. The windows send it [`Command`]s and follow its
//! [`Snapshot`]. One mockup is designed at a time: the design browser has one
//! profile per data root.

use super::{Backend, FleetAccess, StoreAccess, refuse_write};
use crate::collection::designer::{Command, Ops, Snapshot};
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tod_agent::{AgentBackend, PromptImage, SharedAgent};
use tod_core::{
    conversation::driver::SharedAgentAccess,
    interview::{TodPaths, TodSettings},
    visual_design::session::{self, DesignSession, DesignState},
};
use tod_visual_design::{
    cdp, feedback,
    launcher::{self, Dock, Launcher, LauncherEvent},
    server::Feedback,
};

/// `mock` plays the design agent in this process (no real API calls), as
/// `TOD_AGENTD_AGENT=mock` does for the daemon's runs.
const AGENT_ENV: &str = "TOD_ZGX_AGENT";
/// How often a running turn and the design window are looked at.
const TICK: Duration = Duration::from_millis(250);

enum Message {
    Ui(Command),
    Feedback(Feedback),
    Quit,
}

/// The app's one designer; its thread starts with the first command.
pub(super) struct Hub {
    snapshot: tokio::sync::watch::Sender<Snapshot>,
    worker: Mutex<Option<(Sender<Message>, JoinHandle<()>)>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self { snapshot: tokio::sync::watch::Sender::new(Snapshot::default()), worker: Mutex::new(None) }
    }
}

impl Hub {
    fn send(self: &Arc<Self>, access: &Arc<StoreAccess>, command: Command) {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((tx, _)) = worker.as_ref() {
            if tx.send(Message::Ui(command)).is_err() {
                // The thread died (it panicked): say so, and start another for the next one.
                *worker = None;
                self.snapshot.send_replace(Snapshot {
                    error: "The visual designer stopped unexpectedly. Start the design again; the conversation and its draft are kept.".into(),
                    ..Default::default()
                });
            }
            return;
        }
        #[cfg(target_os = "macos")]
        if let Err(error) = at_exit::watch(self) {
            self.snapshot.send_modify(|shown| shown.error = error);
            return;
        }
        let (tx, rx) = channel();
        let made = Worker::new(FleetAccess(access.clone()), access.root.clone(), cli_beside(access.executable.as_deref()), self.snapshot.clone(), tx.clone());
        let spawned = std::thread::Builder::new().name("visual-designer".into()).spawn(move || made.run(rx));
        match spawned {
            Ok(thread) => {
                tx.send(Message::Ui(command)).expect("the thread just started holds the receiver");
                *worker = Some((tx, thread));
            }
            Err(error) => self.snapshot.send_modify(|shown| shown.error = format!("Could not start the visual designer. {error}")),
        }
    }

    /// Stop the turn in flight and close the design window and its browser.
    pub(super) fn quit(&self) {
        let Some((tx, thread)) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        // Fails only when the thread is already gone.
        if tx.send(Message::Quit).is_err() || thread.join().is_err() {
            eprintln!("tod-zgx: the visual designer had stopped unexpectedly");
        }
        launcher::shutdown_all();
    }
}

/// macOS's Quit ends the process from inside the event loop (`exit`), so what
/// follows `Application::run` never happens; the design browser is closed here.
#[cfg(target_os = "macos")]
mod at_exit {
    use super::Hub;
    use std::sync::{Arc, OnceLock};

    static HUB: OnceLock<Arc<Hub>> = OnceLock::new();

    extern "C" fn quit() {
        if let Some(hub) = HUB.get() {
            hub.quit();
        }
    }

    pub(super) fn watch(hub: &Arc<Hub>) -> Result<(), String> {
        if HUB.set(hub.clone()).is_ok() && unsafe { libc::atexit(quit) } != 0 {
            return Err("Could not start the visual designer: the system refused its cleanup at exit.".into());
        }
        Ok(())
    }
}

/// The `tod-cli` beside `daemon`, for a build in a checkout where none is
/// beside this program.
fn cli_beside(daemon: Option<&Path>) -> Option<PathBuf> {
    if tod_store::fleet::cli_relay::installed_tod_cli().is_file() {
        return None;
    }
    let cli = daemon?.with_file_name(format!("tod-cli{}", std::env::consts::EXE_SUFFIX));
    cli.is_file().then_some(cli)
}

struct Worker {
    access: FleetAccess,
    root: PathBuf,
    cli: Option<PathBuf>,
    shared: tokio::sync::watch::Sender<Snapshot>,
    shown: Snapshot,
    /// For what the design page posts.
    tx: Sender<Message>,
    session: Option<DesignSession>,
    agent: Option<SharedAgent>,
    browser: Option<(Arc<Launcher>, Receiver<LauncherEvent>)>,
    /// Where to open the window as soon as there is a draft to show.
    waiting: Option<Dock>,
}

impl Worker {
    fn new(access: FleetAccess, root: PathBuf, cli: Option<PathBuf>, shared: tokio::sync::watch::Sender<Snapshot>, tx: Sender<Message>) -> Self {
        Self { access, root, cli, shared, shown: Snapshot::default(), tx, session: None, agent: None, browser: None, waiting: None }
    }

    fn run(mut self, rx: Receiver<Message>) {
        loop {
            // With no design open there is nothing to look at until a command.
            let first = if self.session.is_some() {
                match rx.recv_timeout(TICK) {
                    Ok(message) => Some(message),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(message) => Some(message),
                    Err(_) => break,
                }
            };
            for message in first.into_iter().chain(rx.try_iter().collect::<Vec<_>>()) {
                match message {
                    Message::Ui(command) => {
                        self.shown.error.clear();
                        if let Err(error) = self.act(command) {
                            self.shown.error = error;
                        }
                    }
                    Message::Feedback(posted) => self.feedback(posted),
                    Message::Quit => {
                        if let Err(error) = self.stop() {
                            eprintln!("tod-zgx: {error}");
                        }
                        return;
                    }
                }
            }
            self.step();
            self.watch_window();
            self.publish();
        }
    }

    fn publish(&self) {
        self.shared.send_if_modified(|held| {
            let changed = *held != self.shown;
            if changed {
                *held = self.shown.clone();
            }
            changed
        });
    }

    fn act(&mut self, command: Command) -> Result<(), String> {
        match command {
            Command::Begin { obligation, title, dock } => self.begin(obligation, title, dock),
            Command::Say(text) => {
                self.session()?.say(text, Vec::new());
                Ok(())
            }
            Command::Retry => {
                self.session()?.retry();
                Ok(())
            }
            Command::Stop => self.stop(),
            Command::Permit(option) => {
                let agent = self.agent()?;
                self.session()?.answer_permission(&mut SharedAgentAccess(&agent), &option).map_err(|e| format!("Could not answer the agent. {e:#}"))
            }
            Command::Window(dock) => {
                self.waiting = Some(dock);
                Ok(())
            }
            Command::Accept => {
                let access = self.access.clone();
                let session = self.session()?;
                access.run(|fleet, _| session.accept(fleet).map_err(|e| format!("Could not accept the draft. {e:#}")))?;
                Ok(())
            }
            Command::End => {
                self.stop()?;
                self.session = None;
                self.waiting = None;
                if let Some((launcher, _)) = &self.browser {
                    launcher.close_window();
                }
                self.shown = Snapshot::default();
                Ok(())
            }
        }
    }

    fn session(&mut self) -> Result<&mut DesignSession, String> {
        self.session.as_mut().ok_or_else(|| "No design is open. Choose Design on an obligation first.".to_string())
    }

    fn begin(&mut self, obligation: uuid::Uuid, title: String, dock: Dock) -> Result<(), String> {
        refuse_write("The design")?;
        if let Some(open) = &self.session
            && open.obligation() != obligation
        {
            if self.shown.state.running || self.shown.state.queued > 0 {
                return Err(format!("The agent is still working on \u{201c}{}\u{201d}. Stop it or let it finish before designing another.", self.shown.title));
            }
            if let Some((launcher, _)) = &self.browser {
                launcher.close_window();
            }
            self.session = None;
        }
        if self.session.is_none() {
            let config = session::config_at(&self.root).map_err(|e| format!("Could not start the design. {e:#}"))?;
            self.agent()?;
            let opened = self.access.run(|fleet, _| {
                DesignSession::open(config.clone(), fleet, obligation).map_err(|e| format!("Could not start the design. {e:#}"))
            })?;
            self.session = Some(opened);
            self.shown = Snapshot { active: Some(obligation), title, ..Default::default() };
        }
        self.waiting = Some(dock);
        Ok(())
    }

    /// The agent the design talks to, made with the first design.
    fn agent(&mut self) -> Result<SharedAgent, String> {
        if let Some(agent) = &self.agent {
            return Ok(agent.clone());
        }
        let backend = match std::env::var(AGENT_ENV) {
            Ok(name) if name.eq_ignore_ascii_case("mock") => {
                tod_core::interview::mock::install_mock_interview_handler(self.root.clone());
                AgentBackend::Mock
            }
            Ok(name) if !name.is_empty() => return Err(format!("{AGENT_ENV} is \"{name}\"; the only value it takes is \"mock\".")),
            _ => {
                let settings = TodSettings::load(&TodPaths::at(&self.root)).map_err(|e| format!("Could not read the settings. {e:#}"))?;
                tod_agent::claude_adapter::set_local_dir(tod_store::install::claude_adapter_dir());
                tod_agent::codex_adapter::set_local_dir(tod_store::install::codex_adapter_dir());
                AgentBackend::from_platform(settings.platform_for(tod_store::AgentRole::Default))
            }
        };
        if let Some(cli) = self.cli.take() {
            tod_store::fleet::cli_relay::pin_tod_cli(cli);
        }
        let agent = backend.create(tod_agent::agent_traffic::shared_log());
        self.agent = Some(agent.clone());
        Ok(agent)
    }

    fn stop(&mut self) -> Result<(), String> {
        let (Some(session), Some(agent)) = (&mut self.session, &self.agent) else { return Ok(()) };
        self.access.run(|fleet, _| session.stop(fleet, &mut SharedAgentAccess(agent)).map_err(|e| format!("Could not stop the agent. {e:#}")))
    }

    /// What the page posted: a message to the agent, with its screenshot.
    fn feedback(&mut self, posted: Feedback) {
        let Some(session) = &mut self.session else {
            self.shown.error = "The design window sent feedback, but no design is open.".into();
            return;
        };
        let images = posted.screenshot.clone().map(|data| PromptImage { mime_type: "image/png".into(), data }).into_iter().collect();
        session.say(feedback::render(&posted), images);
    }

    /// Collect the running turn, send what waits, and read where it stands.
    fn step(&mut self) {
        let (Some(session), Some(agent)) = (&mut self.session, &self.agent) else { return };
        if session.will_send() {
            // Starting a turn can take seconds (git, the agent's process).
            self.shown.sending = true;
            self.shared.send_replace(self.shown.clone());
        }
        let read = self.access.run(|fleet, _| {
            session.step(fleet, &mut SharedAgentAccess(agent));
            session.state(fleet).map_err(|e| format!("Could not read the design. {e:#}"))
        });
        self.shown.sending = false;
        match read {
            Ok(state) => self.shown.state = state,
            Err(error) => {
                self.shown.state = DesignState::default();
                self.shown.error = error;
            }
        }
    }

    /// Open or move the window when asked and there is a draft; follow what
    /// happens to it.
    fn watch_window(&mut self) {
        if self.shown.state.draft
            && let Some(draft) = self.session.as_ref().and_then(DesignSession::draft_path)
            && let Some(dock) = self.waiting.take()
        {
            match self.launcher() {
                Ok(launcher) => {
                    self.shown.window_note.clear();
                    launcher.open_or_redock(&draft, &dock);
                }
                Err(error) => self.shown.error = error,
            }
        }
        let Some((launcher, events)) = &self.browser else { return };
        launcher.tick(Instant::now());
        for event in events.try_iter() {
            match event {
                LauncherEvent::Opened => self.shown.window_open = true,
                LauncherEvent::Redocked => {}
                LauncherEvent::Closed => self.shown.window_open = false,
                LauncherEvent::MoverUnsupported(why) => {
                    self.shown.window_note = format!("The window was opened but not docked: {why}");
                }
                LauncherEvent::PermissionDenied(why) => {
                    self.shown.window_note = format!("Could not move the design window: {why}.");
                }
                LauncherEvent::ChromeMissing(why) | LauncherEvent::Failed(why) => {
                    self.shown.window_note = why;
                }
            }
        }
    }

    fn launcher(&mut self) -> Result<Arc<Launcher>, String> {
        if let Some((launcher, _)) = &self.browser {
            return Ok(launcher.clone());
        }
        let settings = TodSettings::load(&TodPaths::at(&self.root)).map_err(|e| format!("Could not read the settings. {e:#}"))?;
        let chosen = settings.visual_design.browser.filter(|b| !b.trim().is_empty()).map(PathBuf::from);
        let (launcher, events) = Launcher::system(&self.root, chosen);
        let launcher = Arc::new(launcher);
        launcher::register(&launcher);
        let (weak, tx) = (Arc::downgrade(&launcher), Mutex::new(self.tx.clone()));
        launcher.set_feedback_handler(Arc::new(move |_token, mut posted| {
            // On a server thread, so waiting for the browser is fine.
            if let Some(clip) = cdp::clip_for(&posted) {
                match weak.upgrade().map(|launcher| launcher.capture(clip)) {
                    Some(Ok(png)) => posted.screenshot = Some(png),
                    Some(Err(error)) => posted.note = Some(format!("Screenshot unavailable: {error}")),
                    None => posted.note = Some("Screenshot unavailable: the design window closed".into()),
                }
            }
            // Fails only once the app is quitting.
            if tx.lock().unwrap_or_else(|e| e.into_inner()).send(Message::Feedback(posted)).is_err() {
                eprintln!("tod-zgx: design feedback arrived after the designer stopped");
            }
        }));
        self.browser = Some((launcher.clone(), events));
        Ok(launcher)
    }
}

impl Backend {
    /// What a window's inspector designs through; `dock` reads where that window is.
    pub(crate) fn designer_ops(&self, dock: Rc<dyn Fn() -> Dock>) -> Ops {
        let (hub, access) = (self.designer.clone(), self.access.clone());
        let list = self.clone();
        Ops {
            follow: hub.snapshot.subscribe(),
            send: Rc::new(move |command| hub.send(&access, command)),
            list: Rc::new(move |node| {
                let access = list.fleet_access();
                let work = move || access.run(|fleet, _| fleet.read(|conn| session::designable(conn, node)).map_err(|e| format!("{e:#}")));
                crate::collection::draft::joined(list.runtime.spawn_blocking(work))
            }),
            dock,
        }
    }

    /// End the design in progress and close its browser. Call when the app quits.
    pub fn quit_designer(&self) {
        self.designer.quit();
    }
}
