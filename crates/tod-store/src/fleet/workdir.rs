//! Where a node's files are: a directory on this machine, or one inside the
//! dev container or cloud sandbox its Files capability names (when the
//! repository lives there). Git and the other workspace commands run
//! wherever the files are.

use crate::fleet::sandbox::SandboxExec;
use anyhow::{Result, bail};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tod_sandbox::git_retry::{CLASS_CONFIG_READ, CLASS_LOCK_RACE, CLASS_NETWORK, CLASS_OBJECT_READ};
use tod_agent::devcontainer::ContainerExec;

/// Put before the arguments of every git tod runs in a dev container: turns
/// off git's "dubious ownership" check for that one command. Docker
/// Desktop's bind mounts can briefly report a new directory (a worktree, a
/// submodule) as owned by root, so git refuses a directory tod itself chose.
/// The user's own git, here or in the container, keeps the check.
///
/// It also turns off git's automatic gc and maintenance for tod's own calls
/// (`gc.auto=0`, `maintenance.auto=false`): tod's repositories are shared by
/// many concurrent git processes, and an auto-gc one of them started could
/// replace an object or pack another was reading (gap 211, "unable to open
/// loose object ... Permission denied"). Only the command line is changed,
/// never the repository's own config.
pub const CONTAINER_GIT_CONFIG: [&str; 6] =
    ["-c", "safe.directory=*", "-c", "gc.auto=0", "-c", "maintenance.auto=false"];

/// [`CONTAINER_GIT_CONFIG`]'s automatic-maintenance half, for git run on this machine.
pub const NO_AUTO_MAINTENANCE: [&str; 4] = ["-c", "gc.auto=0", "-c", "maintenance.auto=false"];

/// The same for every git a program tod starts in a dev container runs
/// itself (Treehouse): `sh -c` with this script, then the program and its
/// arguments. It adds `safe.directory=*` to git's environment config after
/// any `GIT_CONFIG_COUNT` entries the container already sets.
pub const CONTAINER_GIT_CONFIG_ENV: &str = r#"n=${GIT_CONFIG_COUNT:-0}; export "GIT_CONFIG_KEY_$n=safe.directory" "GIT_CONFIG_VALUE_$n=*" "GIT_CONFIG_KEY_$((n + 1))=gc.auto" "GIT_CONFIG_VALUE_$((n + 1))=0" "GIT_CONFIG_KEY_$((n + 2))=maintenance.auto" "GIT_CONFIG_VALUE_$((n + 2))=false" "GIT_CONFIG_COUNT=$((n + 3))"; exec "$@""#;

/// Waits between the attempts of a `git fetch` that lost a race for a ref
/// lock (so up to `len + 1` attempts).
pub const FETCH_RETRY_BACKOFF: &[std::time::Duration] = &[
    std::time::Duration::from_millis(250),
    std::time::Duration::from_millis(750),
    std::time::Duration::from_millis(2000),
    // A dropped connection to the remote often outlasts a few seconds.
    std::time::Duration::from_millis(5000),
    std::time::Duration::from_millis(10000),
];

fn fetch_retry_backoff() -> &'static [std::time::Duration] {
    #[cfg(test)]
    if SHORT_FETCH_RETRIES.load(std::sync::atomic::Ordering::Relaxed) {
        const SHORT: &[std::time::Duration] = &[std::time::Duration::from_millis(5); FETCH_RETRY_BACKOFF.len()];
        return SHORT;
    }
    FETCH_RETRY_BACKOFF
}

#[cfg(test)]
static SHORT_FETCH_RETRIES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// For a test about what a retried fetch reports: every attempt is made, with
/// next to no wait between them.
#[cfg(test)]
pub(crate) fn shorten_fetch_retries() {
    SHORT_FETCH_RETRIES.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Whether git's stderr says a fetch lost a race with another git process on
/// the same repository: a ref or file lock held ("Unable to create
/// '...lock': File exists", "cannot lock ref"), or a ref that moved under it
/// ("is at X but expected Y"). Nothing was changed; trying again succeeds.
pub fn is_ref_lock_race(stderr: &str) -> bool {
    tod_sandbox::git_retry::is_ref_lock_race(stderr)
}

/// Whether git's stderr says a fetch hit a transient network failure: a TLS
/// receive error (GnuTLS "recv error (-110)", OpenSSL "SSL_read"), a DNS
/// miss, a timeout or reset connection, a premature end of the pack, a
/// failed RPC (curl 56), or an HTTP 5xx. Trying again normally succeeds.
pub fn is_transient_network_error(stderr: &str) -> bool {
    // The list is `tod_sandbox::git_retry`'s, the same the shell scripts use.
    tod_sandbox::git_retry::is_transient_network_error(stderr)
}

/// A failure of a fetch worth trying again: [`is_ref_lock_race`] or
/// [`is_transient_network_error`].
pub fn is_transient_fetch_failure(stderr: &str) -> bool {
    is_ref_lock_race(stderr) || is_transient_network_error(stderr)
}

/// The git subcommand of `args`, past `-c k=v` / `-C dir` pairs and flags.
fn git_subcommand<'a>(args: &[&'a str]) -> Option<&'a str> {
    let mut it = args.iter().copied();
    while let Some(a) = it.next() {
        if a == "-c" || a == "-C" {
            it.next();
        } else if !a.starts_with('-') {
            return Some(a);
        }
    }
    None
}

/// Whether `args` is a git call that talks to a remote, and so is retried on a
/// transient failure: `fetch`, `clone`, `ls-remote`, `pull`, and
/// `submodule update` (which clones and fetches submodules). `push` is not
/// here: its refusals are classified by `provision::is_transient_push_error`.
fn is_network_git(args: &[&str]) -> bool {
    match git_subcommand(args) {
        Some("fetch" | "clone" | "ls-remote" | "pull") => true,
        Some("submodule") => is_submodule_update(args),
        _ => false,
    }
}

/// Whether `args` only reads the repository, so a rerun after a failed read
/// is safe: it changed nothing the first time. Mutating commands (commit,
/// checkout, merge, rebase, reset, add, branch with arguments, worktree add,
/// gc, push...) are never here: one that failed halfway may have applied part
/// of its change, and a retry could compound it. `branch`, `config`, `remote`,
/// `worktree`, `stash` and `submodule` are left out (they write when given the
/// wrong arguments).
fn is_read_only_git(args: &[&str]) -> bool {
    if is_read_only_listing(args) {
        return true;
    }
    matches!(
        git_subcommand(args),
        Some(
            "status" | "diff" | "diff-index" | "diff-tree" | "diff-files" | "log" | "show" | "rev-parse" | "rev-list"
                | "cat-file" | "ls-files" | "ls-tree" | "for-each-ref" | "merge-base" | "describe" | "name-rev"
                | "show-ref" | "grep" | "blame" | "shortlog" | "count-objects" | "check-ignore" | "ls-remote"
        )
    )
}

/// The listing forms of the subcommands [`is_read_only_git`] leaves out
/// because they write when given other arguments: `worktree list`,
/// `stash list`, `submodule status`, `config --get/--list`, `remote get-url`,
/// `branch --list/--show-current` (ENG-3830: `worktree list --porcelain`
/// stopped a run on a config-read race).
fn is_read_only_listing(args: &[&str]) -> bool {
    let Some(sub) = git_subcommand(args) else { return false };
    let pos = args.iter().position(|a| *a == sub).unwrap_or(0);
    let rest = &args[pos + 1..];
    let first = rest.iter().find(|a| !a.starts_with('-')).copied();
    match sub {
        "worktree" | "stash" => first == Some("list"),
        "submodule" => first == Some("status"),
        "remote" => first == Some("get-url") || (first.is_none() && rest.iter().all(|a| *a == "-v")),
        "config" => rest.iter().any(|a| matches!(*a, "--get" | "--get-all" | "--get-regexp" | "--list" | "-l")),
        "branch" => rest.iter().any(|a| matches!(*a, "--list" | "-l" | "--show-current" | "--contains" | "--merged" | "--no-merged")),
        _ => false,
    }
}

/// How many times an object-store read is tried again (a race ends in
/// milliseconds; a longer failure is real and surfaces).
const OBJECT_READ_RETRIES: usize = 3;

/// How many times a config read that raced a rewrite is tried again: the
/// rewrite is as short as an object race, but with several nodes' gits on one
/// shared dev container the race recurs, so it gets the whole backoff.
const CONFIG_READ_RETRIES: usize = 5;

fn is_overlay_git(args: &[&str]) -> bool {
    matches!(git_subcommand(args), Some("merge" | "rebase" | "pull"))
}

fn is_submodule_update(args: &[&str]) -> bool {
    if git_subcommand(args) != Some("submodule") {
        return false;
    }
    let pos = args.iter().position(|a| *a == "submodule").unwrap_or(0);
    args[pos + 1..].iter().find(|a| !a.starts_with('-')) == Some(&"update")
}

/// Run `run` (one git call with `args`); when `args` is a network git call
/// ([`is_network_git`]) that fails transiently ([`is_transient_fetch_failure`]:
/// a lock race or a network error), run it again after each wait in
/// `backoff`. The last attempt's output is returned as it is, so a failure
/// that outlasts the retries is still an error naming git's own message; any
/// other failure returns at once. Concurrent fetches of one repository come
/// from this app, the daemon, and the supervisor's boundary push, in separate
/// processes, so a lock in process would not cover them.
pub fn retry_ref_lock_race(
    args: &[&str],
    backoff: &[std::time::Duration],
    run: impl FnMut() -> Result<Output>,
) -> Result<Output> {
    retry_network_git("", args, backoff, run, || {})
}

/// [`retry_ref_lock_race`] for a call in `workdir`, which a retry is recorded
/// against ([`set_retry_sink`]).
pub fn retry_ref_lock_race_in(
    workdir: &str,
    args: &[&str],
    backoff: &[std::time::Duration],
    run: impl FnMut() -> Result<Output>,
) -> Result<Output> {
    retry_network_git(workdir, args, backoff, run, || {})
}

/// [`retry_ref_lock_race`], calling `before_retry` before each new attempt.
/// The one loop every Rust git retry goes through, so the one place a retry is
/// counted: a call that needed at least one retry is reported once
/// ([`report_retry`]) with how it ended.
fn retry_network_git(
    workdir: &str,
    args: &[&str],
    backoff: &[std::time::Duration],
    mut run: impl FnMut() -> Result<Output>,
    mut before_retry: impl FnMut(),
) -> Result<Output> {
    let mut out = run()?;
    let network = is_network_git(args);
    let read_only = is_read_only_git(args);
    if !network && !read_only {
        return Ok(out);
    }
    let mut retries = 0u32;
    let mut class = "";
    // Object-store read races get a few short waits, whatever `backoff` is.
    let mut object_retries = 0usize;
    let mut config_retries = 0usize;
    for wait in backoff {
        if out.status.success() {
            break;
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        let this_class = if network && is_ref_lock_race(&stderr) {
            CLASS_LOCK_RACE
        } else if network && is_transient_network_error(&stderr) {
            CLASS_NETWORK
        } else if read_only
            && object_retries < OBJECT_READ_RETRIES
            && tod_sandbox::git_retry::is_transient_object_read_error(&stderr)
        {
            object_retries += 1;
            CLASS_OBJECT_READ
        } else if read_only
            && config_retries < CONFIG_READ_RETRIES
            && tod_sandbox::git_retry::is_transient_config_read_error(&stderr)
        {
            config_retries += 1;
            CLASS_CONFIG_READ
        } else {
            break;
        };
        if retries == 0 {
            class = this_class;
        }
        retries += 1;
        std::thread::sleep(*wait);
        before_retry();
        out = run()?;
    }
    if retries > 0 {
        // The call itself ended however it ended: recording it never changes that.
        report_retry(workdir, args, class, retries, &out);
    }
    Ok(out)
}

fn op_name(args: &[&str]) -> String {
    if is_submodule_update(args) { "submodule update".into() } else { git_subcommand(args).unwrap_or("git").to_string() }
}

/// Installs the sink retried calls are counted through (see
/// [`tod_sandbox::git_retry`], the one core every Rust retry loop reports to).
pub use tod_sandbox::git_retry::{
    NodeScope as RetryNodeScope, current_node as current_retry_node, record_failures as retry_record_failures,
    scope_node,
};

/// Counts this thread's git retries against `node_id` (a node id string; one
/// that is not a UUID counts against none) until the guard drops.
pub fn scope_retries_to_node(node_id: &str) -> RetryNodeScope {
    scope_node(uuid::Uuid::parse_str(node_id).ok().map(|id| id.to_string()))
}

fn report_retry(workdir: &str, args: &[&str], class: &str, retries: u32, last: &Output) {
    tod_sandbox::git_retry::report(
        workdir,
        &op_name(args),
        class,
        retries,
        last.status.success(),
        &String::from_utf8_lossy(&last.stderr),
    );
}

/// Removes what a `git submodule update` cut off mid-clone leaves behind, so
/// running it again starts clean: a `.git/modules/<name>` that never got a
/// HEAD, for a submodule whose own directory has no `.git` yet.
const SUBMODULE_CLEANUP_SH: &str = r#"mods=$(git rev-parse --git-path modules) || exit 0
git config -f .gitmodules --get-regexp '^submodule\..*\.path$' 2>/dev/null | while read -r key path; do
  name=${key#submodule.}; name=${name%.path}
  if [ -d "$mods/$name" ] && [ ! -f "$mods/$name/HEAD" ] && [ ! -e "$path/.git" ]; then rm -rf "$mods/$name"; fi
done"#;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Workdir {
    /// A directory on this machine.
    Host(PathBuf),
    /// An absolute directory inside a running dev container, reached with
    /// `docker exec` (as the container's dev user).
    Container { container: String, path: String },
    /// An absolute directory in a cloud sandbox, reached through its relay.
    Sandbox { sandbox: String, path: String },
}

/// `path` without a trailing slash, `/` for the root.
fn posix_dir(path: String) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".into()
    } else {
        trimmed.to_string()
    }
}

impl Workdir {
    pub fn host(path: impl Into<PathBuf>) -> Self {
        Self::Host(path.into())
    }

    pub fn container(container: impl Into<String>, path: impl Into<String>) -> Self {
        Self::Container {
            container: container.into(),
            path: posix_dir(path.into()),
        }
    }

    pub fn sandbox(sandbox: impl Into<String>, path: impl Into<String>) -> Self {
        Self::Sandbox {
            sandbox: sandbox.into(),
            path: posix_dir(path.into()),
        }
    }

    /// The directory on this machine, when it is on this machine.
    pub fn host_path(&self) -> Option<&Path> {
        match self {
            Self::Host(path) => Some(path),
            Self::Container { .. } | Self::Sandbox { .. } => None,
        }
    }

    /// The path, when it is not on this machine (a POSIX path).
    pub fn remote_path(&self) -> Option<&str> {
        match self {
            Self::Host(_) => None,
            Self::Container { path, .. } | Self::Sandbox { path, .. } => Some(path),
        }
    }

    /// Whether it is somewhere other than this machine.
    pub fn is_remote(&self) -> bool {
        self.remote_path().is_some()
    }

    /// The container it is in, when it is in one.
    pub fn container_name(&self) -> Option<&str> {
        match self {
            Self::Container { container, .. } => Some(container),
            Self::Host(_) | Self::Sandbox { .. } => None,
        }
    }

    /// The cloud sandbox it is in, when it is in one.
    pub fn sandbox_name(&self) -> Option<&str> {
        match self {
            Self::Sandbox { sandbox, .. } => Some(sandbox),
            Self::Host(_) | Self::Container { .. } => None,
        }
    }

    /// The path as the machine it is on writes it.
    pub fn path_text(&self) -> String {
        match self {
            Self::Host(path) => path.display().to_string(),
            Self::Container { path, .. } | Self::Sandbox { path, .. } => path.clone(),
        }
    }

    /// The path as stored on the Files capability.
    pub fn storage(&self) -> String {
        match self {
            Self::Host(path) => crate::path_util::path_for_storage(path),
            Self::Container { path, .. } | Self::Sandbox { path, .. } => path.clone(),
        }
    }

    /// Another directory in the same place (this machine, the same
    /// container, or the same sandbox), such as one `git` printed.
    pub fn at(&self, path: &str) -> Self {
        match self {
            Self::Host(_) => Self::Host(PathBuf::from(path)),
            Self::Container { container, .. } => Self::container(container.clone(), path),
            Self::Sandbox { sandbox, .. } => Self::sandbox(sandbox.clone(), path),
        }
    }

    /// `rel` (a `/`-separated relative path) under this directory.
    pub fn join(&self, rel: &str) -> Self {
        match self {
            Self::Host(path) => Self::Host(path.join(rel)),
            Self::Container { path, .. } | Self::Sandbox { path, .. } => {
                let rel = rel.trim_matches('/');
                let joined = if rel.is_empty() {
                    path.clone()
                } else if path == "/" {
                    format!("/{rel}")
                } else {
                    format!("{path}/{rel}")
                };
                self.at(&joined)
            }
        }
    }

    /// The parent directory, if any.
    pub fn parent(&self) -> Option<Self> {
        match self {
            Self::Host(path) => path.parent().map(|p| Self::Host(p.to_path_buf())),
            Self::Container { path, .. } | Self::Sandbox { path, .. } => {
                let (parent, _) = path.rsplit_once('/')?;
                (path != "/").then(|| self.at(parent))
            }
        }
    }

    /// The last path component.
    pub fn file_name(&self) -> Option<String> {
        match self {
            Self::Host(path) => path.file_name().map(|n| n.to_string_lossy().into_owned()),
            Self::Container { path, .. } | Self::Sandbox { path, .. } => path
                .rsplit('/')
                .next()
                .filter(|n| !n.is_empty())
                .map(str::to_string),
        }
    }

    /// Whether the directory exists. Talks to Docker for a container, and to
    /// the sandbox for a sandbox.
    pub fn is_dir(&self) -> bool {
        match self {
            Self::Host(path) => path.is_dir(),
            Self::Container { container, path } => ContainerExec::connect(container)
                .and_then(|exec| exec.is_dir(path))
                .unwrap_or(false),
            Self::Sandbox { sandbox, path } => {
                SandboxExec::new(sandbox).is_dir(path).unwrap_or(false)
            }
        }
    }

    /// Create the directory and its parents.
    pub fn create_dir_all(&self) -> Result<()> {
        match self {
            Self::Host(path) => Ok(std::fs::create_dir_all(path)?),
            Self::Container { path, .. } | Self::Sandbox { path, .. } => {
                let out = self.run_in("/", "mkdir", &["-p", path])?;
                if !out.status.success() {
                    bail!(
                        "mkdir -p {path}: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                }
                Ok(())
            }
        }
    }

    /// Remove the directory when it is empty; errors are ignored.
    pub fn remove_empty_dir(&self) {
        match self {
            Self::Host(path) => {
                let _ = std::fs::remove_dir(path);
            }
            Self::Container { path, .. } | Self::Sandbox { path, .. } => {
                let _ = self.run_in("/", "rmdir", &[path]);
            }
        }
    }

    /// Run `program args…` in this directory and collect its output.
    pub fn output(&self, program: &str, args: &[&str]) -> Result<Output> {
        match self {
            Self::Host(path) => Ok(Command::new(program)
                .args(args)
                .current_dir(path)
                .stdin(std::process::Stdio::null())
                .output()?),
            Self::Container { path, .. } | Self::Sandbox { path, .. } => {
                self.run_in(path, program, args)
            }
        }
    }

    fn run_in(&self, dir: &str, program: &str, args: &[&str]) -> Result<Output> {
        match self {
            Self::Container { container, .. } => {
                ContainerExec::connect(container)?.output(dir, program, args)
            }
            Self::Sandbox { sandbox, .. } => SandboxExec::new(sandbox).output(dir, program, args),
            Self::Host(_) => unreachable!("run_in is for containers and sandboxes"),
        }
    }

    /// Where `program` is in the container or sandbox this directory is in;
    /// `None` on this machine.
    pub fn find_remote_program(&self, program: &str) -> Result<Option<String>> {
        match self {
            Self::Container { container, .. } => {
                ContainerExec::connect(container)?.find_program(program)
            }
            Self::Sandbox { sandbox, .. } => SandboxExec::new(sandbox).find_program(program),
            Self::Host(_) => Ok(None),
        }
    }

    /// [`Self::git_output`], for a call that should be quick: in a sandbox it
    /// is an error after `limit` rather than a wait of up to ten minutes.
    pub fn git_output_within(&self, limit: std::time::Duration, args: &[&str]) -> Result<Output> {
        if matches!(self, Self::Sandbox { .. })
            && is_overlay_git(args)
            && let Some(output) = crate::overlay::git_with_overlay(self, args, Some(limit))?
        {
            return Ok(output);
        }
        match self {
            Self::Sandbox { sandbox, path } => {
                let full: Vec<&str> = CONTAINER_GIT_CONFIG.iter().chain(args).copied().collect();
                retry_network_git(&self.to_string(), args, fetch_retry_backoff(), || {
                    SandboxExec::new(sandbox).output_within(limit, path, "git", &full)
                }, || {})
            }
            _ => self.git_output(args),
        }
    }

    /// [`Self::output`], for a call that should be quick (see
    /// [`Self::git_output_within`]).
    pub fn output_within(&self, limit: std::time::Duration, program: &str, args: &[&str]) -> Result<Output> {
        match self {
            Self::Sandbox { sandbox, path } => SandboxExec::new(sandbox).output_within(limit, path, program, args),
            _ => self.output(program, args),
        }
    }

    /// `git args…` in this directory. In a container or sandbox, git's
    /// ownership check is off (see [`CONTAINER_GIT_CONFIG`]).
    pub fn git_output(&self, args: &[&str]) -> Result<Output> {
        retry_network_git(
            &self.to_string(),
            args,
            fetch_retry_backoff(),
            || {
                if is_overlay_git(args)
                    && let Some(output) = crate::overlay::git_with_overlay(self, args, None)?
                {
                    return Ok(output);
                }
                self.git_output_once(args)
            },
            || {
                if is_submodule_update(args) {
                    // Best effort: the retry itself reports whatever remains.
                    let _ = self.sh_once(SUBMODULE_CLEANUP_SH);
                }
            },
        )
    }

    fn sh_once(&self, script: &str) -> Result<Output> {
        match self {
            Self::Host(path) => Ok(Command::new("sh")
                .args(["-c", script])
                .current_dir(strip_verbatim(path))
                .stdin(std::process::Stdio::null())
                .output()?),
            Self::Container { .. } | Self::Sandbox { .. } => self.output("sh", &["-c", script]),
        }
    }

    fn git_output_once(&self, args: &[&str]) -> Result<Output> {
        if git_subcommand(args) == Some("push") {
            crate::replay_guard::require_writes("Git push")?;
        }
        match self {
            Self::Host(path) => {
                let path = strip_verbatim(path);
                if let Some(answer) = crate::fleet::git_read::answer(&path, args) {
                    return Ok(answer);
                }
                Ok(Command::new("git")
                    .args(NO_AUTO_MAINTENANCE)
                    .arg("-C")
                    .arg(&path)
                    .args(args)
                    .stdin(std::process::Stdio::null())
                    .output()?)
            }
            Self::Container { .. } | Self::Sandbox { .. } => {
                let args: Vec<&str> = CONTAINER_GIT_CONFIG.iter().chain(args).copied().collect();
                self.output("git", &args)
            }
        }
    }

    /// `git args…` in this directory; its trimmed stdout, or an error with
    /// its stderr.
    pub fn git(&self, args: &[&str]) -> Result<String> {
        let output = self
            .git_output(args)
            .map_err(|err| err.context(format!("spawn git in {self}")))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
        }
        bail!(
            "git -C {} {} failed: {}",
            self,
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    /// Whether this checkout has submodules at all. Asked before every `git
    /// submodule foreach`, a shell script that takes a quarter of a second
    /// even to find none.
    pub fn has_submodules(&self) -> Result<bool> {
        Ok(!self.git(&["ls-files", "--", ":/.gitmodules"])?.is_empty())
    }

    /// Every initialized submodule at any depth, by path from here.
    pub fn submodule_paths(&self) -> Result<Vec<String>> {
        if !self.has_submodules()? {
            return Ok(Vec::new());
        }
        let paths = self.git(&["submodule", "foreach", "--quiet", "--recursive", "echo \"$displaypath\""])?;
        Ok(paths.lines().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string).collect())
    }

    /// Whether `self` and `other` are the same directory.
    pub fn same_location(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Host(a), Self::Host(b)) => match (a.canonicalize(), b.canonicalize()) {
                (Ok(a), Ok(b)) => a == b,
                _ => a == b,
            },
            (
                Self::Container { container: c1, path: p1 },
                Self::Container { container: c2, path: p2 },
            )
            | (
                Self::Sandbox { sandbox: c1, path: p1 },
                Self::Sandbox { sandbox: c2, path: p2 },
            ) => c1 == c2 && p1.trim_end_matches('/') == p2.trim_end_matches('/'),
            _ => false,
        }
    }
}

impl fmt::Display for Workdir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host(path) => write!(f, "{}", strip_verbatim(path).display()),
            Self::Container { container, path } => write!(f, "{path} (in {container})"),
            Self::Sandbox { sandbox, path } => write!(f, "{path} (in sandbox {sandbox})"),
        }
    }
}

/// Strip the Win32 `\\?\` extended-length prefix so git and messages see
/// normal paths.
pub(crate) fn strip_verbatim(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.as_os_str().to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_paths_join_and_split_as_posix() {
        let repo = Workdir::container("dev", "/workspaces/app/");
        assert_eq!(repo.path_text(), "/workspaces/app");
        assert_eq!(
            repo.join("libs/core"),
            Workdir::container("dev", "/workspaces/app/libs/core")
        );
        assert_eq!(repo.parent(), Some(Workdir::container("dev", "/workspaces")));
        assert_eq!(repo.file_name().as_deref(), Some("app"));
        assert_eq!(Workdir::container("dev", "/").parent(), None);
        assert_eq!(repo.at("/x"), Workdir::container("dev", "/x"));
        assert!(repo.same_location(&Workdir::container("dev", "/workspaces/app")));
        assert!(!repo.same_location(&Workdir::container("other", "/workspaces/app")));
        assert_eq!(repo.to_string(), "/workspaces/app (in dev)");
    }

    #[test]
    fn sandbox_paths_stay_in_their_sandbox() {
        let repo = Workdir::sandbox("dev", "/root/app/");
        assert_eq!(repo.remote_path(), Some("/root/app"));
        assert_eq!(
            repo.join(".worktrees/x"),
            Workdir::sandbox("dev", "/root/app/.worktrees/x")
        );
        assert_eq!(repo.parent(), Some(Workdir::sandbox("dev", "/root")));
        assert_eq!(repo.at("/tmp"), Workdir::sandbox("dev", "/tmp"));
        assert_eq!(repo.sandbox_name(), Some("dev"));
        assert_eq!(repo.container_name(), None);
        assert!(!repo.same_location(&Workdir::container("dev", "/root/app")));
        assert_eq!(repo.to_string(), "/root/app (in sandbox dev)");
    }
}

#[cfg(all(test, unix))]
mod retry_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::time::Duration;

    fn out(code: i32, stderr: &str) -> Output {
        Output { status: std::process::ExitStatus::from_raw(code << 8), stdout: vec![], stderr: stderr.as_bytes().to_vec() }
    }

    /// Collects what `report_retry` hands the sink, the sink being process-wide.
    fn collecting_sink() -> std::sync::Arc<std::sync::Mutex<Vec<tod_sandbox::git_retry::Retried>>> {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        tod_sandbox::git_retry::set_sink(std::sync::Arc::new(move |r| {
            sink.lock().unwrap().push(r);
            Ok(())
        }));
        seen
    }

    #[test]
    fn a_retried_call_is_counted_with_node_workdir_operation_class_and_outcome() {
        let seen = collecting_sink();
        let node = uuid::Uuid::new_v4();
        {
            let _scope = scope_retries_to_node(&node.to_string());
            let mut calls = 0;
            retry_ref_lock_race_in("/r/counted-recovers", &["fetch", "origin"], &[Duration::ZERO; 3], || {
                calls += 1;
                Ok(if calls < 3 { out(128, "error: cannot lock ref 'refs/remotes/origin/main'") } else { out(0, "") })
            })
            .unwrap();
            let r = retry_ref_lock_race_in("/r/counted-gives-up", &["submodule", "update", "--init"], &[Duration::ZERO; 3], || {
                Ok(out(128, "fatal: early EOF"))
            })
            .unwrap();
            assert!(!r.status.success(), "the failure is still returned as it was");
        }
        // A call that needs no retry, and a failure that is not transient, leave nothing.
        retry_ref_lock_race_in("/r/counted-none", &["fetch"], &[Duration::ZERO; 3], || Ok(out(0, ""))).unwrap();
        retry_ref_lock_race_in("/r/counted-none", &["fetch"], &[Duration::ZERO; 3], || Ok(out(128, "fatal: Authentication failed"))).unwrap();
        // Outside the scope the retry is for no node.
        retry_ref_lock_race_in("/r/counted-unscoped", &["pull"], &[Duration::ZERO; 3], || Ok(out(128, "Could not resolve host"))).unwrap();
        let seen = seen.lock().unwrap();
        let mine = |w: &str| seen.iter().filter(|r| r.workdir == w).cloned().collect::<Vec<_>>();
        let [ok] = mine("/r/counted-recovers").try_into().unwrap();
        assert_eq!(
            (ok.node.clone(), ok.op.as_str(), ok.class.as_str(), ok.retries, ok.recovered),
            (Some(node.to_string()), "fetch", "lock_race", 2, true)
        );
        let [bad] = mine("/r/counted-gives-up").try_into().unwrap();
        assert_eq!(
            (bad.op.as_str(), bad.class.as_str(), bad.retries, bad.recovered),
            ("submodule update", "network", 3, false)
        );
        assert!(bad.error.contains("early EOF"));
        assert!(mine("/r/counted-none").is_empty(), "{seen:?}");
        let [un] = mine("/r/counted-unscoped").try_into().unwrap();
        assert_eq!((un.node, un.op.as_str()), (None, "pull"));
    }

    #[test]
    fn a_sink_that_cannot_record_never_changes_the_git_result() {
        tod_sandbox::git_retry::set_sink(std::sync::Arc::new(|_| anyhow::bail!("writer closed")));
        let before = retry_record_failures();
        let mut calls = 0;
        let r = retry_ref_lock_race_in("/r/unrecordable", &["fetch"], &[Duration::ZERO; 3], || {
            calls += 1;
            Ok(if calls == 2 { out(0, "") } else { out(128, "fatal: early EOF") })
        })
        .unwrap();
        assert!(r.status.success(), "a recovered fetch stays recovered");
        assert!(retry_record_failures() > before, "the failure is counted and logged, not dropped");
    }

    #[test]
    fn classifies_lock_races() {
        assert!(is_ref_lock_race("error: cannot lock ref 'refs/remotes/origin/main': is at X but expected Y"));
        assert!(is_ref_lock_race("fatal: Unable to create '/r/.git/refs/remotes/origin/main.lock': File exists."));
        assert!(!is_ref_lock_race("fatal: couldn't find remote ref main"));
    }

    #[test]
    fn classifies_network_errors() {
        assert!(is_transient_network_error("error: RPC failed; curl 56 GnuTLS recv error (-110): The TLS connection was non-properly terminated."));
        assert!(is_transient_network_error("fatal: unable to access 'https://x/': Could not resolve host: github.com"));
        assert!(is_transient_network_error("fatal: early EOF"));
        assert!(is_transient_network_error("fatal: unable to access 'u': The requested URL returned error: 503"));
        assert!(!is_transient_network_error("fatal: Authentication failed for 'https://x/'"));
        assert!(!is_transient_network_error("fatal: couldn't find remote ref main"));
    }

    #[test]
    fn fetch_retries_a_network_error_then_returns_it_named() {
        let mut calls = 0;
        let r = retry_ref_lock_race(&["fetch", "origin"], &[Duration::ZERO; 3], || {
            calls += 1;
            Ok(out(128, "error: GnuTLS recv error (-110): The TLS connection was non-properly terminated."))
        })
        .unwrap();
        assert!(!r.status.success());
        assert_eq!(calls, 4);
        assert!(String::from_utf8_lossy(&r.stderr).contains("GnuTLS recv error"));
    }

    const BLIP: &str = "fatal: unable to access 'https://x/': Could not resolve host: github.com";

    #[test]
    fn submodule_update_and_clone_retry_a_transient_failure_then_succeed() {
        for args in [
            &["submodule", "update", "--init", "--", "kb"][..],
            &["-c", "protocol.file.allow=always", "submodule", "update", "--init", "--recursive"][..],
            &["clone", "-q", "https://x/r.git", "dest"][..],
            &["ls-remote", "origin", "refs/heads/b"][..],
        ] {
            let mut calls = 0;
            let mut cleaned = 0;
            let r = retry_network_git(
                "",
                args,
                &[Duration::ZERO; 3],
                || {
                    calls += 1;
                    Ok(if calls == 1 { out(128, BLIP) } else { out(0, "") })
                },
                || cleaned += 1,
            )
            .unwrap();
            assert!(r.status.success(), "{args:?}");
            assert_eq!((calls, cleaned), (2, 1), "{args:?}");
        }
    }

    #[test]
    fn persistent_submodule_and_clone_errors_are_not_retried() {
        for (args, err) in [
            (&["submodule", "update", "--init"][..], "fatal: Authentication failed for 'https://x/'"),
            (&["clone", "https://x/r.git"][..], "fatal: repository 'https://x/r.git/' not found"),
            (&["submodule", "update"][..], "fatal: Fetched in submodule path 'kb', but it did not contain abc. Direct fetching of that commit failed."),
        ] {
            let mut calls = 0;
            let r = retry_ref_lock_race(args, &[Duration::ZERO; 3], || {
                calls += 1;
                Ok(out(128, err))
            })
            .unwrap();
            assert!(!r.status.success());
            assert_eq!(calls, 1, "{err}");
            assert!(String::from_utf8_lossy(&r.stderr).contains(err));
        }
    }

    #[test]
    fn only_network_git_is_retried() {
        assert!(is_network_git(&["-c", "safe.directory=*", "fetch", "origin"]));
        assert!(!is_network_git(&["submodule", "add", "u", "p"]));
        assert!(!is_network_git(&["submodule", "foreach", "update"]));
        assert!(!is_network_git(&["push", "origin"]));
        assert!(!is_network_git(&["worktree", "add", "fetch"]));
    }

    #[test]
    fn a_real_submodule_update_cut_off_mid_clone_is_cleaned_before_the_retry() {
        let dir = tempfile::tempdir().unwrap();
        let top = Workdir::host(dir.path());
        top.git(&["init", "-q"]).unwrap();
        std::fs::write(dir.path().join(".gitmodules"), "[submodule \"kb\"]\n\tpath = kb\n\turl = /nowhere\n").unwrap();
        let half = dir.path().join(".git/modules/kb");
        std::fs::create_dir_all(half.join("objects")).unwrap();
        top.sh_once(SUBMODULE_CLEANUP_SH).unwrap();
        assert!(!half.exists(), "an incomplete module dir (no HEAD) is removed");
        // A complete one (it has a HEAD) is left alone.
        std::fs::create_dir_all(&half).unwrap();
        std::fs::write(half.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        top.sh_once(SUBMODULE_CLEANUP_SH).unwrap();
        assert!(half.exists());
    }

    #[test]
    fn fetch_retries_a_lock_race_then_succeeds() {
        let mut calls = 0;
        let r = retry_ref_lock_race(&["fetch", "origin"], &[Duration::ZERO; 3], || {
            calls += 1;
            Ok(if calls < 3 { out(1, "error: cannot lock ref 'refs/remotes/origin/main': is at a but expected b") } else { out(0, "") })
        })
        .unwrap();
        assert!(r.status.success());
        assert_eq!(calls, 3);
    }

    #[test]
    fn persistent_race_is_returned_not_swallowed() {
        let mut calls = 0;
        let r = retry_ref_lock_race(&["-c", "safe.directory=*", "fetch"], &[Duration::ZERO; 3], || {
            calls += 1;
            Ok(out(1, "cannot lock ref"))
        })
        .unwrap();
        assert!(!r.status.success());
        assert_eq!(calls, 4);
    }

    #[test]
    fn other_failures_and_commands_are_not_retried() {
        let mut calls = 0;
        retry_ref_lock_race(&["fetch"], &[Duration::ZERO; 3], || { calls += 1; Ok(out(1, "couldn't find remote ref")) }).unwrap();
        retry_ref_lock_race(&["push"], &[Duration::ZERO; 3], || { calls += 1; Ok(out(1, "cannot lock ref")) }).unwrap();
        assert_eq!(calls, 2);
    }

    const DROPPED: &str = "Connection to github.com closed by remote host.\nfatal: Could not read from remote repository.";

    #[test]
    fn a_dropped_ssh_connection_is_retried_then_succeeds() {
        let mut calls = 0;
        let r = retry_ref_lock_race(&["fetch", "--quiet", "--no-recurse-submodules", "origin"], &[Duration::ZERO; 5], || {
            calls += 1;
            Ok(if calls == 3 { out(0, "") } else { out(128, DROPPED) })
        })
        .unwrap();
        assert!(r.status.success());
        assert_eq!(calls, 3);
    }

    #[test]
    fn a_dropped_ssh_connection_that_persists_is_returned_named() {
        let mut calls = 0;
        let r = retry_ref_lock_race(&["fetch", "origin"], &[Duration::ZERO; 5], || { calls += 1; Ok(out(128, DROPPED)) }).unwrap();
        assert_eq!(calls, 6);
        assert!(String::from_utf8_lossy(&r.stderr).contains("closed by remote host"));
    }

    #[test]
    fn an_ssh_auth_refusal_or_missing_repository_is_not_retried() {
        for stderr in [
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
            "ERROR: Repository not found.\nfatal: Could not read from remote repository.",
            "Host key verification failed.\nfatal: Could not read from remote repository.",
        ] {
            let mut calls = 0;
            retry_ref_lock_race(&["fetch", "origin"], &[Duration::ZERO; 5], || { calls += 1; Ok(out(128, stderr)) }).unwrap();
            assert_eq!(calls, 1, "{stderr}");
        }
    }

    const LOOSE: &str = "error: unable to open loose object 7f98322544372d8940ccc1d7e5b92533d9ce4f4f: Permission denied\nfatal: loose object 7f98322544372d8940ccc1d7e5b92533d9ce4f4f (stored in .git/objects/7f/98) is corrupt";

    #[test]
    fn a_read_that_raced_a_gc_succeeds_on_rerun() {
        let mut calls = 0;
        let r = retry_ref_lock_race(&["status", "--porcelain"], &[Duration::ZERO; 3], || {
            calls += 1;
            Ok(if calls == 1 { out(128, LOOSE) } else { out(0, "") })
        })
        .unwrap();
        assert!(r.status.success());
        assert_eq!(calls, 2);
    }

    #[test]
    fn an_object_read_error_that_persists_surfaces_after_bounded_tries() {
        let mut calls = 0;
        let r = retry_ref_lock_race(&["status"], &[Duration::ZERO; 10], || {
            calls += 1;
            Ok(out(128, LOOSE))
        })
        .unwrap();
        assert!(!r.status.success());
        assert!(String::from_utf8_lossy(&r.stderr).contains("unable to open loose object"));
        assert_eq!(calls, 1 + OBJECT_READ_RETRIES);
    }

    #[test]
    fn a_non_transient_error_or_a_mutating_command_is_not_retried_for_objects() {
        let mut calls = 0;
        retry_ref_lock_race(&["status"], &[Duration::ZERO; 3], || { calls += 1; Ok(out(128, "fatal: not a git repository")) }).unwrap();
        assert_eq!(calls, 1);
        for mutating in ["commit", "checkout", "merge", "reset", "add", "branch"] {
            calls = 0;
            retry_ref_lock_race(&[mutating], &[Duration::ZERO; 3], || { calls += 1; Ok(out(128, LOOSE)) }).unwrap();
            assert_eq!(calls, 1, "{mutating} must not be rerun");
        }
    }

    #[test]
    fn object_read_markers() {
        use tod_sandbox::git_retry::is_transient_object_read_error as t;
        assert!(t(LOOSE));
        assert!(t("error: packfile /w/.git/objects/pack/pack-1.pack cannot be accessed"));
        assert!(t("error: cannot open /w/.git/objects/pack/pack-1.idx: Permission denied"));
        assert!(!t("fatal: Could not open '/w/file.txt': Permission denied"));
        assert!(!t("fatal: not a git repository"));
    }

    #[test]
    fn a_config_read_race_is_retried_for_a_read_only_call_only() {
        const CONFIG: &str = "fatal: unknown error occurred while reading the configuration files";
        let mut calls = 0;
        let got = retry_ref_lock_race(&["rev-parse", "HEAD"], &[Duration::ZERO; 3], || {
            calls += 1;
            Ok(if calls == 1 { out(128, CONFIG) } else { out(0, "") })
        })
        .unwrap();
        assert!(got.status.success());
        assert_eq!(calls, 2);
        calls = 0;
        retry_ref_lock_race(&["commit"], &[Duration::ZERO; 3], || { calls += 1; Ok(out(128, CONFIG)) }).unwrap();
        assert_eq!(calls, 1, "a mutating call is not rerun");
        assert!(!tod_sandbox::git_retry::is_transient_config_read_error("fatal: bad config line 3 in file .git/config"));
    }

    #[test]
    fn worktree_list_in_a_container_survives_two_config_read_races() {
        const CONFIG: &str = "fatal: unknown error occurred while reading the configuration files";
        // The fake git fails twice, then answers.
        let mut calls = 0;
        let got = retry_ref_lock_race(&["worktree", "list", "--porcelain"], &[Duration::ZERO; 5], || {
            calls += 1;
            Ok(if calls <= 2 { out(128, CONFIG) } else { out(0, "worktree /w\n") })
        })
        .unwrap();
        assert!(got.status.success());
        assert_eq!(calls, 3);
        // Writing forms of the same subcommands are never rerun.
        for args in [&["worktree", "add", "p"][..], &["worktree", "remove", "p"][..], &["stash", "push"][..], &["branch", "-D", "b"][..], &["config", "k", "v"][..]] {
            calls = 0;
            retry_ref_lock_race(args, &[Duration::ZERO; 5], || { calls += 1; Ok(out(128, CONFIG)) }).unwrap();
            assert_eq!(calls, 1, "{args:?}");
        }
        // A persistent one is returned, named, after the bounded tries.
        calls = 0;
        let got = retry_ref_lock_race(&["worktree", "list"], &[Duration::ZERO; 5], || { calls += 1; Ok(out(128, CONFIG)) }).unwrap();
        assert!(!got.status.success());
        assert_eq!(calls, 6);
    }

    #[test]
    fn tods_own_git_turns_auto_maintenance_off() {
        let joined = CONTAINER_GIT_CONFIG.join(" ");
        assert!(joined.contains("gc.auto=0") && joined.contains("maintenance.auto=false"));
        assert!(CONTAINER_GIT_CONFIG_ENV.contains("gc.auto") && CONTAINER_GIT_CONFIG_ENV.contains("maintenance.auto"));
    }
}
