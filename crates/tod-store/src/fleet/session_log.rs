//! Keeping an interactive cloud sandbox's Claude and Codex session logs across the
//! sandbox being recreated (a changed credential, a lost sandbox).
//!
//! Claude writes each session to
//! `<claude dir>/projects/<project>/<session id>.jsonl` (`<claude dir>` is
//! `$CLAUDE_CONFIG_DIR`, else `~/.claude`), where `<project>` is the agent's
//! working directory with every character that is not a letter or digit
//! replaced by `-` ([`project_dir_name`]). A conversation resumes by that id,
//! so a new sandbox that holds the same file resumes the same session.
//!
//! The app copies each log out of the sandbox (`pull`, appending complete
//! lines only, at the offset the copy already has) into
//! `<data root>/sandbox-sessions/<node>/<project>__<id>.jsonl`, and copies
//! them back into a sandbox it makes (`restore`). The project directory name
//! is kept as recorded, so the log lands where Claude looks for it whatever
//! the directory encoding. Autonomous nodes mirror theirs from the
//! supervisor (`tod-supervisor`'s transcripts); this is the interactive
//! counterpart, driven by the app.
//!
//! Codex uses its dated rollout filename, represented in the mirror by
//! `codex-<timestamp>__<thread id>.jsonl`.
//! Remote transfers block on the network and run off the UI thread.

use super::sandbox::SandboxExec;
use anyhow::{Context, Result, bail};
use base64::Engine;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tod_agent::{AgentPlatform, codex_rollout};

const SEPARATOR: &str = "__";

/// Pulls and restores never overlap: a pull appends at the copy's length.
static LOCK: Mutex<()> = Mutex::new(());

/// Claude's project directory name for a working directory: every character
/// that is not an ASCII letter or digit becomes `-`
/// (`/workspace/repo` -> `-workspace-repo`).
pub fn project_dir_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Where a node's copies are kept.
pub fn local_dir(data_root: &Path, node_id: &str) -> PathBuf {
    data_root.join("sandbox-sessions").join(node_id)
}

fn safe(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 150
        && !part.starts_with('.')
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn file_name(project: &str, session: &str) -> Option<String> {
    (safe(project) && safe(session) && !project.contains(SEPARATOR) && !session.contains(".."))
        .then(|| format!("{project}{SEPARATOR}{session}.jsonl"))
}

fn split_file_name(name: &str) -> Option<(String, String)> {
    let stem = name.strip_suffix(".jsonl")?;
    let (project, session) = stem.split_once(SEPARATOR)?;
    file_name(project, session).map(|_| (project.to_string(), session.to_string()))
}

/// One session log in a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteLog {
    pub project: String,
    pub session: String,
    pub size: u64,
}

/// Where a sandbox's logs are read and written.
pub trait Remote {
    fn list(&self) -> Result<Vec<RemoteLog>>;
    /// The logs of one session.
    fn list_session(&self, session: &str) -> Result<Vec<RemoteLog>> {
        Ok(self.list()?.into_iter().filter(|log| log.session == session).collect())
    }
    /// The log's bytes from `offset` on.
    fn read_from(&self, project: &str, session: &str, offset: u64) -> Result<Vec<u8>>;
    /// Replaces the log.
    fn write(&self, project: &str, session: &str, bytes: &[u8]) -> Result<()>;
}

/// Copies what each sandbox log has beyond its local copy. The bytes copied.
pub fn pull(remote: &dyn Remote, local: &Path) -> Result<u64> {
    pull_matching(remote, local, |_| true)
}

fn pull_claude(remote: &dyn Remote, local: &Path) -> Result<u64> {
    pull_matching(remote, local, |log| !codex_rollout::is_project(&log.project))
}

fn pull_matching(remote: &dyn Remote, local: &Path, keep: impl Fn(&RemoteLog) -> bool) -> Result<u64> {
    pull_logs(remote, local, || Ok(remote.list()?.into_iter().filter(keep).collect()))
}

fn pull_logs(remote: &dyn Remote, local: &Path, list: impl FnOnce() -> Result<Vec<RemoteLog>>) -> Result<u64> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut copied = 0;
    for log in list()? {
        let Some(name) = file_name(&log.project, &log.session) else { continue };
        let path = local.join(name);
        let have = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if log.size <= have {
            continue;
        }
        let bytes = if have > 0 && codex_rollout::is_project(&log.project) {
            let incoming = remote.read_from(&log.project, &log.session, 0)?;
            let existing = std::fs::read(&path)?;
            anyhow::ensure!(incoming.starts_with(&existing), "Codex session {} has diverged from its retained copy", log.session);
            incoming[existing.len()..].to_vec()
        } else {
            remote.read_from(&log.project, &log.session, have)?
        };
        copied += append_lines(&path, &bytes)?;
    }
    Ok(copied)
}

fn append_lines(path: &Path, bytes: &[u8]) -> Result<u64> {
    let Some(end) = bytes.iter().rposition(|byte| *byte == b'\n') else { return Ok(0) };
    std::fs::create_dir_all(path.parent().context("session log path has no directory")?)?;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&bytes[..=end])?;
    Ok((end + 1) as u64)
}

/// Copies each local log the sandbox lacks, or has shorter, back into it.
/// The number restored. Nothing local is nothing to do (and no network call).
pub fn restore(remote: &dyn Remote, local: &Path) -> Result<usize> {
    restore_with(remote, local, &mut |_| {})
}

/// [`restore`] saying how far it is, file by file: a node with many large
/// logs takes minutes, and silence looks like a hang.
pub fn restore_with(remote: &dyn Remote, local: &Path, progress: &mut dyn FnMut(&str)) -> Result<usize> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut wanted = Vec::new();
    if let Ok(entries) = std::fs::read_dir(local) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((project, session)) = split_file_name(&name) {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if size > 0 {
                    wanted.push((project, session, size, entry.path()));
                }
            }
        }
    }
    if wanted.is_empty() {
        return Ok(0);
    }
    let there = remote.list()?;
    let mut restored = 0;
    let started = std::time::Instant::now();
    let mut sent = 0u64;
    let total = wanted.len();
    for (n, (project, session, size, path)) in wanted.into_iter().enumerate() {
        let held = there
            .iter()
            .find(|l| l.project == project && l.session == session)
            .map_or(0, |l| l.size);
        if held >= size {
            continue;
        }
        let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        if held > 0 && codex_rollout::is_project(&project) {
            let existing = remote.read_from(&project, &session, 0)?;
            if existing.starts_with(&bytes) {
                continue;
            }
            anyhow::ensure!(bytes.starts_with(&existing), "Codex session {session} has diverged from its retained copy");
        }
        progress(&format!("sending session log {} of {total} ({} KB)", n + 1, size / 1024));
        let one = std::time::Instant::now();
        remote
            .write(&project, &session, &bytes)
            .with_context(|| format!("session log {} of {total} ({session}, {} KB)", n + 1, size / 1024))?;
        sent += size;
        tracing::info!(session = %session, bytes = size, secs = one.elapsed().as_secs_f32(), "sent session log");
        restored += 1;
    }
    if restored > 0 {
        let secs = started.elapsed().as_secs_f32();
        tracing::info!(files = restored, bytes = sent, secs, "restored session logs");
        progress(&format!("sent {restored} session logs ({} KB) in {secs:.1}s", sent / 1024));
    }
    Ok(restored)
}

/// A sandbox's logs, through its relay.
pub struct SandboxRemote {
    exec: SandboxExec,
}

impl SandboxRemote {
    pub fn new(sandbox: &str) -> Self {
        Self { exec: SandboxExec::new(sandbox) }
    }

    fn sh(&self, script: &str, args: &[&str]) -> Result<Vec<u8>> {
        let mut all = vec!["-c", script, "sh"];
        all.extend_from_slice(args);
        let out = self.exec.output("/", "sh", &all)?;
        if !out.status.success() {
            bail!(
                "in sandbox {}: {}",
                self.exec.name,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(out.stdout)
    }
}

const CODEX_HOME: &str = r#"d="${CODEX_HOME:-$HOME/.codex}""#;
const PROJECTS: &str = r#"d="${CLAUDE_CONFIG_DIR:-$HOME/.claude}/projects""#;
/// The most raw bytes sent in one command (base64 makes it a third more, and
/// one argument is limited to 128 KiB).
#[cfg(not(windows))]
const CHUNK: usize = 48 * 1024;
/// A Windows command line is limited to 32 K characters in all.
#[cfg(windows)]
const CHUNK: usize = 16 * 1024;

fn list_script() -> String {
    format!(r#"{PROJECTS}; for f in "$d"/*/*.jsonl; do [ -f "$f" ] && echo "$(wc -c < "$f") $f"; done
{CODEX_HOME}; for f in "$d"/sessions/*/*/*/rollout-*.jsonl; do
    [ -f "$f" ] && echo "codex $(wc -c < "$f") $f"
done; exit 0"#)
}

/// `size path` lines from [`list_script`].
fn parse_listing(out: &str) -> Vec<RemoteLog> {
    out.lines()
        .filter_map(|line| {
            let (codex, line) = match line.strip_prefix("codex ") {
                Some(line) => (true, line.trim()),
                None => (false, line.trim()),
            };
            let (size, path) = line.split_once(' ')?;
            let size: u64 = size.trim().parse().ok()?;
            let path = path.trim();
            if codex {
                let (project, session) = codex_rollout::key(path.rsplit('/').next()?)?;
                let relative = codex_rollout::relative_path(&project, session)?;
                if path.strip_suffix(&relative)?.ends_with('/') {
                    return Some(RemoteLog { project, session: session.into(), size });
                }
                return None;
            }
            let mut parts = path.rsplit('/');
            let session = parts.next()?.strip_suffix(".jsonl")?;
            let project = parts.next()?;
            file_name(project, session)?;
            Some(RemoteLog { project: project.into(), session: session.into(), size })
        })
        .collect()
}

type Run<'a> = &'a dyn Fn(&str, &[&str]) -> Result<Vec<u8>>;

fn sh_list(run: Run) -> Result<Vec<RemoteLog>> {
    let out = run(&list_script(), &[])?;
    Ok(parse_listing(&String::from_utf8_lossy(&out)))
}

/// Shell paths are formed from validated names and passed as positional arguments.
fn remote_path(project: &str, session: &str) -> Result<(&'static str, String)> {
    file_name(project, session).context("not a session log name")?;
    if codex_rollout::is_project(project) {
        let relative = codex_rollout::relative_path(project, session).context("not a Codex rollout name")?;
        Ok((CODEX_HOME, relative))
    } else {
        Ok((PROJECTS, format!("{project}/{session}.jsonl")))
    }
}

fn sh_read_from(run: Run, project: &str, session: &str, offset: u64) -> Result<Vec<u8>> {
    let (base, relative) = remote_path(project, session)?;
    let script = format!(r#"{base}; tail -c +"$(( $1 + 1 ))" "$d/$2""#);
    run(&script, &[&offset.to_string(), &relative])
}

fn sh_write(run: Run, project: &str, session: &str, bytes: &[u8]) -> Result<()> {
    let (base, relative) = remote_path(project, session)?;
    let script = format!(r#"{base}; f="$d/$1"; mkdir -p "${{f%/*}}" && : > "$f.restoring""#);
    run(&script, &[&relative])?;
    // Into a file of its own first, so a cut-off copy is never a log.
    for chunk in bytes.chunks(CHUNK) {
        let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
        let script = format!(r#"{base}; printf %s "$2" | base64 -d >> "$d/$1.restoring""#);
        run(&script, &[&relative, &encoded])?;
    }
    let script = format!(r#"{base}; mv "$d/$1.restoring" "$d/$1""#);
    run(&script, &[&relative])?;
    Ok(())
}

/// Sends a log in one compressed upload. The sandbox resolves the provider's
/// directory and moves the uploaded file into place atomically.
fn write_compressed(
    run: Run,
    upload: &dyn Fn(&str, &[u8]) -> Result<()>,
    project: &str,
    session: &str,
    bytes: &[u8],
) -> Result<()> {
    let (base, relative) = remote_path(project, session)?;
    let script = format!(r#"{base}; f="$d/$1"; mkdir -p "${{f%/*}}" && printf %s "$f""#);
    let path = run(&script, &[&relative])?;
    let path = String::from_utf8(path)?;
    anyhow::ensure!(path.starts_with('/'), "the sandbox's session path for {session} is not an absolute path: {path:?}");
    upload(&path, bytes).with_context(|| format!("send session log {session}"))
}

impl Remote for SandboxRemote {
    fn list(&self) -> Result<Vec<RemoteLog>> {
        sh_list(&|script, args| self.sh(script, args))
    }

    fn read_from(&self, project: &str, session: &str, offset: u64) -> Result<Vec<u8>> {
        sh_read_from(&|script, args| self.sh(script, args), project, session, offset)
    }

    fn write(&self, project: &str, session: &str, bytes: &[u8]) -> Result<()> {
        write_compressed(
            &|script, args| self.sh(script, args),
            &|path, bytes| self.exec.upload_compressed(path, bytes, if codex_rollout::is_project(project) { "0600" } else { "0644" }),
            project,
            session,
            bytes,
        )
    }
}

/// A running dev container's logs, as the container's user sees them.
pub struct ContainerRemote {
    exec: tod_agent::devcontainer::ContainerExec,
}

impl ContainerRemote {
    pub fn new(container: &str) -> Result<Self> {
        Ok(Self { exec: tod_agent::devcontainer::ContainerExec::connect(container)? })
    }

    fn sh(&self, script: &str, args: &[&str]) -> Result<Vec<u8>> {
        let mut all = vec!["-c", script, "sh"];
        all.extend_from_slice(args);
        let out = self.exec.output("/", "sh", &all)?;
        if !out.status.success() {
            bail!("in container {}: {}", self.exec.name, String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out.stdout)
    }
}

impl Remote for ContainerRemote {
    fn list(&self) -> Result<Vec<RemoteLog>> {
        sh_list(&|script, args| self.sh(script, args))
    }

    fn read_from(&self, project: &str, session: &str, offset: u64) -> Result<Vec<u8>> {
        sh_read_from(&|script, args| self.sh(script, args), project, session, offset)
    }

    fn write(&self, project: &str, session: &str, bytes: &[u8]) -> Result<()> {
        sh_write(&|script, args| self.sh(script, args), project, session, bytes)
    }
}

/// This machine's logs, under a Claude config directory (`CLAUDE_CONFIG_DIR`,
/// else `~/.claude`) or one given.
pub struct HostRemote {
    projects: PathBuf,
    codex_home: Option<PathBuf>,
}

impl HostRemote {
    pub fn new() -> Result<Self> {
        let base = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => dirs::home_dir().context("no home directory")?.join(".claude"),
        };
        Ok(Self { codex_home: codex_rollout::home(), ..Self::at(base) })
    }

    /// Logs under `<claude_dir>/projects`.
    pub fn at(claude_dir: impl Into<PathBuf>) -> Self {
        Self { projects: claude_dir.into().join("projects"), codex_home: None }
    }

    fn path(&self, project: &str, session: &str) -> Result<PathBuf> {
        file_name(project, session).context("not a session log name")?;
        if codex_rollout::is_project(project) {
            let relative = codex_rollout::relative_path(project, session).context("not a Codex rollout name")?;
            return Ok(self.codex_home.as_ref().context("no Codex home directory")?.join(relative));
        }
        Ok(self.projects.join(project).join(format!("{session}.jsonl")))
    }
}

impl Remote for HostRemote {
    fn list(&self) -> Result<Vec<RemoteLog>> {
        let mut logs = Vec::new();
        if let Some(home) = &self.codex_home {
            for path in codex_rollout::active_paths(home) {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if let Some((project, session)) = codex_rollout::key(&name) {
                    let size = path.metadata().map(|m| m.len()).unwrap_or(0);
                    logs.push(RemoteLog { project, session: session.into(), size });
                }
            }
        }
        for project in std::fs::read_dir(&self.projects).into_iter().flatten().flatten() {
            let Ok(files) = std::fs::read_dir(project.path()) else { continue };
            for file in files.flatten() {
                let name = file.file_name().to_string_lossy().into_owned();
                let Some(session) = name.strip_suffix(".jsonl") else { continue };
                let project = project.file_name().to_string_lossy().into_owned();
                if file_name(&project, session).is_none() {
                    continue;
                }
                let size = file.metadata().map(|m| m.len()).unwrap_or(0);
                logs.push(RemoteLog { project, session: session.to_string(), size });
            }
        }
        Ok(logs)
    }

    /// Looked up by name in each project: this machine's directory holds all of
    /// the user's logs, often thousands, and [`Self::list`] looks at each.
    fn list_session(&self, session: &str) -> Result<Vec<RemoteLog>> {
        let mut logs = Vec::new();
        if let Some(home) = &self.codex_home {
            for path in codex_rollout::active_paths(home) {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if let Some((project, found)) = codex_rollout::key(&name)
                    && found == session
                {
                    let size = path.metadata().map(|m| m.len()).unwrap_or(0);
                    logs.push(RemoteLog { project, session: session.into(), size });
                }
            }
        }
        for project in std::fs::read_dir(&self.projects).into_iter().flatten().flatten() {
            let name = project.file_name().to_string_lossy().into_owned();
            if file_name(&name, session).is_none() {
                continue;
            }
            if let Ok(log) = std::fs::metadata(project.path().join(format!("{session}.jsonl"))) {
                logs.push(RemoteLog { project: name, session: session.to_string(), size: log.len() });
            }
        }
        Ok(logs)
    }

    fn read_from(&self, project: &str, session: &str, offset: u64) -> Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let path = self.path(project, session)?;
        let mut file = std::fs::File::open(&path).with_context(|| format!("open {}", path.display()))?;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn write(&self, project: &str, session: &str, bytes: &[u8]) -> Result<()> {
        let path = self.path(project, session)?;
        let dir = path.parent().context("no project directory")?;
        std::fs::create_dir_all(dir)?;
        // Into a file of its own first, so a cut-off copy is never a log.
        let tmp = path.with_extension("jsonl.restoring");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// A node's mirror directory (`<data root>/sandbox-sessions/<node>/`, files
/// `<project>__<session>.jsonl`) as a place logs are read from.
pub struct MirrorRemote {
    dir: PathBuf,
}

impl MirrorRemote {
    pub fn new(data_root: &Path, node_id: &str) -> Self {
        Self { dir: local_dir(data_root, node_id) }
    }
}

/// The newest retained Codex rollout for this node and thread.
pub fn codex_mirror_path(root: &Path, node: &str, session: &str) -> Option<PathBuf> {
    let mirror = MirrorRemote::new(root, node);
    let log = mirror.list().ok()?.into_iter().filter(|log| {
        log.session == session && codex_rollout::is_project(&log.project)
    }).max_by_key(|log| log.size)?;
    Some(mirror.dir.join(file_name(&log.project, session)?))
}

/// Cache a Codex rollout fetched from the supervisor's transcript store.
pub fn keep_codex_copy(root: &Path, node: &str, name: &str, bytes: &[u8]) -> Result<()> {
    let (project, session) = name.split_once(SEPARATOR).context("not a transcript name")?;
    codex_rollout::relative_path(project, session).context("not a Codex rollout name")?;
    let path = local_dir(root, node).join(file_name(project, session).context("not a session log name")?);
    let _guard = LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let Some(end) = bytes.iter().rposition(|byte| *byte == b'\n') else { return Ok(()) };
    let bytes = &bytes[..=end];
    let existing = match std::fs::read(&path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    if existing.starts_with(bytes) {
        return Ok(());
    }
    anyhow::ensure!(bytes.starts_with(&existing), "Codex session {session} has diverged from its retained copy");
    append_lines(&path, &bytes[existing.len()..])?;
    Ok(())
}

impl Remote for MirrorRemote {
    fn list(&self) -> Result<Vec<RemoteLog>> {
        let mut logs = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return Ok(logs) };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((project, session)) = split_file_name(&name) {
                logs.push(RemoteLog { project, session, size: entry.metadata().map(|m| m.len()).unwrap_or(0) });
            }
        }
        Ok(logs)
    }

    fn read_from(&self, project: &str, session: &str, offset: u64) -> Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let name = file_name(project, session).context("not a session log name")?;
        let mut file = std::fs::File::open(self.dir.join(name))?;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn write(&self, _: &str, _: &str, _: &[u8]) -> Result<()> {
        bail!("the mirror is only read through this")
    }
}

/// Make sure `target` holds `session`'s newest log under `to_project`,
/// copying it from whichever of `sources` has the longest one. `true` when it
/// is there after. A log only grows, so the longest is the newest: the
/// target's own copy from an earlier visit is replaced when another place
/// has since added to the session, and never when it is the longest.
pub fn ensure_session(
    target: &dyn Remote,
    sources: &[&dyn Remote],
    session: &str,
    to_project: &str,
) -> Result<bool> {
    let held = target
        .list()?
        .iter()
        .filter(|l| l.session == session && l.project == to_project)
        .map(|l| l.size)
        .max()
        .unwrap_or(0);
    let mut best: Option<(&dyn Remote, u64)> = None;
    for source in sources {
        match source.list() {
            Ok(logs) => {
                let size = logs.iter().filter(|l| l.session == session && !codex_rollout::is_project(&l.project)).map(|l| l.size).max().unwrap_or(0);
                if size > best.map_or(0, |(_, s)| s) {
                    best = Some((*source, size));
                }
            }
            Err(err) => tracing::warn!("listing logs for session {session}: {err:#}"),
        }
    }
    if let Some((source, size)) = best {
        if size > held {
            match transfer(source, target, session, to_project) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(err) => tracing::warn!("copying session {session}: {err:#}"),
            }
        }
    }
    Ok(held > 0)
}

/// Bring a session to the agent's next working directory. Codex looks up
/// the thread by ID under its original dated rollout name.
pub fn bring_to(
    fleet: &super::FleetStore,
    node: Option<uuid::Uuid>,
    platform: AgentPlatform,
    cwd: &super::workdir::Workdir,
    session: &str,
) -> Result<bool> {
    use super::workdir::Workdir;
    let host = HostRemote::new()?;
    let mirror = node.map(|node| MirrorRemote::new(fleet.paths().root(), &node.to_string()));
    let mut sources: Vec<&dyn Remote> = Vec::new();
    if !matches!(cwd, Workdir::Host(_)) {
        sources.push(&host);
    }
    sources.extend(mirror.iter().map(|mirror| mirror as &dyn Remote));
    let bring = |target: &dyn Remote, cwd: &str| match platform {
        AgentPlatform::Claude => ensure_session(target, &sources, session, &project_dir_name(cwd)),
        AgentPlatform::OpenAi => ensure_codex_session(target, &sources, session),
        _ => Ok(false),
    };
    match cwd {
        Workdir::Host(path) => bring(&host, &path.to_string_lossy()),
        Workdir::Sandbox { sandbox, path } => bring(&SandboxRemote::new(sandbox), path),
        Workdir::Container { container, path } => bring(&ContainerRemote::new(container)?, path),
    }
}

fn ensure_codex_session(target: &dyn Remote, sources: &[&dyn Remote], session: &str) -> Result<bool> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let newest = |remote: &dyn Remote| -> Result<Option<RemoteLog>> {
        Ok(remote.list()?.into_iter().filter(|log| {
            log.session == session && codex_rollout::is_project(&log.project)
        }).max_by_key(|log| log.size))
    };
    let held = newest(target)?;
    let mut best = None;
    for source in sources {
        if let Some(log) = newest(*source)?
            && log.size > best.as_ref().map_or(0, |(_, log): &(_, RemoteLog)| log.size)
        {
            best = Some((*source, log));
        }
    }
    let Some((source, log)) = best else {
        return Ok(held.is_some_and(|held| held.size > 0));
    };
    if held.as_ref().is_some_and(|held| held.size >= log.size) {
        return Ok(true);
    }
    let mut bytes = source.read_from(&log.project, session, 0)?;
    let Some(end) = bytes.iter().rposition(|b| *b == b'\n') else { return Ok(false) };
    bytes.truncate(end + 1);
    if let Some(held) = held {
        let existing = target.read_from(&held.project, session, 0)?;
        if existing.starts_with(&bytes) {
            return Ok(true);
        }
        anyhow::ensure!(bytes.starts_with(&existing), "Codex session {session} has diverged between environments");
        target.write(&held.project, session, &bytes)?;
    } else {
        target.write(&log.project, session, &bytes)?;
    }
    Ok(true)
}

/// Move one session's log from one environment to another for a node that is
/// moving (`doc/agentd.md`, "Moving a node"): the whole log, complete lines
/// only, written where `to_project` (the target's working directory, as
/// [`project_dir_name`]) makes Claude look for it, so the same session id
/// resumes there. `false` when `from` has no log for `session`. The copy
/// there is replaced only if `from`'s is longer.
pub fn transfer(from: &dyn Remote, to: &dyn Remote, session: &str, to_project: &str) -> Result<bool> {
    let Some(log) = from.list()?.into_iter().filter(|l| l.session == session && !codex_rollout::is_project(&l.project)).max_by_key(|l| l.size) else {
        return Ok(false);
    };
    let held = to
        .list()?
        .into_iter()
        .find(|l| l.session == session && l.project == to_project)
        .map_or(0, |l| l.size);
    if held >= log.size {
        return Ok(true);
    }
    let mut bytes = from.read_from(&log.project, session, 0)?;
    match bytes.iter().rposition(|b| *b == b'\n') {
        Some(end) => bytes.truncate(end + 1),
        None => return Ok(false),
    }
    to.write(to_project, session, &bytes)?;
    Ok(true)
}

/// Copy `sandbox`'s Claude logs into `node_id`'s local copies.
pub fn pull_node(data_root: &Path, node_id: &str, sandbox: &str) -> Result<u64> {
    pull_claude(&SandboxRemote::new(sandbox), &local_dir(data_root, node_id))
}

/// Keep this node's Codex sessions before a credential refresh or sandbox upgrade.
pub fn pull_node_for_fleet(fleet: &super::FleetStore, node: &str, sandbox: &str) -> Result<u64> {
    let local = local_dir(fleet.paths().root(), node);
    let remote = SandboxRemote::new(sandbox);
    let ids = node_session_ids(fleet, node)?;
    pull_matching(&remote, &local, |log| !codex_rollout::is_project(&log.project) || ids.contains(&log.session))
}

/// Copy `node_id`'s local session logs into `sandbox`.
pub fn restore_node(data_root: &Path, node_id: &str, sandbox: &str) -> Result<usize> {
    restore_node_with(data_root, node_id, sandbox, &mut |_| {})
}

/// [`restore_node`] saying how far it is.
pub fn restore_node_with(data_root: &Path, node_id: &str, sandbox: &str, progress: &mut dyn FnMut(&str)) -> Result<usize> {
    let local = local_dir(data_root, node_id);
    if !local.is_dir() {
        return Ok(0);
    }
    restore_with(&SandboxRemote::new(sandbox), &local, progress)
}

/// The runner state that travels with a node between places: the
/// autopilot's own (`autopilot/<node>.json`: current step, budget used, loop
/// counters) and the supervisor's grants (`stop-answers.json`). Each is a
/// local path under the data root and the path the supervisor keeps it at.
/// The supervisor's replica root is its state directory
/// (`<SUPERVISOR_STATE_ROOT>/<node>`, `tod-supervisor`'s `Replica`), and the
/// autopilot keeps its file under the data root it runs with, so inside a
/// sandbox it is `<state dir>/autopilot/<node>.json`.
fn state_files(data_root: &Path, node_id: &str) -> [(PathBuf, String); 2] {
    let state_dir = format!("{}/{node_id}", super::cli_relay::SUPERVISOR_STATE_ROOT);
    let autopilot = data_root.join("autopilot");
    [
        (autopilot.join(format!("{node_id}.json")), format!("{state_dir}/autopilot/{node_id}.json")),
        (autopilot.join(format!("{node_id}.stop-answers.json")), format!("{state_dir}/stop-answers.json")),
    ]
}

/// Copies the runner state a sandbox holds for `node_id` into the data root.
/// A file the sandbox does not have is not an error (the node never ran
/// supervised); one it has but cannot be read or kept is. The files copied.
fn keep_state_via(run: Run, data_root: &Path, node_id: &str) -> Result<usize> {
    let mut kept = 0;
    for (local, remote) in state_files(data_root, node_id) {
        let bytes = run(r#"[ -f "$1" ] && cat "$1"; exit 0"#, &[&remote])
            .with_context(|| format!("read the runner state {remote}"))?;
        if bytes.is_empty() {
            continue;
        }
        let dir = local.parent().context("runner state path has no directory")?;
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        let tmp = local.with_extension("json.keeping");
        std::fs::write(&tmp, &bytes).with_context(|| format!("write {}", tmp.display()))?;
        std::fs::rename(&tmp, &local).with_context(|| format!("keep {}", local.display()))?;
        kept += 1;
    }
    Ok(kept)
}

/// Copies the runner state kept in the data root for `node_id` into a
/// sandbox, for a supervisor's first wake. Nothing kept is nothing to do.
fn place_state_via(run: Run, data_root: &Path, node_id: &str) -> Result<usize> {
    let mut placed = 0;
    for (local, remote) in state_files(data_root, node_id) {
        let bytes = match std::fs::read(&local) {
            Ok(bytes) if !bytes.is_empty() => bytes,
            Ok(_) => continue,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err).with_context(|| format!("read {}", local.display())),
        };
        let dir = remote.rsplit_once('/').map_or("/", |(dir, _)| dir);
        run(r#"mkdir -p "$1""#, &[dir]).with_context(|| format!("create {dir}"))?;
        let tmp = format!("{remote}.placing");
        for (n, chunk) in bytes.chunks(CHUNK).enumerate() {
            let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
            let redirect = if n == 0 { ">" } else { ">>" };
            let script = format!(r#"printf %s "$2" | base64 -d {redirect} "$1""#);
            run(&script, &[&tmp, &encoded]).with_context(|| format!("send the runner state {remote}"))?;
        }
        run(r#"mv "$1" "$2""#, &[&tmp, &remote]).with_context(|| format!("place the runner state {remote}"))?;
        placed += 1;
    }
    Ok(placed)
}

/// Before `node_id`'s files are removed from where they are: copies what
/// only that place holds into the data root, so the node resumes in its next
/// place. A sandbox's agent session logs go into the mirror
/// ([`pull_node`]) and the supervisor's runner state beside the app's
/// (`autopilot/`); a supervisor's turns run inside the sandbox and never
/// fill either. A host or dev-container place has nothing to copy: the
/// conversation driver keeps the mirror after every turn. A failure is
/// returned, naming what, and the caller removes nothing.
pub fn keep_node_state(fleet: &super::FleetStore, node_id: &str) -> Result<()> {
    let Some(sandbox) = node_sandbox(fleet, node_id)? else {
        return Ok(());
    };
    keep_node_sessions(fleet, node_id, &sandbox)?;
    let root = fleet.paths().root();
    let remote = SandboxRemote::new(&sandbox);
    keep_state_via(&|script, args| remote.sh(script, args), root, node_id)
        .with_context(|| format!("Could not keep the runner state from sandbox {sandbox}"))?;
    Ok(())
}

/// Save only sessions belonging to the node before removing this sandbox.
pub fn keep_node_sessions(fleet: &super::FleetStore, node_id: &str, sandbox: &str) -> Result<u64> {
    let sessions = node_session_ids(fleet, node_id)?;
    if sessions.is_empty() {
        return Ok(0);
    }
    let local = local_dir(fleet.paths().root(), node_id);
    pull_matching(&SandboxRemote::new(sandbox), &local, |log| sessions.contains(&log.session))
        .with_context(|| format!("Could not keep agent sessions from sandbox {sandbox}"))
}

/// Current and rotated conversation sessions and agent runs for this node.
fn node_session_ids(fleet: &super::FleetStore, node_id: &str) -> Result<Vec<String>> {
    let uuid = uuid::Uuid::parse_str(node_id).with_context(|| format!("node id {node_id}"))?;
    fleet.read(|conn| {
        let mut stmt = conn.prepare(
            "WITH node_conversations AS (
                 SELECT agent_session_id, lower(hex(id)) AS conversation_hex FROM conversations
                 WHERE focus_node_id = ?1 OR focus_id = ?1
             )
             SELECT agent_session_id FROM node_conversations
             WHERE agent_session_id IS NOT NULL AND agent_session_id != ''
             UNION
             SELECT agent_session_id FROM agent_sessions
             WHERE session_key IN (
                 SELECT 'conversation-' || substr(conversation_hex, 1, 8) || '-' ||
                        substr(conversation_hex, 9, 4) || '-' || substr(conversation_hex, 13, 4) || '-' ||
                        substr(conversation_hex, 17, 4) || '-' || substr(conversation_hex, 21)
                 FROM node_conversations
             )
             UNION
             SELECT agent_session_id FROM agent_runs
             WHERE node_id = ?1 AND agent_session_id IS NOT NULL AND agent_session_id != ''",
        )?;
        let ids = stmt
            .query_map([crate::outline::uuid_blob::uuid_to_blob(uuid)], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids)
    })
}

/// The sandbox `node_id` works in now: the one its Files location records,
/// the one record of it (`cloud_nodes` holds only a copy for the
/// orchestrator).
pub fn node_sandbox(fleet: &super::FleetStore, node_id: &str) -> Result<Option<String>> {
    Ok(super::provision::node_location(fleet, node_id)?.and_then(|l| l.sandbox().map(str::to_string)))
}

/// For a node entering sandbox `sandbox`: sends the runner state
/// [`keep_node_state`] kept, before its supervisor's first wake (the session
/// logs go in through [`restore_node`]). The number of files sent.
pub fn place_node_state(fleet: &super::FleetStore, node_id: &str, sandbox: &str) -> Result<usize> {
    let remote = SandboxRemote::new(sandbox);
    place_state_via(&|script, args| remote.sh(script, args), fleet.paths().root(), node_id)
        .with_context(|| format!("Could not send the runner state to sandbox {sandbox}"))
}

static PROBLEMS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static COLLECTED: Mutex<Vec<(PathBuf, String, String)>> = Mutex::new(Vec::new());

fn collected(root: &Path, node: String, session: String) {
    let mut saved = COLLECTED.lock().unwrap_or_else(|e| e.into_inner());
    let event = (root.to_path_buf(), node, session);
    if !saved.contains(&event) {
        saved.push(event);
    }
}

/// Copies accepted since the last profiling pass for this root.
pub fn take_collected_sessions(root: &Path) -> Vec<(String, String)> {
    let mut saved = COLLECTED.lock().unwrap_or_else(|e| e.into_inner());
    let (here, elsewhere) = std::mem::take(&mut *saved)
        .into_iter().partition::<Vec<_>, _>(|(directory, _, _)| directory == root);
    *saved = elsewhere;
    here.into_iter().map(|(_, node, session)| (node, session)).collect()
}

/// A background copy failed: logged, and held for the app to show the user
/// ([`take_problems`]), since a move later would otherwise lose turns without
/// a word.
pub fn report_problem(node_id: &str, message: String) {
    tracing::warn!("{message}");
    PROBLEMS.lock().unwrap_or_else(|e| e.into_inner()).push((node_id.to_string(), message));
}

/// Every node's failures since the last call, as (node id, message). Taken by
/// `tod_core::conversation::problems`, which records each in the node's
/// conversation and tells the user.
pub fn take_problems() -> Vec<(String, String)> {
    std::mem::take(&mut *PROBLEMS.lock().unwrap_or_else(|e| e.into_inner()))
}

fn pull_after_turn(remote: &dyn Remote, local: &Path, platform: AgentPlatform, session: Option<&str>) -> Result<u64> {
    match platform {
        AgentPlatform::Claude => pull_claude(remote, local),
        AgentPlatform::OpenAi => {
            let session = session.context("Codex did not report a rollout session ID")?;
            pull_matching(remote, local, |log| codex_rollout::is_project(&log.project) && log.session == session)
        }
        _ => Ok(0),
    }
}

/// Collect the active platform's sandbox log after a turn. Scope Codex
/// to the reported session so reused sandboxes cannot copy another task.
pub fn pull_node_in_background(
    data_root: PathBuf, node_id: String, sandbox: String, platform: AgentPlatform, session: Option<String>,
) {
    let node = node_id.clone();
    let spawned = std::thread::Builder::new().name("tod-session-log".into()).spawn(move || {
        match pull_after_turn(&SandboxRemote::new(&sandbox), &local_dir(&data_root, &node_id), platform, session.as_deref()) {
            Ok(copied) if copied > 0 => {
                if let Some(session) = session {
                    collected(&data_root, node_id, session);
                }
            }
            Ok(_) => {}
            Err(err) => report_problem(&node_id, format!("Could not keep {sandbox}'s agent session log, so a move could lose turns: {err:#}")),
        }
    });
    if let Err(err) = spawned {
        report_problem(&node, format!("The agent session log copy did not start: {err}"));
    }
}

/// Copy what `remote` has beyond the mirror for the one `session` (not every
/// log: a machine's Claude directory holds the user's other work too).
pub fn keep_session(remote: &dyn Remote, local: &Path, session: &str) -> Result<u64> {
    pull_logs(remote, local, || remote.list_session(session))
}

/// Keep the current copy before changing the environment while a session
/// is live in the app.
pub fn keep_session_from(
    data_root: &Path, node: &str, session: &str, workdir: &super::workdir::Workdir,
) -> Result<u64> {
    let local = local_dir(data_root, node);
    match workdir {
        super::workdir::Workdir::Host(_) => keep_session(&HostRemote::new()?, &local, session),
        super::workdir::Workdir::Container { container, .. } => {
            keep_session(&ContainerRemote::new(container)?, &local, session)
        }
        super::workdir::Workdir::Sandbox { sandbox, .. } => {
            keep_session(&SandboxRemote::new(sandbox), &local, session)
        }
    }
}

/// [`keep_session`] for the session of a conversation that ran in `workdir`,
/// on a thread of its own, logging a failure.
pub fn keep_session_in_background(
    data_root: PathBuf,
    node_id: String,
    session: String,
    workdir: super::workdir::Workdir,
) {
    let node = node_id.clone();
    let spawned = std::thread::Builder::new().name("tod-session-log".into()).spawn(move || {
        match keep_session_from(&data_root, &node_id, &session, &workdir) {
            Ok(copied) if copied > 0 => collected(&data_root, node_id, session),
            Ok(_) => {}
            Err(err) => report_problem(&node_id, format!("Could not keep the agent session's log, so a move could lose turns: {err:#}")),
        }
    });
    if let Err(err) = spawned {
        report_problem(&node, format!("The agent session log copy did not start: {err}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_collection_only_copies_the_requested_codex_rollout() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-platform-collector");
        let remote = MirrorRemote::new(&root, "remote");
        let saved = local_dir(&root, "local");
        let project = "codex-2026-12-09T08-15-00";
        let first = "12345678-1234-1234-1234-123456789abc";
        let second = "12345678-1234-1234-1234-123456789abd";
        std::fs::create_dir_all(&remote.dir)?;
        std::fs::write(remote.dir.join(file_name(project, first).unwrap()), b"active\n")?;
        std::fs::write(remote.dir.join(file_name(project, second).unwrap()), b"unrelated\n")?;
        std::fs::write(remote.dir.join(file_name("-workspace", first).unwrap()), b"different provider\n")?;
        assert_eq!(pull_after_turn(&remote, &saved, AgentPlatform::OpenAi, Some(first))?, 7);
        assert_eq!(std::fs::read(saved.join(file_name(project, first).unwrap()))?, b"active\n");
        assert!(!saved.join(file_name(project, second).unwrap()).exists());
        assert!(!saved.join(file_name("-workspace", first).unwrap()).exists());
        assert_eq!(pull_after_turn(&remote, &saved, AgentPlatform::OpenAi, Some(first))?, 0);
        Ok(())
    }

    #[test]
    fn codex_rollout_moves_to_remote_and_back_without_forking() {
        let dir = tod_test_util::scratch_dir(format!("tod-codex-move-{}", uuid::Uuid::new_v4()));
        let host = HostRemote { codex_home: Some(dir.join("host")), ..HostRemote::at(dir.join("claude")) };
        let remote = HostRemote { codex_home: Some(dir.join("remote")), ..HostRemote::at(dir.join("remote-claude")) };
        let node = "node";
        let local = local_dir(&dir, node);
        let session = "aaaaaaaa-2222-4333-8444-555555555555";
        let project = "codex-2026-12-09T08-15-00";
        let original = b"{\"turn\":1}\n";
        let continued = b"{\"turn\":1}\n{\"turn\":2}\n";
        host.write(project, session, original).unwrap();
        host.write("-claude-project", session, b"other provider\n").unwrap();
        assert!(ensure_codex_session(&remote, &[&host], session).unwrap());
        assert_eq!(remote.read_from(project, session, 0).unwrap(), original);
        remote.write(project, session, continued).unwrap();
        keep_session(&remote, &local, session).unwrap();
        assert_eq!(std::fs::read(codex_mirror_path(&dir, node, session).unwrap()).unwrap(), continued);
        assert!(ensure_codex_session(&host, &[&MirrorRemote::new(&dir, node)], session).unwrap());
        assert_eq!(host.read_from(project, session, 0).unwrap(), continued);
        assert_eq!(host.read_from("-claude-project", session, 0).unwrap(), b"other provider\n");

        remote.write(project, session, b"diverged\n").unwrap();
        assert!(ensure_codex_session(&remote, &[&host], session).is_err());
        assert_eq!(remote.read_from(project, session, 0).unwrap(), b"diverged\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn codex_shell_paths_work_with_a_custom_home_and_resume_on_replacement() {
        let dir = tod_test_util::scratch_dir(format!("tod-codex-shell-{}", uuid::Uuid::new_v4()));
        let home = dir.join("a custom home");
        let run = |script: &str, args: &[&str]| -> Result<Vec<u8>> {
            let out = std::process::Command::new("sh").args(["-c", script, "sh"]).args(args)
                .env("CODEX_HOME", &home).env("CLAUDE_CONFIG_DIR", dir.join("claude")).output()?;
            anyhow::ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            Ok(out.stdout)
        };
        let project = "codex-2026-12-09T08-15-00";
        let session = "aaaaaaaa-2222-4333-8444-555555555555";
        let upload = |path: &str, bytes: &[u8]| -> Result<()> {
            std::fs::write(path, bytes)?;
            Ok(())
        };
        write_compressed(&run, &upload, project, session, b"1\n2\npartial").unwrap();
        let logs = sh_list(&run).unwrap();
        assert_eq!(logs, [RemoteLog { project: project.into(), session: session.into(), size: 11 }]);
        assert_eq!(sh_read_from(&run, project, session, 2).unwrap(), b"2\npartial");

        let source = HostRemote { codex_home: Some(home), ..HostRemote::at(dir.join("claude")) };
        let replacement = HostRemote { codex_home: Some(dir.join("replacement")), ..HostRemote::at(dir.join("other-claude")) };
        let mirror = local_dir(&dir, "node");
        assert_eq!(pull(&source, &mirror).unwrap(), 4);
        assert_eq!(restore(&replacement, &mirror).unwrap(), 1);
        assert_eq!(replacement.read_from(project, session, 0).unwrap(), b"1\n2\n");
        assert_eq!(restore(&replacement, &mirror).unwrap(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn codex_round_trip(remote: &dyn Remote) -> (String, String) {
        let dir = tod_test_util::scratch_dir(format!("tod-codex-round-trip-{}", uuid::Uuid::new_v4()));
        let host = HostRemote { codex_home: Some(dir.join("codex")), ..HostRemote::at(dir.join("claude")) };
        let session = uuid::Uuid::new_v4().to_string();
        let project = "codex-2026-12-09T08-15-00";
        host.write(project, &session, b"1\n").unwrap();
        assert!(ensure_codex_session(remote, &[&host], &session).unwrap());
        assert_eq!(remote.read_from(project, &session, 0).unwrap(), b"1\n");
        remote.write(project, &session, b"1\n2\n").unwrap();
        assert!(ensure_codex_session(&host, &[remote], &session).unwrap());
        assert_eq!(host.read_from(project, &session, 0).unwrap(), b"1\n2\n");
        let _ = std::fs::remove_dir_all(dir);
        (project.into(), session)
    }

    #[test]
    fn codex_rollout_returns_from_a_real_dev_container() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            eprintln!("skipped: set TOD_TEST_DEV_CONTAINER");
            return;
        };
        let remote = ContainerRemote::new(&container).unwrap();
        let (project, session) = codex_round_trip(&remote);
        let relative = codex_rollout::relative_path(&project, &session).unwrap();
        remote.sh(r#"rm -f "${CODEX_HOME:-$HOME/.codex}/$1""#, &[&relative]).unwrap();
    }

    #[test]
    fn codex_rollout_returns_from_a_real_cloud_vm() {
        let (Ok(name), Ok(root)) = (std::env::var("TOD_TEST_SANDBOX"), std::env::var("TOD_TEST_SANDBOX_ROOT")) else {
            eprintln!("skipped: set TOD_TEST_SANDBOX and TOD_TEST_SANDBOX_ROOT");
            return;
        };
        crate::fleet::sandbox::set_data_root(&std::fs::canonicalize(root).unwrap());
        let remote = SandboxRemote::new(&name);
        let (project, session) = codex_round_trip(&remote);
        let relative = codex_rollout::relative_path(&project, &session).unwrap();
        remote.sh(r#"rm -f "${CODEX_HOME:-$HOME/.codex}/$1""#, &[&relative]).unwrap();
    }

    /// Live: Migrate saw nothing to keep or remove for a node whose sandbox
    /// only its `cloud_nodes` row named. The Files location is the one record:
    /// the node's sandbox is the location's, and a row's copy decides nothing.
    #[test]
    fn the_nodes_sandbox_is_the_one_its_files_location_records() {
        use crate::fleet::test_util::{cleanup_fleet_root, temp_fleet_root};
        let root = temp_fleet_root();
        let fleet = crate::fleet::FleetStore::open(&root).unwrap();
        use crate::outline::{CreatePosition, OutlineMutation};
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let node = uuid::Uuid::new_v4();
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "N".into(),
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        let id = node.to_string();
        assert_eq!(node_sandbox(&fleet, &id).unwrap(), None);

        let conn = rusqlite::Connection::open(root.join("tod.db")).unwrap();
        crate::cloud_nodes::upsert(&conn, node, "node-x", "alice", 1).unwrap();
        drop(conn);
        fleet.reload_if_stale().ok();
        assert_eq!(node_sandbox(&fleet, &id).unwrap(), None, "a cloud row's copy is not the record");

        fleet
            .enqueue(crate::fleet::FleetMutation::RecordFilesLocation {
                location: crate::fleet::FilesLocation {
                    node_id: id.clone(),
                    source_node_id: id.clone(),
                    recipe: String::new(),
                    repo: None,
                    container: None,
                    worktree_path: None,
                    worktree_lease_id: None,
                    worktree_lease_holder: None,
                    sandbox: Some("node-y".into()),
                    created_at: 0,
                },
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().ok();
        assert_eq!(node_sandbox(&fleet, &id).unwrap().as_deref(), Some("node-y"));
        // The row's copy followed the location in the same transaction.
        let row = fleet.read(|c| crate::cloud_nodes::get(c, node)).unwrap().unwrap();
        assert_eq!(row.sandbox, "node-y");
        drop(fleet);
        cleanup_fleet_root(&root);
    }

    /// The `cloud_nodes.sandbox` copy is written only from the node's Files
    /// location: the app's upsert fails without one and reads its name, a
    /// replacement or recreate (a new location record) moves an existing
    /// row's copy in the same transaction, and removing the location drops
    /// the row with it.
    #[test]
    fn the_cloud_row_copy_follows_the_files_location() {
        use crate::fleet::test_util::{cleanup_fleet_root, temp_fleet_root};
        use crate::fleet::{FilesLocation, FleetMutation};
        use crate::outline::{CreatePosition, OutlineMutation};
        let root = temp_fleet_root();
        let fleet = crate::fleet::FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let node = uuid::Uuid::new_v4();
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "N".into(),
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        let id = node.to_string();
        let locate = |sandbox: &str| {
            fleet
                .enqueue(FleetMutation::RecordFilesLocation {
                    location: FilesLocation {
                        node_id: id.clone(),
                        source_node_id: id.clone(),
                        recipe: String::new(),
                        repo: None,
                        container: None,
                        worktree_path: None,
                        worktree_lease_id: None,
                        worktree_lease_holder: None,
                        sandbox: Some(sandbox.into()),
                        created_at: 0,
                    },
                })
                .unwrap();
            fleet.writer().flush().unwrap();
        };
        let copy = || fleet.read(|c| crate::cloud_nodes::get(c, node)).unwrap();

        // No location, no row: the upsert refuses and names why.
        let refused = fleet
            .enqueue(FleetMutation::CloudNodeUpsert { node, user: "alice".into(), accepted_at: 1 })
            .map(|_| fleet.writer().flush());
        let err = match refused {
            Err(err) => format!("{err:#}"),
            Ok(Err(err)) => format!("{err:#}"),
            Ok(Ok(())) => String::new(),
        };
        assert!(err.contains("Files location names no sandbox"), "{err:?}");
        assert!(copy().is_none());

        // Recorded from the location.
        locate("node-1");
        fleet.enqueue(FleetMutation::CloudNodeUpsert { node, user: "alice".into(), accepted_at: 1 }).unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().unwrap();
        assert_eq!(copy().unwrap().sandbox, "node-1");

        // A replacement or a recreate records a new location: the copy follows
        // and keeps the row's marks.
        fleet.enqueue(FleetMutation::CloudNodeMarkLost { node, at: 5 }).unwrap();
        fleet.writer().flush().unwrap();
        locate("node-2");
        fleet.reload_if_stale().unwrap();
        let row = copy().unwrap();
        assert_eq!((row.sandbox.as_str(), row.lost_at), ("node-2", Some(5)));

        // Removing the location removes the copy with it.
        let location = super::super::provision::node_location(&fleet, &id).unwrap().unwrap();
        super::super::provision::forget_removed_location(&fleet, &id, &location).unwrap();
        assert!(copy().is_none());
        assert!(super::super::provision::node_location(&fleet, &id).unwrap().is_none());
        drop(fleet);
        cleanup_fleet_root(&root);
    }

    /// Migrate carried every Claude log in the sandbox (the golden's own
    /// included). Only the sessions of the node's conversations count.
    #[test]
    fn only_the_sessions_of_the_nodes_own_conversations_are_kept() {
        use crate::conversation::{ConversationRepo, Focus, ProtocolKind};
        use crate::fleet::test_util::{cleanup_fleet_root, temp_fleet_root};
        use crate::outline::{CreatePosition, OutlineMutation};
        let root = temp_fleet_root();
        let fleet = crate::fleet::FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let mut ids = Vec::new();
        for title in ["mine", "other"] {
            let node = uuid::Uuid::new_v4();
            fleet
                .enqueue_outline(OutlineMutation::CreateNode {
                    node_id: Some(node),
                    list_id,
                    parent_id: None,
                    anchor_id: None,
                    position: CreatePosition::Below,
                    title: title.into(),
                })
                .unwrap();
            ids.push(node);
        }
        fleet.writer().flush().unwrap();
        let conn = rusqlite::Connection::open(root.join("tod.db")).unwrap();
        for (node, session) in [(ids[0], "sess-mine"), (ids[1], "sess-other")] {
            let repo = ConversationRepo::new(&conn);
            let c = repo
                .create_with_id(uuid::Uuid::new_v4(), Focus::Node(node), ProtocolKind::Implementation, None, None, None)
                .unwrap();
            repo.set_agent_session(c.id, Some(session), None).unwrap();
        }
        drop(conn);
        fleet.reload_if_stale().ok();
        assert_eq!(node_session_ids(&fleet, &ids[0].to_string()).unwrap(), vec!["sess-mine".to_string()]);
        drop(fleet);
        cleanup_fleet_root(&root);
    }

    /// A sandbox's projects directory, on disk.
    struct Fs(PathBuf);

    impl Fs {
        fn new(tag: &str) -> Self {
            let dir = tod_test_util::scratch_dir(format!("tod-session-log-{tag}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn put(&self, project: &str, session: &str, text: &str) {
            let dir = self.0.join(project);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{session}.jsonl")), text).unwrap();
        }
        fn get(&self, project: &str, session: &str) -> Option<String> {
            std::fs::read_to_string(self.0.join(project).join(format!("{session}.jsonl"))).ok()
        }
    }

    impl Remote for Fs {
        fn list(&self) -> Result<Vec<RemoteLog>> {
            let mut out = Vec::new();
            for project in std::fs::read_dir(&self.0)?.flatten() {
                for file in std::fs::read_dir(project.path())?.flatten() {
                    let name = file.file_name().to_string_lossy().into_owned();
                    if let Some(session) = name.strip_suffix(".jsonl") {
                        out.push(RemoteLog {
                            project: project.file_name().to_string_lossy().into_owned(),
                            session: session.into(),
                            size: file.metadata()?.len(),
                        });
                    }
                }
            }
            Ok(out)
        }
        fn read_from(&self, project: &str, session: &str, offset: u64) -> Result<Vec<u8>> {
            let all = std::fs::read(self.0.join(project).join(format!("{session}.jsonl")))?;
            Ok(all[offset as usize..].to_vec())
        }
        fn write(&self, project: &str, session: &str, bytes: &[u8]) -> Result<()> {
            let dir = self.0.join(project);
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join(format!("{session}.jsonl")), bytes)?;
            Ok(())
        }
    }

    #[test]
    fn the_project_directory_is_the_cwd_with_non_alphanumerics_as_dashes() {
        assert_eq!(project_dir_name("/workspace/repo"), "-workspace-repo");
        assert_eq!(project_dir_name("/root/my.app_v2"), "-root-my-app-v2");
        assert_eq!(project_dir_name("/"), "-");
    }

    #[test]
    fn names_that_could_leave_the_directory_are_refused() {
        assert!(file_name("-workspace-repo", "0a1b-22").is_some());
        assert!(file_name("..", "x").is_none());
        assert!(file_name("p", "../x").is_none());
        assert!(file_name("a/b", "x").is_none());
        assert!(file_name("a__b", "x").is_none());
        assert_eq!(
            split_file_name("-workspace-repo__0a1b.jsonl"),
            Some(("-workspace-repo".into(), "0a1b".into()))
        );
        assert_eq!(split_file_name("x.jsonl"), None);
    }

    #[test]
    fn a_listing_is_parsed_and_unsafe_paths_are_dropped() {
        let out = "120 /root/.claude/projects/-workspace-repo/abc.jsonl\n  7 /root/.claude/projects/-w/x y.jsonl\nnope\n";
        assert_eq!(
            parse_listing(out),
            [RemoteLog { project: "-workspace-repo".into(), session: "abc".into(), size: 120 }]
        );
    }

    #[test]
    fn a_pull_copies_complete_lines_and_continues_where_it_stopped() {
        let (sandbox, local) = (Fs::new("remote"), Fs::new("local"));
        sandbox.put("-workspace-repo", "s1", "{\"a\":1}\n{\"b\":2}\n{\"c\"");
        assert_eq!(pull(&sandbox, &local.0).unwrap(), 16);
        let copy = local.0.join("-workspace-repo__s1.jsonl");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "{\"a\":1}\n{\"b\":2}\n");
        sandbox.put("-workspace-repo", "s1", "{\"a\":1}\n{\"b\":2}\n{\"c\":3}\n");
        assert_eq!(pull(&sandbox, &local.0).unwrap(), 8);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "{\"a\":1}\n{\"b\":2}\n{\"c\":3}\n");
        assert_eq!(pull(&sandbox, &local.0).unwrap(), 0, "nothing new");
    }

    #[test]
    fn a_new_sandbox_gets_the_log_back_where_claude_looks_for_it() {
        let (old, local) = (Fs::new("old"), Fs::new("local"));
        old.put("-workspace-repo", "s1", "{\"a\":1}\n{\"b\":2}\n");
        pull(&old, &local.0).unwrap();
        let fresh = Fs::new("fresh");
        assert_eq!(restore(&fresh, &local.0).unwrap(), 1);
        assert_eq!(fresh.get("-workspace-repo", "s1").as_deref(), Some("{\"a\":1}\n{\"b\":2}\n"));
        assert_eq!(restore(&fresh, &local.0).unwrap(), 0, "already there");
    }

    #[test]
    fn a_restore_never_replaces_a_longer_log_in_the_sandbox() {
        let (sandbox, local) = (Fs::new("remote"), Fs::new("local"));
        std::fs::write(local.0.join("p__s1.jsonl"), "{\"a\":1}\n").unwrap();
        sandbox.put("p", "s1", "{\"a\":1}\n{\"b\":2}\n");
        assert_eq!(restore(&sandbox, &local.0).unwrap(), 0);
        assert_eq!(sandbox.get("p", "s1").as_deref(), Some("{\"a\":1}\n{\"b\":2}\n"));
    }

    #[test]
    fn nothing_saved_means_nothing_to_restore_and_no_call() {
        struct Never;
        impl Remote for Never {
            fn list(&self) -> Result<Vec<RemoteLog>> {
                panic!("not called")
            }
            fn read_from(&self, _: &str, _: &str, _: u64) -> Result<Vec<u8>> {
                panic!("not called")
            }
            fn write(&self, _: &str, _: &str, _: &[u8]) -> Result<()> {
                panic!("not called")
            }
        }
        let local = Fs::new("empty");
        assert_eq!(restore(&Never, &local.0).unwrap(), 0);
        assert_eq!(restore(&Never, &local.0.join("missing")).unwrap(), 0);
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;

    #[test]
    fn a_session_moves_under_the_target_working_directory() {
        let dir = tod_test_util::scratch_dir(format!("tod-session-transfer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = HostRemote::at(dir.join("a"));
        let to = HostRemote::at(dir.join("b"));
        let id = "11111111-2222-3333-4444-555555555555";
        let source = project_dir_name("/home/me/repo/.worktrees/task-x");
        let target = project_dir_name("/workspace/repo/.worktrees/task-x");
        // The last line is still being written, so it does not travel.
        from.write(&source, id, b"{\"a\":1}
{\"b\":2}
{\"c\"").unwrap();

        assert!(transfer(&from, &to, id, &target).unwrap());
        let logs = to.list().unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].project, target);
        assert_eq!(to.read_from(&target, id, 0).unwrap(), b"{\"a\":1}
{\"b\":2}
");

        // Moving again with nothing new is a no-op that still succeeds.
        assert!(transfer(&from, &to, id, &target).unwrap());
        // A session the source does not have is reported, not invented.
        assert!(!transfer(&from, &to, "no-such-session", &target).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_session_copies_only_that_session_and_only_whole_lines() {
        let dir = tod_test_util::scratch_dir(format!("tod-session-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let host = HostRemote::at(dir.join("claude"));
        let id = "cccccccc-2222-3333-4444-555555555555";
        host.write("-p", id, b"{\"a\":1}
{\"b\"").unwrap();
        host.write("-p", "dddddddd-2222-3333-4444-555555555555", b"{\"other\":1}
").unwrap();
        let mirror = dir.join("mirror");
        assert_eq!(keep_session(&host, &mirror, id).unwrap(), 8);
        let kept = MirrorRemote { dir: mirror.clone() };
        assert_eq!(kept.list().unwrap().len(), 1);
        // The rest arrives once the line is whole.
        host.write("-p", id, b"{\"a\":1}
{\"b\":2}
").unwrap();
        keep_session(&host, &mirror, id).unwrap();
        assert_eq!(kept.read_from("-p", id, 0).unwrap(), b"{\"a\":1}
{\"b\":2}
");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_session_copies_only_what_the_target_lacks() {
        let dir = tod_test_util::scratch_dir(format!("tod-session-ensure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = HostRemote::at(dir.join("a"));
        let to = HostRemote::at(dir.join("b"));
        let id = "aaaaaaaa-2222-3333-4444-555555555555";
        from.write("-old", id, b"{\"x\":1}
").unwrap();
        assert!(ensure_session(&to, &[&from], id, "-new").unwrap());
        assert_eq!(to.read_from("-new", id, 0).unwrap(), b"{\"x\":1}
");
        // The target's own, longer log is not replaced.
        to.write("-new", id, b"{\"x\":1}
{\"y\":2}
").unwrap();
        assert!(ensure_session(&to, &[&from], id, "-new").unwrap());
        assert_eq!(to.read_from("-new", id, 0).unwrap(), b"{\"x\":1}
{\"y\":2}
");
        assert!(!ensure_session(&to, &[&from], "nothing", "-new").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A log goes as one directory command and one upload, however long it is
    /// (the chunked path made one call per 48 KB), and arrives whole.
    #[test]
    fn a_log_is_sent_as_one_compressed_upload() {
        use std::cell::{Cell, RefCell};
        let body = b"{\"a\":1}\n".repeat(200_000);
        let runs = Cell::new(0);
        let uploads: RefCell<Vec<(String, Vec<u8>)>> = RefCell::new(Vec::new());
        write_compressed(
            &|_, args| {
                runs.set(runs.get() + 1);
                assert_eq!(args, ["-proj/sid.jsonl"]);
                Ok(format!("/home/u/.claude/projects/{}", args[0]).into_bytes())
            },
            &|path, bytes| {
                uploads.borrow_mut().push((path.to_string(), bytes.to_vec()));
                Ok(())
            },
            "-proj",
            "sid",
            &body,
        )
        .unwrap();
        assert_eq!(runs.get(), 1);
        let uploads = uploads.borrow();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].0, "/home/u/.claude/projects/-proj/sid.jsonl");
        assert_eq!(uploads[0].1, body);
        let err = write_compressed(&|_, _| Ok(b"".to_vec()), &|_, _| Ok(()), "-p", "s", b"x").unwrap_err();
        assert!(err.to_string().contains("not an absolute path"));
        let err = write_compressed(&|_, _| Ok(b"/d".to_vec()), &|_, _| bail!("boom"), "-p", "s", b"x").unwrap_err();
        assert!(format!("{err:#}").contains("send session log s") && format!("{err:#}").contains("boom"));
    }

    /// The shell scripts the sandbox and container remotes share, run by a
    /// local `sh` against a throwaway Claude directory.
    #[test]
    fn the_shell_remote_scripts_round_trip_a_log() {
        let Ok(probe) = std::process::Command::new("sh").arg("-c").arg("command -v base64").output() else { return };
        if !probe.status.success() {
            return;
        }
        let dir = tod_test_util::scratch_dir(format!("tod-session-sh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let claude = dir.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        let run = |script: &str, args: &[&str]| -> Result<Vec<u8>> {
            let mut all = vec!["-c", script, "sh"];
            all.extend_from_slice(args);
            let out = std::process::Command::new("sh").args(all)
                .env("CLAUDE_CONFIG_DIR", &claude)
                .env("CODEX_HOME", dir.join("unused-codex"))
                .output()?;
            anyhow::ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            Ok(out.stdout)
        };
        let id = "bbbbbbbb-2222-3333-4444-555555555555";
        let body = b"{\"a\":1}
{\"b\":2}
".repeat(1000);
        sh_write(&run, "-proj", id, &body).unwrap();
        let logs = sh_list(&run).unwrap();
        assert_eq!(logs, vec![RemoteLog { project: "-proj".into(), session: id.into(), size: body.len() as u64 }]);
        assert_eq!(sh_read_from(&run, "-proj", id, 8).unwrap(), body[8..].to_vec());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runner_state_is_kept_from_a_sandbox_and_placed_into_one() {
        let Ok(probe) = std::process::Command::new("sh").arg("-c").arg("command -v base64").output() else { return };
        if !probe.status.success() {
            return;
        }
        let dir = tod_test_util::scratch_dir(format!("tod-runner-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (app, sandbox) = (dir.join("app"), dir.join("sandbox"));
        std::fs::create_dir_all(&app).unwrap();
        // A fake sandbox: every absolute path the runner state uses is moved under `sandbox`.
        let prefix = sandbox.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        let run = |script: &str, args: &[&str]| -> Result<Vec<u8>> {
            let rooted: Vec<String> = args
                .iter()
                .map(|a| if a.starts_with('/') { format!("{prefix}{a}") } else { a.to_string() })
                .collect();
            let mut all = vec!["-c", script, "sh"];
            all.extend(rooted.iter().map(String::as_str));
            let out = std::process::Command::new("sh").args(all).output()?;
            anyhow::ensure!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            Ok(out.stdout)
        };
        let node = "11111111-2222-3333-4444-555555555555";
        // Nothing there: nothing kept, and not an error.
        assert_eq!(keep_state_via(&run, &app, node).unwrap(), 0);
        let files = state_files(&app, node);
        std::fs::create_dir_all(files[0].0.parent().unwrap()).unwrap();
        std::fs::write(&files[0].0, b"{\"step\":3}").unwrap();
        std::fs::write(&files[1].0, b"{\"answers\":[]}").unwrap();
        // Into the sandbox (the second arg of the write is base64, never a path), then out into a data root of its own.
        assert_eq!(place_state_via(&run, &app, node).unwrap(), 2);
        let other = dir.join("other");
        assert_eq!(keep_state_via(&run, &other, node).unwrap(), 2);
        let back = state_files(&other, node);
        assert_eq!(std::fs::read(&back[0].0).unwrap(), b"{\"step\":3}");
        assert_eq!(std::fs::read(&back[1].0).unwrap(), b"{\"answers\":[]}");
        // A failing sandbox is an error naming what, never a silent skip.
        let failing = |_: &str, _: &[&str]| -> Result<Vec<u8>> { bail!("relay down") };
        let err = keep_state_via(&failing, &other, node).unwrap_err();
        assert!(format!("{err:#}").contains("relay down"), "{err:#}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The move matrix's session-log leg against a real place: a log goes
    /// host → place under the place's own project name, and comes back
    /// unchanged. `place` is the remote under test.
    fn round_trip_through(place: &dyn Remote, tag: &str) {
        let dir = tod_test_util::scratch_dir(format!("tod-session-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let host = HostRemote::at(&dir);
        let id = format!("cccccccc-{}-3333-4444-555555555555", &format!("{:04x}", std::process::id() & 0xffff));
        let body = b"{\"type\":\"user\",\"n\":1}
{\"type\":\"assistant\",\"n\":2}
".repeat(3000);
        host.write("-from-host", &id, &body).unwrap();
        // host -> place
        assert!(transfer(&host, place, &id, "-in-place").unwrap(), "nothing moved to the {tag}");
        let logs = place.list().unwrap();
        assert!(
            logs.iter().any(|l| l.project == "-in-place" && l.session == id && l.size == body.len() as u64),
            "the {tag} does not list the log: {logs:?}"
        );
        // place -> host, under a third name
        assert!(transfer(place, &host, &id, "-back-home").unwrap());
        assert_eq!(host.read_from("-back-home", &id, 0).unwrap(), body);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_log_round_trips_through_a_real_dev_container() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            eprintln!("skipped: set TOD_TEST_DEV_CONTAINER");
            return;
        };
        round_trip_through(&ContainerRemote::new(&container).unwrap(), "container");
    }

    /// Needs `TOD_TEST_SANDBOX` and `TOD_TEST_SANDBOX_ROOT`, as `fleet::sandbox`'s smoke test does.
    #[test]
    fn a_log_round_trips_through_a_real_cloud_sandbox() {
        let (Ok(name), Ok(root)) = (std::env::var("TOD_TEST_SANDBOX"), std::env::var("TOD_TEST_SANDBOX_ROOT")) else {
            eprintln!("skipped: set TOD_TEST_SANDBOX and TOD_TEST_SANDBOX_ROOT");
            return;
        };
        crate::fleet::sandbox::set_data_root(&std::fs::canonicalize(root).unwrap());
        round_trip_through(&SandboxRemote::new(&name), "sandbox");
    }

    /// One turn in `place`: the agent adds a line to its log there.
    fn take_turn(place: &dyn Remote, project: &str, session: &str, n: usize) {
        let mut log = place.read_from(project, session, 0).unwrap_or_default();
        log.extend_from_slice(format!("{{\"turn\":{n}}}
").as_bytes());
        place.write(project, session, &log).unwrap();
    }

    fn turns_in(place: &dyn Remote, project: &str, session: &str) -> usize {
        place.read_from(project, session, 0).map_or(0, |b| b.iter().filter(|c| **c == b'\n').count())
    }

    /// The move matrix for one session as the driver does it: before each
    /// turn the log is brought to where the node now runs (the longest of the
    /// host's and the mirror's), the turn adds a line, and the log is kept in
    /// the mirror. The session must never lose a turn on any hop, in
    /// particular a return to a place it already visited.
    fn run_move_matrix(host: &dyn Remote, others: &[(&str, &dyn Remote, &str)]) {
        let dir = tod_test_util::scratch_dir(format!("tod-session-matrix-{}", uuid::Uuid::new_v4()));
        let mirror_dir = local_dir(&dir, "node");
        let session = "dddddddd-2222-3333-4444-555555555555";
        let host_project = "-on-host";
        let mut turns = 0;
        // The route: host, each other place, host again, each place again.
        let mut route: Vec<(&str, &dyn Remote, &str)> = vec![("host", host, host_project)];
        route.extend(others.iter().copied());
        route.push(("host", host, host_project));
        route.extend(others.iter().copied());
        route.push(("host", host, host_project));
        for (name, place, project) in route {
            let mirror = MirrorRemote::new(&dir, "node");
            let mut sources: Vec<&dyn Remote> = Vec::new();
            if name != "host" {
                sources.push(host);
            }
            sources.push(&mirror);
            if turns > 0 {
                assert!(ensure_session(place, &sources, session, project).unwrap(), "no log reached the {name}");
            }
            assert_eq!(turns_in(place, project, session), turns, "the {name} resumes with a log of {turns} turns");
            turns += 1;
            take_turn(place, project, session, turns);
            keep_session(place, &mirror_dir, session).unwrap();
            assert_eq!(
                MirrorRemote::new(&dir, "node").read_from(project, session, 0).unwrap().iter().filter(|c| **c == b'\n').count(),
                turns,
                "the mirror keeps the {name}'s turn"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_loses_no_turn_moving_between_places_and_back() {
        let dir = tod_test_util::scratch_dir(format!("tod-session-matrix-places-{}", uuid::Uuid::new_v4()));
        let host = HostRemote::at(dir.join("host"));
        let a = HostRemote::at(dir.join("a"));
        let b = HostRemote::at(dir.join("b"));
        run_move_matrix(&host, &[("a", &a, "-in-a"), ("b", &b, "-in-b")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_move_across_a_real_container_and_a_real_sandbox_loses_no_turn() {
        let (Ok(container), Ok(name), Ok(root)) = (
            std::env::var("TOD_TEST_DEV_CONTAINER"),
            std::env::var("TOD_TEST_SANDBOX"),
            std::env::var("TOD_TEST_SANDBOX_ROOT"),
        ) else {
            eprintln!("skipped: set TOD_TEST_DEV_CONTAINER, TOD_TEST_SANDBOX, TOD_TEST_SANDBOX_ROOT");
            return;
        };
        crate::fleet::sandbox::set_data_root(&std::fs::canonicalize(root).unwrap());
        let dir = tod_test_util::scratch_dir(format!("tod-session-matrix-real-{}", uuid::Uuid::new_v4()));
        let host = HostRemote::at(&dir);
        let c = ContainerRemote::new(&container).unwrap();
        let s = SandboxRemote::new(&name);
        run_move_matrix(&host, &[("container", &c, "-in-container"), ("sandbox", &s, "-in-sandbox")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One `claude -p` turn with `args`, run by `run` (which knows where),
    /// returning the reply. The token is `TOD_TEST_CLAUDE_TOKEN`, given to
    /// Claude only as `CLAUDE_CODE_OAUTH_TOKEN`.
    fn claude_turn(
        run: &dyn Fn(&[String]) -> Result<std::process::Output>,
        token: &str,
        prompt: &str,
        session_arg: [&str; 2],
    ) -> String {
        let args: Vec<String> = ["env".to_string(), format!("CLAUDE_CODE_OAUTH_TOKEN={token}"), "claude".into()]
            .into_iter()
            .chain(["-p", prompt, session_arg[0], session_arg[1], "--output-format", "json"].map(String::from))
            .collect();
        let out = run(&args).unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let reply: serde_json::Value = serde_json::from_str(text.trim())
            .unwrap_or_else(|_| panic!("claude said: {text} {}", String::from_utf8_lossy(&out.stderr).replace(token, "<token>")));
        assert_eq!(reply["is_error"], false, "claude failed: {reply}");
        reply["result"].as_str().unwrap_or_default().to_string()
    }

    /// A real Claude session started on this machine, resumed in `place`
    /// from the copied log, then resumed here again: each side must know what
    /// the other was told. `run_there` runs a command in `place` at `cwd`.
    fn real_claude_move(
        place: &dyn Remote,
        cwd: &str,
        run_there: &dyn Fn(&[String]) -> Result<std::process::Output>,
        token: &str,
    ) {
        let dir = tod_test_util::scratch_dir(format!("tod-real-claude-{}", uuid::Uuid::new_v4()));
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let cfg = dir.join("cfg");
        let host = HostRemote::at(&cfg);
        let host_project = project_dir_name(&work.to_string_lossy());
        let id = uuid::Uuid::new_v4().to_string();
        let on_host = |prompt: &str, session_arg: [&str; 2]| -> String {
            let program = if cfg!(windows) { "claude.cmd" } else { "claude" };
            let out = std::process::Command::new(program)
                .args(["-p", prompt, session_arg[0], session_arg[1], "--output-format", "json"])
                .current_dir(&work)
                .env("CLAUDE_CONFIG_DIR", &cfg)
                .env("CLAUDE_CODE_OAUTH_TOKEN", token)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            let reply: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or_else(|_| {
                panic!("claude said: {text} {}", String::from_utf8_lossy(&out.stderr).replace(token, "<token>"))
            });
            assert_eq!(reply["is_error"], false, "claude failed: {reply}");
            reply["result"].as_str().unwrap_or_default().to_string()
        };

        on_host("Remember the secret word PINEAPPLE. Reply with just OK.", ["--session-id", &id]);
        assert!(host.read_from(&host_project, &id, 0).unwrap().len() > 0, "no log on the host");

        // To the place, under its own working directory's project name.
        let there = project_dir_name(cwd);
        assert!(transfer(&host, place, &id, &there).unwrap());
        let reply = claude_turn(
            run_there,
            token,
            "What secret word did I ask you to remember? Then also remember BANANA. Reply with the first word, then OK.",
            ["--resume", &id],
        );
        assert!(reply.to_uppercase().contains("PINEAPPLE"), "in the place, claude forgot the word: {reply}");

        // Back here: the host has not seen that turn until the log comes back.
        assert!(transfer(place, &host, &id, &host_project).unwrap());
        let reply = on_host("List every secret word I asked you to remember, in capitals, separated by commas.", ["--resume", &id]);
        let upper = reply.to_uppercase();
        assert!(upper.contains("PINEAPPLE") && upper.contains("BANANA"), "back on the host, claude lost a word: {reply}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Needs `TOD_TEST_CLAUDE_TOKEN` (a token made for tests) and a running
    /// container made from `tod-test:base` (`TOD_TEST_DEV_CONTAINER`).
    #[test]
    fn a_real_claude_resumes_a_session_moved_into_a_dev_container() {
        let (Ok(token), Ok(container)) = (std::env::var("TOD_TEST_CLAUDE_TOKEN"), std::env::var("TOD_TEST_DEV_CONTAINER")) else {
            eprintln!("skipped: set TOD_TEST_CLAUDE_TOKEN and TOD_TEST_DEV_CONTAINER (tod-test:base)");
            return;
        };
        let remote = ContainerRemote::new(&container).unwrap();
        let cwd = "/root/work";
        remote.exec.output("/", "mkdir", &["-p", cwd]).unwrap();
        let run = |args: &[String]| -> Result<std::process::Output> {
            let refs: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
            remote.exec.output(cwd, &args[0], &refs)
        };
        real_claude_move(&remote, cwd, &run, &token);
    }

    /// Needs `TOD_TEST_CLAUDE_TOKEN` and a sandbox made with `--agents`
    /// (`TOD_TEST_SANDBOX`, `TOD_TEST_SANDBOX_ROOT`).
    #[test]
    fn a_real_claude_resumes_a_session_moved_into_a_cloud_sandbox() {
        let (Ok(token), Ok(name), Ok(root)) = (
            std::env::var("TOD_TEST_CLAUDE_TOKEN"),
            std::env::var("TOD_TEST_SANDBOX"),
            std::env::var("TOD_TEST_SANDBOX_ROOT"),
        ) else {
            eprintln!("skipped: set TOD_TEST_CLAUDE_TOKEN, TOD_TEST_SANDBOX, TOD_TEST_SANDBOX_ROOT");
            return;
        };
        crate::fleet::sandbox::set_data_root(&std::fs::canonicalize(root).unwrap());
        let remote = SandboxRemote::new(&name);
        let cwd = "/root/work";
        remote.exec.output("/", "mkdir", &["-p", cwd]).unwrap();
        let run = |args: &[String]| -> Result<std::process::Output> {
            let refs: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
            remote.exec.output(cwd, &args[0], &refs)
        };
        real_claude_move(&remote, cwd, &run, &token);
    }
}
