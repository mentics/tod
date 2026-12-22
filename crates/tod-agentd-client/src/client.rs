//! Finding the daemon, starting it when none runs, and asking it things.
//! Used by `tod` and `tod-cli` (`doc/agentd.md`, "Starting, finding, and
//! stopping it" and "Version check").

use crate::{Command, Info, Paths, Request, Response};
use anyhow::{Context, Result, anyhow, bail};
use fs2::FileExt;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Which build is asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub stamp: String,
    pub built_at: u64,
}

impl Identity {
    /// The build this program is.
    pub fn this() -> Self {
        let build = tod_build_info::get();
        Self { stamp: build.agentd_stamp.clone(), built_at: build.built_at }
    }
}

/// How a running daemon's build compares with the caller's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Same,
    /// Built from older source: drain it and start this build's.
    Older,
    /// Built from newer source (or the same moment but different source):
    /// leave it alone, since two builds would take turns restarting one
    /// daemon. The user needs to update.
    Newer,
}

pub fn compare(daemon: &Info, caller: &Identity) -> Comparison {
    if daemon.stamp == caller.stamp {
        Comparison::Same
    } else if daemon.built_at < caller.built_at {
        Comparison::Older
    } else {
        Comparison::Newer
    }
}

/// A connection to a running daemon.
pub struct Connection {
    pub info: Info,
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Connection {
    /// Read one pushed line ([`crate::Event`]) from a subscribed connection,
    /// waiting as long as it takes. `None` when the connection ends.
    pub fn next_event(&mut self) -> Option<crate::Event> {
        let _ = self.writer.set_read_timeout(None);
        let mut line = String::new();
        loop {
            line.clear();
            match self.reader.read_line(&mut line) {
                Ok(0) | Err(_) => return None,
                Ok(_) => {}
            }
            if let Ok(event) = serde_json::from_str(&line) {
                return Some(event);
            }
        }
    }
}

/// The connection to the daemon failed, so whether the daemon got the request
/// is unknown. A request sent under an id can be sent again on a new
/// connection (`Connection::request_with_id`).
#[derive(Debug)]
pub struct ConnectionLost(pub String);

impl std::fmt::Display for ConnectionLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "lost the connection to tod-agentd: {}", self.0)
    }
}

impl std::error::Error for ConnectionLost {}

impl Connection {
    /// Send `command` and read its reply.
    pub fn request(&mut self, command: Command) -> Result<Response> {
        self.request_with_id(None, command)
    }

    /// [`Self::request`] under `id`, so that sending it again after a lost
    /// connection is answered rather than applied twice.
    pub fn request_with_id(&mut self, id: Option<Uuid>, command: Command) -> Result<Response> {
        let request = Request { token: self.info.token.clone(), id, command };
        let mut text = serde_json::to_string(&request)?;
        text.push('\n');
        let lost = |err: std::io::Error| ConnectionLost(err.to_string());
        self.writer.write_all(text.as_bytes()).map_err(lost)?;
        self.writer.flush().map_err(lost)?;
        let mut line = String::new();
        if self.reader.read_line(&mut line).map_err(lost)? == 0 {
            return Err(ConnectionLost("the daemon closed the connection".into()).into());
        }
        let response: Response = serde_json::from_str(&line).context("the daemon's reply")?;
        if response.ok {
            Ok(response)
        } else {
            Err(anyhow!(response.error.unwrap_or_else(|| "the daemon refused".into())))
        }
    }
}

/// Why no daemon answered for a data root.
#[derive(Debug)]
pub enum Unreachable {
    NoInfo { path: PathBuf, err: std::io::Error },
    BadInfo { path: PathBuf, err: String },
    NoListener { path: PathBuf, port: u16, err: std::io::Error },
    /// Something accepted the connection, but the hello got no usable reply
    /// (a different wire format, or not tod-agentd at all).
    HelloFailed { port: u16, err: String },
    /// The hello was answered with an identity other than the info file's:
    /// the file is stale and the port belongs to another process.
    WrongIdentity { path: PathBuf, port: u16 },
}

impl Unreachable {
    /// Whether the process was denied read access to the endpoint file or
    /// permission to connect to its socket. Starting another writer cannot help.
    pub fn permission_denied(&self) -> bool {
        matches!(self, Self::NoInfo { err, .. } | Self::NoListener { err, .. }
            if err.kind() == std::io::ErrorKind::PermissionDenied)
    }
}

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoInfo { path, err } => write!(f, "there is no readable {} ({err})", path.display()),
            Self::BadInfo { path, err } => write!(
                f,
                "{} is not in the format this build reads ({err}): the daemon is from another version",
                path.display()
            ),
            Self::NoListener { path, port, err } => {
                write!(f, "could not connect to port {port} named by {} ({err})", path.display())
            }
            Self::HelloFailed { port, err } => write!(
                f,
                "the process on port {port} accepted the connection but did not answer the hello ({err}): \
                 it speaks another version of the protocol, or is not tod-agentd"
            ),
            Self::WrongIdentity { path, port } => write!(
                f,
                "the process on port {port} answered the hello with an identity other than the one {} records: \
                 the file is stale and the port belongs to another process",
                path.display()
            ),
        }
    }
}

/// Connect to the daemon the info file names, if one answers, and say why not
/// when none does. A file left by a daemon that died is not an answer.
pub fn probe(paths: &Paths) -> std::result::Result<Connection, Unreachable> {
    let path = paths.info();
    let bytes = std::fs::read(&path).map_err(|e| Unreachable::NoInfo { path: path.clone(), err: e })?;
    let info: Info =
        serde_json::from_slice(&bytes).map_err(|e| Unreachable::BadInfo { path: path.clone(), err: e.to_string() })?;
    let port = info.port;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let hello_failed = |err: String| Unreachable::HelloFailed { port, err };
    let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(1000))
        .map_err(|e| Unreachable::NoListener { path: path.clone(), port, err: e })?;
    stream.set_read_timeout(Some(Duration::from_secs(120))).map_err(|e| hello_failed(e.to_string()))?;
    let _ = stream.set_nodelay(true);
    let writer = stream.try_clone().map_err(|e| hello_failed(e.to_string()))?;
    let mut connection = Connection { info: info.clone(), reader: BufReader::new(stream), writer };
    let hello = connection.request(Command::Hello).map_err(|e| hello_failed(format!("{e:#}")))?;
    // The file and the process must agree, or the file is stale and the port
    // belongs to something else.
    if hello.info.as_ref() == Some(&info) { Ok(connection) } else { Err(Unreachable::WrongIdentity { path, port }) }
}

/// [`probe`] without the reason.
pub fn connect(paths: &Paths) -> Option<Connection> {
    probe(paths).ok()
}

/// Why [`connect`] gets no answer for `paths`, in words for the person who
/// has to act on it. Only for an error message: it repeats the check, hello
/// included.
pub fn why_unreachable(paths: &Paths) -> String {
    match probe(paths) {
        Ok(_) => "it answers now (it was busy or starting a moment ago)".to_string(),
        Err(why) => why.to_string(),
    }
}

/// What a caller built from `caller`'s source must do about a daemon it
/// reached, or `None` when both are the same build. A program never works
/// through a daemon of a different build (the commands it knows may not be the
/// ones the daemon serves), the same rule a conversation applies to `tod-cli`
/// (`tod_build_info::BuildInfo::cli_stamp`); and never replaces one silently.
pub fn build_mismatch(daemon: &Info, caller: &Identity) -> Option<String> {
    match compare(daemon, caller) {
        Comparison::Same => None,
        Comparison::Newer => Some(format!(
            "this program (build {}) is older than the running tod-agentd (build {}): rebuild or reinstall \
             this program (`cargo build -p tod-cli` for tod-cli) so it matches the daemon",
            caller.stamp, daemon.stamp
        )),
        Comparison::Older => Some(format!(
            "the running tod-agentd (pid {}, build {}) is older than this program (build {}): rebuild it \
             (`cargo build -p tod` builds tod-agentd beside tod) and restart it (start the app, or quit the daemon \
             and run any tod-cli command)",
            daemon.pid, daemon.stamp, caller.stamp
        )),
    }
}

/// What [`ensure_running`] found or did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ensured {
    pub info: Info,
    /// A daemon was started (none was running).
    pub started: bool,
    /// An older daemon was drained and replaced.
    pub restarted: bool,
}

/// A daemon built from newer source is running; this build must not replace it.
#[derive(Debug)]
pub struct DaemonNewer(pub Info);

impl std::fmt::Display for DaemonNewer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the running tod-agentd (build {}) is newer than this program; update it",
            self.0.stamp
        )
    }
}

impl std::error::Error for DaemonNewer {}

/// Gives this process's agents the daemon's copy of `tod-cli`
/// ([`Paths::cli`]), so a rebuild does not replace it under them either: the
/// app's chats run in the app. Only a copy of this program's own build is
/// used; otherwise an error says why, and agents keep the installed one.
pub fn pin_daemons_cli(data_root: &Path) -> Result<()> {
    let cli = Paths::new(data_root).cli();
    check_cli(&cli, &Identity::this().stamp)?;
    tod_store::fleet::cli_relay::pin_tod_cli(cli);
    Ok(())
}

fn check_cli(cli: &Path, stamp: &str) -> Result<()> {
    let out = std::process::Command::new(cli)
        .arg("--daemon-stamp")
        .output()
        .with_context(|| format!("run {}", cli.display()))?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || said != stamp {
        bail!("{} is of a different build than this program ({stamp}): it said {said:?}", cli.display());
    }
    Ok(())
}

/// The `tod-agentd` executable installed beside the running program (beside
/// the original, for the daemon's copy of `tod-cli`). Only there: a
/// test binary (in `deps/`) must not find, and start, a daemon of its own.
pub fn locate_executable() -> Result<PathBuf> {
    let dir = tod_store::install::executable_dir().ok_or_else(|| anyhow!("this program's directory is unknown"))?;
    let path = dir.join(format!("tod-agentd{}", std::env::consts::EXE_SUFFIX));
    if !path.is_file() {
        bail!("{} was not found", path.display());
    }
    Ok(path)
}

/// Make sure a daemon of this build serves `data_root`: use the one running,
/// replace an older one, or start one. `executable` is the `tod-agentd` to
/// copy and run.
pub fn ensure_running(data_root: &Path, executable: &Path) -> Result<Ensured> {
    let me = Identity::this();
    // A `tod-agentd` left over from an older build would start, be found
    // older, and be replaced by the next caller's, over and over.
    if !matches!(Info::read(&Paths::new(data_root)), Some(i) if i.stamp == me.stamp) {
        // The system may kill a program at its first run (see
        // [`killed_at_start`]): ask again, and say so if it keeps doing it,
        // rather than call the empty answer "a different build".
        let mut attempt = 1;
        let built = loop {
            let out = std::process::Command::new(executable)
                .arg("--build-stamp")
                .output()
                .with_context(|| format!("run {}", executable.display()))?;
            if killed_at_start(&out.status) {
                if attempt < START_ATTEMPTS {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                bail!(
                    "{} was killed by the system ({}) every one of {START_ATTEMPTS} times it was run to read its build",
                    executable.display(),
                    out.status
                );
            }
            break String::from_utf8_lossy(&out.stdout).trim().to_string();
        };
        if built != me.stamp {
            bail!(
                "{} is from a different build than this program ({built}, not {}); build tod-agentd too (cargo build -p tod)",
                executable.display(),
                me.stamp
            );
        }
    }
    ensure_running_as(data_root, executable, &me)
}

pub fn ensure_running_as(data_root: &Path, executable: &Path, me: &Identity) -> Result<Ensured> {
    let paths = Paths::new(data_root);
    std::fs::create_dir_all(paths.dir())?;
    // Two launches at once must not both start one.
    let start_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.start_lock())?;
    start_lock.lock_exclusive().context("waiting for another start")?;

    let mut restarted = false;
    if let Some(mut running) = connect(&paths) {
        match compare(&running.info, me) {
            Comparison::Same => {
                return Ok(Ensured { info: running.info, started: false, restarted: false });
            }
            Comparison::Newer => return Err(DaemonNewer(running.info).into()),
            Comparison::Older => {
                running.request(Command::Quit)?;
                let pid = running.info.pid;
                drop(running);
                wait_gone(&paths, pid)?;
                restarted = true;
            }
        }
    }
    let info = spawn(&paths, executable, me)?;
    Ok(Ensured { info, started: !restarted, restarted })
}

/// Ask the running daemon, if any, to drain and exit, and wait until it has.
pub fn quit(data_root: &Path) -> Result<bool> {
    let paths = Paths::new(data_root);
    let Some(mut running) = connect(&paths) else {
        return Ok(false);
    };
    running.request(Command::Quit)?;
    let pid = running.info.pid;
    drop(running);
    wait_gone(&paths, pid)?;
    Ok(true)
}

/// Wait for the daemon `pid` to exit: its lock is free, or another daemon
/// already serves (an app's change feed starts one as soon as the old one is
/// gone, and that one then holds the lock).
fn wait_gone(paths: &Paths, pid: u32) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let free = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(paths.daemon_lock())
            .map(|f| f.try_lock_exclusive().is_ok())
            .unwrap_or(false);
        if free || Info::read(paths).is_some_and(|info| info.pid != pid) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("the old daemon (pid {pid}) did not exit within 30s")
}

fn spawn(paths: &Paths, executable: &Path, me: &Identity) -> Result<Info> {
    // Run from a copy: a running program cannot be replaced on Windows, which
    // would break rebuilding and updating.
    let copy = paths.executable(&me.stamp);
    if !copy.is_file() {
        let tmp = copy.with_extension("partial");
        let _ = std::fs::remove_file(&tmp);
        // A hard link where the platform allows one: macOS checks the
        // signature of every new executable on its first run (~0.7s, and
        // serialized across processes), but not of a second name for one
        // already checked. Builds and installs replace the file rather than
        // write into it, so the link keeps the build it was made from.
        let linked = cfg!(unix) && std::fs::hard_link(executable, &tmp).is_ok();
        if !linked {
            std::fs::copy(executable, &tmp).with_context(|| format!("copy {}", executable.display()))?;
        }
        std::fs::rename(&tmp, &copy)?;
    }
    let data_root = paths.dir().parent().ok_or_else(|| anyhow!("no data root"))?;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(paths.log())?;

    let launch = |detach: Detach| -> std::io::Result<std::process::Child> {
        let mut command = std::process::Command::new(&copy);
        command
            .arg("--data-root")
            .arg(data_root)
            .env("TOD_PROGRAM_DIR", executable.parent().unwrap_or(Path::new(".")))
            .env("TOD_AGENTD_TEST_STAMP", &me.stamp)
            .env("TOD_AGENTD_TEST_BUILT_AT", me.built_at.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log.try_clone()?);
        detach.apply(&mut command);
        command.spawn()
    };
    // A launcher inside a job object that kills its children on exit needs
    // breakaway; if that is refused, start without it and say so.
    let start = || -> Result<std::process::Child> {
        match launch(Detach::Breakaway) {
            Ok(child) => Ok(child),
            Err(err) => {
                eprintln!("tod-agentd: starting with breakaway failed ({err}); starting without");
                launch(Detach::Plain).context("start tod-agentd")
            }
        }
    };

    let mut attempt = 1;
    let mut child = start()?;
    let mut deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        if let Some(connection) = connect(paths) {
            return Ok(connection.info);
        }
        if let Some(status) = child.try_wait()? {
            // It may have lost a race to another daemon that is now serving.
            if let Some(connection) = connect(paths) {
                return Ok(connection.info);
            }
            // macOS sometimes kills a program at its first run, while it
            // checks the signature of what it was given (seen about one start
            // in five under load, with the hard link): start it again, from a
            // real copy this time.
            if killed_at_start(&status) && attempt < START_ATTEMPTS {
                attempt += 1;
                eprintln!("tod-agentd: killed at start ({status}); starting it again (attempt {attempt})");
                replace_with_copy(&copy, executable)?;
                child = start()?;
                deadline = Instant::now() + Duration::from_secs(60);
                continue;
            }
            match last_log_line(&paths.log()) {
                Some(line) => bail!("tod-agentd exited at start ({status}): {line} (see {})", paths.log().display()),
                None => bail!("tod-agentd exited at start ({status}); see {}", paths.log().display()),
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("tod-agentd did not answer within 60s; see {}", paths.log().display())
}

/// The daemon log's last line: why a daemon that just exited did, since it
/// says so on stderr, which goes there. Read from the end; the log is long.
fn last_log_line(log: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(4096))).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    String::from_utf8_lossy(&tail).lines().rev().map(str::trim).find(|l| !l.is_empty()).map(str::to_string)
}

/// How many times a daemon killed at start is started again.
const START_ATTEMPTS: u32 = 3;

/// Whether the daemon was killed by SIGKILL, which is not something it does
/// itself: the system refused to run it.
fn killed_at_start(status: &std::process::ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(9)
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        false
    }
}

/// Puts a real copy of `executable` (a new file, not another name for the same
/// one) where `copy` is.
fn replace_with_copy(copy: &Path, executable: &Path) -> Result<()> {
    let tmp = copy.with_extension("partial");
    let _ = std::fs::remove_file(&tmp);
    std::fs::copy(executable, &tmp).with_context(|| format!("copy {}", executable.display()))?;
    std::fs::rename(&tmp, copy).with_context(|| format!("replace {}", copy.display()))?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Detach {
    Breakaway,
    Plain,
}

impl Detach {
    #[cfg(windows)]
    fn apply(self, command: &mut std::process::Command) {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let mut flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        if matches!(self, Detach::Breakaway) {
            flags |= CREATE_BREAKAWAY_FROM_JOB;
        }
        command.creation_flags(flags);
    }

    #[cfg(unix)]
    fn apply(self, command: &mut std::process::Command) {
        use std::os::unix::process::CommandExt;
        // Its own session and process group: closing the terminal or the
        // launcher does not signal it.
        command.process_group(0);
        let _ = self;
    }
}

#[cfg(test)]
mod log_tests {
    #[test]
    fn the_last_log_line_says_why_it_exited() {
        let dir = tod_test_util::scratch_dir(format!("tod-agentd-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("agentd.log");
        assert_eq!(super::last_log_line(&log), None);
        let early = "x".repeat(10_000);
        std::fs::write(&log, format!("{early}\ntod-agentd: open the store: another tod instance is using it\n\n")).unwrap();
        assert_eq!(
            super::last_log_line(&log).as_deref(),
            Some("tod-agentd: open the store: another tod instance is using it")
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    #[test]
    fn only_a_cli_of_this_build_is_pinned() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tod_test_util::scratch_dir(format!("pin-cli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cli = dir.join("tod-cli");
        assert!(super::check_cli(&cli, "mine").is_err(), "none there");
        std::fs::write(&cli, "#!/bin/sh\necho mine\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::check_cli(&cli, "mine").unwrap();
        let err = super::check_cli(&cli, "other").unwrap_err().to_string();
        assert!(err.contains("different build"), "{err}");
    }

    #[test]
    fn only_sigkill_counts_as_killed_at_start() {
        assert!(super::killed_at_start(&ExitStatus::from_raw(9)));
        assert!(!super::killed_at_start(&ExitStatus::from_raw(15)));
        assert!(!super::killed_at_start(&ExitStatus::from_raw(1 << 8)), "a plain exit 1");
    }
}
