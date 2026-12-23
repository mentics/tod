//! Dev containers: running agents and shells inside a running Docker container.
//!
//! Everything here talks to the `docker` CLI on the host. Nothing starts,
//! builds, or stops a container: the user runs their dev container, and tod
//! only lists the running ones, inspects the one a node names, and `docker
//! exec`s into it.
//!
//! A node's repository usually lives inside the container, and its directory
//! is a container path. When the repository is on this machine and mounted
//! into the container instead, the directory an agent works in is found by
//! mapping the host path through the container's mounts
//! ([`ContainerInfo::map_host_path`]), unless the node names one explicitly.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Where an agent process runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum AgentEnvironment {
    /// On this machine, in the turn's `cwd`.
    #[default]
    Host,
    /// Inside a running dev container, via `docker exec`.
    DevContainer(DevContainerLaunch),
    /// In a cloud sandbox, via the `tod-sandbox` launcher.
    Sandbox(crate::sandbox::SandboxLaunch),
}

impl AgentEnvironment {
    pub fn dev_container(&self) -> Option<&DevContainerLaunch> {
        match self {
            Self::DevContainer(launch) => Some(launch),
            Self::Host | Self::Sandbox(_) => None,
        }
    }

    pub fn sandbox(&self) -> Option<&crate::sandbox::SandboxLaunch> {
        match self {
            Self::Sandbox(launch) => Some(launch),
            Self::Host | Self::DevContainer(_) => None,
        }
    }
}

/// How to start a process inside a dev container. Resolved against the
/// running container by [`prepare`], off the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevContainerLaunch {
    /// Container name or id.
    pub container: String,
    /// The host directory the process would run in on this machine; mapped
    /// through the container's mounts when `directory` is unset (ignored
    /// when it is set).
    pub host_dir: PathBuf,
    /// The directory inside the container, when it is known: the node names
    /// one, or the repository lives in the container.
    pub directory: Option<String>,
    /// Environment for the process, on top of the container's own.
    pub env: Vec<(String, String)>,
    /// Directories put ahead of the container's `PATH`.
    pub path_prepend: Vec<String>,
    /// Files written into the container (as root) before the process starts.
    pub files: Vec<ContainerFile>,
}

/// A file [`prepare`] writes into the container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerFile {
    /// Absolute path inside the container.
    pub path: String,
    pub contents: String,
    pub executable: bool,
}

/// A [`DevContainerLaunch`] checked against the running container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedContainer {
    pub id: String,
    pub name: String,
    /// The user processes run as (the dev container's `remoteUser`), or the
    /// container's default user when `None`.
    pub user: Option<String>,
    /// The working directory inside the container.
    pub cwd: String,
    /// `PATH` for the process: the prepended directories, then the
    /// container's own.
    pub path: String,
    pub env: Vec<(String, String)>,
}

/// Runs `"$@"` (the agent) in a session of its own, with this script's stdin
/// passed through a fifo, and ends the agent's whole process group when that
/// stdin closes. Killing the `docker exec` client (tod ending a session, or
/// dying) does not signal the process in the container: it only closes its
/// stdin, so without this the agent's subprocesses stay behind. Exits with the
/// agent's status. POSIX `sh` (dash): `kill -TERM -PGID`, not `kill -- -PGID`,
/// and stdin is saved on fd 3 because a background job's own is /dev/null.
pub const AGENT_WRAPPER: &str = r#"d=$(mktemp -d) || exit 1
mkfifo "$d/in" || exit 1
exec 3<&0
s=; command -v setsid >/dev/null 2>&1 && s=setsid
$s "$@" < "$d/in" 3<&- &
p=$!
stop() {
  kill -TERM "-$p" 2>/dev/null || kill -TERM "$p" 2>/dev/null
  sleep 2
  kill -KILL "-$p" 2>/dev/null || kill -KILL "$p" 2>/dev/null
}
( cat <&3 > "$d/in"; stop ) &
c=$!
exec 3<&-
trap 'stop' TERM HUP INT
wait "$p"
code=$?
kill "$c" 2>/dev/null
rm -f "$d/in"; rmdir "$d" 2>/dev/null
exit "$code"
"#;

impl PreparedContainer {
    /// `docker exec` arguments (after `exec`) that run `program args…` in
    /// the container. Environment values are passed by name only (`-e KEY`)
    /// and must be set on the `docker` process itself — see [`Self::command`]
    /// — so they never appear on a command line.
    pub fn exec_args(&self, interactive_tty: bool) -> Vec<String> {
        let mut args = vec!["exec".to_string()];
        args.push(if interactive_tty { "-it" } else { "-i" }.to_string());
        if let Some(user) = &self.user {
            args.extend(["-u".to_string(), user.clone()]);
        }
        args.extend(["-w".to_string(), self.cwd.clone()]);
        args.extend(["-e".to_string(), "PATH".to_string()]);
        for (key, _) in &self.env {
            args.extend(["-e".to_string(), key.clone()]);
        }
        args.push(self.id.clone());
        args
    }

    /// A `docker exec -i` command running `program args…` in the container,
    /// with its environment set. The caller sets stdio and spawns it.
    pub fn command(&self, program: &str, args: &[String]) -> Result<Command> {
        let mut command = docker_command()?;
        command.args(self.exec_args(false));
        command.arg(program).args(args);
        command.env("PATH", &self.path);
        for (key, value) in &self.env {
            command.env(key, value);
        }
        Ok(command)
    }

    /// The first of `candidates` found on the container's `PATH`, run as the
    /// container user.
    pub fn find_program(&self, candidates: &[&str]) -> Result<Option<String>> {
        let script = candidates
            .iter()
            .map(|name| format!("command -v {name} 2>/dev/null && exit 0;"))
            .collect::<String>()
            + " exit 1";
        let mut command = self.command("sh", &["-c".to_string(), script])?;
        let out = output(&mut command)?;
        if !out.status.success() {
            return Ok(None);
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_string))
    }
}

/// A running container, as `docker ps` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerSummary {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    /// The host folder a dev container was opened from (the
    /// `devcontainer.local_folder` label VS Code and the devcontainer CLI set).
    pub local_folder: Option<String>,
}

impl ContainerSummary {
    pub fn is_dev_container(&self) -> bool {
        self.local_folder.is_some()
    }
}

/// A container's details, from `docker inspect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerInfo {
    pub id: String,
    pub name: String,
    pub running: bool,
    /// The dev container's `remoteUser` (else `containerUser`) from its
    /// `devcontainer.metadata` label.
    pub remote_user: Option<String>,
    pub mounts: Vec<Mount>,
    /// `PATH` from the container's configured environment.
    pub path: Option<String>,
    pub working_dir: Option<String>,
    /// When the container last started (`State.StartedAt`), in milliseconds
    /// since the epoch; `None` when Docker gave none (never started).
    pub started_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// Host side, as Docker reports it.
    pub source: String,
    /// Absolute path inside the container.
    pub destination: String,
}

const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// A container name or id is passed to `docker` and written into shell
/// commands, so only Docker's own name characters are accepted.
pub fn validate_container_ref(container: &str) -> Result<()> {
    let mut chars = container.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if !valid {
        bail!("`{container}` is not a container name or id");
    }
    Ok(())
}

/// The `docker` CLI: `TOD_DOCKER_BIN`, else `docker` on `PATH`, else where
/// Docker Desktop installs it (a GUI-launched app does not always inherit a
/// `PATH` that has it).
pub fn docker_bin() -> PathBuf {
    if let Some(bin) = std::env::var_os("TOD_DOCKER_BIN").filter(|b| !b.is_empty()) {
        return PathBuf::from(bin);
    }
    let name = if cfg!(windows) { "docker.exe" } else { "docker" };
    if let Some(path) = std::env::var_os("PATH") {
        if let Some(found) = std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
        {
            return found;
        }
    }
    let mut candidates = Vec::new();
    if cfg!(windows) {
        for base in ["ProgramFiles", "ProgramW6432"] {
            if let Some(dir) = std::env::var_os(base) {
                candidates.push(
                    PathBuf::from(dir)
                        .join("Docker")
                        .join("Docker")
                        .join("resources")
                        .join("bin")
                        .join(name),
                );
            }
        }
    } else {
        candidates.push(PathBuf::from("/usr/local/bin/docker"));
        candidates.push(PathBuf::from("/opt/homebrew/bin/docker"));
        if let Some(home) = std::env::var_os("HOME") {
            candidates.push(PathBuf::from(home).join(".docker").join("bin").join(name));
        }
    }
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

fn docker_command() -> Result<Command> {
    let mut command = Command::new(docker_bin());
    no_window(&mut command);
    Ok(command)
}

#[cfg(windows)]
fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_command: &mut Command) {}

fn output(command: &mut Command) -> Result<Output> {
    command
        .stdin(Stdio::null())
        .output()
        .with_context(|| "run docker (is Docker installed and running?)")
}

/// How long a `docker` command that only reads may take before Docker counts
/// as not answering.
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

fn docker(args: &[&str]) -> Result<String> {
    let (ok, out, err) = docker_within(READ_TIMEOUT, args)?;
    if !ok {
        bail!("docker {}: {err}", args.first().copied().unwrap_or_default());
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// How often a container is asked whether it still answers while a command in
/// it runs, and how many times in a row it may stay silent. A frozen container
/// (OrbStack freezes them while the Mac sleeps) never ends the command, which
/// once held runs for an hour.
const ANSWER_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
const ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
const ANSWER_MISSES: u32 = 4;

/// Whether `container` runs a command now. The error of one that does not
/// reply in time says it is not answering.
pub fn answers(container: &str) -> Result<()> {
    validate_container_ref(container)?;
    let (ok, _, err) = docker_within(ANSWER_TIMEOUT, &["exec", container, "true"])
        .with_context(|| not_answering(container))?;
    if !ok {
        bail!("docker exec in `{container}`: {err}");
    }
    Ok(())
}

/// The words an incident is recognised by (`tod_store::incident_class`).
fn not_answering(container: &str) -> String {
    format!("Dev container `{container}` is not answering")
}

/// Runs `command`, however long it takes, while `silent` (asked every `every`)
/// does not say `misses` times in a row that nothing answers: then the command
/// is stopped here and `None` comes back.
fn output_while_answering(
    command: &mut Command,
    every: std::time::Duration,
    misses: u32,
    silent: impl Fn() -> bool,
) -> Result<Option<Output>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| "run docker (is Docker installed and running?)")?;
    let out = drain(child.stdout.take().context("docker's stdout")?);
    let err = drain(child.stderr.take().context("docker's stderr")?);
    let mut asked = std::time::Instant::now();
    let mut missed = 0;
    let mut nap = std::time::Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait().context("wait for docker")? {
            break status;
        }
        if asked.elapsed() >= every {
            missed = if silent() { missed + 1 } else { 0 };
            asked = std::time::Instant::now();
            if missed >= misses {
                // It may have ended while the last question waited.
                if let Some(status) = child.try_wait().context("wait for docker")? {
                    break status;
                }
                child.kill().context("stop the docker command")?;
                child.wait().context("wait for the stopped docker command")?;
                return Ok(None);
            }
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(std::time::Duration::from_millis(50));
    };
    let stdout = out.join().map_err(|_| anyhow::anyhow!("reading docker's output panicked"))?;
    let stderr = err.join().map_err(|_| anyhow::anyhow!("reading docker's errors panicked"))?;
    Ok(Some(Output { status, stdout, stderr }))
}

/// Running containers, dev containers first.
pub fn list_running() -> Result<Vec<ContainerSummary>> {
    let text = docker(&["ps", "--no-trunc", "--format", "{{json .}}"])?;
    let mut containers: Vec<ContainerSummary> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<PsLine>(line).ok())
        .map(ContainerSummary::from)
        .collect();
    containers.sort_by(|a, b| {
        b.is_dev_container()
            .cmp(&a.is_dev_container())
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(containers)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PsLine {
    #[serde(rename = "ID")]
    id: String,
    names: String,
    image: String,
    status: String,
    #[serde(default)]
    labels: String,
}

impl From<PsLine> for ContainerSummary {
    fn from(line: PsLine) -> Self {
        // `docker ps` joins labels with commas; a label value may hold a
        // comma too, but the local folder is a path and rarely does.
        let local_folder = line
            .labels
            .split(',')
            .find_map(|label| label.strip_prefix("devcontainer.local_folder="))
            .map(str::to_string)
            .filter(|folder| !folder.is_empty());
        Self {
            id: line.id.chars().take(12).collect(),
            name: line
                .names
                .split(',')
                .next()
                .unwrap_or_default()
                .to_string(),
            image: line.image,
            status: line.status,
            local_folder,
        }
    }
}

/// `docker inspect` one container by name or id.
pub fn inspect(container: &str) -> Result<ContainerInfo> {
    validate_container_ref(container)?;
    let (ok, out, err) = docker_within(READ_TIMEOUT, &["inspect", "--type", "container", container])?;
    if !ok {
        bail!("No container named `{container}` (docker: {err})");
    }
    let value: Value = serde_json::from_slice(&out).context("parse docker inspect")?;
    let item = value
        .as_array()
        .and_then(|items| items.first())
        .context("docker inspect returned nothing")?;
    Ok(parse_inspect(item))
}

fn parse_inspect(item: &Value) -> ContainerInfo {
    let str_at = |pointer: &str| {
        item.pointer(pointer)
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.is_empty())
    };
    let mounts = item
        .get("Mounts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|mount| {
            Some(Mount {
                source: mount.get("Source")?.as_str()?.to_string(),
                destination: mount.get("Destination")?.as_str()?.to_string(),
            })
        })
        .collect();
    let path = item
        .pointer("/Config/Env")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .find_map(|entry| entry.strip_prefix("PATH="))
        .map(str::to_string);
    let remote_user = str_at("/Config/Labels/devcontainer.metadata")
        .and_then(|metadata| remote_user_from_metadata(&metadata));
    ContainerInfo {
        id: str_at("/Id")
            .map(|id| id.chars().take(12).collect())
            .unwrap_or_default(),
        name: str_at("/Name")
            .map(|name| name.trim_start_matches('/').to_string())
            .unwrap_or_default(),
        running: item
            .pointer("/State/Running")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        remote_user,
        mounts,
        path,
        working_dir: str_at("/Config/WorkingDir"),
        started_at_ms: str_at("/State/StartedAt")
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(&at).ok())
            .map(|at| at.timestamp_millis())
            // Docker's "never started" is the year 1.
            .filter(|ms| *ms > 0),
    }
}

/// How long `docker inspect` may take for [`started_at_ms`]: a hung daemon
/// must not hold up whoever is measuring.
pub const INSPECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

fn drain(mut pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
    })
}

/// When `container` last started, read now from `docker inspect` (never the
/// cache: the measure of an auth failure after a restart needs the real
/// time), giving up after [`INSPECT_TIMEOUT`]. An error says why it could not
/// be read, a timeout included.
pub fn started_at_ms(container: &str) -> Result<i64> {
    validate_container_ref(container)?;
    let (ok, out, err) = docker_within(INSPECT_TIMEOUT, &["inspect", "--type", "container", container])?;
    if !ok {
        bail!("No container named `{container}` (docker: {err})");
    }
    let value: Value = serde_json::from_slice(&out).context("parse docker inspect")?;
    let item = value.as_array().and_then(|items| items.first()).context("docker inspect returned nothing")?;
    parse_inspect(item)
        .started_at_ms
        .with_context(|| format!("docker inspect of `{container}` gave no State.StartedAt"))
}

/// How long `docker start` may take.
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether Docker answers; the error is why not.
pub fn docker_answers() -> Result<()> {
    let (ok, _, err) = docker_within(INSPECT_TIMEOUT, &["version", "--format", "{{.Server.Version}}"])?;
    if !ok {
        bail!("docker version: {err}");
    }
    Ok(())
}

/// Whether `container` exists and runs, read now (never the cache). An error
/// is Docker not answering, or no such container.
pub fn is_running(container: &str) -> Result<bool> {
    validate_container_ref(container)?;
    let args = ["inspect", "--type", "container", "--format", "{{.State.Running}}", container];
    let (ok, out, err) = docker_within(INSPECT_TIMEOUT, &args)?;
    if !ok {
        bail!("No container named `{container}` (docker: {err})");
    }
    Ok(String::from_utf8_lossy(&out).trim() == "true")
}

/// Starts `container`, which exists and is stopped. Never creates one.
pub fn start(container: &str) -> Result<()> {
    validate_container_ref(container)?;
    let (ok, _, err) = docker_within(START_TIMEOUT, &["start", container])?;
    if !ok {
        bail!("docker start {container}: {err}");
    }
    exec_cache().lock().expect("exec cache").remove(container);
    Ok(())
}

/// Runs `docker <args>`, giving up after `limit`: whether it succeeded, its
/// output, and what it said went wrong.
fn docker_within(limit: std::time::Duration, args: &[&str]) -> Result<(bool, Vec<u8>, String)> {
    let mut child = docker_command()?
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| "run docker (is Docker installed and running?)")?;
    let out = drain(child.stdout.take().context("docker's stdout")?);
    let err = drain(child.stderr.take().context("docker's stderr")?);
    let deadline = std::time::Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().context("wait for docker")? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("docker {} timed out after {}s: Docker is not answering", args.join(" "), limit.as_secs());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    Ok((status.success(), out, String::from_utf8_lossy(&err).trim().to_string()))
}

/// The user a dev container's tools run as: the last `remoteUser` in its
/// merged metadata (later entries override earlier ones), else the last
/// `containerUser`.
fn remote_user_from_metadata(metadata: &str) -> Option<String> {
    let value: Value = serde_json::from_str(metadata).ok()?;
    let entries: Vec<&Value> = match &value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let last = |key: &str| {
        entries
            .iter()
            .rev()
            .find_map(|entry| entry.get(key)?.as_str())
            .filter(|user| !user.is_empty())
            .map(str::to_string)
    };
    last("remoteUser").or_else(|| last("containerUser"))
}

impl ContainerInfo {
    /// Where `host` is inside the container: under the mount whose source
    /// holds it most specifically. `None` when no mount holds it.
    pub fn map_host_path(&self, host: &Path) -> Option<String> {
        let host = comparable(&host.to_string_lossy());
        self.mounts
            .iter()
            .filter_map(|mount| {
                let source = comparable(&mount.source);
                let rest = strip_dir_prefix(&host, &source)?;
                Some((source.len(), join_posix(&mount.destination, rest)))
            })
            .max_by_key(|(len, _)| *len)
            .map(|(_, path)| path)
    }
}

/// A host path in one form for comparison: forward slashes, no trailing
/// slash, and the several ways Docker Desktop writes a Windows or macOS
/// host path (`C:\x`, `/run/desktop/mnt/host/c/x`, `/mnt/c/x`,
/// `/host_mnt/c/x`, `/host_mnt/Users/x`) brought to one (`c:/x`, `/Users/x`).
/// Windows paths compare without case.
fn comparable(path: &str) -> String {
    let mut p = path.replace('\\', "/");
    if let Some(rest) = p.strip_prefix("//?/") {
        p = rest.to_string();
    }
    for prefix in ["/run/desktop/mnt/host/", "/mnt/host/", "/host_mnt/", "/mnt/"] {
        if let Some(rest) = p.strip_prefix(prefix) {
            let mut parts = rest.splitn(2, '/');
            let first = parts.next().unwrap_or_default();
            if first.len() == 1 && first.chars().all(|c| c.is_ascii_alphabetic()) {
                p = format!("{first}:/{}", parts.next().unwrap_or_default());
            } else if prefix == "/host_mnt/" {
                p = format!("/{rest}");
            }
            break;
        }
    }
    let bytes = p.as_bytes();
    let windows = bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic();
    if windows {
        p = p.to_ascii_lowercase();
    }
    while p.len() > 1 && p.ends_with('/') && !p.ends_with(":/") {
        p.pop();
    }
    p
}

/// `path` relative to `dir` (`""` when equal), when `path` is `dir` or under it.
fn strip_dir_prefix<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(dir)?;
    if rest.is_empty() {
        return Some("");
    }
    if dir.ends_with('/') {
        return Some(rest);
    }
    rest.strip_prefix('/')
}

fn join_posix(dir: &str, rest: &str) -> String {
    if rest.is_empty() {
        return dir.to_string();
    }
    format!("{}/{rest}", dir.trim_end_matches('/'))
}

/// The running `container` and the directory in it a process for
/// `host_dir` runs in: `directory` when given, else `host_dir` mapped
/// through the container's mounts. Talks to Docker.
pub fn resolve_directory(
    container: &str,
    host_dir: &Path,
    directory: Option<&str>,
) -> Result<(ContainerInfo, String)> {
    let info = inspect(container)?;
    if !info.running {
        bail!("Dev container `{container}` is not running — start it, then try again");
    }
    let cwd = match directory.map(str::trim) {
        Some(dir) if !dir.is_empty() => dir.to_string(),
        _ => info.map_host_path(host_dir).with_context(|| {
            format!(
                "{} is not mounted in dev container `{container}`. Mount it, or set the \
                directory in the container (Files).",
                host_dir.display(),
            )
        })?,
    };
    if !cwd.starts_with('/') {
        bail!("The directory in the container must be absolute: {cwd}");
    }
    Ok((info, cwd))
}

/// Check `launch` against the running container, work out its directory,
/// user, and `PATH`, and write its files. Talks to Docker: never call it on
/// the UI thread.
pub fn prepare(launch: &DevContainerLaunch) -> Result<PreparedContainer> {
    let (info, cwd) = resolve_directory(
        &launch.container,
        &launch.host_dir,
        launch.directory.as_deref(),
    )?;
    let mut path: Vec<String> = launch.path_prepend.clone();
    path.push(info.path.clone().unwrap_or_else(|| DEFAULT_PATH.to_string()));
    let prepared = PreparedContainer {
        id: info.id.clone(),
        name: info.name.clone(),
        user: info.remote_user.clone(),
        cwd,
        path: path.join(":"),
        env: launch.env.clone(),
    };
    ensure_directory(&prepared)?;
    for file in &launch.files {
        write_file(&prepared.id, file)?;
    }
    Ok(prepared)
}

/// Fail, naming the directory, when `prepared.cwd` is not a directory in the
/// container. Without it every `docker exec -w` there fails with exit status
/// 127 and only an OCI message on stdout, which callers that report stderr
/// show as an empty error.
fn ensure_directory(prepared: &PreparedContainer) -> Result<()> {
    validate_container_ref(&prepared.id)?;
    let out = output(docker_command()?.args(["exec", "-u", "0", &prepared.id, "test", "-d", &prepared.cwd]))?;
    if out.status.success() {
        return Ok(());
    }
    if out.status.code() == Some(1) {
        bail!(
            "The directory `{}` does not exist in dev container `{}`. Check the Files \
             location's workspace directory (a path inside the container), or create it there.",
            prepared.cwd,
            prepared.name,
        );
    }
    bail!(
        "Could not check the directory `{}` in dev container `{}` ({}): {}",
        prepared.cwd,
        prepared.name,
        out.status,
        command_failure_text(&out),
    )
}

/// What a failed command said: its stderr, else its stdout (`docker exec`
/// prints an OCI runtime failure, such as a missing `-w` directory, on
/// stdout), else that it said nothing.
pub fn command_failure_text(out: &Output) -> String {
    for stream in [&out.stderr, &out.stdout] {
        let text = String::from_utf8_lossy(stream).trim().to_string();
        if !text.is_empty() {
            return text;
        }
    }
    "(no output)".to_string()
}

/// Where this machine keeps Codex's sign-in: `$CODEX_HOME/auth.json`, else
/// `~/.codex/auth.json`. Takes the values so a test can give a fake home.
pub fn host_codex_auth_path(codex_home: Option<&std::ffi::OsStr>, home: Option<&Path>) -> Option<PathBuf> {
    match codex_home.filter(|value| !value.is_empty()) {
        Some(dir) => Some(Path::new(dir).join("auth.json")),
        None => home.map(|home| home.join(".codex").join("auth.json")),
    }
}

/// This machine's Codex credential, when it has one. `Ok(None)` is only "no
/// such file"; an unreadable one is an error.
pub fn read_host_codex_auth(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) if bytes.iter().any(|b| !b.is_ascii_whitespace()) => Ok(Some(bytes)),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("read this machine's Codex sign-in {}", path.display())),
    }
}

/// Run as the container user with the host's `auth.json` on stdin. Does
/// nothing (and discards stdin) when the container already has a Codex
/// credential, a file in its Codex home (`CODEX_HOME`, else `~/.codex`) or an
/// `OPENAI_API_KEY`; otherwise writes it there, mode 0600, atomically.
pub const CODEX_AUTH_INSTALL: &str = r#"h="${CODEX_HOME:-$HOME/.codex}"
if [ -s "$h/auth.json" ] || [ -n "$OPENAI_API_KEY" ]; then cat >/dev/null; echo present; exit 0; fi
umask 077
mkdir -p "$h" && cat > "$h/auth.json.tmp" && chmod 600 "$h/auth.json.tmp" && mv -f "$h/auth.json.tmp" "$h/auth.json" && echo installed
"#;

/// What [`ensure_codex_login`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexLogin {
    /// The container already had a credential.
    Present,
    /// This machine's credential was installed.
    Installed,
    /// Neither side has one: the user signs in (the agent's own error says how).
    NoHostCredential,
}

/// Give a Codex agent in `container` this machine's sign-in when the
/// container has none (a restarted container loses its `~/.codex`). The
/// credential travels on stdin, never a command line. Talks to Docker: never
/// call it on the UI thread.
pub fn ensure_codex_login(container: &PreparedContainer) -> Result<CodexLogin> {
    let host = host_codex_auth_path(
        std::env::var_os("CODEX_HOME").as_deref(),
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).as_deref(),
    );
    ensure_codex_login_from(container, host.as_deref())
}

fn ensure_codex_login_from(container: &PreparedContainer, host_auth: Option<&Path>) -> Result<CodexLogin> {
    let auth = match host_auth {
        Some(path) => read_host_codex_auth(path)?,
        None => None,
    };
    let Some(auth) = auth else {
        return Ok(CodexLogin::NoHostCredential);
    };
    let mut command = container.command("sh", &["-c".to_string(), CODEX_AUTH_INSTALL.to_string()])?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("run docker (is Docker installed and running?)")?;
    child.stdin.take().context("docker stdin")?.write_all(&auth)?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "install this machine's Codex sign-in in dev container `{}`: {}",
            container.name,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(if String::from_utf8_lossy(&out.stdout).trim() == "present" {
        CodexLogin::Present
    } else {
        tracing::info!(event = "agent", action = "codex_login_installed", container = %container.name, "installed the host's Codex sign-in");
        CodexLogin::Installed
    })
}

/// Write `file` into `container` as root, replacing it atomically.
pub fn write_file(container: &str, file: &ContainerFile) -> Result<()> {
    validate_container_ref(container)?;
    let path = &file.path;
    if !path.starts_with('/') || path.contains('\'') {
        bail!("not a usable container path: {path}");
    }
    let dir = path
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .filter(|dir| !dir.is_empty())
        .unwrap_or("/");
    let mode = if file.executable { "755" } else { "644" };
    let script = format!(
        "set -e\n\
         mkdir -p '{dir}'\n\
         chmod 755 '{dir}'\n\
         tmp=$(mktemp '{path}.tmp.XXXXXXXX')\n\
         trap 'rm -f \"$tmp\"' 0\n\
         cat > \"$tmp\"\n\
         chmod {mode} \"$tmp\"\n\
         mv -f \"$tmp\" '{path}'"
    );
    let mut child = docker_command()?
        .args(["exec", "-i", "-u", "0", container, "sh", "-c", &script])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("run docker (is Docker installed and running?)")?;
    child
        .stdin
        .take()
        .context("docker stdin")?
        .write_all(file.contents.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "write {path} in dev container `{container}`: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Runs commands in a running container as its dev user (`remoteUser`), the
/// way a process started in it by tod would. [`ContainerExec::connect`]
/// inspects the container once and is cached for a short while, so a burst
/// of `git` calls costs one `docker inspect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerExec {
    pub id: String,
    pub name: String,
    pub user: Option<String>,
}

const EXEC_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

type ExecCache = std::collections::HashMap<String, (ContainerExec, std::time::Instant)>;

fn exec_cache() -> &'static std::sync::Mutex<ExecCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<ExecCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

impl ContainerExec {
    /// The running `container` (name or id). Talks to Docker unless cached.
    pub fn connect(container: &str) -> Result<Self> {
        validate_container_ref(container)?;
        if let Some((exec, at)) = exec_cache().lock().expect("exec cache").get(container) {
            if at.elapsed() < EXEC_CACHE_TTL {
                return Ok(exec.clone());
            }
        }
        let info = inspect(container)?;
        if !info.running {
            bail!("Dev container `{container}` is not running — start it, then try again");
        }
        let exec = Self {
            id: info.id,
            name: info.name,
            user: info.remote_user,
        };
        exec_cache()
            .lock()
            .expect("exec cache")
            .insert(container.to_string(), (exec.clone(), std::time::Instant::now()));
        Ok(exec)
    }

    /// `docker exec` running `program args…` in `dir` inside the container.
    /// Stdin is closed; the caller runs it.
    pub fn command(&self, dir: &str, program: &str, args: &[&str]) -> Result<Command> {
        let mut command = docker_command()?;
        command.args(["exec", "-w", dir]);
        if let Some(user) = &self.user {
            command.args(["-u", user]);
        }
        command.arg(&self.id).arg(program).args(args);
        command.stdin(Stdio::null());
        Ok(command)
    }

    /// Run `program args…` in `dir` and collect its output.
    pub fn output(&self, dir: &str, program: &str, args: &[&str]) -> Result<Output> {
        let mut command = self.command(dir, program, args)?;
        // A container that is stopped ends the command itself.
        let silent = || answers(&self.id).is_err();
        output_while_answering(&mut command, ANSWER_EVERY, ANSWER_MISSES, silent)?.with_context(|| {
            format!("{} (`{program}` in {dir} was stopped)", not_answering(&self.name))
        })
    }

    /// Whether `path` is a directory in the container.
    pub fn is_dir(&self, path: &str) -> Result<bool> {
        Ok(self.output("/", "test", &["-d", path])?.status.success())
    }

    /// Where `program` is in the container: on its configured `PATH`, else
    /// on the `PATH` a login shell sets up (`~/.local/bin` and the like).
    pub fn find_program(&self, program: &str) -> Result<Option<String>> {
        const FIND: &str = r#"command -v "$1""#;
        for (shell, flag) in [("sh", "-c"), ("bash", "-lc")] {
            let Ok(out) = self.output("/", shell, &[flag, FIND, shell, program]) else {
                continue;
            };
            if !out.status.success() {
                continue;
            }
            // A login shell may print its own lines first.
            let found = String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .rfind(|line| line.starts_with('/'))
                .map(str::to_string);
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }
}

/// Single-quote `value` for a POSIX shell.
pub fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Where a container's OpenSSH server must be for Zed to reach it: the
/// shim's ProxyCommand runs `docker exec -i -u root <c> /usr/sbin/sshd -i`.
pub const SSHD_PATH: &str = "/usr/sbin/sshd";

/// Exit code of [`SSHD_PREP_SCRIPT`] when the container has no `sshd`.
const NO_SSHD: i32 = 3;
/// Exit code of [`SSHD_PREP_SCRIPT`] when the user is not in `/etc/passwd`.
const NO_USER: i32 = 4;

/// Where tod keeps its own `sshd` configuration, host key, and authorized
/// key inside the container. `/tmp` is writable when the image's `/home`,
/// `/etc`, and `/root` are read-only or mounted, so nothing of the user's is
/// touched.
pub const SSHD_DIR: &str = "/tmp/tod-sshd";

/// The `sshd -i` command line the zed shim's ProxyCommand runs.
pub const SSHD_CONFIG: &str = "/tmp/tod-sshd/sshd_config";

/// What the zed shim's ProxyCommand runs (`sh {SSHD_RUN}`): `sshd -i` with
/// [`SSHD_CONFIG`], and a short resolver timeout for PAM's lookup of `UNKNOWN`
/// (see [`SSHD_PREP_SCRIPT`]).
pub const SSHD_RUN: &str = "/tmp/tod-sshd/run";

/// Makes `sshd -i -f {SSHD_CONFIG}` over a pipe usable, as root, writing only
/// under [`SSHD_DIR`]: a host key, a config naming it and an authorized-keys
/// file holding public key `$2` (for any user; `$1` must exist), and `UsePAM
/// yes` (a `-f` config drops the distribution's: without it sshd refuses
/// accounts with a locked password, such as `vscode`), and sshd's
/// privilege separation directory. A hosts entry for `UNKNOWN` (PAM otherwise
/// waits ~13s on Docker Desktop's DNS for every connection) is best effort:
/// `/etc/hosts` may be read-only, in which case that lookup takes seconds:
/// the launcher script `run` caps the resolver's timeout to keep it short.
/// Idempotent.
const SSHD_PREP_SCRIPT: &str = r#"
[ -x /usr/sbin/sshd ] || exit 3
grep -q "^$1:" /etc/passwd || exit 4
d=/tmp/tod-sshd
mkdir -p "$d" || exit 1
chmod 755 "$d"
[ -f "$d/host_ed25519" ] || ssh-keygen -q -t ed25519 -N '' -f "$d/host_ed25519" || exit 1
printf '%s
' "$2" > "$d/authorized_keys" || exit 1
chmod 644 "$d/authorized_keys"
cat > "$d/run" <<'RUN'
#!/bin/sh
RES_OPTIONS='timeout:1 attempts:1' exec /usr/sbin/sshd -i -f /tmp/tod-sshd/sshd_config
RUN
cat > "$d/sshd_config" <<CONF
HostKey $d/host_ed25519
AuthorizedKeysFile $d/authorized_keys
StrictModes no
PidFile none
UsePAM yes
CONF
[ -d /run/sshd ] || mkdir -p /run/sshd 2>/dev/null || true
{ grep -qx '127.0.0.1 UNKNOWN' /etc/hosts || echo '127.0.0.1 UNKNOWN' >> /etc/hosts; } 2>/dev/null || true
exit 0
"#;

/// A container has no OpenSSH server, which Zed reaches it through.
/// [`install_sshd`] can fix it; callers find it with `downcast_ref`.
#[derive(Debug, thiserror::Error)]
#[error(
    "Dev container `{container}` has no OpenSSH server ({SSHD_PATH}), which Zed reaches it through.      Install it in the container's image (e.g. `openssh-server` on Debian/Ubuntu, `openssh` on Alpine), then try again"
)]
pub struct NoSshd {
    pub container: String,
}

/// Installs an OpenSSH server in `container` (as root, with whichever of
/// apt, apk, dnf, yum, or zypper it has). It lasts until the container is
/// recreated from its image. Talks to Docker and the network: never call it
/// on the UI thread.
pub fn install_sshd(container: &str) -> Result<()> {
    validate_container_ref(container)?;
    let out = output(docker_command()?.args([
        "exec", "-u", "0", container, "sh", "-c", SSHD_INSTALL_SCRIPT,
    ]))?;
    if out.status.success() {
        return Ok(());
    }
    if out.status.code() == Some(NO_PACKAGE_MANAGER) {
        bail!(
            "Dev container `{container}` has no supported package manager; install an OpenSSH server in its image"
        );
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let tail: Vec<&str> = stderr.lines().rev().take(5).collect();
    bail!(
        "install OpenSSH in dev container `{container}`: {}",
        tail.into_iter().rev().collect::<Vec<_>>().join("
")
    )
}

/// Exit code of [`SSHD_INSTALL_SCRIPT`] when no package manager is found.
const NO_PACKAGE_MANAGER: i32 = 5;

const SSHD_INSTALL_SCRIPT: &str = r#"
[ -x /usr/sbin/sshd ] && exit 0
if command -v apt-get >/dev/null; then
  export DEBIAN_FRONTEND=noninteractive
  { apt-get update && apt-get install -y --no-install-recommends openssh-server; } >&2
elif command -v apk >/dev/null; then apk add --no-cache openssh-server >&2
elif command -v dnf >/dev/null; then dnf install -y openssh-server >&2
elif command -v yum >/dev/null; then yum install -y openssh-server >&2
elif command -v zypper >/dev/null; then zypper --non-interactive install openssh >&2
else exit 5
fi
[ -x /usr/sbin/sshd ]
"#;

/// Prepare `container` so an `ssh` whose ProxyCommand is `sshd -i` in it can
/// log in as `user` with `public_key` (one `authorized_keys` line). Runs as
/// root and installs nothing: a container without an OpenSSH server gets an
/// error saying so. Talks to Docker: never call it on the UI thread.
pub fn prepare_sshd(container: &str, user: &str, public_key: &str) -> Result<()> {
    validate_container_ref(container)?;
    let public_key = public_key.trim();
    if public_key.is_empty() || public_key.contains('\n') {
        bail!("not a public key line");
    }
    if user.is_empty() || user.contains([':', '/', '\n']) {
        bail!("`{user}` is not a user name");
    }
    let out = output(docker_command()?.args([
        "exec", "-u", "0", container, "sh", "-c", SSHD_PREP_SCRIPT, "sh", user, public_key,
    ]))?;
    match out.status.code() {
        Some(0) => Ok(()),
        Some(NO_SSHD) => Err(NoSshd {
            container: container.to_string(),
        }
        .into()),
        Some(NO_USER) => bail!("Dev container `{container}` has no user `{user}` in /etc/passwd"),
        _ => bail!(
            "prepare sshd in dev container `{container}`: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Seen live: OrbStack froze its containers while the Mac slept, and a
    /// `docker exec` never returned.
    #[cfg(unix)]
    #[test]
    fn a_command_is_stopped_only_when_its_container_stays_silent() {
        let ms = std::time::Duration::from_millis;
        let sh = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let began = std::time::Instant::now();
        let mut hangs = Command::new("sleep");
        hangs.arg("60");
        assert!(output_while_answering(&mut hangs, ms(20), 3, || true).unwrap().is_none());
        assert!(began.elapsed() < std::time::Duration::from_secs(30));

        // It answers again before the last miss: a slow command is left alone.
        let asked = std::cell::Cell::new(0);
        let flaky = || {
            asked.set(asked.get() + 1);
            asked.get() % 3 != 0
        };
        let out = output_while_answering(&mut sh("sleep 0.6; echo done; echo oops >&2; exit 3"), ms(20), 3, flaky);
        let out = out.unwrap().expect("not stopped");
        assert!(asked.get() > 3, "{}", asked.get());
        assert_eq!((out.status.code(), &out.stdout[..], &out.stderr[..]), (Some(3), &b"done\n"[..], &b"oops\n"[..]));

        // More output than a pipe holds.
        let big = output_while_answering(&mut sh("head -c 300000 /dev/zero"), ms(20), 3, || false).unwrap().unwrap();
        assert_eq!(big.stdout.len(), 300_000);
    }

    /// Against Docker itself: a command in a paused container is stopped. Needs
    /// `TOD_TEST_PAUSED_CONTAINER`, a running container this test pauses.
    #[test]
    fn a_command_in_a_real_paused_container_is_stopped() {
        let Ok(name) = std::env::var("TOD_TEST_PAUSED_CONTAINER") else { return };
        answers(&name).unwrap();
        let exec = ContainerExec::connect(&name).unwrap();
        let mut command = exec.command("/", "sleep", &["100"]).unwrap();
        let pause = std::thread::spawn({
            let name = name.clone();
            move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                docker(&["pause", &name]).unwrap();
            }
        });
        let every = std::time::Duration::from_secs(3);
        assert!(output_while_answering(&mut command, every, 2, || answers(&name).is_err()).unwrap().is_none());
        pause.join().unwrap();
        docker(&["unpause", &name]).unwrap();
        answers(&name).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_failure_says_what_docker_printed_even_on_stdout() {
        use std::os::unix::process::ExitStatusExt;
        let out = |stdout: &str, stderr: &str| Output {
            status: std::process::ExitStatus::from_raw(127 << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        };
        assert_eq!(command_failure_text(&out("OCI runtime exec failed\n", "")), "OCI runtime exec failed");
        assert_eq!(command_failure_text(&out("ignored", " npm broke \n")), "npm broke");
        assert_eq!(command_failure_text(&out("", "")), "(no output)");
    }

    /// Needs `TOD_TEST_DEV_CONTAINER`: a running Docker container.
    #[test]
    fn a_missing_directory_in_the_container_is_named() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            return;
        };
        let missing = format!("/tmp/tod-missing-{}", uuid::Uuid::new_v4());
        let launch = DevContainerLaunch {
            container: container.clone(),
            host_dir: PathBuf::from("/unused"),
            directory: Some(missing.clone()),
            env: Vec::new(),
            path_prepend: Vec::new(),
            files: Vec::new(),
        };
        let err = prepare(&launch).unwrap_err().to_string();
        assert!(err.contains(&format!("The directory `{missing}` does not exist")), "{err}");
        let found = DevContainerLaunch { directory: Some("/".into()), ..launch };
        prepare(&found).unwrap();
    }

    /// Needs `TOD_TEST_DEV_CONTAINER`: a running disposable Docker container.
    #[test]
    fn concurrent_installers_write_complete_files_in_a_devcontainer() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            return;
        };
        let dir = format!("/tmp/tod-install-test-{}", uuid::Uuid::new_v4());
        let path = format!("{dir}/tod-cli");
        let contents: Vec<_> = (0..8)
            .map(|index| format!("{index}\n").repeat(8_192))
            .collect();
        let barrier = std::sync::Barrier::new(contents.len());
        std::thread::scope(|scope| {
            let jobs: Vec<_> = contents
                .iter()
                .map(|contents| {
                    let (container, path, barrier) = (&container, &path, &barrier);
                    scope.spawn(move || {
                        let file = ContainerFile {
                            path: path.clone(),
                            contents: contents.clone(),
                            executable: true,
                        };
                        barrier.wait();
                        write_file(container, &file)
                    })
                })
                .collect();
            for job in jobs {
                job.join().unwrap().unwrap();
            }
        });
        let installed = docker(&["exec", &container, "cat", &path]).unwrap();
        assert!(contents.contains(&installed));
        docker(&["exec", &container, "test", "-x", &path]).unwrap();
        docker(&["exec", "-u", "0", &container, "rm", "-r", &dir]).unwrap();
    }

    #[test]
    fn prepare_sshd_rejects_bad_input_before_docker() {
        assert!(prepare_sshd("bad name", "root", "ssh-ed25519 AAAA").is_err());
        assert!(prepare_sshd("c", "root", "").is_err());
        assert!(prepare_sshd("c", "root", "a\nb").is_err());
        assert!(prepare_sshd("c", "a:b", "ssh-ed25519 AAAA").is_err());
    }

    /// Needs `TOD_TEST_DEV_CONTAINER`: a running container with `sshd`.
    #[test]
    fn prepare_sshd_in_a_real_container_is_idempotent() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            return;
        };
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAItodtestkey tod-test";
        prepare_sshd(&container, "root", key).unwrap();
        prepare_sshd(&container, "root", key).unwrap();
        let out = output(docker_command().unwrap().args([
            "exec", "-u", "0", &container, "sh", "-c",
            "grep -cxF \"$1\" /tmp/tod-sshd/authorized_keys; test -f /tmp/tod-sshd/sshd_config && test -f /tmp/tod-sshd/host_ed25519 && echo files",
            "sh", key,
        ]))
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1\nfiles");
    }

    fn info(mounts: &[(&str, &str)]) -> ContainerInfo {
        ContainerInfo {
            id: "abc".into(),
            name: "dev".into(),
            running: true,
            remote_user: None,
            mounts: mounts
                .iter()
                .map(|(source, destination)| Mount {
                    source: source.to_string(),
                    destination: destination.to_string(),
                })
                .collect(),
            path: None,
            working_dir: None,
            started_at_ms: None,
        }
    }

    #[test]
    fn host_codex_auth_path_prefers_codex_home() {
        use std::ffi::OsStr;
        let home = Path::new("/h");
        assert_eq!(
            host_codex_auth_path(Some(OsStr::new("/c")), Some(home)),
            Some(PathBuf::from("/c/auth.json"))
        );
        assert_eq!(
            host_codex_auth_path(Some(OsStr::new("")), Some(home)),
            Some(PathBuf::from("/h/.codex/auth.json"))
        );
        assert_eq!(host_codex_auth_path(None, None), None);
    }

    #[test]
    fn host_codex_auth_is_read_from_a_fake_home() {
        let dir = tod_test_util::scratch_dir("codex-auth");
        let file = dir.join(".codex").join("auth.json");
        assert_eq!(read_host_codex_auth(&file).unwrap(), None);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "  \n").unwrap();
        assert_eq!(read_host_codex_auth(&file).unwrap(), None);
        std::fs::write(&file, "{\"k\":1}").unwrap();
        assert_eq!(read_host_codex_auth(&file).unwrap().unwrap(), b"{\"k\":1}");
        // Not a file at all: an error, not "no credential".
        assert!(read_host_codex_auth(&dir).is_err());
    }

    #[test]
    fn no_host_credential_installs_nothing_and_needs_no_docker() {
        let container = PreparedContainer {
            id: "abc".into(),
            name: "dev".into(),
            user: Some("vscode".into()),
            cwd: "/w".into(),
            path: "/bin".into(),
            env: vec![],
        };
        let dir = tod_test_util::scratch_dir("codex-auth-none");
        let missing = dir.join("auth.json");
        assert_eq!(
            ensure_codex_login_from(&container, Some(&missing)).unwrap(),
            CodexLogin::NoHostCredential
        );
        assert_eq!(ensure_codex_login_from(&container, None).unwrap(), CodexLogin::NoHostCredential);
    }

    #[test]
    fn codex_install_script_keeps_an_existing_login_and_writes_0600() {
        // Run the script itself against a fake container home.
        let dir = tod_test_util::scratch_dir("codex-install");
        let home = dir.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let run = |stdin: &str, extra: &[(&str, &str)]| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", CODEX_AUTH_INSTALL]).env("HOME", &home).env_remove("CODEX_HOME").env_remove("OPENAI_API_KEY");
            for (k, v) in extra {
                cmd.env(k, v);
            }
            let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert_eq!(run("one", &[]), "installed");
        let file = home.join(".codex/auth.json");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // A container that has one keeps it.
        assert_eq!(run("two", &[]), "present");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
        // CODEX_HOME is respected.
        let custom = dir.join("custom");
        assert_eq!(run("three", &[("CODEX_HOME", custom.to_str().unwrap())]), "installed");
        assert_eq!(std::fs::read_to_string(custom.join("auth.json")).unwrap(), "three");
    }

    #[test]
    fn a_host_path_maps_through_the_most_specific_mount() {
        let info = info(&[
            (r"C:\data\git\proj", "/workspaces/proj"),
            (r"C:\data", "/data"),
        ]);
        assert_eq!(
            info.map_host_path(Path::new(r"C:\data\git\proj")).as_deref(),
            Some("/workspaces/proj")
        );
        assert_eq!(
            info.map_host_path(Path::new(r"c:\Data\git\proj\src\")).as_deref(),
            Some("/workspaces/proj/src")
        );
        assert_eq!(
            info.map_host_path(Path::new(r"C:\data\other")).as_deref(),
            Some("/data/other")
        );
        assert_eq!(info.map_host_path(Path::new(r"D:\elsewhere")), None);
        // A sibling that only shares a name prefix is not under the mount.
        assert_eq!(
            info.map_host_path(Path::new(r"C:\data\git\project2")).as_deref(),
            Some("/data/git/project2")
        );
    }

    #[test]
    fn docker_desktop_mount_sources_match_windows_and_mac_paths() {
        let info = info(&[
            ("/run/desktop/mnt/host/c/src/app", "/workspaces/app"),
            ("/host_mnt/Users/me/code", "/code"),
            ("/home/me/proj", "/proj"),
        ]);
        assert_eq!(
            info.map_host_path(Path::new(r"C:\src\app\lib")).as_deref(),
            Some("/workspaces/app/lib")
        );
        assert_eq!(
            info.map_host_path(Path::new("/Users/me/code/x")).as_deref(),
            Some("/code/x")
        );
        assert_eq!(
            info.map_host_path(Path::new("/home/me/proj")).as_deref(),
            Some("/proj")
        );
    }

    #[test]
    fn inspect_output_gives_user_mounts_and_path() {
        let item = json!({
            "Id": "0123456789abcdef",
            "Name": "/my-dev",
            "State": { "Running": true, "StartedAt": "2026-11-24T10:00:00.250000000Z" },
            "Config": {
                "Env": ["HOME=/root", "PATH=/usr/bin:/bin"],
                "WorkingDir": "",
                "Labels": {
                    "devcontainer.metadata":
                        "[{\"remoteUser\":\"root\"},{\"containerUser\":\"x\"},{\"remoteUser\":\"vscode\"}]"
                }
            },
            "Mounts": [{ "Source": "C:\\p", "Destination": "/workspaces/p" }]
        });
        let info = parse_inspect(&item);
        assert_eq!(info.id, "0123456789ab");
        assert_eq!(info.name, "my-dev");
        assert!(info.running);
        assert_eq!(info.remote_user.as_deref(), Some("vscode"));
        assert_eq!(info.path.as_deref(), Some("/usr/bin:/bin"));
        assert_eq!(info.working_dir, None);
        assert_eq!(info.mounts.len(), 1);
        assert_eq!(info.started_at_ms, Some(1_795_514_400_250));
    }

    #[test]
    fn ps_lines_mark_dev_containers() {
        let line: PsLine = serde_json::from_value(json!({
            "ID": "0123456789abcdef0123",
            "Names": "my-dev",
            "Image": "mcr.microsoft.com/devcontainers/base",
            "Status": "Up 2 hours",
            "Labels": "a=b,devcontainer.local_folder=C:\\src\\app,c=d"
        }))
        .unwrap();
        let summary = ContainerSummary::from(line);
        assert_eq!(summary.id, "0123456789ab");
        assert_eq!(summary.local_folder.as_deref(), Some(r"C:\src\app"));
        assert!(summary.is_dev_container());
    }

    #[test]
    fn container_refs_are_names_or_ids_only() {
        assert!(validate_container_ref("my-dev_1.x").is_ok());
        assert!(validate_container_ref("0123abcd").is_ok());
        for bad in ["", "-x", "a b", "a;rm", "a'b", "/a"] {
            assert!(validate_container_ref(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn exec_args_pass_environment_by_name_only() {
        let prepared = PreparedContainer {
            id: "abc".into(),
            name: "dev".into(),
            user: Some("vscode".into()),
            cwd: "/workspaces/p".into(),
            path: "/x:/usr/bin".into(),
            env: vec![("TOD_SECRET".into(), "s3cret".into())],
        };
        let args = prepared.exec_args(false);
        assert_eq!(
            args,
            [
                "exec", "-i", "-u", "vscode", "-w", "/workspaces/p", "-e", "PATH", "-e",
                "TOD_SECRET", "abc"
            ]
        );
        assert!(!args.iter().any(|a| a.contains("s3cret")));
    }
}
