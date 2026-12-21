//! Adapter for the existing TOD read model. ZGX uses the same store-opening policy as TOD’s CLI.

use std::{
    rc::Rc,
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};
use tod_core::{
    lifecycle::flow,
    runner_operator::{self, Options, Session, Verb, Who},
};
use tod_palette::{Effect, Item, Kind};
use tod_store::outline::{
    DisplayTitle as _,
    OutlineMutation,
    repos::gate::GateRepo,
    repos::{GeneratorRepo, ListRepo, NodeRepo, OutlineRepo, TreeLoader},
    types::Capability,
};
use tod_store::{fleet::FleetStore, lifecycle_config};

mod improve;

use crate::{
    collection::{OutlineData, decision::Decision},
    lifecycle::{Agent, Criterion, Data},
    workspace::{Record, Workspace},
};

#[derive(Clone)]
pub struct Backend {
    access: Arc<StoreAccess>,
    runtime: Arc<tokio::runtime::Runtime>,
}

/// Serialize local store opens from this window. Without a daemon, overlapping
/// background operations would otherwise compete for the same process lock.
struct StoreAccess {
    root: PathBuf,
    /// The `tod-agentd` to start again when it is found not running (`None`
    /// when read-only: nothing then starts or contacts a daemon).
    executable: Option<PathBuf>,
    opening: Mutex<()>,
    /// The one store this window holds, opened on first use and kept, as `tod`
    /// does: its change notices (`FleetStore::subscribe_changes`) are how the
    /// views learn the data changed, and a store opened per operation would
    /// itself be a commit that announces a change.
    session: Mutex<Option<Arc<Session>>>,
    /// The store's copy of the daemon's undo and redo stacks, once the store
    /// is open: read on the UI thread, in memory (no storage).
    history: std::sync::OnceLock<Arc<Mutex<tod_store::fleet::command_log::CommandLog>>>,
}

impl StoreAccess {
    /// The store, with the operations on it taken one at a time.
    fn open(&self) -> Result<(MutexGuard<'_, ()>, Arc<Session>), Box<dyn std::error::Error>> {
        let opening = self
            .opening
            .lock()
            .map_err(|_| "The workspace store lock was poisoned.")?;
        Ok((opening, self.shared()?))
    }

    fn shared(&self) -> Result<Arc<Session>, Box<dyn std::error::Error>> {
        let mut held = self
            .session
            .lock()
            .map_err(|_| "The workspace store lock was poisoned.")?;
        if let Some(session) = held.as_ref() {
            return Ok(session.clone());
        }
        let session = Arc::new(self.open_session()?);
        *held = Some(session.clone());
        Ok(session)
    }

    /// The store as this window uses it. Read-only: a client whose every write
    /// is refused, with no lock taken and no daemon contacted. Otherwise a
    /// client of the daemon, which is started when it is not running, and
    /// whose writer starts it again when it later stops.
    fn open_session(&self) -> Result<Session, Box<dyn std::error::Error>> {
        tod_store::paths::set_data_root(self.root.clone());
        let Some(executable) = &self.executable else {
            let fleet = FleetStore::open_client(
                &self.root,
                Arc::new(RefusingWriter { root: self.root.clone() }),
                Arc::new(tokio::sync::Notify::new()),
            )
            .map_err(|error| format!("Could not open {} for reading. {error}", self.root.display()))?;
            return Ok(Session { fleet, root: self.root.clone(), daemon: None });
        };
        let fleet = tod_agentd_client::remote::open_store(&self.root, Some(executable))
            .map_err(|error| format!("Could not reach the TOD daemon for {}. {error:#}", self.root.display()))?;
        let _ = self.history.set(fleet.command_log());
        Ok(Session { fleet, root: self.root.clone(), daemon: Some(tod_core::runner_operator::AgentDaemon::new(&self.root)) })
    }

    /// Start `tod-agentd` for the data root (the same `ensure_running` that
    /// started it at launch). Blocks: run it off the UI thread.
    fn restart_daemon(&self) -> Result<(), String> {
        let Some(executable) = &self.executable else {
            return Err(read_only_message(&self.root));
        };
        match tod_agentd_client::client::ensure_running(&self.root, executable) {
            Ok(_) => Ok(()),
            Err(error) if error.downcast_ref::<tod_agentd_client::client::DaemonNewer>().is_some() => Ok(()),
            Err(error) => Err(format!("{error:#}")),
        }
    }

    /// Run `work`; when it fails because `tod-agentd` is not running, start it
    /// again and run `work` once more. A restart that fails is said together
    /// with the first error.
    fn with_daemon<T>(&self, mut work: impl FnMut() -> Result<T, String>) -> Result<T, String> {
        match work() {
            Err(error) if self.executable.is_some() && daemon_down(&error) => {
                self.restart_daemon().map_err(|why| {
                    format!("{error} Starting tod-agentd again for {} failed: {why}", self.root.display())
                })?;
                work()
            }
            other => other,
        }
    }
}

/// Whether an error says the daemon was not there, rather than refused the work.
fn daemon_down(error: &str) -> bool {
    error.contains("tod-agentd is not running") || error.contains("tod-agentd did not answer")
}

static READ_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this window was started `--read-only`.
pub fn read_only() -> bool {
    READ_ONLY.load(std::sync::atomic::Ordering::Relaxed)
}

fn read_only_message(root: &Path) -> String {
    format!(
        "This window is read-only (--read-only), so nothing was changed in {}. Start tod-zgx without --read-only to make changes.",
        root.display()
    )
}

/// The one check every write that does not go through the store makes first
/// (the store's own writes are refused by [`RefusingWriter`]).
pub fn refuse_write(what: &str) -> Result<(), String> {
    if read_only() { Err(format!("{what} was not done. This window is read-only (--read-only).")) } else { Ok(()) }
}

/// `--smoke-test`'s check of read-only mode: every write path says no, and says why.
pub fn read_only_smoke_check() {
    use tod_store::fleet::writer::RemoteWriter;
    assert!(refuse_write("A change").is_ok(), "a window that is not read-only allows writes");
    READ_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
    let refused = refuse_write("A change").expect_err("a read-only window refuses a write");
    READ_ONLY.store(false, std::sync::atomic::Ordering::Relaxed);
    assert!(refused.contains("read-only"), "{refused}");
    let writer = RefusingWriter { root: PathBuf::from("/root") };
    let error = writer
        .interview(tod_store::interview::ACTOR_USER, tod_store::interview::InterviewCommand::Shepherd(tod_store::shepherd::Op::Enable { on: true, at: 0 }))
        .expect_err("the store's writer of a read-only window refuses");
    assert!(format!("{error}").contains("--read-only"), "{error}");
    assert!(writer.flush().is_err() && writer.undo_last().is_err());
    // A root older than this build is refused before anything else, and left as it was.
    let root = std::env::temp_dir().join(format!("tod-zgx-smoke-old-schema-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("a scratch root");
    let db = root.join("tod.db");
    {
        let conn = tod_store::fleet::schema::open_writer_connection(&db).expect("a current store");
        conn.pragma_update(None, "user_version", tod_store::fleet::schema::CURRENT_USER_VERSION - 1).expect("an older one");
    }
    let refused = match Backend::open(&root, true) {
        Ok(_) => panic!("a read-only window opened a root it would have to migrate"),
        Err(error) => error.to_string(),
    };
    let was = tod_store::fleet::schema::CURRENT_USER_VERSION - 1;
    assert_eq!(
        refused,
        format!("This data root is at schema {was}; this build reads {}. Open it once without --read-only (or restart tod-agentd) to upgrade it.", was + 1)
    );
    assert!(!read_only(), "a refused open does not turn read-only on");
    assert_eq!(tod_store::fleet::schema::peek_user_version(&db).expect("version"), was, "nothing migrated it");
    std::fs::remove_dir_all(&root).expect("clean up the scratch root");
    assert!(daemon_down("tod-agentd is not running for /x") && !daemon_down("refused"));
}

/// The writer of a read-only window: every write is refused, saying why.
struct RefusingWriter {
    root: PathBuf,
}

impl RefusingWriter {
    fn refuse<T>(&self) -> anyhow::Result<T> {
        Err(anyhow::anyhow!(read_only_message(&self.root)))
    }
}

impl tod_store::fleet::writer::RemoteWriter for RefusingWriter {
    fn enqueue(&self, _: &str, _: tod_store::fleet::writer::FleetMutation) -> anyhow::Result<()> {
        self.refuse()
    }
    fn flush(&self) -> anyhow::Result<()> {
        self.refuse()
    }
    fn interview(&self, _: &str, _: tod_store::interview::InterviewCommand) -> anyhow::Result<serde_json::Value> {
        self.refuse()
    }
    fn undo_last(&self) -> anyhow::Result<Option<String>> {
        self.refuse()
    }
    fn undo_through(&self, _: uuid::Uuid) -> anyhow::Result<Vec<String>> {
        self.refuse()
    }
    fn undo_entry(&self, _: uuid::Uuid) -> anyhow::Result<String> {
        self.refuse()
    }
    fn redo_last(&self) -> anyhow::Result<Option<String>> {
        self.refuse()
    }
    fn redo_entry(&self, _: uuid::Uuid) -> anyhow::Result<String> {
        self.refuse()
    }
    fn step_entry(
        &self,
        _: uuid::Uuid,
        _: bool,
        _: Option<tod_store::fleet::command_log::Resolution>,
    ) -> anyhow::Result<tod_store::fleet::command_log::StepOutcome> {
        self.refuse()
    }
    fn record_undo(&self, _: tod_store::fleet::command_log::CommandEntry) -> anyhow::Result<()> {
        self.refuse()
    }
    fn history(&self) -> anyhow::Result<Vec<tod_store::fleet::command_log::EntrySummary>> {
        self.refuse()
    }
    fn switch_database(&self, _: &Path) -> anyhow::Result<()> {
        self.refuse()
    }
    fn maintenance(&self, _: tod_store::fleet::maintenance::Maintenance) -> anyhow::Result<serde_json::Value> {
        self.refuse()
    }
}

/// A handle on the window's store that can move to another thread.
#[derive(Clone)]
pub struct FleetAccess(Arc<StoreAccess>);

impl FleetAccess {
    /// Run `work` with the store and the data root. Blocks: run it off the UI thread.
    /// A change that failed because `tod-agentd` was not running is made again once, after it is started.
    pub fn run<T>(&self, mut work: impl FnMut(&FleetStore, &Path) -> Result<T, String>) -> Result<T, String> {
        self.0.with_daemon(|| {
            let session = self.0.shared().map_err(|error| format!("Could not open the workspace. {error}"))?;
            work(&session.fleet, &self.0.root)
        })
    }
}

/// The `tod-agentd` of this program's build, to start (or replace an older
/// daemon with): the one installed beside this program, else, for a build in
/// a checkout (`frontends/tod-zgx/target/`, where nothing builds one), the
/// checkout's own, built now with `tod-cli` when missing or of another build.
/// The daemon's build stamp is a hash of its source, so the checkout's build
/// matches this one when both come from the same source.
fn daemon_executable() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let name = format!("tod-agentd{}", std::env::consts::EXE_SUFFIX);
    if let Some(directory) = tod_store::install::program_dir() {
        let beside = directory.join(&name);
        if beside.is_file() {
            return Ok(beside);
        }
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).canonicalize().ok();
    let Some(manifest) = manifest.filter(|m| exe.starts_with(m.join("target"))) else {
        return Err(format!(
            "tod-agentd is not installed beside {}; install tod, tod-cli and tod-agentd there",
            exe.display()
        )
        .into());
    };
    let checkout = manifest.join("../..").canonicalize()?;
    const PROFILE: &str = "dev-fast";
    let executable = checkout.join("target").join(PROFILE).join(&name);
    if stamp_of(&executable).as_deref() != Some(tod_agentd_client::BUILD_STAMP) {
        eprintln!(
            "tod-zgx: building tod-agentd and tod-cli in {} (profile {PROFILE}) to match this build…",
            checkout.display()
        );
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = std::process::Command::new(&cargo)
            .current_dir(&checkout)
            .args(["build", "--profile", PROFILE, "-p", "tod", "-p", "tod-cli"])
            .env_remove("CARGO_TARGET_DIR")
            .status()
            .map_err(|e| format!("run cargo ({}) in {}: {e}", cargo.to_string_lossy(), checkout.display()))?;
        if !status.success() {
            return Err(format!(
                "`cargo build --profile {PROFILE} -p tod -p tod-cli` in {} failed ({status})",
                checkout.display()
            )
            .into());
        }
        let built = stamp_of(&executable);
        if built.as_deref() != Some(tod_agentd_client::BUILD_STAMP) {
            return Err(format!(
                "{} reports build {built:?} after building, not this program's {}: the checkout's source differs from the source tod-zgx was built from; rebuild tod-zgx",
                executable.display(),
                tod_agentd_client::BUILD_STAMP
            )
            .into());
        }
    }
    Ok(executable)
}

/// The build stamp `executable` reports, or `None` when it is missing or says nothing.
fn stamp_of(executable: &Path) -> Option<String> {
    let out = std::process::Command::new(executable).arg("--build-stamp").output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// How often a read-only window looks at the data root's files.
const WATCH_POLL: std::time::Duration = std::time::Duration::from_millis(400);

/// What a watched file looks like: nothing if it is not there (a WAL file is only
/// there while a writer has the database open), else its modified time and size.
type Fingerprint = Option<(std::time::SystemTime, u64)>;

fn fingerprint(path: &Path) -> Result<Fingerprint, String> {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let modified = meta.modified().map_err(|error| format!("Cannot follow changes to {}: {error}", path.display()))?;
            Ok(Some((modified, meta.len())))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Cannot follow changes to {}: {error}", path.display())),
    }
}

fn fingerprints(paths: &[PathBuf]) -> Result<Vec<Fingerprint>, String> {
    paths.iter().map(|path| fingerprint(path)).collect()
}

/// Follow `paths` for changes without touching them: a message on `tx` once they
/// have changed and then stopped changing for `settle` (a burst is one message).
/// The files as they are now are the starting point, so a change made after this
/// returns is never missed. A file that cannot be looked at is an error here, and
/// one that stops being lookable later is sent as an error, which ends the watch.
/// Ends when `tx` is closed.
pub(crate) fn watch_files(
    paths: Vec<PathBuf>,
    poll: std::time::Duration,
    settle: std::time::Duration,
    tx: tokio::sync::mpsc::UnboundedSender<Result<(), String>>,
) -> Result<(), String> {
    let mut seen = fingerprints(&paths)?;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(poll);
            if tx.is_closed() {
                return;
            }
            let mut now = match fingerprints(&paths) {
                Ok(now) => now,
                Err(error) => {
                    let _ = tx.send(Err(error));
                    return;
                }
            };
            if now == seen {
                continue;
            }
            // Let the writes settle, then announce once.
            loop {
                std::thread::sleep(settle);
                let later = match fingerprints(&paths) {
                    Ok(later) => later,
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        return;
                    }
                };
                if later == now {
                    break;
                }
                now = later;
            }
            seen = now;
            if tx.send(Ok(())).is_err() {
                return;
            }
        }
    });
    Ok(())
}

impl Backend {
    pub fn open(root: &Path, read_only: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let root = root.canonicalize()?;
        if !root.join("tod.db").is_file() {
            return Err(format!("No TOD data root at {}", root.display()).into());
        }
        if read_only {
            // Reading never migrates (that is a write): a root this build would
            // have to upgrade is refused first, before anything else opens it.
            tod_store::fleet::schema::check_readable_as_is(&root.join("tod.db"))?;
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let executable = if read_only {
            // Nothing starts or contacts a daemon.
            READ_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
            None
        } else {
            let paths = tod_agentd_client::Paths::new(&root);
            let executable = daemon_executable()?;
            if tod_agentd_client::client::connect(&paths)
                .is_none_or(|connection| connection.info.stamp != tod_agentd_client::BUILD_STAMP)
            {
                tod_agentd_client::client::ensure_running(&root, &executable).map_err(|error| {
                    format!("Could not start the TOD daemon for {}: {error:#}", root.display())
                })?;
            }
            Some(executable)
        };
        tod_store::set_data_root(root.clone());
        Ok(Self {
            access: Arc::new(StoreAccess {
                root,
                executable,
                opening: Mutex::new(()),
                session: Mutex::new(None),
                history: Default::default(),
            }),
            runtime: Arc::new(runtime),
        })
    }

    /// A reader of the scratch data root `--smoke-test` seeds: it reads through
    /// a client that refuses every write, starts and contacts no daemon, and
    /// does not turn on the process-wide `--read-only` flag (the smoke test
    /// checks that a window which is not read-only allows writes).
    pub fn open_scratch(root: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let root = root.canonicalize()?;
        if !root.join("tod.db").is_file() {
            return Err(format!("No TOD data root at {}", root.display()).into());
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        tod_store::set_data_root(root.clone());
        Ok(Self {
            access: Arc::new(StoreAccess {
                root,
                executable: None,
                opening: Mutex::new(()),
                session: Mutex::new(None),
                history: Default::default(),
            }),
            runtime: Arc::new(runtime),
        })
    }

    /// Whether this window only reads.
    /// The user's data changes ⌘Z and ⌘⇧Z reach (`tod_store::fleet::command_log`,
    /// kept by `tod-agentd` for every window and `tod-cli` on this data root):
    /// the undo stack oldest first, then the redo stack. Empty until the store
    /// is open, and in a read-only window. In memory: safe on the UI thread.
    pub fn data_steps(&self) -> Vec<crate::shell::view::DataStep> {
        let Some(log) = self.access.history.get() else { return Vec::new() };
        let summaries = log.lock().map(|log| log.summaries()).unwrap_or_default();
        summaries
            .into_iter()
            .map(|entry| crate::shell::view::DataStep {
                id: entry.id.to_string(),
                label: entry.label,
                at: entry.created_at,
                undone_at: entry.undone_at,
                target: entry.target.map(|t| (t.kind, t.id)),
            })
            .collect()
    }

    /// Undo (`back`) or redo the data change `id`, through `tod-agentd`, off
    /// the UI thread: its label. Refused, naming it, when another change
    /// came after it.
    pub fn data_step(
        &self,
        id: String,
        back: bool,
        resolution: Option<tod_store::fleet::command_log::Resolution>,
    ) -> tokio::task::JoinHandle<Result<crate::shell::view::StepResult, String>> {
        use crate::shell::view::StepResult;
        use tod_store::fleet::command_log::StepOutcome;
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            refuse_write(if back { "Undo" } else { "Redo" })?;
            let id: uuid::Uuid = id.parse().map_err(|_| format!("{id} is not a change on the undo stack."))?;
            let (_opening, session) = access.open().map_err(|error| format!("{error}"))?;
            match session.fleet.step_entry(id, back, resolution).map_err(|error| format!("{error:#}"))? {
                StepOutcome::Done(label) => Ok(StepResult::Done(label)),
                StepOutcome::Conflict(conflict) => Ok(StepResult::Conflict(conflict)),
            }
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.access.executable.is_none()
    }

    /// The saved views and collections (`tod_store::saved_views`), and whether
    /// the shipped configuration was ever written.
    pub fn saved_config(
        &self,
    ) -> Result<(tod_store::saved_views::Views, Vec<tod_store::saved_views::Collection>), Box<dyn std::error::Error>> {
        let _entered = self.runtime.enter();
        let (_opening, session) = self.access.open()?;
        Ok(session.fleet.read(|conn| {
            Ok((tod_store::saved_views::views(conn)?, tod_store::saved_views::collections(conn)?))
        })?)
    }

    /// The version of the shipped defaults the data root has received
    /// (`tod_store::saved_views::defaults_version`).
    pub fn saved_defaults_version(&self) -> Result<i64, Box<dyn std::error::Error>> {
        let _entered = self.runtime.enter();
        let (_opening, session) = self.access.open()?;
        Ok(session.fleet.read(tod_store::saved_views::defaults_version)?)
    }

    /// Write one change and return the store's answer, now. For the shipped
    /// defaults an older data root receives before the window opens.
    pub fn write_saved_answer(&self, op: tod_store::saved_views::Op) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let _entered = self.runtime.enter();
        let (_opening, session) = self.access.open()?;
        Ok(session
            .fleet
            .interview(tod_store::interview::ACTOR_USER, tod_store::interview::InterviewCommand::SavedViews(op))?)
    }

    /// The saved views and collections again, off the UI thread (after
    /// another process may have changed them).
    pub fn reload_saved(
        &self,
    ) -> tokio::task::JoinHandle<Result<(tod_store::saved_views::Views, Vec<tod_store::saved_views::Collection>), String>>
    {
        let backend = self.clone();
        self.runtime.spawn_blocking(move || backend.saved_config().map_err(|error| format!("{error:#}")))
    }

    /// Write one change to the saved views and collections, now. For the
    /// first run's seeding, before the window opens.
    pub fn write_saved_now(&self, op: tod_store::saved_views::Op) -> Result<(), Box<dyn std::error::Error>> {
        let _entered = self.runtime.enter();
        let (_opening, session) = self.access.open()?;
        session
            .fleet
            .interview(tod_store::interview::ACTOR_USER, tod_store::interview::InterviewCommand::SavedViews(op))?;
        Ok(())
    }

    /// Where the window's changes to views and collections go: one writer
    /// thread, so they land in the order made, off the UI thread. A write that
    /// fails is sent on `errors`, saying what was not saved.
    pub fn saved_writer(
        &self,
        errors: tokio::sync::mpsc::UnboundedSender<String>,
    ) -> (Rc<dyn Fn(tod_store::saved_views::Op)>, crate::saved::Asker) {
        type Reply = Option<tokio::sync::oneshot::Sender<Result<(), String>>>;
        let (tx, rx) = std::sync::mpsc::channel::<(tod_store::saved_views::Op, Reply)>();
        let access = self.access.clone();
        std::thread::spawn(move || {
            while let Ok((op, reply)) = rx.recv() {
                let what = match &op {
                    tod_store::saved_views::Op::PutView { name, .. } => format!("the view {name}"),
                    tod_store::saved_views::Op::DeleteView { name } => format!("the deletion of view {name}"),
                    tod_store::saved_views::Op::RenameView { from, .. } => format!("the renaming of view {from}"),
                    tod_store::saved_views::Op::SetCurrent { name } => format!("the choice of view {name}"),
                    tod_store::saved_views::Op::PutCollection { collection, .. } => format!("the collection {}", collection.name),
                    tod_store::saved_views::Op::DeleteCollection { id } => format!("the deletion of collection {id}"),
                    tod_store::saved_views::Op::Seed { .. } => "the shipped views".to_string(),
                    tod_store::saved_views::Op::ApplyDefaults { version, .. } => format!("the shipped defaults (version {version})"),
                };
                let written = access.shared().map_err(|error| error.to_string()).and_then(|session| {
                    session
                        .fleet
                        .interview(tod_store::interview::ACTOR_USER, tod_store::interview::InterviewCommand::SavedViews(op))
                        .map(|_| ())
                        .map_err(|error| format!("{error:#}"))
                });
                match (written, reply) {
                    // Asked: the asker is told, and shows it where it was asked.
                    (result, Some(reply)) => {
                        // Dropped only when the asker's window is gone.
                        if reply.send(result.map_err(|error| format!("Could not save {what}. {error}"))).is_err() {
                            eprintln!("the asker of {what} is gone");
                        }
                    }
                    (Err(error), None) => {
                        // Fails only once the window is gone, with no one left to tell.
                        if errors.send(format!("Could not save {what}. {error}")).is_err() {
                            eprintln!("no one is left to tell that {what} was not saved");
                        }
                    }
                    (Ok(()), None) => {}
                }
            }
        });
        let fire = tx.clone();
        let ask = tx;
        (
            Rc::new(move |op| {
                // The writer thread only ends with the window.
                if fire.send((op, None)).is_err() {
                    eprintln!("the saved-views writer has stopped");
                }
            }),
            Rc::new(move |op| {
                let (reply, answer) = tokio::sync::oneshot::channel();
                if let Err(failed) = ask.send((op, Some(reply))) {
                    if let Some(reply) = failed.0.1 {
                        if reply.send(Err("The saved-views writer has stopped.".into())).is_err() {
                            eprintln!("the saved-views writer has stopped and its asker is gone");
                        }
                    }
                }
                answer
            }),
        )
    }

    /// Every outline and node in the data root as collection items, with each
    /// node's status, and the decisions waiting on the user. Read only.
    pub fn load_collection(
        &self,
    ) -> Result<(Vec<crate::collection::Item>, Vec<Decision>), Box<dyn std::error::Error>> {
        let _entered = self.runtime.enter();
        let (_opening, session) = self.access.open()?;
        let standings = tod_core::next_actor::compute(&session.fleet, &self.access.root)?;
        let loaded = session.fleet.read(|conn| {
            let mut items = tod_core::collection::items_of(conn, &standings)?;
            // Lessons, patterns, changes, analyses and metrics are items too.
            let improvement = Self::improvement_items(conn, &items)?;
            items.extend(improvement);
            let decisions = tod_store::decisions::DecisionRepo::new(conn)
                .list_open()?
                .into_iter()
                .filter(|decision| {
                    decision.status == tod_store::decisions::DECISION_PENDING
                        || decision.status == tod_store::decisions::DECISION_TRIAGE
                })
                .map(|decision| {
                    let brief = tod_core::blocker_brief::decision(conn, &decision);
                    brief.map(|brief| Decision {
                    trying: decision.status == tod_store::decisions::DECISION_TRIAGE,
                    text: None,
                    corrections: Vec::new(),
                    brief: crate::collection::decision::Brief {
                        effects: brief.options.iter().map(|o| o.effect.clone().map(Into::into)).collect(),
                        recommended: brief.options.iter().position(|o| o.recommended),
                        asked_by: brief.asked_by.map(Into::into),
                        triaged: brief.triaged,
                        found: brief.found.into_iter().map(Into::into).collect(),
                        requirements: brief.requirements.into_iter().map(Into::into).collect(),
                        diagram: brief.diagram.as_ref().map(Into::into),
                    },
                    id: decision.id.to_string().into(),
                    item: decision.node_id.to_string().into(),
                    question: tod_core::request_brief::of(&decision)
                        .map_or(decision.question, |brief| brief.markdown())
                        .into(),
                    options: decision.options.into_iter().map(Into::into).collect(),
                    answer: None,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok((items, decisions))
        })?;
        Ok(loaded)
    }

    /// Items and decisions again, off the UI thread (after the data changed).
    pub fn reload_collection(
        &self,
    ) -> tokio::task::JoinHandle<Result<(Vec<crate::collection::Item>, Vec<Decision>), String>> {
        let backend = self.clone();
        self.runtime.spawn_blocking(move || {
            backend.load_collection().map_err(|error| format!("{error:#}"))
        })
    }

    /// One message for every change to the data root, whoever made it (this
    /// app, the daemon, `tod-cli`): the store's own change notices
    /// (`FleetStore::subscribe_changes`), which also cover commits made on
    /// other connections. A burst of commits is one message, sent once the
    /// writes settle. A message that is an error says why changes can no
    /// longer be followed; nothing is dropped silently.
    pub fn changes(&self) -> tokio::sync::mpsc::UnboundedReceiver<Result<(), String>> {
        use tokio::sync::broadcast::error::{RecvError, TryRecvError};
        const SETTLE: std::time::Duration = std::time::Duration::from_millis(150);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let access = self.access.clone();
        if self.is_read_only() {
            // No daemon, no commits of our own: the only notice there can be is
            // the files changing under us. They are only looked at, never written.
            let db = access.root.join("tod.db");
            let wal = access.root.join("tod.db-wal");
            if let Err(error) = watch_files(vec![db, wal], WATCH_POLL, SETTLE, tx.clone()) {
                let _ = tx.send(Err(error));
            }
            return rx;
        }
        std::thread::spawn(move || {
            let mut changes = match access.shared() {
                Ok(session) => session.fleet.subscribe_changes(),
                Err(error) => {
                    let _ = tx.send(Err(format!("Cannot follow changes to the data. {error}")));
                    return;
                }
            };
            loop {
                match changes.blocking_recv() {
                    Ok(()) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => {
                        let _ = tx.send(Err("Stopped following changes to the data: the store closed.".into()));
                        return;
                    }
                }
                // Let the writes settle, then announce once.
                loop {
                    std::thread::sleep(SETTLE);
                    let mut more = false;
                    loop {
                        match changes.try_recv() {
                            Ok(()) | Err(TryRecvError::Lagged(_)) => more = true,
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Closed) => {
                                let _ = tx.send(Err("Stopped following changes to the data: the store closed.".into()));
                                return;
                            }
                        }
                    }
                    if !more {
                        break;
                    }
                }
                if tx.send(Ok(())).is_err() {
                    return;
                }
            }
        });
        rx
    }

    /// The palette's and the Tasks panel's records again, off the UI thread.
    pub fn reload_records(&self) -> tokio::task::JoinHandle<Result<Vec<Record>, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            load_records(&session.fleet).map_err(|error| format!("{error:#}"))
        })
    }

    /// Record the user's answer to a decision (`option` is 1-based, as the store has it).
    /// Goes through the daemon when one runs. Off the UI thread.
    /// Record the user's answer: an option (0-based) or their own words.
    pub fn answer_decision(
        &self,
        id: String,
        given: crate::collection::decision::Given,
    ) -> tokio::task::JoinHandle<Result<(), String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let record = || -> Result<(), Box<dyn std::error::Error>> {
                let id: uuid::Uuid = id.parse()?;
                let (_opening, session) = access.open()?;
                let fleet = &session.fleet;
                let found = fleet.read(|conn| tod_store::decisions::DecisionRepo::new(conn).get(id))?;
                let status = found.map(|d| d.status).unwrap_or_default();
                if let crate::collection::decision::Given::Correction(text) = &given {
                    if status != tod_store::decisions::DECISION_ANSWERED {
                        return Err("Only an answered request takes a correction.".into());
                    }
                    // A later answer appends to the request's answer log; the
                    // agent reads it with the answer.
                    tod_core::lifecycle::answer::record_decision_answer(
                        fleet,
                        id,
                        None,
                        Some(format!("Correction from the user: {}", text.trim())),
                    )?;
                    return Ok(());
                }
                if status != tod_store::decisions::DECISION_PENDING {
                    return Err("This request is no longer waiting for an answer.".into());
                }
                match &given {
                    crate::collection::decision::Given::Option(index) => {
                        tod_core::lifecycle::answer::record_decision_answer(fleet, id, Some(index + 1), None)?
                    }
                    crate::collection::decision::Given::Text(text) => {
                        tod_core::lifecycle::answer::record_decision_answer(fleet, id, None, Some(text.clone()))?
                    }
                    crate::collection::decision::Given::Correction(_) => unreachable!("handled above"),
                };
                Ok(())
            };
            record().map_err(|error| format!("Could not record the answer. {error}"))
        })
    }

    /// The task's open draft, as Resolve blockers shows it.
    pub fn load_draft(&self, task: String) -> tokio::task::JoinHandle<Result<tod_core::draft_handoff::Draft, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let node: uuid::Uuid = task.parse().map_err(|error| format!("Could not read the draft. {error}"))?;
            let session = access.shared().map_err(|error| format!("Could not read the draft. {error}"))?;
            tod_core::draft_handoff::read(&access.root, &session.fleet, node)
                .map_err(|error| format!("Could not read the draft. {error}"))
        })
    }

    /// Mark the task's draft ready with `reviewer` and `priority`.
    pub fn mark_draft_ready(
        &self,
        task: String,
        reviewer: String,
        priority: Option<String>,
    ) -> tokio::task::JoinHandle<Result<(), String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("Could not mark the draft ready. {error}");
            let node: uuid::Uuid = task.parse().map_err(|e: uuid::Error| fail(e.to_string()))?;
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            tod_core::draft_handoff::mark_ready(&access.root, &session.fleet, node, &reviewer, priority.as_deref())
                .map_err(fail)
        })
    }

    /// Send the task back to implementation with the user's note.
    pub fn send_draft_back(&self, task: String, note: String) -> tokio::task::JoinHandle<Result<(), String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("Could not send the draft back. {error}");
            let node: uuid::Uuid = task.parse().map_err(|e: uuid::Error| fail(e.to_string()))?;
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            tod_core::draft_handoff::send_back(&session.fleet, node, &note).map_err(fail)
        })
    }

    /// The Shepherd's state and the tasks it holds (`tod_store::shepherd`).
    pub fn load_shepherd(&self) -> tokio::task::JoinHandle<Result<crate::collection::shepherd::Board, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("Could not read the Shepherd. {error}");
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            let (state, tasks, totals, fixes, source) = session
                .fleet
                .read(|conn| {
                    Ok((
                        tod_store::shepherd::state(conn)?,
                        tod_store::shepherd::tasks(conn)?,
                        tod_core::shepherd::totals(conn)?,
                        tod_core::shepherd::fixes(conn)?,
                        tod_store::shepherd::source(conn)?,
                    ))
                })
                .map_err(|e| fail(format!("{e:#}")))?;
            let triage = tod_store::settings::TodSettings::load_from_path(
                &tod_store::paths::TodPaths::at(&access.root).settings_path(),
            )
            .map_err(|e| format!("Could not read tod's settings. {e:#}"))?
            .lifecycle
            .triage;
            Ok(crate::collection::shepherd::Board {
                triage,
                source,
                enabled: state.enabled,
                paused: state.paused,
                slots: state.slots,
                day_limit_usd: state.day_limit_usd,
                moved: totals.moved,
                micros: totals.micros,
                fixes: fixes
                    .into_iter()
                    .map(|fix| crate::collection::shepherd::Fix {
                        summary: fix.summary,
                        status: fix.status,
                        applied_ref: fix.applied_ref,
                        lessons: fix.lessons.into_iter().map(|id| id.to_string()).collect(),
                        tasks: fix.nodes.into_iter().map(|n| n.to_string().into()).collect(),
                    })
                    .collect(),
                tasks: tasks
                    .into_iter()
                    .map(|task| crate::collection::shepherd::Held {
                        id: task.node_id.to_string().into(),
                        group: task.group,
                        why: task.why,
                        step: task.step,
                        attempts: task.attempts,
                        first: task.first,
                    })
                    .collect(),
            })
        })
    }

    /// The notices `tod-agentd` made (`tod_store::machine_settings`) and the
    /// tasks muted.
    pub fn load_notices(&self) -> tokio::task::JoinHandle<Result<crate::collection::notices::Board, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("Could not read the notices. {error}");
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            let (notices, muted) = session
                .fleet
                .read(|conn| Ok((tod_store::machine_settings::notices(conn)?, tod_store::machine_settings::muted_nodes(conn)?)))
                .map_err(|e| fail(format!("{e:#}")))?;
            Ok(crate::collection::notices::Board::new(notices, muted.into_iter().map(|n| n.to_string()).collect()))
        })
    }

    /// Read a notice, or mute or unmute a task, as the user.
    pub fn notices_act(&self, act: crate::collection::notices::Act) -> tokio::task::JoinHandle<Result<(), String>> {
        use crate::collection::notices::Act;
        use tod_store::machine_settings::Op;
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("The notices change was refused. {error}");
            refuse_write("The notices change").map_err(fail)?;
            let at = chrono::Utc::now().timestamp_millis();
            let op = match &act {
                Act::Read(key) => Op::ReadNotices { keys: vec![key.clone()], all: false, at },
                Act::ReadAll => Op::ReadNotices { keys: vec![], all: true, at },
                Act::Mute(node, muted) => Op::Mute { node: node.parse().map_err(|e: uuid::Error| fail(e.to_string()))?, muted: *muted, at },
            };
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            session
                .fleet
                .interview(tod_store::interview::ACTOR_USER, tod_store::interview::InterviewCommand::MachineSettings(op))
                .map(|_| ())
                .map_err(|e| fail(format!("{e:#}")))
        })
    }

    /// Steer the Shepherd as the user: on or off, pause or resume, a task's turn.
    pub fn shepherd_act(&self, act: crate::collection::shepherd::Act) -> tokio::task::JoinHandle<Result<(), String>> {
        use crate::collection::shepherd::Act;
        use tod_store::shepherd::Op;
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let fail = |error: String| format!("The Shepherd refused. {error}");
            refuse_write("The Shepherd change").map_err(fail)?;
            if let Act::Triage(on) = act {
                let path = tod_store::paths::TodPaths::at(&access.root).settings_path();
                let mut settings = tod_store::settings::TodSettings::load_from_path(&path)
                    .map_err(|e| format!("Could not read tod's settings. {e:#}"))?;
                settings.lifecycle.triage = on;
                return settings.save_to_path(&path).map_err(|e| format!("Could not save tod's settings. {e:#}"));
            }
            // A problem in tod is its lessons, settled as the user.
            if let Act::Fixed(ids) | Act::Unfixed(ids) | Act::Dismiss(ids) | Act::Reopen(ids) = &act {
                use tod_store::lessons::Op as Lesson;
                let ids: Vec<uuid::Uuid> =
                    ids.iter().map(|id| id.parse().map_err(|e: uuid::Error| fail(e.to_string()))).collect::<Result<_, _>>()?;
                let ops = match &act {
                    Act::Fixed(_) => vec![Lesson::Apply { ids, applied_ref: crate::collection::shepherd::BY_USER.into() }],
                    Act::Unfixed(_) => vec![Lesson::Unapply { ids }],
                    Act::Dismiss(_) => ids.into_iter().map(|id| Lesson::Decline { id }).collect(),
                    _ => ids.into_iter().map(|id| Lesson::Reopen { id }).collect(),
                };
                let session = access.shared().map_err(|e| fail(e.to_string()))?;
                for op in ops {
                    session
                        .fleet
                        .interview(tod_store::interview::ACTOR_USER, tod_store::interview::InterviewCommand::Lessons(op))
                        .map_err(|e| fail(format!("{e:#}")))?;
                }
                return Ok(());
            }
            let at = chrono::Utc::now().timestamp_millis();
            let node = |id: &str| id.parse::<uuid::Uuid>().map_err(|e| fail(e.to_string()));
            let op = match &act {
                Act::Fixed(_) | Act::Unfixed(_) | Act::Dismiss(_) | Act::Reopen(_) => unreachable!("handled above"),
                Act::Enable(on) => Op::Enable { on: *on, at },
                Act::Pause(paused) => Op::Pause { paused: *paused, at },
                Act::Next(id) => Op::DoNext { node: node(id)?, at },
                Act::NotNext(id) => Op::NotNext { node: node(id)?, at },
                Act::Limits(slots, day_limit_usd) => Op::Limits { slots: *slots, day_limit_usd: *day_limit_usd, at },
                Act::Source(collection) => Op::Source { collection: collection.clone(), at },
                Act::Triage(_) => unreachable!("handled above"),
                Act::Leave(id) => Op::Leave { node: node(id)?, at },
                Act::GiveBack(id) => Op::GiveBack { node: node(id)?, at },
            };
            let session = access.shared().map_err(|e| fail(e.to_string()))?;
            session
                .fleet
                .interview(tod_store::interview::ACTOR_USER, tod_store::interview::InterviewCommand::Shepherd(op))
                .map(|_| ())
                .map_err(|e| fail(format!("{e:#}")))
        })
    }

    /// How often each palette command was run, from the data root's `tod.db`
    /// (`tod_store::machine_settings`). An existing `--state` file's counts are
    /// taken in once first (`legacy`, left where it is). Runs before any window
    /// exists; a read-only window only reads, and takes nothing in.
    pub fn load_usage(&self, legacy: &Path) -> Result<BTreeMap<String, u32>, Box<dyn std::error::Error>> {
        use tod_store::machine_settings::{self as machine, Op};
        let (_opening, session) = self.access.open()?;
        let fleet = &session.fleet;
        let done = fleet.read(|conn| machine::imported(conn, machine::IMPORT_COMMAND_USES))?;
        if !done && !read_only() {
            let uses = match std::fs::read(legacy) {
                Ok(data) => Some(
                    serde_json::from_slice::<BTreeMap<String, u32>>(&data)
                        .map_err(|error| format!("Could not read {}. {error}", legacy.display()))?,
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(format!("Could not read {}. {error}", legacy.display()).into()),
            };
            fleet
                .interview(
                    tod_store::interview::ACTOR_USER,
                    tod_store::interview::InterviewCommand::MachineSettings(Op::ImportCommandUses { uses, at: tod_store::outline::now_ms() }),
                )
                .map_err(|error| format!("Could not take in the command counts of {}. {error:#}", legacy.display()))?;
        }
        Ok(fleet.read(machine::command_uses)?)
    }

    /// Add `uses` (command, times) to the stored counts, off the UI thread.
    pub fn add_uses(&self, uses: Vec<(String, u32)>) -> tokio::task::JoinHandle<Result<(), String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let (_opening, session) = access.open().map_err(|error| format!("{error}"))?;
            session
                .fleet
                .interview(
                    tod_store::interview::ACTOR_USER,
                    tod_store::interview::InterviewCommand::MachineSettings(tod_store::machine_settings::Op::AddCommandUses { uses }),
                )
                .map(|_| ())
                .map_err(|error| format!("{error:#}"))
        })
    }

    pub fn load(
        &self,
        frequency: BTreeMap<String, u32>,
    ) -> Result<Workspace, Box<dyn std::error::Error>> {
        let _entered = self.runtime.enter();
        let (_opening, session) = self.access.open()?;
        Ok(Workspace::live(load_records(&session.fleet)?, frequency))
    }

    pub fn run(
        &self,
        effect: &Effect,
    ) -> Option<(
        &'static str,
        tokio::task::JoinHandle<Result<String, String>>,
    )> {
        let Effect::Run { command, targets } = effect else {
            return None;
        };
        let verb = match *command {
            "pause" => Verb::Pause,
            "resume" => Verb::Resume,
            _ => return None,
        };
        let access = self.access.clone();
        let targets = targets.clone();
        let task = self.runtime.spawn_blocking(move || {
            let [node] = targets.as_slice() else {
                return Err("Choose one task to control its runner.".into());
            };
            refuse_write("The runner change")?;
            access.with_daemon(|| {
                let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
                run_runner(&session, node, verb).map_err(|error| format!("{error:#}"))
            })
        });
        Some((command, task))
    }

    pub fn load_chat(
        &self,
        mut context: crate::chat::Context,
    ) -> tokio::task::JoinHandle<Result<(crate::chat::Context, Vec<crate::chat::Session>), String>> {
        use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
        use tod_store::fleet::node_actions::resolve_files_for_node;

        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            // Reading a conversation writes nothing; a read-only window shows it
            // and never starts an agent or sends a turn (`Context::read_only`).
            let load = || -> Result<_, Box<dyn std::error::Error>> {
                let id = context.key.parse()?;
                let (_opening, session) = access.open()?;
                let (cwd, focus, previous) = session.fleet.read(|conn| {
                    let focus = tod_core::conversation::context::focus_selection(conn, Focus::Node(id))?;
                    let cwd = resolve_files_for_node(conn, &context.key)?
                        .and_then(|files| files.worktree_dir().or_else(|| files.repo_dir()))
                        .and_then(|dir| dir.host_path().map(Path::to_owned));
                    let repo = ConversationRepo::new(conn);
                    let mut previous = Vec::new();
                    for conversation in repo.conversations_for_focus(Focus::Node(id))? {
                        if conversation.protocol == ProtocolKind::Outline {
                            let turns = repo.turns(conversation.id)?;
                            previous.push(crate::chat::Session::from_tod(conversation, turns));
                        }
                    }
                    Ok((cwd, focus, previous))
                })?;
                context.cwd = cwd.filter(|path| path.is_dir());
                context.title = focus.display_title();
                if !focus.path.is_empty() {
                    context.description.push_str(&format!("\nOutline: {}", focus.path.join(" / ")));
                }
                for (label, lines) in focus.sections {
                    if !lines.is_empty() {
                        context.description.push_str(&format!("\n\n{label}\n{}", lines.join("\n")));
                    }
                }
                if read_only() {
                    context.read_only = true;
                    context.cwd = None;
                    context.note = Some("This window is read-only (--read-only): the conversation can be read, not continued.".into());
                } else if context.cwd.is_none() {
                    context.note = Some("This item has no local checkout. The agent can discuss its TOD context.".into());
                }
                Ok((context, previous))
            };
            load().map_err(|error| format!("Could not open task chat. {error}"))
        })
    }

    pub fn load_decision_chat(
        &self,
        task: String,
        decision_id: uuid::Uuid,
    ) -> tokio::task::JoinHandle<Result<(crate::chat::Context, Vec<crate::chat::Session>), String>> {
        use crate::chat::{Context, Harness, Session as ChatSession};
        use tod_store::{
            conversation::ConversationRepo,
            decisions::{DECISION_PENDING, DecisionRepo},
            fleet::node_actions::resolve_agent_for_node,
        };

        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            refuse_write("A chat with an agent")?;
            let load = || -> Result<_, Box<dyn std::error::Error>> {
                let task_id = task.parse()?;
                let (_opening, session) = access.open()?;
                Ok(session.fleet.read(|conn| {
                    let decision = DecisionRepo::new(conn).get(decision_id)?
                        .filter(|decision| decision.node_id == task_id && decision.status == DECISION_PENDING)
                        .ok_or_else(|| std::io::Error::other("This task is no longer waiting for that decision."))?;
                    let node = NodeRepo::new(conn).get(task_id)?
                        .ok_or_else(|| std::io::Error::other("The task is no longer available."))?;
                    let mut description = String::from(
                        "Help the user understand this pending decision and compare the consequences of the options. The user records their answer in TOD. Keep the discussion advisory.\n\n",
                    );
                    description.push_str(&tod_core::conversation::triage::render_discussion(conn, &decision)?);
                    let issue = tod_store::linear_collection::issue_for_task(conn, task_id)?;
                    if let Some(issue) = &issue {
                        use std::fmt::Write;
                        writeln!(description, "\n### Linked Linear issue {}\n\n{}", issue.identifier, issue.url)?;
                        if let Some(body) = &issue.description {
                            writeln!(description, "\n{}", body.chars().take(8_000).collect::<String>())?;
                        }
                    }

                    let conversations = ConversationRepo::new(conn);
                    let mut previous = Vec::new();
                    for id in [decision.conversation_id, decision.triage_conversation_id].into_iter().flatten() {
                        if previous.iter().any(|(loaded, _)| *loaded == id) {
                            continue;
                        }
                        if let Some(conversation) = conversations.get(id)? {
                            previous.push((id, ChatSession::from_tod(conversation, conversations.turns(id)?)));
                        }
                    }
                    let provider = resolve_agent_for_node(conn, &task)?.and_then(|resolved| resolved.agent.platform);
                    let preferred_harness = match provider.as_deref() {
                        Some("open_ai" | "openai" | "codex") => Some(Harness::Codex),
                        Some("claude") => Some(Harness::Claude),
                        _ => None,
                    };
                    let title = node.display_title();
                    Ok((Context {
                        key: format!("decision:{decision_id}"),
                        title: format!("Discuss · {title}"),
                        note: Some(decision.question),
                        description,
                        decision_discussion: true,
                        preferred_harness,
                        ..Default::default()
                    }, previous.into_iter().map(|(_, session)| session).collect()))
                })?)
            };
            load().map_err(|error| format!("Could not open decision chat. {error}"))
        })
    }

    pub fn load_outline(&self, id: String) -> tokio::task::JoinHandle<Result<OutlineData, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let load = || -> Result<OutlineData, Box<dyn std::error::Error>> {
                let id = id.parse()?;
                let (_opening, session) = access.open()?;
                let fleet = &session.fleet;
                let outline = fleet.read(|conn| {
                    let Some(list) = ListRepo::new(conn).get(id)? else {
                        return Ok(None);
                    };
                    let mut outline = OutlineData::new(list.title);
                    for row in TreeLoader::new(conn).flatten_all(id)? {
                        let task = row.capabilities.contains(&Capability::Lifecycle)
                            && tod_store::fleet::node_actions::is_task_node(conn, row.node.id)?;
                        let kind = row_kind(task, row.capabilities.contains(&Capability::Spec));
                        outline.push(row, kind);
                    }
                    Ok(Some(outline))
                })?;
                outline.ok_or_else(|| "This saved outline is no longer in the workspace.".into())
            };
            load().map_err(|error| format!("Could not open saved outline. {error}"))
        })
    }

    pub fn load_lifecycle(&self, id: String) -> tokio::task::JoinHandle<Result<Data, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let load = || -> Result<Data, Box<dyn std::error::Error>> {
                let (_opening, session) = access.open()?;
                let fleet = &session.fleet;
                read_lifecycle(fleet, &id)
            };
            load().map_err(|error| format!("Could not load lifecycle details. {error}"))
        })
    }

    /// The data root this window works in.
    pub fn root(&self) -> &Path {
        &self.access.root
    }

    /// The open store, for Settings' managers to run slow work on a thread of
    /// their own (the work reads and writes the store, runs git, Docker or the
    /// network, so never on the UI thread).
    pub fn fleet_access(&self) -> FleetAccess {
        FleetAccess(self.access.clone())
    }

    pub fn load_improvement_settings(&self) -> tokio::task::JoinHandle<Result<Vec<String>, String>> {
        let root = self.access.root.clone();
        self.runtime.spawn_blocking(move || {
            tod_core::self_improvement::settings::load(&root).map_err(|error| format!("{error:#}"))
        })
    }

    pub fn save_improvement_settings(
        &self,
        original: Vec<String>,
        values: Vec<String>,
    ) -> tokio::task::JoinHandle<Result<Vec<String>, String>> {
        let root = self.access.root.clone();
        self.runtime.spawn_blocking(move || {
            refuse_write("Saving the self-improvement settings")?;
            tod_core::self_improvement::settings::save(&root, &original, &values)
                .map_err(|error| format!("{error:#}"))
        })
    }

    pub fn save_lifecycle_agent(
        &self,
        id: String,
        key: &'static str,
        skills: Option<String>,
        model: String,
        effort: String,
    ) -> tokio::task::JoinHandle<Result<Data, String>> {
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let save = || -> Result<Data, Box<dyn std::error::Error>> {
                let node = id.parse()?;
                let (_opening, session) = access.open()?;
                let fleet = &session.fleet;
                let (enabled, mut skill_map, mut agents) = fleet.read(|conn| {
                    Ok((
                        NodeRepo::new(conn)
                            .list_capabilities(node)?
                            .contains(&Capability::LifecycleConfig),
                        lifecycle_config::skills(conn, node)?,
                        lifecycle_config::agents(conn, node)?,
                    ))
                })?;
                if !enabled || !lifecycle_config::is_phase(key) {
                    return Err(
                        "Lifecycle configuration is unavailable for this task or phase.".into(),
                    );
                }
                let original_skills = skill_map.clone();
                if lifecycle_config::takes_skills(key) {
                    if let Some(skills) = &skills {
                        skill_map.insert(key.into(), lifecycle_config::parse_list(skills)?);
                    } else {
                        skill_map.remove(key);
                    }
                }
                let original_agents = agents.clone();
                let agent = agents.entry(key.into()).or_default();
                agent.model = non_empty(model);
                agent.effort = non_empty(effort);
                if agent.is_empty() {
                    agents.remove(key);
                }
                if original_skills != skill_map {
                    fleet.enqueue_outline(OutlineMutation::SetNodeLifecycleConfig {
                        node_id: node,
                        skills: skill_map,
                    })?;
                }
                if original_agents != agents {
                    fleet.enqueue_outline(OutlineMutation::SetNodeLifecycleAgents {
                        node_id: node,
                        agents,
                    })?;
                }
                fleet.writer().flush()?;
                fleet.reload_if_stale()?;
                read_lifecycle(fleet, &id)
            };
            save().map_err(|error| format!("Could not save lifecycle settings. {error}"))
        })
    }
}

fn non_empty(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn read_lifecycle(fleet: &FleetStore, id: &str) -> Result<Data, Box<dyn std::error::Error>> {
    let node = id.parse()?;
    let data = fleet.read(|conn| {
        let repo = NodeRepo::new(conn);
        let Some(task) = repo.get(node)? else {
            return Ok(None);
        };
        let caps = repo.list_capabilities(node)?;
        let own_skills = lifecycle_config::skills(conn, node)?;
        let own_agents = lifecycle_config::agents(conn, node)?;
        let mut agents = BTreeMap::new();
        for key in lifecycle_config::PHASES {
            let skills = lifecycle_config::resolve(conn, node, key)?;
            let agent = lifecycle_config::resolve_agent(conn, node, key)?;
            let checks = lifecycle_config::resolve_checks(conn, node, key)?;
            let mut effective = Vec::new();
            if let Some((platform, _)) = agent.platform {
                effective.push(platform.label().to_owned());
            }
            if let Some((model, _)) = agent.model {
                effective.push(model);
            }
            if let Some((effort, _)) = agent.effort {
                effective.push(effort);
            }
            agents.insert(
                key,
                Agent {
                    takes_skills: lifecycle_config::takes_skills(key),
                    own_skills: own_skills
                        .get(key)
                        .map(|skills| lifecycle_config::format_list(skills)),
                    own_model: own_agents
                        .get(key)
                        .and_then(|agent| agent.model.clone())
                        .unwrap_or_default(),
                    own_effort: own_agents
                        .get(key)
                        .and_then(|agent| agent.effort.clone())
                        .unwrap_or_default(),
                    effective_skills: skills.map_or_else(String::new, |skills| {
                        if skills.skills.is_empty() {
                            "No extra skills".into()
                        } else {
                            lifecycle_config::format_list(&skills.skills)
                        }
                    }),
                    effective_agent: effective.join(" · "),
                    checks: checks.map_or_else(Vec::new, |checks| {
                        checks.checks.iter().map(|check| check.display()).collect()
                    }),
                },
            );
        }
        let gate_repo = GateRepo::new(conn);
        let mut gates = BTreeMap::new();
        for pair in flow::PHASES.windows(2) {
            let criteria = gate_repo
                .list_evaluations_for_transition(node, pair[0].id, pair[1].id)?
                .into_iter()
                .map(|(criterion, evaluation)| {
                    let (outcome, detail) = evaluation.map_or_else(
                        || ("Unchecked".into(), None),
                        |stored| (format!("Last check · {}", stored.outcome), stored.detail),
                    );
                    Criterion {
                        label: criterion.label,
                        outcome,
                        detail,
                    }
                })
                .collect();
            gates.insert(pair[0].id, criteria);
        }
        Ok(Some(Data {
            node: Some(id.into()),
            title: task.display_title(),
            phase: repo.get_lifecycle(node)?.unwrap_or_default(),
            editable: caps.contains(&Capability::LifecycleConfig),
            review_pr_changes: lifecycle_config::resolve_pr_draft_review(conn, node)?.enabled,
            delete_sandbox: Some(lifecycle_config::resolve_delete_sandbox(conn, node)?.enabled),
            gates,
            agents,
        }))
    })?;
    data.ok_or_else(|| "This task is no longer in the workspace.".into())
}

fn run_runner(
    session: &Session,
    node: &str,
    verb: Verb,
) -> Result<String, Box<dyn std::error::Error>> {
    let done = runner_operator::perform(
        &session.ctx(),
        node.parse()?,
        verb,
        &Options::default(),
        &Who::Operator,
        &mut |_| {},
    )?;
    if done.failed {
        Err(done.message.into())
    } else {
        Ok(done.message)
    }
}

fn run_workflow_agent(
    session: &Session,
    task: uuid::Uuid,
) -> Result<String, Box<dyn std::error::Error>> {
    let context = session.ctx();
    let menu = runner_operator::menu_for(&context, task)?;
    let verb = menu
        .default
        .iter()
        .chain(menu.entries.iter())
        .find_map(|entry| match entry.verb {
            "start" => Some(Verb::Start),
            "resume" => Some(Verb::Resume),
            "resume-fresh-budget" => Some(Verb::ResumeFreshBudget),
            _ => None,
        })
        .ok_or("This task cannot start or resume its runner. Check its agent and working files.")?;
    let result = runner_operator::perform(
        &context,
        task,
        verb,
        &Options::default(),
        &Who::Operator,
        &mut |_| {},
    )?;
    if result.failed {
        Err(result.message.into())
    } else {
        Ok(result.message)
    }
}

fn prepare_workflow_files(
    fleet: &tod_store::fleet::FleetStore,
    task: uuid::Uuid,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let task = task.to_string();
    if !fleet.resolve_files_for_node(&task)?.is_some_and(|files| {
        files.use_worktree && !files.runs_in_sandbox()
    }) {
        return Ok(None);
    }
    let (directory, warnings) = tod_store::fleet::provision::resolve_launch_cwd_with(
        fleet, &task, &mut |_| {},
    )?;
    let mut message = format!("Worktree ready at {}.", directory.path_text());
    if !warnings.is_empty() {
        message.push_str("\n");
        message.push_str(&warnings.join("\n"));
    }
    Ok(Some(message))
}

fn load_records(
    fleet: &tod_store::fleet::FleetStore,
) -> Result<Vec<Record>, Box<dyn std::error::Error>> {
    let records = fleet.read(|conn| {
        let lists = ListRepo::new(conn).list_all()?;
        let placements = OutlineRepo::new(conn);
        let nodes = NodeRepo::new(conn);
        let generator = GeneratorRepo::new(conn);
        let mut locations = BTreeMap::new();
        let mut records = Vec::new();
        for list in lists {
            for placement in placements.list_for_list(list.id)? {
                locations.insert(placement.node_id, (list.id, list.title.clone()));
            }
            records.push(Record {
                item: Item {
                    id: list.id.to_string(),
                    title: tod_core::collection::title::plain_title(&list.title),
                    kind: Kind::Collection,
                    scope: None,
                },
                outline: None,
                description: format!("Saved outline · {}", list.slug),
                ticket: None,
                status: String::new(),
            });
        }
        for node in nodes.list_all()? {
            let task = tod_store::fleet::node_actions::is_task_node(conn, node.id)?
                && !generator.is_managed(node.id)?;
            let kind = row_kind(
                task,
                !task
                    && nodes
                        .list_capabilities(node.id)?
                        .contains(&Capability::Spec),
            );
            let (outline, scope) = locations.remove(&node.id).unzip();
            records.push(Record {
                item: Item {
                    id: node.id.to_string(),
                    title: tod_core::collection::title::plain_title(&node.display_title()),
                    kind,
                    scope,
                },
                outline: outline.map(|id| id.to_string()),
                description: format!("{} · {}", kind.label(), node.slug),
                ticket: node.ticket,
                status: String::new(),
            });
        }
        Ok(records)
    })?;
    Ok(records)
}


fn row_kind(task: bool, specification: bool) -> Kind {
    crate::collection::palette_kind(tod_core::collection::kind_of(task, specification))
}

pub(crate) struct WorkflowCatalogResult {
    pub draft: Option<tod_core::lifecycle::workflow::catalog::Draft>,
    pub library: Vec<crate::lifecycle_editor::LibraryEntry>,
    pub notice: String,
    pub actions: Vec<(String, tod_core::lifecycle::workflow::Revision)>,
}

impl Backend {
    pub(crate) fn workflow_catalog(
        &self,
        event: crate::lifecycle_editor::Event,
        generation: Option<u64>,
    ) -> tokio::task::JoinHandle<Result<WorkflowCatalogResult, String>> {
        use crate::lifecycle_editor::{Event, LibraryEntry};
        use tod_core::lifecycle::workflow::catalog::Catalog;
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let operation = || -> Result<WorkflowCatalogResult, Box<dyn std::error::Error>> {
                let (_opening, session) = access.open()?;
                let fleet = &session.fleet;
                let catalog = Catalog::new(fleet);
                let save = |title: &str, definition: tod_core::lifecycle::workflow::Definition| {
                    if definition.revision.id.is_empty() {
                        catalog.create(title, definition)
                    } else {
                        let id = definition.revision.id.clone();
                        let generation = generation.ok_or_else(|| {
                            std::io::Error::other("Reload this draft before saving.")
                        })?;
                        catalog.save(&id, generation, title, definition)
                    }
                };
                let (draft, notice) = match event {
                    Event::ManageActions => unreachable!("handled by the app"),
                    Event::Refresh => (None, String::new()),
                    Event::Load(id) => {
                        let loaded = catalog
                            .draft(&id)?
                            .ok_or("Workflow draft no longer exists.")?;
                        (Some(loaded), String::new())
                    }
                    Event::Save { title, definition } => {
                        (Some(save(&title, definition)?), "Draft saved.".into())
                    }
                    Event::Publish { title, definition } => {
                        let draft = save(&title, definition)?;
                        let id = &draft.definition.revision.id;
                        match catalog.publish(id, draft.generation) {
                            Ok(revision) => {
                                let next = catalog
                                    .draft(id)?
                                    .ok_or("Published workflow draft disappeared.")?;
                                (
                                    Some(next),
                                    format!(
                                        "Published revision {}.",
                                        revision.definition.revision.number
                                    ),
                                )
                            }
                            Err(error) => (Some(draft), format!("Draft saved. {error:#}")),
                        }
                    }
                };
                let library = catalog
                    .list()?
                    .into_iter()
                    .map(|row| LibraryEntry {
                        id: row.id,
                        title: row.title,
                        revision: row.latest_revision,
                    })
                    .collect();
                let actions = tod_core::lifecycle::workflow::actions::ActionCatalog::new(fleet)
                    .list()?
                    .into_iter()
                    .map(|asset| (asset.spec.title, asset.revision))
                    .collect();
                Ok(WorkflowCatalogResult {
                    draft,
                    library,
                    notice,
                    actions,
                })
            };
            operation().map_err(|error| format!("{error:#}"))
        })
    }
}

impl Backend {
    pub(crate) fn workflow_run(
        &self,
        task: String,
        title: String,
        command: crate::workflow_runs::Command,
    ) -> tokio::task::JoinHandle<Result<(crate::workflow_runs::Snapshot, String), String>> {
        use crate::workflow_runs::{Command, PendingDecision, Snapshot};
        use tod_core::lifecycle::workflow::{
            NodeKind, Observations, Source,
            builtin::{ACTIONS, MANUAL},
            catalog::Catalog,
            execute, improvement, metrics, migration,
            runner::Runner,
        };
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let operation = || -> Result<(Snapshot, String), Box<dyn std::error::Error>> {
                let task = task.parse()?;
                let (_opening, session) = access.open()?;
                let fleet = &session.fleet;
                let cloud_location = !fleet.read(|conn| tod_store::workflow_run::allows_local_execution(conn, task))?;
                let (command, mut notice) = if let Command::RunAgent(run) = command {
                    {
                        if cloud_location {
                            return Err("Choose a local devcontainer location before running a workflow on this task.".into());
                        }
                        let runner = Runner::new(fleet);
                        let current = runner.current(task)?.ok_or("Workflow run not found.")?;
                        if current != run || run.status.is_terminal() {
                            return Err("The workflow run changed. Refresh it before starting the agent.".into());
                        }
                        let visit = runner.current_visit(&run)?;
                        let definition = execute::pinned_definition(fleet, &run)?;
                        if visit.output.is_some() || !matches!(
                            &definition.nodes[&run.node].kind,
                            NodeKind::Action { action }
                                if ACTIONS.iter().all(|(builtin, _)| action.id != *builtin)
                        ) {
                            return Err("This workflow visit is not waiting for an agent.".into());
                        }
                    }
                    (Command::Load, run_workflow_agent(&session, task)?)
                } else {
                    (command, String::new())
                };
                let catalog = Catalog::new(fleet);
                let runner = Runner::new(fleet);
                let current = runner.current(task)?;
                let run_id = || current.as_ref().map(|run| run.id);
                let own_run = |id| -> Result<_, Box<dyn std::error::Error>> {
                    Ok(runner.get(id)?.filter(|run| run.task == task).ok_or("This run does not belong to the selected task.")?)
                };
                let mut replay = None;
                let mut captured_context = None;
                let mut migration_preview = None;
                let mut adoption_preview = None;
                let mut detach_preview = None;
                let mut inspected = None;
                match command {
                    Command::Load => {}
                    Command::RefreshLinear => {
                        let cached = fleet.read(|conn| tod_store::linear_collection::issue_for_task(conn, task))?
                            .ok_or("This task has no linked Linear issue.")?;
                        let refreshed = tod_core::linear_collection::refresh_issue(fleet, &cached.id)?;
                        notice = if refreshed.updated_at == cached.updated_at {
                            format!("{} is up to date.", cached.identifier)
                        } else {
                            format!("Refreshed {} from Linear.", refreshed.identifier)
                        };
                    }
                    Command::PickFiles(place) => {
                        let selected = tod_store::fleet::places::find(fleet, &place)?
                            .filter(|place| place.repo().is_some() && !place.dev_container.as_ref().is_some_and(|dev| dev.sandbox))
                            .ok_or("Choose an existing local Files location.")?;
                        if fleet.read(|conn| tod_store::workflow_migration::has_live_work(conn, task))? {
                            return Err("Stop the task's runner before changing its Files location.".into());
                        }
                        if !tod_store::fleet::places::migrate_impact(fleet, &task.to_string(), &selected.id)?.is_empty() {
                            return Err("This task has existing working files. Use TOD's Files migration to keep them before switching locations.".into());
                        }
                        tod_store::fleet::places::migrate(fleet, &task.to_string(), &selected.id)?;
                        notice = format!("Files location set to {}.", selected.name);
                    }
                    Command::CreateFiles { name, repository, container, use_worktree, repo_on_host, treehouse } => {
                        use tod_store::fleet::repos::{files_place::FilesPlace, node_files::DevContainerSetting};
                        let task_id = task.to_string();
                        if fleet.read(|conn| tod_store::workflow_migration::has_live_work(conn, task))? {
                            return Err("Stop the task's runner before configuring its Files location.".into());
                        }
                        let repository = repository.trim();
                        if !Path::new(repository).is_absolute() {
                            return Err("Enter an absolute path to an existing repository.".into());
                        }
                        let container = container.trim();
                        let treehouse = treehouse.trim();
                        let treehouse = (!container.is_empty() && use_worktree && !repo_on_host && !treehouse.is_empty())
                            .then_some(treehouse);
                        if treehouse.is_some_and(|path| !path.starts_with('/')) {
                            return Err("Enter the absolute Treehouse path inside the dev container.".into());
                        }
                        let place = tod_store::fleet::places::save(fleet, &FilesPlace {
                            name,
                            repo: Some(repository.to_owned()),
                            use_worktree,
                            dev_container: (!container.is_empty()).then(|| DevContainerSetting {
                                container: Some(container.to_owned()),
                                repo_on_host,
                                treehouse: treehouse.map(str::to_owned),
                                ..Default::default()
                            }),
                            ..Default::default()
                        })?;
                        let selection = (|| -> Result<(), Box<dyn std::error::Error>> {
                            if !tod_store::fleet::places::migrate_impact(fleet, &task_id, &place.id)?.is_empty() {
                                return Err("Use TOD's Files migration to preserve existing working files before switching locations.".into());
                            }
                            tod_store::fleet::places::migrate(fleet, &task_id, &place.id)?;
                            Ok(())
                        })();
                        notice = match selection {
                            Ok(()) => format!("Files location set to {}.", place.name),
                            Err(error) => format!("Saved {}. {error:#}", place.name),
                        };
                    }
                    Command::PrepareFiles => {
                        if fleet.read(|conn| tod_store::workflow_migration::has_live_work(conn, task))? {
                            return Err("Stop the task's runner before preparing its worktree.".into());
                        }
                        notice = prepare_workflow_files(fleet, task)?
                            .ok_or("Select a local Files location that makes a worktree for each task.")?;
                    }
                    Command::PickAgent(provider) => {
                        let platform = tod_store::agent_launch::parse_platform(&provider).ok_or("Unknown agent provider.")?;
                        if fleet.read(|conn| tod_store::workflow_migration::has_live_work(conn, task))? {
                            return Err("Stop the task's runner before changing its agent provider.".into());
                        }
                        let task_id = task.to_string();
                        let resolved = fleet.read(|conn| tod_store::fleet::node_actions::resolve_agent_for_node(conn, &task_id))?
                            .ok_or("This task has no Agent capability.")?;
                        if resolved.inherited {
                            fleet.enqueue_outline(OutlineMutation::EnableCapabilities {
                                node_id: task,
                                capabilities: vec![Capability::Agent],
                            })?;
                            fleet.writer().flush()?;
                        }
                        fleet.enqueue_outline(OutlineMutation::SetNodeAgent {
                            node_id: task,
                            platform: Some(tod_store::agent_launch::platform_storage(platform).to_owned()),
                            model: None,
                            effort: None,
                        })?;
                        fleet.writer().flush()?;
                        fleet.reload_if_stale()?;
                        notice = format!("Agent provider set to {provider}.");
                    }
                    Command::Answer { decision, option, text } => {
                        let pending = fleet.read(|conn| tod_store::decisions::DecisionRepo::new(conn).get(decision))?;
                        if !pending.is_some_and(|pending| pending.node_id == task && pending.status == tod_store::decisions::DECISION_PENDING) {
                            return Err("This request is no longer waiting for an answer on the selected task.".into());
                        }
                        tod_core::lifecycle::answer::record_decision_answer(fleet, decision, option, text)?;
                        notice = "Answer recorded. Resume the task runner to continue.".into();
                    }
                    Command::Inspect(run) => {
                        inspected = Some(own_run(run)?);
                    }
                    Command::InspectContext { run, visit } => {
                        inspected = Some(own_run(run)?);
                        captured_context = Some((visit, improvement::captured_context(fleet, run, visit)?));
                    }
                    Command::PreviewMigration { run, target } if run_id() == Some(run) => {
                        migration_preview = Some(migration::preview(fleet, run, &target)?);
                    }
                    Command::Migrate(preview) if run_id() == Some(preview.source.id) => {
                        let new_run = migration::apply(fleet, &preview)?;
                        notice = format!("Restarted on workflow revision {}.", new_run.revision.number);
                    }
                    Command::PreviewAdoption(target) => {
                        adoption_preview = Some(migration::preview_adoption(fleet, task, &target)?);
                    }
                    Command::Adopt(preview) if preview.task == task => {
                        let new_run = migration::adopt(fleet, &preview, 100)?;
                        notice = format!("Adopted workflow revision {} at {}.", new_run.revision.number, preview.stay.phase);
                    }
                    Command::PreviewDetach(run) if run_id() == Some(run) => {
                        detach_preview = Some(migration::preview_detach(fleet, run)?);
                    }
                    Command::Detach(preview) if run_id() == Some(preview.source.id) => {
                        migration::detach(fleet, &preview)?;
                        notice = "Task returned to the legacy runner.".into();
                    }
                    Command::Assign(revision) => {
                        let run = runner.assign(task, &revision, 100)?;
                        notice = execute::resume(fleet, run, &Observations::new())?.stopped.unwrap_or_default();
                    }
                    Command::Resume { run, observations } if run_id() == Some(run.id) => {
                        notice = execute::resume(fleet, run, &observations)?.stopped.unwrap_or_default();
                    }
                    Command::Complete { request, values, evidence } if run_id() == Some(request.run) => {
                        let evidence = (!evidence.trim().is_empty()).then(|| evidence.trim().to_owned());
                        execute::record_manual(fleet, &request, values, evidence.into_iter().collect())?;
                        let run = runner.get(request.run)?.ok_or("Workflow run not found.")?;
                        notice = execute::resume(fleet, run, &Observations::new())?.stopped.unwrap_or_default();
                    }
                    Command::Cancel(run) if run_id() == Some(run.id) => {
                        runner.cancel(&run)?;
                        notice = "Run cancelled.".into();
                    }
                    Command::PauseAgent(run) if run_id() == Some(run) => {
                        notice = run_runner(&session, &task.to_string(), Verb::Pause)?;
                    }
                    Command::Replay { run } => {
                        let known = own_run(run)?;
                        let candidate = catalog.draft(&known.revision.id)?.ok_or("Workflow draft not found.")?;
                        replay = Some(improvement::compare(fleet, run, &candidate.definition)?);
                        inspected = Some(known);
                    }
                    Command::Lesson { run, sequence, subject, text } => {
                        inspected = Some(own_run(run)?);
                        let lesson = improvement::record_subject_lesson(fleet, run, sequence, &subject, &text)?;
                        notice = format!("Recorded lesson {lesson}.");
                    }
                    _ => return Err("The task's workflow run changed. Reopen it to refresh.".into()),
                }
                let choices = catalog.list()?.into_iter().filter_map(|item| {
                    item.latest_revision.map(|number| (
                        item.title, tod_core::lifecycle::workflow::Revision { id: item.id, number },
                    ))
                }).collect();
                let (files, agent_provider, runner_active, decisions, linear_issue) = fleet.read(|conn| {
                    use tod_store::fleet::node_actions::{resolve_agent_for_node, resolve_files_for_node};
                    let task_id = task.to_string();
                    let files = resolve_files_for_node(conn, &task_id)?;
                    let provider = resolve_agent_for_node(conn, &task_id)?.and_then(|resolved| resolved.agent.platform);
                    let running = tod_store::workflow_migration::has_live_work(conn, task)?;
                    let decisions = tod_store::decisions::DecisionRepo::new(conn).list_pending_for_node(task)?;
                    let linear_issue = tod_store::linear_collection::issue_for_task(conn, task)?;
                    Ok((files, provider, running, decisions, linear_issue))
                })?;
                let cloud_location = files.as_ref().is_some_and(|files| files.runs_in_sandbox());
                let files_recipe = files.as_ref().map(|files| {
                    let recipe = files.describe_recipe();
                    files.repo().map_or(recipe.clone(), |path| format!("{path} · {recipe}"))
                });
                let files_use_worktree = files.as_ref().is_some_and(|files| files.use_worktree);
                let files_worktree_path = files.as_ref().and_then(|files| files.worktree_path()).map(str::to_owned);
                let files_location = files.and_then(|files| files.place_name);
                let files_choices = tod_store::fleet::places::list(fleet)?.into_iter()
                    .filter(|place| place.repo().is_some() && !place.dev_container.as_ref().is_some_and(|dev| dev.sandbox))
                    .map(|place| (place.id, place.name)).collect();
                let decisions = decisions.into_iter().map(|decision| PendingDecision {
                    question: tod_core::request_brief::of(&decision).map_or(decision.question, |brief| brief.markdown()),
                    options: decision.options,
                    id: decision.id,
                    detail: (!decision.new_evidence.is_empty()).then_some(decision.new_evidence),
                }).collect();
                let mut snapshot = Snapshot {
                    title, choices, replay, cloud_location, linear_issue, files_location, files_recipe,
                    files_use_worktree, files_worktree_path, files_choices, agent_provider,
                    runner_active, decisions, daemon_running: session.daemon.is_some(), ..Snapshot::default()
                };
                for (_, revision) in &snapshot.choices {
                    if catalog.published(&revision.id, revision.number)?
                        .is_some_and(|published| !published.definition.task_phases.is_empty())
                    {
                        snapshot.mapped_workflows.insert(revision.id.clone());
                    }
                }
                snapshot.captured_context = captured_context;
                snapshot.migration = migration_preview;
                snapshot.adoption = adoption_preview;
                snapshot.detach = detach_preview;
                snapshot.history = runner.history(task)?;
                snapshot.metrics = metrics::for_task(fleet, task)?;
                let current = runner.current(task)?;
                snapshot.active_run = current.as_ref().map(|run| run.id);
                if let Some(run) = inspected.or(current) {
                    if snapshot.active_run == Some(run.id) {
                        (snapshot.runner_status, snapshot.runner_waiting, snapshot.resume_fresh_budget, snapshot.runner_stopped, snapshot.recent_choice) = fleet.read(|conn| {
                            let wait = tod_store::workflow_run::scheduled_wait(conn, task)?;
                            let status = tod_store::run_state::get(conn, task)?
                                .filter(|status| status.updated_at >= run.started_at);
                            let waiting = wait.is_some() || status.as_ref().is_some_and(|status| {
                                matches!(status.reason_kind.as_str(), tod_core::run_state::kind::WAITING_OUTSIDE | tod_core::run_state::kind::WAITING_RETRY)
                            });
                            let budget = status.as_ref().is_some_and(|status| status.reason_kind == tod_core::run_state::kind::BUDGET);
                            let stopped = status.as_ref().is_some_and(|status| {
                                status.phase == tod_store::run_state::Phase::Stopped
                                    && status.reason_kind != tod_core::run_state::kind::REQUEST
                            });
                            let reason = wait.map(|wait| wait.schedule.what).or_else(|| status
                                .filter(|status| !status.reason_text.trim().is_empty())
                                .map(|status| status.reason_text));
                            let repo = tod_store::decisions::DecisionRepo::new(conn);
                            let mut recent_choice = None;
                            for decision in repo.list_for_node(task)?.into_iter()
                                .filter(|decision| decision.status == tod_store::decisions::DECISION_ANSWERED)
                            {
                                let Some(history) = repo.get_with_answers(decision.id)? else { continue };
                                let Some(answer) = history.answers.last().filter(|answer| {
                                    !answer.is_automatic() && answer.answered_at >= run.started_at
                                }) else { continue };
                                if recent_choice.as_ref().is_some_and(|(at, _)| *at >= answer.answered_at) {
                                    continue;
                                }
                                let message = answer.option
                                    .and_then(|option| usize::try_from(option).ok())
                                    .and_then(|option| option.checked_sub(1))
                                    .and_then(|index| decision.options.get(index))
                                    .map_or_else(|| "Decision answered".into(), |option| format!("Decision answered · {option}"));
                                recent_choice = Some((answer.answered_at, message));
                            }
                            Ok((reason, waiting, budget, stopped, recent_choice))
                        })?;
                    }
                    let definition = execute::pinned_definition(fleet, &run)?;
                    let node = definition.nodes.get(&run.node).ok_or("Workflow node not found.")?;
                    let visit = runner.current_visit(&run)?;
                    snapshot.agent_pending = visit.output.is_none() && matches!(
                        &node.kind, NodeKind::Action { action }
                            if ACTIONS.iter().all(|(builtin, _)| action.id != *builtin)
                    );
                    snapshot.node_label = node.label.clone();
                    snapshot.request = visit.dispatch.filter(|request| visit.output.is_none() && request.action.id == MANUAL);
                    snapshot.action_fields = node.outputs.clone();
                    snapshot.manual_fields = definition.fields.iter().filter_map(|(name, field)| {
                        matches!(&field.source, Source::Provider { binding, .. } if binding == MANUAL)
                            .then(|| (name.clone(), field.value_type))
                    }).collect();
                    snapshot.traces = runner.traces(run.id)?;
                    for entry in &snapshot.traces {
                        snapshot.subjects.insert(
                            entry.sequence,
                            improvement::subjects(fleet, &definition, &entry.trace)?,
                        );
                    }
                    snapshot.visits = runner.visits(run.id)?;
                    snapshot.definition = Some(definition);
                    snapshot.run = Some(run);
                }
                Ok((snapshot, notice))
            };
            operation().map_err(|error| format!("{error:#}"))
        })
    }
}

pub(crate) struct WorkflowProposalsResult {
    pub proposals: Vec<tod_core::lifecycle::workflow::proposal::Proposal>,
    pub candidates: Vec<tod_core::lifecycle::workflow::proposal::Candidate>,
    /// Each published proposal's measurement against its cohort, in words (or
    /// why it could not be made), by proposal id.
    pub measurements: std::collections::BTreeMap<String, String>,
    pub notice: String,
}

pub(crate) struct WorkflowAssetsResult {
    pub library: Vec<tod_core::lifecycle::workflow::actions::PublishedAction>,
    pub history: Option<Vec<tod_core::lifecycle::workflow::actions::PublishedAction>>,
    pub saved: Option<tod_core::lifecycle::workflow::actions::PublishedAction>,
}

impl Backend {
    pub(crate) fn workflow_proposals(
        &self,
        workflow: String,
        command: crate::workflow_proposals::Command,
    ) -> tokio::task::JoinHandle<Result<WorkflowProposalsResult, String>> {
        use crate::workflow_proposals::Command;
        use tod_core::lifecycle::workflow::proposal;
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let operation = || -> Result<WorkflowProposalsResult, Box<dyn std::error::Error>> {
                let (_opening, session) = access.open()?;
                let fleet = &session.fleet;
                let notice = match command {
                    Command::Load => String::new(),
                    Command::Propose { lessons, reason } => {
                        proposal::propose(fleet, &workflow, &lessons, &reason, &[])?;
                        "Proposal recorded against the open draft.".into()
                    }
                    Command::Replay(id) => {
                        let summary = proposal::replay(fleet, &id, None)?;
                        format!(
                            "Replayed {} visit(s): {} changed, {} need fresh evidence, {} skipped.",
                            summary.visits, summary.changed, summary.unknown, summary.skipped
                        )
                    }
                    Command::Decline(id) => {
                        proposal::decline(fleet, &id)?;
                        "Proposal declined.".into()
                    }
                };
                let proposals = proposal::list(fleet, Some(&workflow))?;
                let measurements = proposals
                    .iter()
                    .filter(|p| p.status == "published")
                    .map(|p| {
                        let text = match proposal::measure(fleet, &p.id) {
                            Ok(measured) => measured.summary(),
                            Err(error) => format!("Could not measure it. {error:#}"),
                        };
                        (p.id.clone(), text)
                    })
                    .collect();
                Ok(WorkflowProposalsResult {
                    proposals,
                    candidates: proposal::candidates(fleet, &workflow)?,
                    measurements,
                    notice,
                })
            };
            operation().map_err(|error| format!("{error:#}"))
        })
    }

    pub(crate) fn workflow_assets(
        &self,
        command: crate::workflow_assets::Command,
    ) -> tokio::task::JoinHandle<Result<WorkflowAssetsResult, String>> {
        use crate::workflow_assets::Command;
        use tod_core::lifecycle::workflow::actions::ActionCatalog;
        let access = self.access.clone();
        self.runtime.spawn_blocking(move || {
            let operation = || -> Result<WorkflowAssetsResult, Box<dyn std::error::Error>> {
                let (_opening, session) = access.open()?;
                let fleet = &session.fleet;
                let catalog = ActionCatalog::new(fleet);
                let (history, saved) = match command {
                    Command::Load => (None, None),
                    Command::History(id) => (Some(catalog.revisions(&id)?), None),
                    Command::Publish { base, spec } => {
                        let asset = catalog.publish(
                            base.as_ref().map(|base| base.id.as_str()),
                            base.as_ref().map(|base| base.number),
                            spec,
                        )?;
                        let history = catalog.revisions(&asset.revision.id)?;
                        (Some(history), Some(asset))
                    }
                };
                Ok(WorkflowAssetsResult {
                    library: catalog.list()?,
                    history,
                    saved,
                })
            };
            operation().map_err(|error| format!("{error:#}"))
        })
    }
}


impl crate::collection::WorkStore for Backend {
    fn work(&self, item: &str) -> crate::collection::Job<tod_core::collection::work::Work> {
        let (access, item) = (self.access.clone(), item.to_string());
        let work = self.runtime.spawn_blocking(move || -> Result<_, String> {
            let node: uuid::Uuid = item.parse().map_err(|_| format!("{item} is not a node"))?;
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            session.fleet.read(|conn| tod_core::collection::work::load(conn, node)).map_err(|error| format!("{error:#}"))
        });
        job(work)
    }

    fn edit(&self, command: tod_store::interview::InterviewCommand) -> crate::collection::Job<()> {
        let access = self.access.clone();
        let work = self.runtime.spawn_blocking(move || -> Result<(), String> {
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            session.fleet.interview(tod_store::interview::ACTOR_USER, command).map(|_| ()).map_err(|error| format!("{error:#}"))
        });
        job(work)
    }
}

/// The inspector's relationships, tag effects, tags and history, in the data
/// root. Every call runs on a blocking worker, never on the UI thread.
impl crate::collection::InspectorStore for Backend {
    fn taxonomy(&self) -> crate::collection::Job<crate::collection::Taxonomy> {
        let access = self.access.clone();
        let work = self.runtime.spawn_blocking(move || -> Result<_, String> {
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            session
                .fleet
                .read(|conn| {
                    Ok(crate::collection::Taxonomy {
                        links: tod_core::collection::links::Links::load(conn)?,
                        effects: tod_store::relationships::tag_effects(conn)?,
                        tags: tod_store::relationships::tags(conn)?,
                    })
                })
                .map_err(|error| format!("{error:#}"))
        });
        job(work)
    }

    fn detail(&self, item: &str) -> crate::collection::Job<tod_core::collection::detail::Detail> {
        let (access, item) = (self.access.clone(), item.to_string());
        let work = self.runtime.spawn_blocking(move || -> Result<_, String> {
            let node: uuid::Uuid = item.parse().map_err(|_| format!("{item} is not a node, so it has no recorded history"))?;
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            session
                .fleet
                .read(|conn| tod_core::collection::detail::load(conn, node))
                .map_err(|error| format!("{error:#}"))
        });
        job(work)
    }

    fn set_tags(&self, item: &str, tags: Vec<String>) -> crate::collection::Job<()> {
        let (access, item) = (self.access.clone(), item.to_string());
        let work = self.runtime.spawn_blocking(move || -> Result<(), String> {
            let node: uuid::Uuid = item.parse().map_err(|_| format!("{item} is not a node"))?;
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            let fleet = &session.fleet;
            let has_tags = fleet
                .read(|conn| Ok(NodeRepo::new(conn).list_capabilities(node)?.contains(&Capability::Tags)))
                .map_err(|error| format!("{error:#}"))?;
            let user = tod_store::interview::ACTOR_USER;
            let outline = |mutation| tod_store::interview::InterviewCommand::Outline { mutation };
            if !has_tags {
                fleet
                    .interview(user, outline(OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Tags] }))
                    .map_err(|error| format!("{error:#}"))?;
            }
            fleet
                .interview(user, outline(OutlineMutation::SetNodeTags { node_id: node, tags }))
                .map(|_| ())
                .map_err(|error| format!("{error:#}"))
        });
        job(work)
    }

    fn link(&self, request: crate::collection::LinkRequest) -> crate::collection::Job<()> {
        use tod_store::relationships::{Effect, Op};
        let access = self.access.clone();
        let work = self.runtime.spawn_blocking(move || -> Result<(), String> {
            let parse = |text: &str| text.parse::<uuid::Uuid>().map_err(|_| format!("{text} is not a node, so it cannot be linked"));
            let from = parse(&request.from)?;
            let targets = request.targets.iter().map(|t| parse(t)).collect::<Result<Vec<_>, _>>()?;
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            let fleet = &session.fleet;
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|error| format!("the clock is before 1970: {error}"))?
                .as_millis() as i64;
            let user = tod_store::interview::ACTOR_USER;
            let run = |op: Op| {
                fleet
                    .interview(user, tod_store::interview::InterviewCommand::Relationships(op))
                    .map_err(|error| format!("{error:#}"))
            };
            let types = fleet.read(tod_store::relationships::types).map_err(|error| format!("{error:#}"))?;
            let named = |t: &tod_store::relationships::RelationshipType, label: &str| t.name.eq_ignore_ascii_case(label);
            let (type_id, from_end, defined) = match types
                .iter()
                .find(|t| named(t, &request.label) || t.reverse_name.eq_ignore_ascii_case(&request.label))
            {
                Some(kind) => (kind.id, named(kind, &request.label), false),
                None => {
                    let define = request
                        .define
                        .as_ref()
                        .ok_or_else(|| format!("{} is not a relationship type", request.label))?;
                    let id = tod_store::relationships::type_id(&request.label);
                    run(Op::DefineType {
                        id,
                        name: request.label.clone(),
                        reverse_name: define.reverse.clone(),
                        effect: if define.blocks { Effect::Blocks } else { Effect::None },
                        from_kinds: Vec::new(),
                        to_kinds: Vec::new(),
                        at,
                    })?;
                    (id, true, true)
                }
            };
            let linked = if from_end {
                run(Op::Link { type_id, from, to: targets, at }).map(|_| ())
            } else {
                // Said by the reverse label, the targets are the `from` ends.
                targets.into_iter().try_for_each(|target| run(Op::Link { type_id, from: target, to: vec![from], at }).map(|_| ()))
            };
            linked.map_err(|error| {
                if defined {
                    format!("The relationship {} was defined, but linking failed. {error}", request.label)
                } else {
                    error
                }
            })
        });
        job(work)
    }

    fn describe_tag(&self, tag: &str, description: &str) -> crate::collection::Job<()> {
        let (access, tag, description) = (self.access.clone(), tag.to_string(), description.to_string());
        let work = self.runtime.spawn_blocking(move || -> Result<(), String> {
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|error| format!("the clock is before 1970: {error}"))?
                .as_millis() as i64;
            session
                .fleet
                .interview(
                    tod_store::interview::ACTOR_USER,
                    tod_store::interview::InterviewCommand::Relationships(tod_store::relationships::Op::DescribeTag {
                        tag,
                        description,
                        at,
                    }),
                )
                .map(|_| ())
                .map_err(|error| format!("{error:#}"))
        });
        job(work)
    }

    fn scope(&self, item: &str) -> crate::collection::Job<tod_core::collection::product::Scope> {
        let (access, item) = (self.access.clone(), item.to_string());
        let work = self.runtime.spawn_blocking(move || -> Result<_, String> {
            let node: uuid::Uuid = item.parse().map_err(|_| format!("{item} is not a node"))?;
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            session
                .fleet
                .read(|conn| tod_core::collection::product::scope(conn, node))
                .map_err(|error| format!("{error:#}"))
        });
        job(work)
    }

    fn implement(&self, op: tod_core::collection::product::Op) -> crate::collection::Job<()> {
        let access = self.access.clone();
        let work = self.runtime.spawn_blocking(move || -> Result<(), String> {
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            session
                .fleet
                .interview(tod_store::interview::ACTOR_USER, tod_store::interview::InterviewCommand::Implements(op))
                .map(|_| ())
                .map_err(|error| format!("{error:#}"))
        });
        job(work)
    }

    fn unlink(&self, link: &str) -> crate::collection::Job<()> {
        let (access, link) = (self.access.clone(), link.to_string());
        let work = self.runtime.spawn_blocking(move || -> Result<(), String> {
            let id: uuid::Uuid = link.parse().map_err(|_| format!("{link} is not a link"))?;
            let (_opening, session) = access.open().map_err(|error| format!("{error:#}"))?;
            session
                .fleet
                .interview(
                    tod_store::interview::ACTOR_USER,
                    tod_store::interview::InterviewCommand::Relationships(tod_store::relationships::Op::Unlink { id }),
                )
                .map(|_| ())
                .map_err(|error| format!("{error:#}"))
        });
        job(work)
    }
}

/// A blocking job as the future the inspector awaits.
fn job<T: Send + 'static>(work: tokio::task::JoinHandle<Result<T, String>>) -> crate::collection::Job<T> {
    Box::pin(async move { work.await.map_err(|error| format!("The worker failed. {error}"))? })
}

#[cfg(test)]
mod watch_tests {
    use super::*;
    use std::time::Duration;

    fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Result<(), String>>, within: Duration) -> Option<Result<(), String>> {
        let deadline = std::time::Instant::now() + within;
        while std::time::Instant::now() < deadline {
            if let Ok(message) = rx.try_recv() {
                return Some(message);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn a_read_only_window_hears_of_changes_on_disk_once_per_burst_and_writes_nothing() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-watch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("tod.db");
        let wal = dir.join("tod.db-wal");
        std::fs::write(&db, b"one").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        watch_files(vec![db.clone(), wal.clone()], Duration::from_millis(30), Duration::from_millis(200), tx).unwrap();
        let before: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();

        // Nothing changed: nothing is said.
        assert!(next(&mut rx, Duration::from_millis(200)).is_none());

        // A writer's burst (the WAL appearing and growing, the database after it) is one message.
        std::fs::write(&wal, b"a").unwrap();
        std::fs::write(&wal, b"ab").unwrap();
        std::fs::write(&db, b"three").unwrap();
        assert_eq!(next(&mut rx, Duration::from_secs(3)), Some(Ok(())));
        assert!(next(&mut rx, Duration::from_millis(700)).is_none(), "one message for the burst");

        // The WAL going away (a checkpoint) is a change too.
        std::fs::remove_file(&wal).unwrap();
        assert_eq!(next(&mut rx, Duration::from_secs(3)), Some(Ok(())));

        // The watcher itself never wrote or created anything.
        let mut after: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        let mut before = before;
        before.sort();
        after.sort();
        assert_eq!(before, after);
        assert_eq!(std::fs::read(&db).unwrap(), b"three");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_looked_at_is_an_error_not_silence() {
        let dir = std::env::temp_dir().join(format!("tod-zgx-watch-bad-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        // `not-a-dir/tod.db` cannot be looked at (its parent is a file).
        let error = watch_files(vec![file.join("tod.db")], Duration::from_millis(10), Duration::from_millis(10), tx).unwrap_err();
        assert!(error.contains("Cannot follow changes"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
