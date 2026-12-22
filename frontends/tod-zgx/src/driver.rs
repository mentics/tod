//! Driven mode vs user mode for the ZGX app: how one instance is shared
//! between an agent on its inspection socket (the UI shepherd) and the
//! person using the same window. The rules are `tod_core::driver_mode`'s,
//! shared with the GPUI app (`crates/deprecated/tod-ui/src/agent_socket/`); this file
//! feeds that machine from ZGX and carries out what it asks.
//!
//! **Gate.** The framework's own `inspect::serve` answers every request at
//! once, so it cannot hold one back. This app serves the socket itself
//! ([`serve`]: same directory, same `<pid>.sock`, same JSON lines, so `zgx
//! inspect` cannot tell the difference) and decides first, by the command's
//! [`Kind`] ([`classify`]): an input command waits while the user has the
//! window and starts driving; reads of the tree wait for the agent's view to
//! be back but do not start driving; a snapshot is refused while the user has
//! the window; everything else answers at once. A command that waited the
//! whole cap answers `user-mode`; one whose view changed under it answers
//! `user-conflict: ...` without running.
//!
//! **Real vs synthetic.** The framework injects an agent's click or key by
//! dispatching it through the window's input path, on the UI thread, from
//! inside `Session::answer`. That call is made under a [`synthetic`] guard,
//! so an input event the window sees while no guard is held is the user's:
//! the window's root hands every event to [`Driver::watch`] first. A key or a
//! click that switches to user mode is consumed (it never lands in a field
//! the agent focused, nor does the text it types); a move or scroll just
//! switches. Focus gained, or the pointer being over the window, never does.
//!
//! **Views.** Entering user mode saves the agent's view and puts the user's
//! last one back; returning saves the user's and restores the agent's, and
//! names what changed in the data meanwhile ([`conflicts`]). A view is the
//! current saved view and its layout, whether Settings covers it, and what
//! each slot selected. Not captured: scroll offsets, text in fields, popups
//! (menus close on every switch).
//!
//! **Indicator.** While `Driven`, the title bar is tinted and says "Shepherd
//! driving" (`Shell::set_driving`).
//!
//! The socket adds two commands: `mode` (`idle`, `driven` or `user`) and the
//! `test-user` seam, which plays the user's input so all of the above can be
//! tested without a hand on the mouse.

mod masked;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::future::Future;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll as TaskPoll, Waker};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tod_core::driver_mode::{Config, Effect, Kind, Mode, Poll, RealInput, Shared, counts_as_activity};
use zgx::input::{EventContext, EventPhase, InputEvent, Key, Modifiers, PointerButton};
use zgx_script::inspect::{Reply, Session};
use zgx_script::inspect_client::{socket_dir, socket_path};

use crate::collection::Panels;
use crate::shell::selection::Selections;
use crate::shell::view::{Shell, ViewState};

thread_local! {
    static SYNTHETIC: Cell<usize> = const { Cell::new(0) };
}

/// Held while the socket injects input: events seen meanwhile are not the user's.
pub struct Synthetic(());

pub fn synthetic() -> Synthetic {
    SYNTHETIC.with(|held| held.set(held.get() + 1));
    Synthetic(())
}

impl Drop for Synthetic {
    fn drop(&mut self) {
        SYNTHETIC.with(|held| held.set(held.get() - 1));
    }
}

fn synthetic_active() -> bool {
    SYNTHETIC.with(|held| held.get() > 0)
}

/// How a socket command relates to the user's use of the window. A command
/// not listed is an input: the safe mistake is one that waits.
pub fn classify(cmd: &str) -> Kind {
    match cmd {
        "tree" | "node" | "find" | "state" | "route" | "wait" | "elements" | "contributions" => Kind::Observe,
        "snapshot" => Kind::Shot,
        "help" | "errors" | "lint" | "frames" | "mark" | "memory" | "windows" | "sleep" | "switch" | "record" | "mode" => Kind::Read,
        "test-user" => Kind::Seam,
        // click, hover, right-click, drag, type, key, scroll, replay, command,
        // set, search, zoom, and anything new.
        _ => Kind::Input,
    }
}

// ---- what a view holds, and what changed in the data under it ----

/// What the agent depended on for one item on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub present: bool,
    pub requests: BTreeSet<String>,
}

/// The data on screen when a view was saved: each shown item's facts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fingerprint(pub BTreeMap<String, Facts>);

fn short(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).take(4).collect()
}

/// What differs between `saved` and `now` (taken for the same items), one
/// phrase each. Empty when nothing the agent depended on changed.
pub fn conflicts(saved: &Fingerprint, now: &Fingerprint) -> Vec<String> {
    let mut out = Vec::new();
    for (item, before) in &saved.0 {
        let Some(after) = now.0.get(item) else { continue };
        if before.present && !after.present {
            out.push(format!("{item} removed"));
            continue;
        }
        if !before.present && after.present {
            out.push(format!("{item} exists again"));
        }
        for gone in before.requests.difference(&after.requests) {
            out.push(format!("{item}: request {} answered", short(gone)));
        }
        for new in after.requests.difference(&before.requests) {
            out.push(format!("{item}: request {} asked", short(new)));
        }
    }
    out
}

#[derive(Clone)]
struct View {
    state: ViewState,
    selections: Option<Selections>,
    fingerprint: Fingerprint,
}

#[derive(Default)]
struct Snapshots {
    agent: Option<View>,
    user: Option<View>,
}

// ---- the driver ----

pub struct Driver {
    pub shared: Arc<Shared>,
    shell: Shell,
    panels: Option<Panels>,
    snapshots: RefCell<Snapshots>,
    shown: Cell<bool>,
    /// When the user's first key was consumed: its text follows, consumed too.
    consumed_at: Cell<Option<Instant>>,
    ui: zgx::widgets::WeakUi,
}

const TEXT_AFTER_CONSUMED_KEY: Duration = Duration::from_millis(150);

impl Driver {
    pub fn new(shell: Shell, panels: Option<Panels>, ui: zgx::widgets::WeakUi, config: Config) -> Rc<Driver> {
        let driver = Rc::new(Driver {
            shared: Arc::new(Shared::new(config)),
            shell,
            panels,
            snapshots: Default::default(),
            shown: Cell::new(false),
            consumed_at: Cell::new(None),
            ui,
        });
        let watch = driver.clone();
        driver.shell.set_input_watch(Some(Rc::new(move |event| watch.watch(event))));
        driver
    }

    /// The window's root hands every event here first. `true`: consumed.
    pub fn watch(&self, event: &mut EventContext) -> bool {
        if event.phase == EventPhase::Bubble || synthetic_active() {
            return false;
        }
        let input = match &event.event {
            InputEvent::KeyDown { .. } => RealInput::Key,
            InputEvent::PointerDown { .. } | InputEvent::PointerUp { .. } => RealInput::Button,
            InputEvent::Scroll { .. } => RealInput::Scroll,
            InputEvent::PointerMove { x, y } => RealInput::PointerMove { x: *x, y: *y },
            InputEvent::PointerLeave => RealInput::PointerExit,
            InputEvent::Text(_) | InputEvent::ImeCommit(_) => {
                let late = self.consumed_at.get().is_some_and(|at| at.elapsed() < TEXT_AFTER_CONSUMED_KEY);
                if late {
                    event.prevent_default();
                    event.stop_propagation();
                }
                return late;
            }
            _ => return false,
        };
        let (consume, effect) = self.shared.with(|machine, now| machine.on_real_input(now, input));
        if let Some(effect) = effect {
            self.apply(effect);
        }
        if consume {
            self.consumed_at.set(Some(Instant::now()));
            event.prevent_default();
            event.stop_propagation();
        }
        consume
    }

    fn on_activation(&self, active: bool) {
        self.shared.with(|machine, now| machine.on_focus(now, active));
    }

    /// Time passing: the debounce, the idle timeout, the agent going quiet;
    /// and the title bar following the mode.
    pub fn tick(&self) {
        if let Some(effect) = self.shared.with(|machine, now| machine.tick(now)) {
            self.apply(effect);
        }
        let driven = self.shared.mode() == Mode::Driven;
        if driven != self.shown.get() {
            self.shown.set(driven);
            self.shell.set_driving(driven);
        }
    }

    fn capture(&self) -> View {
        let layout = self.shell.layout();
        let mut items = BTreeMap::new();
        if let Some(panels) = &self.panels {
            for slot in layout.slots() {
                if let Some(item) = panels.shown(&layout, slot) {
                    let (present, requests) = panels.driver_facts(&item);
                    items.insert(item, Facts { present, requests });
                }
            }
        }
        View {
            state: self.shell.view_state(),
            selections: self.panels.as_ref().map(Panels::selections),
            fingerprint: Fingerprint(items),
        }
    }

    /// The data on screen now, for the items `saved` was about.
    fn fingerprint_now(&self, saved: &Fingerprint) -> Fingerprint {
        let mut items = BTreeMap::new();
        if let Some(panels) = &self.panels {
            for item in saved.0.keys() {
                let (present, requests) = panels.driver_facts(item);
                items.insert(item.clone(), Facts { present, requests });
            }
        }
        Fingerprint(items)
    }

    fn restore(&self, view: &View) -> Result<(), String> {
        self.shell.restore_view_state(&view.state)?;
        if let (Some(panels), Some(selections)) = (&self.panels, &view.selections) {
            panels.restore_selections(selections.clone());
        }
        Ok(())
    }

    fn apply(&self, effect: Effect) {
        match effect {
            Effect::EnterUser => {
                let agent = self.capture();
                let user = self.snapshots.borrow().user.clone();
                self.snapshots.borrow_mut().agent = Some(agent.clone());
                // Their own last view if they have one; else the view as the
                // agent left it.
                let target = user.unwrap_or(agent);
                if let Err(error) = self.restore(&target) {
                    eprintln!("driver: restoring the user's view failed: {error}");
                }
            }
            Effect::EnterDriven => {
                let user = self.capture();
                let mut found = Vec::new();
                let agent = self.snapshots.borrow_mut().agent.take();
                if let Some(agent) = agent {
                    found = conflicts(&agent.fingerprint, &self.fingerprint_now(&agent.fingerprint));
                    if let Err(error) = self.restore(&agent) {
                        found.push(format!("could not restore the agent's view: {error}"));
                    }
                }
                self.snapshots.borrow_mut().user = Some(user);
                self.shared.with(|machine, _| machine.restored(found));
            }
            Effect::EnterIdle => *self.snapshots.borrow_mut() = Snapshots::default(),
        }
    }

    /// Play an event of the user's (the `test-user` seam): dispatched with no
    /// `synthetic` guard, as the platform would.
    fn test_user(&self, request: &Value) -> Result<String, String> {
        let ui = self.ui.upgrade().ok_or("the window has closed")?;
        let text = |name: &str| request.get(name).and_then(Value::as_str);
        let number = |name: &str| request.get(name).and_then(Value::as_f64).map(|n| n as f32);
        let at = || Ok::<_, String>((number("x").ok_or("this needs an `x`")?, number("y").ok_or("this needs a `y`")?));
        let send = |event: InputEvent| {
            ui.input.dispatch(&ui.scene, event);
        };
        match text("action").ok_or("test-user takes an `action`: move, click, key, scroll, leave, blur, focus, peek")? {
            "move" => {
                let (x, y) = at()?;
                send(InputEvent::PointerMove { x, y });
            }
            "click" => {
                let (x, y) = at()?;
                send(InputEvent::PointerMove { x, y });
                send(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
                send(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
            }
            "scroll" => {
                let (x, y) = at()?;
                send(InputEvent::Scroll { x, y, delta_x: 0.0, delta_y: number("dy").unwrap_or(10.0) });
            }
            "key" => {
                let name = text("key").ok_or("test-user key takes a `key`")?;
                let key = match name {
                    "Enter" => Key::Enter,
                    "Escape" => Key::Escape,
                    "Tab" => Key::Tab,
                    "Space" => Key::Space,
                    "Backspace" => Key::Backspace,
                    other if other.chars().count() == 1 => Key::Character(other.to_string()),
                    other => return Err(format!("unknown key `{other}`")),
                };
                send(InputEvent::KeyDown { key: key.clone(), modifiers: Modifiers::default(), repeat: false });
                if let Key::Character(typed) = &key {
                    send(InputEvent::Text(typed.clone()));
                }
                send(InputEvent::KeyUp { key, modifiers: Modifiers::default() });
            }
            "leave" => send(InputEvent::PointerLeave),
            "blur" => self.on_activation(false),
            "focus" => self.on_activation(true),
            "peek" => {
                let view = self.capture();
                return Ok(format!(
                    "mode={} view={} settings={} slots={}",
                    self.shared.mode().word(),
                    view.state.view + 1,
                    view.state.settings,
                    view.state.layout.slots().count(),
                ));
            }
            other => return Err(format!("unknown test-user action `{other}`")),
        }
        Ok("ok".into())
    }
}

// ---- the gated socket ----

fn reply_json(ok: bool, text: impl Into<String>) -> String {
    if ok {
        json!({"ok": true, "text": text.into(), "data": null}).to_string()
    } else {
        json!({"ok": false, "error": text.into()}).to_string()
    }
}

/// Wait for the turn of an input or an observing command.
async fn gate_wait(shared: &Shared, activity: bool) -> Result<(), String> {
    let ticket = shared.with(|machine, now| if activity { machine.begin_input(now) } else { machine.begin_observe(now) });
    loop {
        match shared.with(|machine, now| machine.poll(ticket, now)) {
            Poll::Run => return Ok(()),
            Poll::Conflict(what) => return Err(format!("user-conflict: {what}")),
            Poll::UserMode => return Err("user-mode".into()),
            Poll::Pending => zgx::timer::sleep(Duration::from_millis(20)).await,
        }
    }
}

/// Polls its future with the [`synthetic`] guard held: a `replay` plays input
/// over time, all of it the agent's.
struct Guarded(Pin<Box<dyn Future<Output = String>>>);

impl Future for Guarded {
    type Output = String;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> TaskPoll<String> {
        let _held = synthetic();
        self.0.as_mut().poll(cx)
    }
}

async fn handle(driver: &Rc<Driver>, session: &Session, line: &str) -> String {
    let typed = || driver.ui.upgrade().map(|ui| masked::typed(&ui)).unwrap_or_default();
    // Before and after: the command itself may type the text or clear it.
    let mut secrets = typed();
    let reply = answer(driver, session, line).await;
    secrets.extend(typed());
    masked::hide(reply, &secrets)
}

async fn answer(driver: &Rc<Driver>, session: &Session, line: &str) -> String {
    let Ok(request) = serde_json::from_str::<Value>(line.trim()) else {
        // Not ours to judge: the framework's own message.
        return match session.answer(line) {
            Reply::Now(reply) => reply,
            Reply::Later(later) => later.await,
        };
    };
    let cmd = request.get("cmd").and_then(Value::as_str).unwrap_or("").to_string();
    match cmd.as_str() {
        "mode" => return reply_json(true, driver.shared.mode().word()),
        "test-user" => {
            return match driver.test_user(&request) {
                Ok(text) => reply_json(true, text),
                Err(error) => reply_json(false, error),
            };
        }
        _ => {}
    }
    let kind = classify(&cmd);
    let shared = &driver.shared;
    let activity = counts_as_activity(kind);
    let gated = match kind {
        Kind::Input | Kind::Observe => gate_wait(shared, activity).await,
        Kind::Shot if shared.mode() == Mode::User => {
            Err("user-mode: the screen shows the user's view; retry when `mode` says driven".into())
        }
        _ => {
            if activity {
                shared.with(|machine, now| machine.note_command(now));
            }
            Ok(())
        }
    };
    if let Err(error) = gated {
        return reply_json(false, error);
    }
    let reply = {
        let _agent = synthetic();
        session.answer(line)
    };
    match reply {
        Reply::Now(reply) => reply,
        Reply::Later(later) if cmd == "replay" => Guarded(later).await,
        Reply::Later(later) => later.await,
    }
}

type Job = (String, mpsc::Sender<String>);

/// Requests from the socket's threads to the UI thread's task.
#[derive(Clone, Default)]
struct Queue(Arc<Mutex<(VecDeque<Job>, Option<Waker>)>>);

impl Queue {
    fn push(&self, line: String, reply: mpsc::Sender<String>) {
        let mut queue = self.0.lock().unwrap();
        queue.0.push_back((line, reply));
        if let Some(waker) = queue.1.take() {
            waker.wake();
        }
    }

    fn next(&self) -> impl Future<Output = Job> + '_ {
        std::future::poll_fn(move |cx| {
            let mut queue = self.0.lock().unwrap();
            match queue.0.pop_front() {
                Some(job) => TaskPoll::Ready(job),
                None => {
                    queue.1 = Some(cx.waker().clone());
                    TaskPoll::Pending
                }
            }
        })
    }
}

/// A socket answering the session, gated by the driver; it serves while this lives.
pub struct Server {
    path: PathBuf,
    about: PathBuf,
}

impl Server {
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(&self.about);
    }
}

/// Serve `session` where `zgx inspect` looks (`socket_dir()/<pid>.sock`, the
/// framework's own place), every request decided by `driver` first. Each
/// request is a task of its own on the window's thread (`tasks`), so one
/// waiting for the user never holds up `mode` or another client.
pub fn serve(
    driver: Rc<Driver>,
    session: Session,
    about: &str,
    tasks: zgx_desktop::TaskSpawner,
) -> std::io::Result<Server> {
    let dir = socket_dir();
    make_private_dir(&dir)?;
    let pid = std::process::id();
    let queue = Queue::default();
    let (path, about_path) = listen(&dir, pid, about, queue.clone())?;
    let spawner = tasks.clone();
    tasks.spawn(async move {
        loop {
            let (line, reply) = queue.next().await;
            let (driver, session) = (driver.clone(), session.clone());
            spawner.spawn(async move {
                let text = handle(&driver, &session, &line).await;
                let _ = reply.send(text);
            });
        }
    });
    Ok(Server { path, about: about_path })
}

/// The task that ticks the driver and watches the window's focus.
pub async fn run_ticks(driver: Rc<Driver>) {
    let mut last = None;
    loop {
        let Some(ui) = driver.ui.upgrade() else { return };
        let active = ui.observe_window_active().with_untracked(|active| *active);
        if last != Some(active) {
            if last.is_some() {
                driver.on_activation(active);
            }
            last = Some(active);
        }
        drop(ui);
        driver.tick();
        zgx::timer::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(unix)]
fn make_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn make_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// Each connection: lines in, answers out, through `queue`.
fn connection(stream: impl std::io::Read + Write, queue: Queue, token: Option<String>) {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    let mut authorized = token.is_none();
    loop {
        line.clear();
        match stream.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if !authorized {
            let given = serde_json::from_str::<Value>(line.trim())
                .ok()
                .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_owned));
            if given.as_deref() != token.as_deref() {
                let _ = writeln!(stream.get_mut(), "{}", reply_json(false, "a request carries the token beside the socket"));
                return;
            }
            authorized = true;
        }
        let (send, receive) = mpsc::channel();
        queue.push(line.clone(), send);
        let Ok(text) = receive.recv() else { return };
        if writeln!(stream.get_mut(), "{text}").is_err() {
            return;
        }
    }
}

#[cfg(unix)]
fn listen(dir: &std::path::Path, pid: u32, about: &str, queue: Queue) -> std::io::Result<(PathBuf, PathBuf)> {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    let path = socket_path(dir, pid)?;
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let about_path = dir.join(format!("{pid}.json"));
    std::fs::write(&about_path, json!({"pid": pid, "app": about}).to_string())?;
    std::fs::set_permissions(&about_path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new().name("tod-zgx-inspect".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let queue = queue.clone();
            let _ = std::thread::Builder::new()
                .name("tod-zgx-inspect-client".into())
                .spawn(move || connection(stream, queue, None));
        }
    })?;
    Ok((path, about_path))
}

#[cfg(not(unix))]
fn listen(dir: &std::path::Path, pid: u32, about: &str, queue: Queue) -> std::io::Result<(PathBuf, PathBuf)> {
    use std::net::TcpListener;
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    // A token only this user can read: the port alone admits no one.
    let token = format!("{:032x}", uuid::Uuid::new_v4().as_u128());
    let path = dir.join(format!("{pid}.json"));
    std::fs::write(&path, json!({"pid": pid, "app": about, "port": port, "token": token}).to_string())?;
    std::thread::Builder::new().name("tod-zgx-inspect".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let (queue, token) = (queue.clone(), token.clone());
            let _ = std::thread::Builder::new()
                .name("tod-zgx-inspect-client".into())
                .spawn(move || connection(stream, queue, Some(token)));
        }
    })?;
    Ok((path.clone(), path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(present: bool, requests: &[&str]) -> Facts {
        Facts { present, requests: requests.iter().map(|r| r.to_string()).collect() }
    }

    fn print(items: &[(&str, Facts)]) -> Fingerprint {
        Fingerprint(items.iter().map(|(id, f)| (id.to_string(), f.clone())).collect())
    }

    #[test]
    fn commands_are_classified() {
        for cmd in ["click", "hover", "right-click", "drag", "type", "key", "scroll", "replay", "command", "set", "search", "zoom", "somethingnew"] {
            assert_eq!(classify(cmd), Kind::Input, "{cmd}");
        }
        for cmd in ["tree", "node", "find", "state", "route", "wait", "elements", "contributions"] {
            assert_eq!(classify(cmd), Kind::Observe, "{cmd}");
        }
        for cmd in ["help", "errors", "lint", "frames", "mark", "memory", "windows", "sleep", "switch", "record", "mode"] {
            assert_eq!(classify(cmd), Kind::Read, "{cmd}");
        }
        assert_eq!(classify("snapshot"), Kind::Shot);
        assert_eq!(classify("test-user"), Kind::Seam);
    }

    #[test]
    fn nothing_changed_nothing_to_report() {
        let a = print(&[("ENG-1", facts(true, &["r1"]))]);
        assert!(conflicts(&a, &a.clone()).is_empty());
    }

    #[test]
    fn each_difference_is_named() {
        let saved = print(&[("ENG-1", facts(true, &["3f2a0000"])), ("ENG-2", facts(true, &[]))]);
        let now = print(&[("ENG-1", facts(true, &["abcd0000"])), ("ENG-2", facts(false, &[]))]);
        assert_eq!(
            conflicts(&saved, &now),
            vec![
                "ENG-1: request 3f2a answered".to_string(),
                "ENG-1: request abcd asked".to_string(),
                "ENG-2 removed".to_string(),
            ]
        );
    }

    #[test]
    fn a_removed_item_is_one_difference_not_many() {
        let saved = print(&[("ENG-1", facts(true, &["r1", "r2"]))]);
        let now = print(&[("ENG-1", facts(false, &[]))]);
        assert_eq!(conflicts(&saved, &now), vec!["ENG-1 removed".to_string()]);
    }

    #[test]
    fn the_synthetic_guard_nests_and_releases() {
        assert!(!synthetic_active());
        let outer = synthetic();
        let inner = synthetic();
        assert!(synthetic_active());
        drop(inner);
        assert!(synthetic_active());
        drop(outer);
        assert!(!synthetic_active());
    }
}
