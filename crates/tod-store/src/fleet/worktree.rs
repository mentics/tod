//! Git worktree and Treehouse provisioning for agent workspaces.
//!
//! Every function works on a [`Workdir`]: git runs on this machine for a
//! repository here, and inside the dev container (via `docker exec`) for one
//! that lives there. So does Treehouse: in a container it is the `treehouse`
//! on the container's `PATH`, with the container's own configuration.

use crate::fleet::treehouse::{TREEHOUSE_NO_UPDATE_CHECK_ENV, TreehouseInvocation};
use crate::fleet::workdir::{CONTAINER_GIT_CONFIG_ENV, Workdir, strip_verbatim};
use crate::paths::TodPaths;
use crate::settings::{TodSettings, WorktreeBackend};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct TreehouseLease {
    pub lease_id: String,
    pub lease_holder: String,
}

#[derive(Debug, Clone)]
pub struct WorktreeHandle {
    pub path: Workdir,
    pub lease: Option<TreehouseLease>,
    /// What set up only partly (a submodule left off the branch), for the user.
    pub warnings: Vec<String>,
}

/// Returns true when the `treehouse` CLI is on PATH and responds.
pub use crate::fleet::treehouse::treehouse_available;

fn canonical_repo_key(repo: &Path) -> Result<String> {
    let canonical = repo
        .canonicalize()
        .with_context(|| format!("resolve repo path {}", repo.display()))?;
    Ok(canonical.to_string_lossy().into_owned())
}

fn branch_slug(branch: &str) -> String {
    let slug: String = branch
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if slug.is_empty() {
        "default".into()
    } else {
        slug
    }
}

/// Where the worktree for `repo` + `branch` goes on this machine: under the
/// data root, keyed by the repository.
pub fn worktree_dest(data_root: &Path, repo: &Path, branch: &str) -> Result<PathBuf> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let key = canonical_repo_key(repo)?;
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    let hash = format!("{:016x}", hasher.finish());
    Ok(data_root
        .join("worktrees")
        .join(hash)
        .join(branch_slug(branch)))
}

/// Worktrees of a repository inside a dev container live in the repository,
/// under this directory, which is kept out of `git status` through the
/// repository's `info/exclude`. The data root is on this machine, and a
/// directory beside the repository may not outlive the container.
pub const CONTAINER_WORKTREES_DIR: &str = ".worktrees";

/// Where the worktree for `branch` of `repo` goes: see [`worktree_dest`] and
/// [`CONTAINER_WORKTREES_DIR`].
pub fn worktree_dest_for(data_root: &Path, repo: &Workdir, branch: &str) -> Result<Workdir> {
    match repo {
        Workdir::Host(path) => Ok(Workdir::Host(worktree_dest(data_root, path, branch)?)),
        Workdir::Container { .. } | Workdir::Sandbox { .. } => Ok(repo
            .join(CONTAINER_WORKTREES_DIR)
            .join(&branch_slug(branch))),
    }
}

/// Keep [`CONTAINER_WORKTREES_DIR`] out of `repo`'s `git status`.
fn exclude_container_worktrees(repo: &Workdir) -> Result<()> {
    let exclude = repo.git(&["rev-parse", "--git-path", "info/exclude"])?;
    let entry = format!("/{CONTAINER_WORKTREES_DIR}/");
    let script = r#"grep -qxF "$2" "$1" 2>/dev/null || { mkdir -p "$(dirname "$1")" && printf '%s\n' "$2" >> "$1"; }"#;
    let out = repo.output("sh", &["-c", script, "sh", &exclude, &entry])?;
    if !out.status.success() {
        bail!(
            "add {entry} to {exclude}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn run_git(repo: &Workdir, args: &[&str]) -> Result<String> {
    repo.git(args)
}

/// Returns the worktree where `branch` is checked out, if any.
pub(crate) fn worktree_holding_branch(repo: &Workdir, branch: &str) -> Result<Option<Workdir>> {
    let output = run_git(repo, &["worktree", "list", "--porcelain"])?;
    let branch_ref = format!("refs/heads/{branch}");
    let mut current_worktree: Option<Workdir> = None;
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            current_worktree = Some(repo.at(path));
        } else if let Some(b) = line.strip_prefix("branch ") {
            if b == branch_ref {
                return Ok(current_worktree);
            }
        }
    }
    Ok(None)
}

pub fn resolve_default_branch(repo: &Workdir) -> Result<String> {
    if let Ok(name) = run_git(
        repo,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        if let Some(branch) = name.strip_prefix("origin/") {
            if !branch.is_empty() {
                return Ok(branch.to_string());
            }
        }
    }
    for candidate in ["main", "master"] {
        if run_git(repo, &["rev-parse", "--verify", candidate]).is_ok() {
            return Ok(candidate.to_string());
        }
    }
    run_git(repo, &["branch", "--show-current"]).or_else(|_| Ok("main".into()))
}

/// Check `branch` out in `worktree` (see [`switch_to_branch`]). A new one
/// starts from `origin`'s default branch ([`new_branch_base`]), so fetch
/// first ([`fetch_origin`]).
pub fn checkout_branch(worktree: &Workdir, branch: &str) -> Result<()> {
    if branch.is_empty() {
        return Ok(());
    }
    let base = new_branch_base(worktree)?;
    switch_to_branch(worktree, branch, base.as_deref()).map(|_| ())
}

/// The remote a branch of the same name is looked for on.
const REMOTE: &str = "origin";

/// Fetch `origin` in `repo`, so a branch made next starts from the latest
/// of it. A repository without an `origin` has nothing to fetch; one whose
/// fetch fails is an error, rather than a branch made from stale work.
/// Network: never on the UI thread.
pub fn fetch_origin(repo: &Workdir) -> Result<()> {
    // `git remote` also lists a remote only configured (say a global
    // `remote.origin.prune`), which has no URL to fetch from.
    let has_url = run_git(repo, &["config", "--get", &format!("remote.{REMOTE}.url")])
        .is_ok_and(|url| !url.trim().is_empty());
    if !has_url {
        return Ok(());
    }
    // A partial clone's connectivity check can ask the remote for an object
    // by id that a branch moved past meanwhile ("not our ref"); the objects
    // the first try did get are kept, so a second try normally succeeds.
    let fetch = || crate::resume_activity::measure("git fetch --quiet --prune origin", || {
        run_git(repo, &["fetch", "--quiet", "--prune", REMOTE])
    });
    // A transient failure was already retried (with backoff) by `Workdir`, so
    // it is not tried a further two times here.
    fetch()
        .or_else(|first| {
            if crate::fleet::workdir::is_transient_fetch_failure(&format!("{first:#}")) {
                return Err(first);
            }
            // Counted: this second try is a retry too (`crate::git_retries`).
            let second = fetch();
            let (recovered, said) = match &second {
                Ok(_) => (true, String::new()),
                Err(_) => (false, format!("{first:#}")),
            };
            tod_sandbox::git_retry::report(&repo.to_string(), "fetch", tod_sandbox::git_retry::CLASS_OTHER, 1, recovered, &said);
            second.map_err(|_| first)
        })
        .with_context(|| {
            format!("fetch {REMOTE} in {repo}, so the node's new branch starts from the latest")
        })?;
    Ok(())
}

/// Where a new branch starts: `origin`'s default branch (`origin/HEAD`,
/// else `origin/main` or `origin/master`) as of the last fetch. `None` for a
/// repository without one, whose new branches start at HEAD. An error when git
/// could not be asked (its container is stopped, not a repository), which is
/// never "there is none".
pub fn new_branch_base(repo: &Workdir) -> Result<Option<String>> {
    // `for-each-ref` succeeds when nothing matches, so a failure is always a
    // real one. `rev-parse --verify` exits 1 for a missing ref, and so does
    // `docker exec` for a stopped container.
    let refs = format!("refs/remotes/{REMOTE}");
    let (head, main, master) = (format!("{refs}/HEAD"), format!("{refs}/main"), format!("{refs}/master"));
    let listed = run_git(repo, &["for-each-ref", "--format=%(refname) %(symref)", &head, &main, &master])
        .with_context(|| format!("find {REMOTE}'s default branch in {repo}"))?;
    let found: Vec<(&str, &str)> = listed.lines().map(|l| l.split_once(' ').unwrap_or((l, ""))).collect();
    let target = found
        .iter()
        .find(|(name, symref)| *name == head && !symref.trim().is_empty())
        .map(|(_, symref)| symref.trim())
        // Exact names only: a pattern also matches what is below it (`main/x`).
        .or_else(|| [&main, &master].into_iter().find(|b| found.iter().any(|(name, _)| name == b)).map(String::as_str));
    Ok(target.map(|t| t.strip_prefix("refs/remotes/").unwrap_or(t).to_string()))
}

/// What a repository has of `branch`, from one git call.
#[derive(Debug, Default)]
struct BranchState {
    /// Checked out.
    current: bool,
    local: bool,
    /// The local branch has an upstream.
    upstream: bool,
    /// `origin/<branch>` is known, as of the last fetch.
    remote: bool,
}

fn branch_state(repo: &Workdir, branch: &str) -> Result<BranchState> {
    let local = format!("refs/heads/{branch}");
    let remote = format!("refs/remotes/{REMOTE}/{branch}");
    // `%(HEAD)` last: it is a space when not checked out, and output is trimmed.
    let out = run_git(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(upstream)%00%(HEAD)",
            &local,
            &remote,
        ],
    )?;
    let mut state = BranchState::default();
    for line in out.lines() {
        let mut fields = line.split('\0');
        let (name, upstream, head) = (
            fields.next().unwrap_or_default(),
            fields.next().unwrap_or_default(),
            fields.next().unwrap_or_default(),
        );
        if name == local {
            state.local = true;
            state.upstream = !upstream.is_empty();
            state.current = head.trim() == "*";
        } else if name == remote {
            state.remote = true;
        }
    }
    Ok(state)
}

/// Check `branch` out in `repo`. One that does not exist yet is created from
/// `origin/<branch>` when there is one (work pushed before, a pull request),
/// else from `base` (not tracking it), else at HEAD. A branch with no
/// upstream is linked to `origin/<branch>`, so `git pull` and `git push`
/// work. Nothing is fetched here: this goes by what the last fetch saw.
/// Returns whether the branch was created at HEAD.
fn switch_to_branch(repo: &Workdir, branch: &str, base: Option<&str>) -> Result<bool> {
    let state = branch_state(repo, branch)?;
    let tracking = format!("{REMOTE}/{branch}");
    if !state.local {
        if state.remote {
            run_git(repo, &["switch", "--no-track", "-c", branch, &tracking])?;
            set_upstream(repo, branch)?;
            return Ok(false);
        }
        if let Some(base) = base {
            run_git(repo, &["switch", "--no-track", "-c", branch, base])?;
            return Ok(false);
        }
        run_git(repo, &["switch", "-c", branch])?;
        return Ok(true);
    }
    if !state.current {
        run_git(repo, &["switch", branch])?;
    }
    if state.remote && !state.upstream {
        set_upstream(repo, branch)?;
    }
    Ok(false)
}

/// Make `origin/<branch>` the upstream of `branch` by writing the config git
/// would. `git switch --track` and `git branch --set-upstream-to` refuse when
/// `origin`'s fetch refspec does not cover the branch (a submodule cloned
/// with only its default branch, whose `origin/<branch>` was fetched by an
/// explicit refspec): "starting point ... is not a branch". Such a refspec
/// gets the branch added, so `@{u}` resolves and later fetches update it.
fn set_upstream(repo: &Workdir, branch: &str) -> Result<()> {
    let key = format!("remote.{REMOTE}.fetch");
    let specs = run_git(repo, &["config", "--get-all", &key]).unwrap_or_default();
    let covered = specs.lines().any(|spec| {
        let spec = spec.trim().trim_start_matches('+');
        spec.starts_with("refs/heads/*:") || spec.starts_with(&format!("refs/heads/{branch}:"))
    });
    if !covered {
        let spec = format!("+refs/heads/{branch}:refs/remotes/{REMOTE}/{branch}");
        run_git(repo, &["config", "--add", &key, &spec])?;
    }
    run_git(repo, &["config", &format!("branch.{branch}.remote"), REMOTE])?;
    run_git(repo, &["config", &format!("branch.{branch}.merge"), &format!("refs/heads/{branch}")])?;
    Ok(())
}

/// Initialized submodules of `repo`, recursively, parents before children.
/// Empty for a repository without submodules.
pub fn submodule_dirs(repo: &Workdir) -> Result<Vec<Workdir>> {
    Ok(submodule_paths(repo)?
        .iter()
        .map(|rel| repo.join(rel))
        .collect())
}

/// [`submodule_dirs`], as paths relative to `repo` (`lib/a`, `lib/a/b`).
pub fn submodule_paths(repo: &Workdir) -> Result<Vec<String>> {
    Ok(submodule_states(repo)?
        .into_iter()
        .filter(|(_, initialized)| *initialized)
        .map(|(path, _)| path)
        .collect())
}

/// How long a sandbox may take to list the submodules: a few quick commands,
/// so a longer wait means the relay is stuck, not that it is working.
const SUBMODULE_LIST_LIMIT: Duration = Duration::from_secs(30);

/// Every submodule `repo` declares, recursively into the initialized ones
/// (parents before children), as its path relative to `repo` and whether it
/// is initialized, i.e. has a checkout of its own.
///
/// Reads `.gitmodules` and looks for each checkout's `.git`, rather than
/// asking `git submodule status --recursive`, which also describes and
/// status-checks every submodule and took over a minute on a large
/// repository in a cloud sandbox (the relay dropped the connection first).
/// This is one `git config` and one directory check per level, and every run
/// start and commit asks.
fn submodule_states(repo: &Workdir) -> Result<Vec<(String, bool)>> {
    let out = repo
        .git_output_within(
            SUBMODULE_LIST_LIMIT,
            &["config", "-f", ".gitmodules", "--get-regexp", r"^submodule\..*\.path$"],
        )
        .map_err(|err| err.context(format!("spawn git in {repo}")))?;
    // Exit 1 is no match, or no `.gitmodules`: not a failure.
    if !out.status.success() && out.status.code() != Some(1) {
        bail!(
            "git -C {repo} config -f .gitmodules failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let declared: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, path)| path.trim().to_string()))
        .filter(|path| !path.is_empty())
        .collect();
    if declared.is_empty() {
        return Ok(Vec::new());
    }
    let present = checkouts_present(repo, &declared)?;
    let mut states = Vec::new();
    for (path, initialized) in declared.into_iter().zip(present) {
        states.push((path.clone(), initialized));
        if initialized {
            let nested = submodule_states(&repo.join(&path))?;
            states.extend(nested.into_iter().map(|(rel, init)| (format!("{path}/{rel}"), init)));
        }
    }
    Ok(states)
}

/// For each of `paths` (relative to `repo`), whether it holds a checkout
/// (has a `.git`). One call for a container or sandbox.
fn checkouts_present(repo: &Workdir, paths: &[String]) -> Result<Vec<bool>> {
    if let Workdir::Host(root) = repo {
        return Ok(paths.iter().map(|p| root.join(p).join(".git").exists()).collect());
    }
    let mut args = vec!["-c", r#"for p in "$@"; do if [ -e "$p/.git" ]; then echo 1; else echo 0; fi; done"#, "sh"];
    args.extend(paths.iter().map(String::as_str));
    let out = repo.output_within(SUBMODULE_LIST_LIMIT, "sh", &args)?;
    if !out.status.success() {
        bail!("check the submodules in {repo}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let found: Vec<bool> = String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim() == "1").collect();
    if found.len() != paths.len() {
        bail!("check the submodules in {repo}: expected {} answers, got {}", paths.len(), found.len());
    }
    Ok(found)
}

/// The branch checked out in `repo`, or `None` on a detached HEAD.
pub fn current_branch(repo: &Workdir) -> Option<String> {
    run_git(repo, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty())
}

fn branch_exists(repo: &Workdir, branch: &str) -> bool {
    run_git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

/// Where a branch this app created in a submodule started, kept in the
/// submodule's own config so [`prune_submodule_branches`] can tell a branch
/// that was never used. `git branch -m` / `-D` carry and drop it with the branch.
fn start_key(branch: &str) -> String {
    format!("branch.{branch}.todstart")
}

/// Initialize the submodules of `worktree` that are not yet, recursively.
/// Leaves initialized ones as they are, so a worktree in use keeps its
/// submodules' branches.
pub fn init_submodules(worktree: &Workdir) -> Result<()> {
    if !has_gitmodules(worktree) {
        return Ok(());
    }
    // Repeat per level: a submodule's own submodules only show once it is.
    for _ in 0..8 {
        let states = submodule_states(worktree)?;
        let initialized: Vec<&str> =
            states.iter().filter(|(_, init)| *init).map(|(path, _)| path.as_str()).collect();
        let missing: Vec<&str> =
            states.iter().filter(|(_, init)| !*init).map(|(path, _)| path.as_str()).collect();
        if missing.is_empty() {
            return Ok(());
        }
        for path in missing {
            // A nested submodule is set up from inside its parent.
            let parent = initialized
                .iter()
                .filter(|parent| path.starts_with(&format!("{parent}/")))
                .max_by_key(|parent| parent.len());
            let (dir, rel) = match parent {
                Some(parent) => (worktree.join(parent), &path[parent.len() + 1..]),
                None => (worktree.clone(), path),
            };
            retry_after_pruning_stale_worktree(&dir, || {
                run_git(&dir, &["submodule", "update", "--init", "--", rel])
            })
            .with_context(|| format!("set up submodule {path} in {worktree}"))?;
        }
    }
    Ok(())
}

/// What [`branch_submodules_quickly`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum QuickBranch {
    /// Every submodule is on the branch.
    Done,
    /// Not applicable or not completed, and why; the step-by-step way
    /// ([`init_submodules`] then [`branch_submodules`], idempotent, so they
    /// finish what this began) must run, and the reason is to be reported.
    Declined(String),
    /// A submodule already has the branch (here or on `origin`): the designed
    /// case for the step-by-step way, which then runs. Not a problem.
    Careful(String),
}

/// [`branch_submodules`] for the common case in a cloud sandbox, in one call
/// instead of about fifteen (each is a round trip), the submodules side by
/// side: every submodule is initialized and none has `branch` yet, locally or
/// on `origin`, so each gets it created at the commit it is on.
///
/// It reads `.gitmodules` and the directories, never the superproject's index,
/// so it can run while the superproject's own checkout does.
pub fn branch_submodules_quickly(worktree: &Workdir, branch: &str) -> Result<QuickBranch> {
    if branch.is_empty() {
        return Ok(QuickBranch::Declined("no branch to create".into()));
    }
    if !matches!(worktree, Workdir::Sandbox { .. }) {
        return Ok(QuickBranch::Declined("not a cloud sandbox".into()));
    }
    let key = start_key(branch);
    let out = worktree.output_within(
        SUBMODULE_LIST_LIMIT.max(std::time::Duration::from_secs(60)),
        "sh",
        &["-c", &quick_branch_script(), "sh", branch, &key],
    )?;
    if out.status.code() == Some(FETCH_FAILED_EXIT) {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    if out.status.success() {
        return Ok(QuickBranch::Done);
    }
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.code() == Some(CAREFUL_EXIT) {
        return Ok(QuickBranch::Careful(said.trim().to_string()));
    }
    Ok(QuickBranch::Declined(format!("exit {:?}: {}", out.status.code(), said.trim())))
}

/// Exit status of [`quick_branch_script`] when a submodule's fetch of the
/// branch failed (not "origin has no such branch").
const FETCH_FAILED_EXIT: i32 = 9;

/// Exit status of [`quick_branch_script`] when the careful path must run.
const CAREFUL_EXIT: i32 = 7;

/// The shell script behind [`branch_submodules_quickly`]: `$1` the branch,
/// `$2` the key that records where it started. Each submodule, side by side,
/// first asks its `origin` for the branch as of now (a golden's checkout is
/// days old, and a branch pushed since, a pull request's, must not be missed);
/// the branch missing there is fine, any other failure exits
/// [`FETCH_FAILED_EXIT`]. A submodule that has the branch, locally or on
/// `origin`, exits 7: the careful path must run.
fn quick_branch_script() -> String {
    format!(
        r#"export BR="$1" KEY="$2" LC_ALL=C
{FETCH_RETRY}
walk() {{
  [ -f "$1/.gitmodules" ] || return 0
  for p in $(git config -f "$1/.gitmodules" --get-regexp '^submodule\..*\.path$' | awk '{{print $2}}'); do
    if [ -e "$1/$p/.git" ]; then echo "$1/$p"; walk "$1/$p"; else echo "UNINIT $1/$p"; fi
  done
}}
paths=$(walk .) || exit 1
case "$paths" in *UNINIT*) echo "a submodule is not set up: $paths"; exit 7;; esac
pids=""
for sp in $paths; do
  (
    cd "$sp" || exit 1
    if git config --get remote.{REMOTE}.url >/dev/null; then
      if ! tod_fetch_retry git fetch --quiet --no-recurse-submodules {REMOTE} "+refs/heads/$BR:refs/remotes/{REMOTE}/$BR"; then
        case "$out" in
          *"couldn't find remote ref"*)
            if git show-ref --verify --quiet "refs/remotes/{REMOTE}/$BR"; then git update-ref -d "refs/remotes/{REMOTE}/$BR"; fi ;;
          *) echo "fetch {REMOTE} $BR in submodule ${{sp#./}} failed: $out" >&2; exit {FETCH_FAILED_EXIT} ;;
        esac
      fi
    fi
    if git show-ref --verify --quiet "refs/heads/$BR"; then
      # A fork of the golden carries the branch locally (a golden's checkout
      # is of a node that had it): what the careful path does, in one call.
      # Behind origin's: moved to it; ahead of it: left (unpushed work);
      # diverged: the careful path says so.
      if git show-ref --verify --quiet "refs/remotes/{REMOTE}/$BR"; then
        l=$(git rev-parse "refs/heads/$BR"); r=$(git rev-parse "refs/remotes/{REMOTE}/$BR")
        if [ "$l" != "$r" ]; then
          if git merge-base --is-ancestor "$l" "$r"; then
            if [ "$(git symbolic-ref -q --short HEAD)" = "$BR" ]; then git merge --ff-only -q "refs/remotes/{REMOTE}/$BR" || exit 7
            else git branch -f "$BR" "refs/remotes/{REMOTE}/$BR" || exit 7; fi
          elif ! git merge-base --is-ancestor "$r" "$l"; then
            echo "$sp has $BR diverged from {REMOTE}/$BR"; exit 7
          fi
        fi
      fi
      [ "$(git symbolic-ref -q --short HEAD)" = "$BR" ] || git switch -q "$BR" || exit 7
      exit 0
    fi
    if git show-ref --verify --quiet "refs/remotes/{REMOTE}/$BR"; then
      echo "$sp has the branch on {REMOTE}"; exit 7
    fi
    git switch -q -c "$BR" && git config "$KEY" "$(git rev-parse HEAD)"
  ) &
  pids="$pids $!"
done
rc=0 fetch="" careful=""
for pid in $pids; do
  wait "$pid"; s=$?
  [ "$s" -eq {FETCH_FAILED_EXIT} ] && fetch=1
  [ "$s" -eq {CAREFUL_EXIT} ] && careful=1
  [ "$s" -ne 0 ] && [ "$s" -ne {CAREFUL_EXIT} ] && rc=1
done
[ -n "$fetch" ] && exit {FETCH_FAILED_EXIT}
[ "$rc" -ne 0 ] && exit 1
[ -n "$careful" ] && exit {CAREFUL_EXIT}
exit 0"#,
        FETCH_RETRY = tod_sandbox::git_retry::FETCH_RETRY_SH
    )
}

/// Makes `dir` know what `origin` has of `branch` NOW, and brings a local
/// `branch` up to it. A checkout can be days old (a fork of a golden
/// sandbox), and its branch may have been pushed since: made from the pinned
/// commit instead, it would lack that work, and a later push could clobber it.
/// `origin` not having the branch is fine; any other failed fetch is an error,
/// as is a local branch that has diverged from `origin`'s. A local branch
/// behind `origin`'s is fast-forwarded to it. Network: never on the UI thread.
pub fn sync_branch_with_origin(dir: &Workdir, branch: &str) -> Result<()> {
    let has_url = run_git(dir, &["config", "--get", &format!("remote.{REMOTE}.url")])
        .is_ok_and(|url| !url.trim().is_empty());
    if !has_url {
        return Ok(());
    }
    let tracking = format!("{REMOTE}/{branch}");
    let tracking_ref = format!("refs/remotes/{tracking}");
    let refspec = format!("+refs/heads/{branch}:{tracking_ref}");
    let out = dir
        .git_output(&["fetch", "--quiet", "--no-recurse-submodules", REMOTE, &refspec])
        .with_context(|| format!("spawn git fetch in {dir}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.to_lowercase().contains("couldn't find remote ref") {
            // `origin` has no such branch (any more): a stale record of one
            // must not make the branch start from it.
            if run_git(dir, &["rev-parse", "--verify", "-q", &tracking_ref]).is_ok() {
                run_git(dir, &["update-ref", "-d", &tracking_ref])?;
            }
            return Ok(());
        }
        bail!(
            "fetch {REMOTE} {branch} in submodule {dir} failed, so its branch is not made from stale work: {}",
            stderr.trim()
        );
    }
    let local_ref = format!("refs/heads/{branch}");
    if run_git(dir, &["rev-parse", "--verify", "-q", &local_ref]).is_err() {
        return Ok(());
    }
    let heads = run_git(dir, &["rev-parse", &local_ref, &tracking_ref])?;
    let mut heads = heads.lines();
    let (local, remote) = (heads.next().unwrap_or_default(), heads.next().unwrap_or_default());
    if local == remote {
        return Ok(());
    }
    let is_ancestor = |a: &str, b: &str| -> Result<bool> {
        Ok(dir.git_output(&["merge-base", "--is-ancestor", a, b])?.status.success())
    };
    if is_ancestor(local, remote)? {
        if current_branch(dir).as_deref() == Some(branch) {
            run_git(dir, &["merge", "--ff-only", "-q", &tracking])?;
        } else {
            run_git(dir, &["branch", "-f", branch, &tracking])?;
        }
        return Ok(());
    }
    if is_ancestor(remote, local)? {
        return Ok(()); // ahead of origin: unpushed work stays
    }
    bail!(
        "branch {branch} in {dir} is at {local} but {tracking} is at {remote}, and neither holds the other: \
         it has diverged, so tod will not move it; reconcile them there"
    )
}

/// [`branch_submodules`] for a checkout that may be older than `origin`
/// (a new or replaced sandbox, a new worktree): each submodule first learns
/// what `origin` has of `branch` now ([`sync_branch_with_origin`], side by
/// side) so a branch pushed meanwhile is tracked instead of remade at the
/// pinned commit. Fails, naming the submodule, rather than branch from
/// stale work.
pub fn branch_submodules_from_origin(worktree: &Workdir, branch: &str) -> Result<Vec<String>> {
    branch_submodules_inner(worktree, branch, true)
}

/// Check `branch` out in every initialized submodule of `worktree` (see
/// [`switch_to_branch`]: from `origin/<branch>` if the submodule has one, else
/// at the commit the superproject pins), so an agent's commits inside a submodule land on a
/// branch rather than a detached HEAD. Idempotent. Returns one warning per
/// submodule it could not switch.
pub fn branch_submodules(worktree: &Workdir, branch: &str) -> Result<Vec<String>> {
    branch_submodules_inner(worktree, branch, false)
}

fn branch_submodules_inner(worktree: &Workdir, branch: &str, refresh: bool) -> Result<Vec<String>> {
    if branch.is_empty() {
        return Ok(Vec::new());
    }
    // Each submodule is its own repository, and in a sandbox every git call
    // is a round trip, so they are switched side by side, not one after
    // another (the warnings stay in the submodules' order).
    let dirs = submodule_dirs(worktree)?;
    // A thread-local does not reach spawned threads: each re-enters it.
    let retry_node = crate::fleet::workdir::current_retry_node();
    let errors: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = dirs
            .iter()
            .map(|dir| {
                let retry_node = retry_node.clone();
                scope.spawn(move || {
                    let _retries = tod_sandbox::git_retry::scope_node(retry_node);
                    repair_submodule_worktree(dir)?;
                    if refresh {
                        sync_branch_with_origin(dir, branch)?;
                    }
                    Ok::<_, anyhow::Error>(())
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().unwrap_or_else(|_| Err(anyhow!("preparing a submodule panicked"))).err())
            .map(|e| format!("{e:#}"))
            .collect()
    });
    anyhow::ensure!(errors.is_empty(), "{}", errors.join("; "));
    let results: Vec<Result<()>> = std::thread::scope(|scope| {
        let handles: Vec<_> = dirs
            .iter()
            .map(|dir| {
                let retry_node = retry_node.clone();
                scope.spawn(move || {
                    let _retries = tod_sandbox::git_retry::scope_node(retry_node);
                    switch_to_branch(dir, branch, None).and_then(|created_at_head| {
                        if created_at_head {
                            let head = run_git(dir, &["rev-parse", "HEAD"])?;
                            run_git(dir, &["config", &start_key(branch), &head])?;
                        }
                        Ok(())
                    })
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|_| Err(anyhow!("switching a submodule panicked"))))
            .collect()
    });
    let mut warnings = Vec::new();
    for (dir, switched) in dirs.iter().zip(results) {
        if let Err(err) = switched {
            warnings.push(format!("Submodule {dir} is not on \"{branch}\": {err:#}"));
        }
    }
    Ok(warnings)
}

/// A pooled submodule can be a linked worktree of an absorbed Git repository.
/// With worktree-specific config enabled, Git can inherit the main checkout's
/// relative core.worktree and resolve it from the linked worktree's Git dir.
/// When that points into the metadata, bind just this worktree to its checkout.
pub(super) fn repair_submodule_worktree(dir: &Workdir) -> Result<bool> {
    let paths = run_git(
        dir,
        &["rev-parse", "--path-format=absolute", "--show-toplevel", "--git-dir", "--git-common-dir"],
    )?;
    let mut paths = paths.lines();
    let (Some(top), Some(git_dir), Some(common)) = (paths.next(), paths.next(), paths.next()) else {
        bail!("could not identify the Git worktree in {dir}");
    };
    if top != common && top != git_dir {
        return Ok(false);
    }
    // Without this extension --worktree writes the shared config instead.
    let worktree_config = run_git(dir, &["config", "--type=bool", "--get", "extensions.worktreeConfig"]);
    anyhow::ensure!(
        git_dir != common && worktree_config.as_deref().ok() == Some("true"),
        "{dir} uses its Git metadata directory as its working tree ({top})",
    );
    let checkout = run_git(dir, &["--work-tree=.", "rev-parse", "--show-toplevel"])?;
    run_git(dir, &["config", "--worktree", "--replace-all", "core.worktree", &checkout])?;
    let repaired = run_git(dir, &["rev-parse", "--show-toplevel"])?;
    anyhow::ensure!(repaired == checkout, "Git in {dir} still uses {repaired} as its working tree");
    Ok(true)
}

/// Puts the repository `worktree` itself (not its submodules) on the node's
/// `branch`, as every launch and every environment setup or reset must: the
/// supervisor pushes only the node's own branch, and refuses a checkout that
/// sits on a default branch. A checkout already on `branch` is untouched. Any
/// other (a default branch, another branch, a detached HEAD) is switched: to
/// the branch when it exists here or on `origin`, else a new one from
/// `origin`'s default branch, so `origin` is fetched first when the branch has
/// to be made. Uncommitted work that the switch would overwrite is git's
/// refusal, returned as the error naming the branch and where it was.
/// Network (only when the branch is new): never on the UI thread.
pub fn ensure_on_branch(worktree: &Workdir, branch: &str) -> Result<()> {
    if branch.is_empty() {
        return Ok(());
    }
    let was = current_branch(worktree);
    if was.as_deref() == Some(branch) {
        return Ok(());
    }
    if !branch_exists(worktree, branch) {
        fetch_origin(worktree)?;
    }
    checkout_branch(worktree, branch).with_context(|| {
        format!(
            "put {worktree} on the node's branch {branch} (it is on {})",
            was.as_deref().unwrap_or("a detached HEAD")
        )
    })
}

/// Whether Treehouse still holds a lease on a tree for the node that recorded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseState {
    Held,
    /// No longer this node's, with what Treehouse's own state says instead.
    Lost(String),
    /// Treehouse's state could not be found, so nothing can be said (a stub
    /// Treehouse, or a layout this does not know).
    Unknown,
}

/// Reads Treehouse's own lease state for the tree `tree` (a pool slot,
/// `<pool>/<n>/<repo>`; the pool's `treehouse-state.json` sits beside the
/// slots) and compares it with the lease `lease_id` the node recorded: a tree
/// that is not leased, leased under another id, or not in the pool at all is
/// [`LeaseState::Lost`]. `treehouse status` is not asked: it walks every
/// worktree and runs for minutes on a full pool. An unreadable state file is
/// an error, never a guess. Runs a process for a container: not on the UI
/// thread.
pub fn lease_state(tree: &Workdir, lease_id: &str) -> Result<LeaseState> {
    let storage = tree.storage();
    let root = match pool_root_entry(tree)? {
        PoolRoot::Unknown => return Ok(LeaseState::Unknown),
        PoolRoot::NotInPool => return Ok(LeaseState::Lost(format!("{storage} is not in Treehouse's pool any more"))),
        PoolRoot::Entry(entry) => entry,
    };
    Ok(match root {
        e if e.get("leased").and_then(|l| l.as_bool()) != Some(true) => {
            LeaseState::Lost(format!("Treehouse has {storage} back in the pool (not leased)"))
        }
        e => match e.get("lease_id").and_then(|l| l.as_str()) {
            Some(id) if id == lease_id => LeaseState::Held,
            other => LeaseState::Lost(format!(
                "Treehouse leased {storage} under {} ({}), not {lease_id}",
                other.unwrap_or("no id"),
                e.get("lease_holder").and_then(|h| h.as_str()).unwrap_or("no holder")
            )),
        },
    })
}

/// What Treehouse's pool state says about one tree.
enum PoolRoot {
    /// No state file to read (a stub Treehouse, or a layout this does not know).
    Unknown,
    /// The state has no root entry for the tree.
    NotInPool,
    Entry(serde_json::Value),
}

/// The pool state's root entry for `tree` (see [`lease_state`] for how it is
/// read and why an unreadable file is an error).
fn pool_root_entry(tree: &Workdir) -> Result<PoolRoot> {
    let storage = tree.storage();
    let Some(pool) = Path::new(&storage).parent().and_then(Path::parent) else {
        return Ok(PoolRoot::Unknown);
    };
    let state_path = format!("{}/treehouse-state.json", pool.display());
    // Existence is tested explicitly, with an exit code of its own, never read
    // out of stderr: "not found" also means a missing container or a missing
    // `cat`, which must stay errors.
    const ABSENT: i32 = 3;
    let output = tree.output(
        "sh",
        &["-c", "if [ -e \"$1\" ]; then exec cat \"$1\"; else exit 3; fi", "sh", &state_path],
    )?;
    if output.status.code() == Some(ABSENT) {
        return Ok(PoolRoot::Unknown);
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("read Treehouse's state {state_path} in {tree} ({}): {}", output.status, stderr.trim());
    }
    let state: serde_json::Value = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("Treehouse's state {state_path} is not valid JSON"))?;
    let entries = state.get("worktrees").and_then(|w| w.as_array()).with_context(|| format!("Treehouse's state {state_path} has no worktrees list"))?;
    Ok(entries
        .iter()
        .find(|e| {
            e.get("path").and_then(|p| p.as_str()) == Some(storage.as_str()) && e.get("kind").and_then(|k| k.as_str()).is_none_or(|k| k == "root")
        })
        .map_or(PoolRoot::NotInPool, |e| PoolRoot::Entry(e.clone())))
}

/// The lease Treehouse holds on `tree` for `holder`, when it is leased under
/// that holder's name (a lease no row of tod records is an orphan: see
/// [`ensure_worktree`]). `None` when it is leased to someone else, not leased,
/// or not a pool tree.
pub(crate) fn lease_held_by(tree: &Workdir, holder: &str) -> Result<Option<TreehouseLease>> {
    let PoolRoot::Entry(entry) = pool_root_entry(tree)? else { return Ok(None) };
    if entry.get("leased").and_then(|l| l.as_bool()) != Some(true) {
        return Ok(None);
    }
    let (Some(id), Some(by)) = (
        entry.get("lease_id").and_then(|l| l.as_str()),
        entry.get("lease_holder").and_then(|h| h.as_str()),
    ) else {
        return Ok(None);
    };
    Ok((by == holder).then(|| TreehouseLease { lease_id: id.to_string(), lease_holder: by.to_string() }))
}

/// Re-attaches a detached HEAD in `worktree` to the node's `branch`, when
/// that loses nothing (gap 170), so a push has a branch to push. Does nothing
/// on a checkout that is on a branch. Safe cases: HEAD is the branch's tip; HEAD
/// is behind the tip (every commit of it is on the branch); HEAD is ahead of the
/// tip and no other branch, local or remote, holds it (commits made while
/// detached: the branch is moved forward to them, a fast-forward). Anything
/// else is an error naming why, never a switch: HEAD on `origin/main` is the
/// mark of a Treehouse tree that went back to the pool, and moving the branch
/// onto it (or off it) would hide that.
pub fn reattach_detached_head(worktree: &Workdir, branch: &str) -> Result<()> {
    if branch.is_empty() || current_branch(worktree).is_some() {
        return Ok(());
    }
    let head = run_git(worktree, &["rev-parse", "HEAD"])?;
    let short = |sha: &str| sha.chars().take(9).collect::<String>();
    if !branch_exists(worktree, branch) {
        bail!(
            "its checkout is on a detached HEAD ({}), and the branch {branch} does not exist in it, so there is no branch to push",
            short(&head)
        );
    }
    let tip = run_git(worktree, &["rev-parse", &format!("refs/heads/{branch}^{{commit}}")])?;
    let is_ancestor = |older: &str, newer: &str| -> bool {
        worktree.git_output(&["merge-base", "--is-ancestor", older, newer]).is_ok_and(|o| o.status.success())
    };
    if head == tip || is_ancestor(&head, &tip) {
        return checkout_branch(worktree, branch)
            .with_context(|| format!("re-attach the detached HEAD ({}) to {branch}", short(&head)));
    }
    if is_ancestor(&tip, &head) {
        let own = [format!("refs/heads/{branch}"), format!("refs/remotes/{REMOTE}/{branch}")];
        // Full names, compared exactly: a short name would let local `main`
        // pass for `task/main`.
        let holders = run_git(worktree, &["for-each-ref", "--contains", &head, "--format=%(refname)"])?;
        let others: Vec<&str> = holders
            .lines()
            .map(str::trim)
            .filter(|r| !r.is_empty() && !own.iter().any(|o| o == r))
            .collect();
        if others.is_empty() {
            run_git(worktree, &["checkout", "-q", "-B", branch, &head])
                .with_context(|| format!("move {branch} forward to the detached HEAD ({}) and check it out", short(&head)))?;
            return Ok(());
        }
        bail!(
            "its checkout is on a detached HEAD ({}) that descends from {branch} ({}) but is also on {}, so it is not the node's work and {branch} is not moved onto it (the Treehouse worktree was probably given back to the pool)",
            short(&head),
            short(&tip),
            others.iter().map(|r| r.trim_start_matches("refs/heads/").trim_start_matches("refs/remotes/")).collect::<Vec<_>>().join(", ")
        );
    }
    bail!(
        "its checkout is on a detached HEAD ({}) that is neither {branch} ({}) nor a descendant or ancestor of it, so there is no branch to push",
        short(&head),
        short(&tip)
    )
}

/// Gap 199: a node's worktree on a detached HEAD **with uncommitted changes**
/// (a pool repair or a Treehouse take-back left it on origin's head while the
/// node's files stayed) is put back on the node's `branch` without losing any
/// of them. Does nothing on a branch, on a clean tree (see
/// [`reattach_detached_head`]), when the branch is not in the repository, or
/// when another worktree holds it. Otherwise:
///
/// 1. The work (tracked, staged and untracked files; not ignored ones) is saved
///    first as a commit under `refs/tod/rescue/<branch>/<time>`, made with a
///    temporary index, so nothing below can lose it.
/// 2. If the files are closer to the branch's tip than to HEAD (fewer paths
///    differ), they are the branch's work and HEAD only names the wrong
///    commit: HEAD is pointed at the branch and the index rebuilt (a mixed
///    reset touches no file), so `status` shows only what is truly uncommitted.
/// 3. Otherwise the work was made on HEAD: `git switch` carries it when it
///    applies. When it does not, an error names the files, the rescue ref and
///    the choices; nothing was changed.
///
/// Returns what was done, for the node's Activity.
pub fn reattach_dirty_detached_head(worktree: &Workdir, branch: &str) -> Result<Option<String>> {
    if branch.is_empty() || current_branch(worktree).is_some() || !branch_exists(worktree, branch) {
        return Ok(None);
    }
    let status = run_git(worktree, &["status", "--porcelain", "--ignore-submodules=all"])?;
    let files: Vec<String> =
        status
            .lines()
            .map(str::trim_start)
            .filter(|l| !l.is_empty())
            .map(|l| l.split_once(' ').map_or(l, |(_, path)| path.trim_start()).to_string())
            .collect();
    if files.is_empty() {
        return Ok(None);
    }
    // Another worktree on the branch is a duplicate lease (gap 180), settled by its own rule.
    if let Some(other) = worktree_holding_branch(worktree, branch)?
        && !other.same_location(worktree)
    {
        return Ok(None);
    }
    let head = run_git(worktree, &["rev-parse", "HEAD"])?;
    let short = |sha: &str| sha.chars().take(9).collect::<String>();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let rescue_ref = format!("refs/tod/rescue/{branch}/{stamp}");
    let out = run_rescue_work(worktree, &rescue_ref, branch, RESCUE_LOCK_ATTEMPTS, RESCUE_LOCK_BACKOFF)?;
    if !out.status.success() {
        bail!(
            "its checkout is on a detached HEAD ({}) with {} uncommitted file(s) and their copy could not be saved, so nothing was moved: {}{}",
            short(&head),
            files.len(),
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let rescue = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let differing = |base: &str| -> Result<usize> {
        Ok(run_git(worktree, &["diff-tree", "-r", "--name-only", base, &rescue])?.lines().filter(|l| !l.is_empty()).count())
    };
    let from_head = differing("HEAD")?;
    let from_tip = differing(&format!("refs/heads/{branch}"))?;
    if from_tip < from_head {
        run_git(worktree, &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])
            .with_context(|| format!("point the detached HEAD ({}) at {branch}", short(&head)))?;
        run_git(worktree, &["reset", "-q"]).with_context(|| format!("rebuild the index on {branch}"))?;
        return Ok(Some(format!(
            "{worktree}: on a detached HEAD ({}) with {} uncommitted file(s) that match {branch} ({from_tip} path(s) differ) better than {} ({from_head}); it is back on {branch} with every file as it was. A copy of the work is {rescue_ref}",
            short(&head),
            files.len(),
            short(&head),
        )));
    }
    let switched = worktree.git_output(&["switch", "-q", branch])?;
    if switched.status.success() {
        return Ok(Some(format!(
            "{worktree}: on a detached HEAD ({}) with {} uncommitted file(s); `git switch {branch}` carried them over. A copy of the work is {rescue_ref}",
            short(&head),
            files.len(),
        )));
    }
    let shown: Vec<&str> = files.iter().map(String::as_str).take(12).collect();
    bail!(
        "its checkout is on a detached HEAD ({}) with {} uncommitted file(s) that were made on it, not on {branch}, and they do not apply there ({}): {}{}. Nothing was changed, and a copy of the work is {rescue_ref}. Commit them, discard them, or open a shell in the worktree (the Files impact dialog offers Commit, Discard and Shell), then resume",
        short(&head),
        files.len(),
        String::from_utf8_lossy(&switched.stderr).trim().lines().next().unwrap_or(""),
        shown.join(", "),
        if files.len() > shown.len() { ", ..." } else { "" }
    )
}

/// How often the rescue copy is tried when a lock file git needs is held by
/// another git process, and the first wait (doubled each time): the other
/// process is short-lived (gap 209).
const RESCUE_LOCK_ATTEMPTS: u32 = 6;
const RESCUE_LOCK_BACKOFF: Duration = Duration::from_millis(250);

/// Runs [`RESCUE_WORK_SH`], again after a wait while it failed on a lock file
/// that exists ("Unable to create '...lock': File exists"). Any other failure,
/// and a lock still held after `attempts`, is returned as it is.
fn run_rescue_work(
    worktree: &Workdir,
    rescue_ref: &str,
    branch: &str,
    attempts: u32,
    backoff: Duration,
) -> Result<std::process::Output> {
    let mut wait = backoff;
    let mut out = worktree.output("sh", &["-c", RESCUE_WORK_SH, "sh", rescue_ref, branch])?;
    for _ in 1..attempts {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.status.success() || !(stderr.contains(".lock") && stderr.contains("File exists")) {
            break;
        }
        std::thread::sleep(wait);
        wait *= 2;
        out = worktree.output("sh", &["-c", RESCUE_WORK_SH, "sh", rescue_ref, branch])?;
    }
    Ok(out)
}

/// Saves the working tree (tracked and untracked, not ignored files) as a
/// commit on top of HEAD under ref `$1`, through a temporary index, so HEAD, the
/// real index and every file stay as they are. Prints the commit.
const RESCUE_WORK_SH: &str = r#"set -eu
idx="$(git -c safe.directory='*' rev-parse --git-dir)/tod-rescue-index"
rm -f "$idx"
export GIT_INDEX_FILE="$idx"
trap 'rm -f "$idx"' EXIT
git -c safe.directory='*' read-tree HEAD
git -c safe.directory='*' add -A
tree=$(git -c safe.directory='*' write-tree)
commit=$(git -c safe.directory='*' -c user.name=tod -c user.email=tod@localhost commit-tree "$tree" -p HEAD -m "tod: uncommitted work saved before moving a detached HEAD onto $2")
git -c safe.directory='*' update-ref "$1" "$commit"
printf '%s' "$commit"
"#;

/// Undo [`branch_submodules`] where it was not needed: a submodule still on
/// the `branch` this app created, at the commit it started from, with nothing
/// uncommitted, goes back to a detached HEAD and the branch is deleted.
pub fn prune_submodule_branches(worktree: &Workdir, branch: &str) -> Result<()> {
    if branch.is_empty() {
        return Ok(());
    }
    // Children first, so a parent's status no longer sees them as changed.
    for dir in submodule_dirs(worktree)?.into_iter().rev() {
        if current_branch(&dir).as_deref() != Some(branch) {
            continue;
        }
        let Ok(start) = run_git(&dir, &["config", "--get", &start_key(branch)]) else {
            continue;
        };
        let unused = run_git(&dir, &["rev-parse", "HEAD"]).is_ok_and(|head| head == start)
            && run_git(&dir, &["status", "--porcelain"]).is_ok_and(|s| s.is_empty());
        if unused {
            run_git(&dir, &["switch", "--detach", "-q"])?;
            run_git(&dir, &["branch", "-D", branch])?;
        }
    }
    Ok(())
}

/// Rename `old` to `new` in `worktree` and in every submodule that has it.
///
/// Commits and uncommitted changes come along; the worktree stays where it is.
/// Refused when `new` already exists in any of those repositories. Submodules
/// are renamed before the superproject, and a failure part-way renames the
/// ones already done back. Returns a warning per repository whose `old` had
/// an upstream: the remote branch (and any pull request) keeps the old name.
pub fn rename_branch(worktree: &Workdir, old: &str, new: &str) -> Result<Vec<String>> {
    if old.is_empty() || new.is_empty() {
        bail!("A branch name cannot be empty");
    }
    if old == new {
        return Ok(Vec::new());
    }
    run_git(worktree, &["check-ref-format", "--branch", new])
        .with_context(|| format!("\"{new}\" is not a valid branch name"))?;
    let mut repos = submodule_dirs(worktree)?;
    repos.reverse();
    repos.push(worktree.clone());
    let holders: Vec<Workdir> = repos
        .into_iter()
        .filter(|repo| branch_exists(repo, old))
        .collect();
    for repo in &holders {
        if branch_exists(repo, new) {
            bail!("Branch \"{new}\" already exists in {repo}");
        }
    }
    let mut warnings = Vec::new();
    for repo in &holders {
        if let Ok(upstream) = run_git(
            repo,
            &["rev-parse", "--abbrev-ref", &format!("{old}@{{upstream}}")],
        ) {
            warnings.push(format!(
                "{repo}: \"{old}\" was pushed as {upstream}; the remote keeps the old name"
            ));
        }
    }
    for (done, repo) in holders.iter().enumerate() {
        if let Err(err) = run_git(repo, &["branch", "-m", old, new]) {
            for renamed in &holders[..done] {
                let _ = run_git(renamed, &["branch", "-m", new, old]);
            }
            return Err(err);
        }
    }
    Ok(warnings)
}

/// The path git is given for `dir`.
fn git_path_arg(dir: &Workdir) -> Result<String> {
    Ok(match dir {
        Workdir::Host(path) => strip_verbatim(path)
            .to_str()
            .context("worktree path utf8")?
            .to_string(),
        Workdir::Container { path, .. } | Workdir::Sandbox { path, .. } => path.clone(),
    })
}

fn git_worktree_add(repo: &Workdir, dest: &Workdir, branch: &str) -> Result<Workdir> {
    if dest.is_dir() {
        return Ok(dest.clone());
    }
    let branch_ref = if branch.is_empty() {
        resolve_default_branch(repo)?
    } else {
        branch.to_string()
    };

    // Branch already checked out (primary repo or an existing worktree) — reuse it.
    if let Some(existing) = worktree_holding_branch(repo, &branch_ref)? {
        return Ok(existing);
    }

    if let Some(parent) = dest.parent() {
        parent
            .create_dir_all()
            .with_context(|| format!("create worktree parent {parent}"))?;
    }
    if repo.is_remote() {
        exclude_container_worktrees(repo)?;
    }
    let dest_str = git_path_arg(dest)?;
    let state = branch_state(repo, &branch_ref)?;
    if state.local {
        retry_after_pruning_stale_worktree(repo, || {
            run_git(repo, &["worktree", "add", &dest_str, &branch_ref])
        })?;
    } else if state.remote {
        let tracking = format!("{REMOTE}/{branch_ref}");
        retry_after_pruning_stale_worktree(repo, || {
            run_git(
                repo,
                &["worktree", "add", "--track", "-b", &branch_ref, &dest_str, &tracking],
            )
        })?;
    } else if let Some(base) = new_branch_base(repo)? {
        retry_after_pruning_stale_worktree(repo, || {
            run_git(
                repo,
                &["worktree", "add", "--no-track", "-b", &branch_ref, &dest_str, &base],
            )
        })?;
    } else {
        retry_after_pruning_stale_worktree(repo, || {
            run_git(repo, &["worktree", "add", "-b", &branch_ref, &dest_str])
        })?;
    }
    // Only a new worktree: in one already in use this would put every
    // submodule back on a detached HEAD.
    if has_gitmodules(dest)
        && let Err(err) = retry_after_pruning_stale_worktree(dest, || {
            run_git(dest, &["submodule", "update", "--init", "--recursive"])
        })
    {
        // Leave nothing behind, so trying again starts clean.
        let _ = remove_git_worktree(repo, dest);
        return Err(err.context(format!("set up the submodules in {dest}")));
    }
    Ok(dest.clone())
}

/// Validate that an interview workspace can be provisioned for `repo` + `branch`.
pub fn validate_interview_workspace(repo: &Path, branch: &str) -> Result<()> {
    let canonical = validate_git_repo(&Workdir::host(repo))?;
    let branch_key = if branch.is_empty() {
        resolve_default_branch(&canonical)?
    } else {
        branch.to_string()
    };
    // Branch already checked out somewhere — provisioning reuses that directory.
    if worktree_holding_branch(&canonical, &branch_key)?.is_some() {
        return Ok(());
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct TreehouseLeaseJson {
    path: String,
    lease_id: String,
    lease_holder: String,
}

/// Whether Treehouse can serve `repo`: the configured executable here, or
/// the `treehouse` in the repository's dev container or sandbox (`configured`
/// there, else the one on its `PATH`).
fn treehouse_available_for(repo: &Workdir, settings: &TodSettings, configured: Option<&str>) -> bool {
    match repo {
        Workdir::Host(_) => treehouse_available(settings),
        Workdir::Container { .. } | Workdir::Sandbox { .. } => {
            matches!(remote_treehouse(repo, configured), Ok(Some(_)))
        }
    }
}

/// What to tell the user setting up a location whose nodes get worktrees when
/// Treehouse cannot be found where `repo` is (this machine, or the dev
/// container): when the worktree backend is "Treehouse required", or when the
/// location names a Treehouse (`configured`) that is not there. `None` when
/// nothing is wrong: with no path configured, another backend falls back to a
/// plain git worktree, so a missing Treehouse is not a problem there. Runs
/// programs (and may talk to Docker), so never on the UI thread.
pub fn treehouse_problem(repo: &Workdir, settings: &TodSettings, configured: Option<&str>) -> Option<String> {
    if settings.worktree_backend == WorktreeBackend::GitOnly {
        return None;
    }
    let required = settings.worktree_backend == WorktreeBackend::TreehouseRequired;
    match repo {
        Workdir::Host(_) => (required && !treehouse_available(settings)).then(|| {
            format!(
                "The worktree backend (Settings) is \"Treehouse required\", but Treehouse does not run on this machine ({}). \
                 Nodes here will fail to start. Install it, or change the backend to \"Treehouse default, Git fallback\".",
                settings.treehouse_program().display()
            )
        }),
        Workdir::Container { .. } | Workdir::Sandbox { .. } => match remote_treehouse(repo, configured) {
            Ok(Some(_)) => None,
            Ok(None) if !required => None,
            Ok(None) => Some(
                "The worktree backend (Settings) is \"Treehouse required\", but there is no `treehouse` on the PATH in this \
                 container. Nodes here will fail to start. Install it there, give its path under Treehouse, or change the \
                 backend to \"Treehouse default, Git fallback\"."
                    .to_string(),
            ),
            Err(err) => Some(format!("{err:#}")),
        },
    }
}

/// The `treehouse` where `dir` is (a container or sandbox): `configured`, the
/// absolute path the location gives (an error when nothing executable is
/// there), else the one on its `PATH`, which sets up its own environment
/// there. Tod's settings for Treehouse name paths on this machine, so none of
/// them apply.
fn remote_treehouse(dir: &Workdir, configured: Option<&str>) -> Result<Option<String>> {
    let Some(path) = configured.map(str::trim).filter(|p| !p.is_empty()) else {
        return dir
            .find_remote_program("treehouse")
            .with_context(|| format!("look for `treehouse` where {dir} is"));
    };
    let out = dir
        .at("/")
        .output("test", &["-x", path])
        .with_context(|| format!("look for the Treehouse this location names ({path}) where {dir} is"))?;
    if !out.status.success() {
        bail!(
            "The Treehouse this location names ({path}) is not an executable file where {dir} is: \
             fix the path in the location (Locations), or clear it to use the `treehouse` on the PATH"
        );
    }
    Ok(Some(path.to_string()))
}

/// Run Treehouse with `args` in `dir`, which is in a dev container or sandbox.
fn run_container_treehouse(dir: &Workdir, configured: Option<&str>, args: &[&str]) -> Result<std::process::Output> {
    if !dir.is_remote() {
        bail!("not a container or sandbox directory: {dir}");
    }
    let program = crate::resume_activity::measure("Find Treehouse in the workspace", || remote_treehouse(dir, configured))?.with_context(|| {
        format!(
            "No `treehouse` on the PATH where {dir} is (tod looked with `sh -c` and `bash -lc`, never an \
             interactive shell): install it there, or give its path under Treehouse in the location (Locations)"
        )
    })?;
    let no_update_check = format!("{TREEHOUSE_NO_UPDATE_CHECK_ENV}=1");
    // Treehouse runs git itself (in submodules too), which needs the same
    // ownership exception as tod's own git there.
    let mut all = vec![
        "-c",
        CONTAINER_GIT_CONFIG_ENV,
        "sh",
        "env",
        no_update_check.as_str(),
        program.as_str(),
    ];
    all.extend_from_slice(args);
    run_tracked_treehouse(args, || dir.output("sh", &all))
}

fn run_tracked_treehouse(
    args: &[&str],
    run: impl FnOnce() -> Result<std::process::Output>,
) -> Result<std::process::Output> {
    let step = crate::resume_activity::begin(format!("treehouse {}", args.join(" ")));
    let result = run();
    step.finish(!result.as_ref().is_ok_and(|output| output.status.success()));
    result
}

/// Whether `repo` declares submodules. Talks to Docker for a container.
fn has_gitmodules(repo: &Workdir) -> bool {
    match repo {
        Workdir::Host(path) => path.join(".gitmodules").is_file(),
        Workdir::Container { .. } | Workdir::Sandbox { .. } => repo
            .output("test", &["-f", ".gitmodules"])
            .is_ok_and(|out| out.status.success()),
    }
}

/// `treehouse get` for a lease, asking for the submodules to be set up too
/// when the repository has any.
fn lease_args(holder: &str, submodules: bool) -> Vec<&str> {
    let mut args = vec!["get", "--lease", "--lease-holder", holder, "--json"];
    if submodules {
        args.push("--submodules");
    }
    args
}

fn treehouse_get_lease(
    repo: &Workdir,
    configured: Option<&str>,
    holder: &str,
    settings: &TodSettings,
    paths: &TodPaths,
) -> Result<WorktreeHandle> {
    let args = lease_args(holder, has_gitmodules(repo));
    let run = || -> Result<std::process::Output> {
        match repo {
            Workdir::Host(repo) => {
                let invocation = TreehouseInvocation::resolve(settings, paths)?;
                run_tracked_treehouse(&args, || {
                    invocation.command().current_dir(repo).args(&args).output().context("spawn treehouse get --lease")
                })
            }
            Workdir::Container { .. } | Workdir::Sandbox { .. } => {
                run_container_treehouse(repo, configured, &args)
            }
        }
    };
    let mut output = run()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        // Treehouse runs its own `git worktree add` under the hood; a stale
        // registration there is just as recoverable as one tod hits itself.
        if is_stale_worktree_registration(&stderr) {
            tracing::warn!(
                "stale worktree registration reported by treehouse in {repo}; pruning and retrying: {stderr}"
            );
            prune_worktrees_recursive(repo, stale_worktree_path(&stderr).as_deref());
            output = run()?;
        }
        // A pool slot whose registration git lost is still a folder on disk, so
        // Treehouse's `git worktree add` there is refused "already exists"
        // (gap 188). Every such slot of the pool is registered again (a
        // detached HEAD at origin's, each its files untouched), then the same
        // lease is asked again.
        if !output.status.success()
            && let Some(slot) = existing_slot_path(&String::from_utf8_lossy(&output.stderr))
            && let Some(pool) = Path::new(&slot).parent().and_then(Path::parent)
        {
            let pool = pool.to_string_lossy().into_owned();
            // A leased slot is a node's: registered on origin's head it would
            // show that node's work as local changes against the wrong commit
            // (gap 199). Only the slots Treehouse says are free are repaired;
            // a leased one is mended onto its node's branch by `heal_worktree`.
            let leased = leased_slot_paths(repo, &pool)?;
            let mut args = vec!["-c", REPAIR_POOL_SH, "sh", pool.as_str()];
            args.extend(leased.iter().map(String::as_str));
            let out = repo.output("sh", &args)?;
            if !out.status.success() {
                bail!(
                    "treehouse get --lease failed ({slot} already exists) and the pool {pool} could not be repaired: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            tracing::warn!(
                "treehouse refused {slot} as existing; re-registered the pool slots git had lost: {}",
                String::from_utf8_lossy(&out.stdout).trim()
            );
            // Registered again or not, a folder Treehouse's state does not
            // record is still refused "already exists" (gap 205): it is an
            // orphan (a lease cut short before Treehouse wrote its state).
            // Removed when it holds nothing; an error naming its files when it
            // does; a recorded slot is never touched.
            let resolved = resolve_orphan_slots(repo, &pool)?;
            tracing::warn!("treehouse refused {slot} as existing; pool {pool}: {resolved}");
            output = run()?;
        }
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("treehouse get --lease failed: {}", stderr.trim());
        }
    }
    let parsed: TreehouseLeaseJson =
        serde_json::from_slice(&output.stdout).context("parse treehouse get --json stdout")?;
    Ok(WorktreeHandle {
        path: repo.at(&parsed.path),
        lease: Some(TreehouseLease {
            lease_id: parsed.lease_id,
            lease_holder: parsed.lease_holder,
        }),
        // A pool's slots are registered in a repository a dev container shares
        // with this machine: git's own gc must not forget them (gap 188).
        warnings: protect_registrations(repo).into_iter().collect(),
    })
}

/// How long a caller waits for another to finish making a worktree of the
/// same repository before giving up with [`WorktreeLockBusy`]. The holder's
/// work (a Treehouse lease with submodules, a checkout, a submodule fetch)
/// can take minutes, and many nodes starting together queue behind it, so
/// this is far longer than any one holder needs. It only bounds a holder that
/// is stuck (a hung git); a holder that died releases the lock by itself.
pub const CREATION_LOCK_WAIT: Duration = Duration::from_secs(20 * 60);

thread_local! {
    static UI_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Declare the calling thread the UI thread. It never waits for the creation
/// lock: a contended lock is [`WorktreeLockBusy`] at once, naming the holder,
/// so a path that reaches a worktree's creation from the UI thread by mistake
/// shows "busy, held by X" instead of freezing the window for minutes.
pub fn mark_current_thread_as_ui() {
    UI_THREAD.with(|flag| flag.set(true));
}

/// Another node has been making a worktree of the same repository for longer
/// than the caller could wait. It is a wait, not a failure of the caller's
/// own work: callers that can retry later (the autopilot) treat it as a
/// transient wait, and its message names the holder.
#[derive(Debug, Clone)]
pub struct WorktreeLockBusy {
    pub repo: String,
    pub holder: String,
    pub waited: Duration,
}

impl std::fmt::Display for WorktreeLockBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "timed out after {}s waiting to make a worktree of {}: it is held by {}",
            self.waited.as_secs(),
            self.repo,
            self.holder
        )
    }
}

impl std::error::Error for WorktreeLockBusy {}

/// Whether `err` is (or was caused by) [`WorktreeLockBusy`] or a full pool
/// ([`crate::fleet::provision::WorktreePoolFull`]): both are waits.
pub fn is_lock_busy(err: &anyhow::Error) -> bool {
    err.chain().any(|e| {
        e.downcast_ref::<WorktreeLockBusy>().is_some()
            || e.downcast_ref::<crate::fleet::provision::WorktreePoolFull>().is_some()
    })
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// What a lock holder is doing, for the waiters' error message. Written to
/// the lock's `.holder` file, so another process (the daemon, the app) can
/// name it too.
pub struct LockProgress<'a> {
    info_path: &'a Path,
    who: &'a str,
    since: u64,
}

impl LockProgress<'_> {
    pub fn phase(&self, phase: &str) {
        // Best effort: it only improves a message.
        let _ = std::fs::write(self.info_path, format!("{}\t{}\t{}\t{}", self.who, phase, self.since, unix_now()));
    }
}

/// `"<who>, <phase>, for <n>s"` from a holder file, if there is one.
fn describe_holder(info_path: &Path) -> String {
    const NONE: &str = "another node (no details recorded)";
    let Ok(text) = std::fs::read_to_string(info_path) else { return NONE.into() };
    let mut parts = text.trim().split('\t');
    let (Some(who), Some(phase), Some(since), Some(phase_at)) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return NONE.into();
    };
    let now = unix_now();
    let since: u64 = since.parse().unwrap_or(now);
    let phase_at: u64 = phase_at.parse().unwrap_or(now);
    if who.is_empty() {
        return NONE.into();
    }
    format!(
        "{who}, {phase} (holding for {}s, in this step for {}s)",
        now.saturating_sub(since),
        now.saturating_sub(phase_at)
    )
}

/// Run `f` with exclusive use of making worktrees of `repo_key`.
///
/// One lock per repository (not one for the data root: two repositories never
/// contend), an OS file lock, so a holder that crashes releases it and no
/// stale file can starve anyone. A caller waits up to `max_wait` and then
/// fails with [`WorktreeLockBusy`] naming the holder and what it is doing.
fn with_creation_lock<T>(
    data_root: &Path,
    repo_key: &str,
    who: &str,
    max_wait: Duration,
    f: impl FnOnce(&LockProgress<'_>) -> Result<T>,
) -> Result<T> {
    use fs2::FileExt;
    let lock_dir = data_root.join("worktrees");
    std::fs::create_dir_all(&lock_dir)?;
    // FNV-1a: stable across runs and processes, which `DefaultHasher` is not
    // promised to be.
    let hash = repo_key.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    let lock_path = lock_dir.join(format!(".lock-{hash:016x}"));
    let info_path = lock_dir.join(format!(".holder-{hash:016x}"));
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&lock_path)?;
    let start = std::time::Instant::now();
    let max_wait = if UI_THREAD.with(std::cell::Cell::get) { Duration::ZERO } else { max_wait };
    loop {
        match file.try_lock_exclusive() {
            Ok(()) => break,
            Err(err) if err.kind() == fs2::lock_contended_error().kind() => {
                if start.elapsed() > max_wait {
                    return Err(WorktreeLockBusy {
                        repo: repo_key.to_string(),
                        holder: describe_holder(&info_path),
                        waited: start.elapsed(),
                    }
                    .into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(err.into()),
        }
    }
    let progress = LockProgress { info_path: &info_path, who, since: unix_now() };
    progress.phase("starting");
    let result = f(&progress);
    let _ = std::fs::remove_file(&info_path);
    let _ = file.unlock();
    result
}

/// A git worktree of `repo` for `branch` at [`worktree_dest_for`].
fn git_worktree(data_root: &Path, repo: &Workdir, branch: &str) -> Result<WorktreeHandle> {
    let dest = worktree_dest_for(data_root, repo, branch)?;
    let path = git_worktree_add(repo, &dest, branch)?;
    Ok(WorktreeHandle {
        path,
        lease: None,
        warnings: Vec::new(),
    })
}

/// Set up (or reuse) a worktree of `repo` for `branch`, with Treehouse or
/// git per `backend`, wherever the repository is.
/// The worktree another node already set up for a repository and branch:
/// `(repo, branch) -> path`. It should hold no lock beyond its own query,
/// since the rest of [`ensure_worktree`] can take minutes.
pub type SharedWorktreeLookup<'a> = &'a dyn Fn(&str, &str) -> Result<Option<String>>;

pub fn ensure_worktree(
    shared_worktree: SharedWorktreeLookup<'_>,
    backend: WorktreeBackend,
    settings: &TodSettings,
    paths: &TodPaths,
    data_root: &Path,
    repo: &Workdir,
    treehouse: Option<&str>,
    branch: &str,
    lease_holder: &str,
) -> Result<WorktreeHandle> {
    let repo_str = repo.storage();
    let branch_key = if branch.is_empty() {
        resolve_default_branch(repo)?
    } else {
        branch.to_string()
    };

    let shared = || -> Result<Option<Workdir>> {
        Ok(shared_worktree(&repo_str, &branch_key)?
            .map(|path| repo.at(&path))
            .filter(Workdir::is_dir))
    };
    if let Some(path) = shared()? {
        return Ok(WorktreeHandle {
            path,
            lease: None,
            warnings: Vec::new(),
        });
    }
    // Outside the creation lock, which others queue on: a new branch starts
    // from the latest of origin.
    fetch_origin(repo)?;

    let who = format!("{lease_holder} on branch {branch_key}");
    let mut queue = Some(crate::resume_activity::begin("Wait for the repository's worktree lock"));
    let result = with_creation_lock(data_root, &repo.to_string(), &who, CREATION_LOCK_WAIT, |progress| {
        queue.take().expect("creation lock callback called once").finish(false);
        if let Some(path) = shared()? {
            return Ok(WorktreeHandle {
                path,
                lease: None,
                warnings: Vec::new(),
            });
        }

        // A tree Treehouse still has leased under this node's own holder name
        // that already holds the branch, with no row of tod recording it (the
        // lease of an earlier make that failed after leasing, or whose record
        // was lost), is this node's own checkout: it is used again, never
        // given a second tree beside it (gap 180: the second one came back on
        // a detached HEAD, because git lets one worktree hold a branch, and
        // every later launch and push failed on it).
        if !matches!(backend, WorktreeBackend::GitOnly)
            && let Some(mut handle) = adopt_orphaned_lease(repo, &branch_key, lease_holder)?
        {
            tracing::warn!(
                "{lease_holder}: {} already holds {branch_key} under that lease and no record names it; it is used again instead of leasing another tree",
                handle.path
            );
            progress.phase("setting up submodules");
            if let Err(err) = init_submodules(&handle.path) {
                handle.warnings.push(format!("{err:#}"));
            }
            handle.warnings.extend(branch_submodules_from_origin(&handle.path, &branch_key)?);
            for warning in &handle.warnings {
                tracing::warn!("{warning}");
            }
            return Ok(handle);
        }

        progress.phase("adding the worktree");
        let mut handle = match backend {
            WorktreeBackend::GitOnly => git_worktree(data_root, repo, &branch_key)?,
            // A Treehouse the location names is used or fails: falling back
            // to git would hide that the configured one is broken.
            WorktreeBackend::TreehouseRequired | WorktreeBackend::TreehouseWithGitFallback
                if treehouse.is_some() && repo.is_remote() =>
            {
                treehouse_get_lease(repo, treehouse, lease_holder, settings, paths)?
            }
            WorktreeBackend::TreehouseRequired => {
                treehouse_get_lease(repo, treehouse, lease_holder, settings, paths)?
            }
            WorktreeBackend::TreehouseWithGitFallback => {
                if treehouse_available_for(repo, settings, treehouse) {
                    match treehouse_get_lease(repo, treehouse, lease_holder, settings, paths) {
                        Ok(h) => h,
                        Err(err) => {
                            tracing::warn!(
                                "treehouse unavailable ({err:#}); falling back to git worktree"
                            );
                            git_worktree(data_root, repo, &branch_key)?
                        }
                    }
                } else {
                    tracing::warn!("treehouse not on PATH; falling back to git worktree");
                    git_worktree(data_root, repo, &branch_key)?
                }
            }
        };

        // From here on a failure must not leave the lease behind: nothing
        // records it yet, so nothing would ever give it back (gap 180).
        let setup = crate::resume_activity::measure("Check out the branch and set up submodules", || -> Result<()> {
            // Git only allows a branch to be checked out in one worktree at a
            // time. A git worktree made above was made for the branch, so a
            // holder elsewhere is not a concern; a freshly leased tree
            // (Treehouse's, detached) cannot take the branch while another
            // holds it, and left as it is it would be a second, detached
            // checkout of the node that nothing can use or push from.
            match worktree_holding_branch(repo, &branch_key)? {
                Some(holder) if !holder.same_location(&handle.path) => {
                    if handle.lease.is_some() {
                        bail!(
                            "the leased worktree {} cannot be put on {branch_key}: {holder} already has it checked out, and no record of tod's says that tree is this node's",
                            handle.path
                        );
                    }
                }
                _ => {
                    progress.phase("checking out the branch");
                    checkout_branch(&handle.path, &branch_key)?;
                    progress.phase("setting up submodules");
                    // Whichever way the worktree was made, its submodules are set
                    // up before they are put on the branch.
                    if let Err(err) = init_submodules(&handle.path) {
                        handle.warnings.push(format!("{err:#}"));
                    }
                    handle
                        .warnings
                        .extend(branch_submodules_from_origin(&handle.path, &branch_key)?);
                }
            }
            if handle.lease.is_some() {
                let on = current_branch(&handle.path);
                if on.as_deref() != Some(branch_key.as_str()) {
                    bail!(
                        "the leased worktree {} is on {}, not the node's branch {branch_key}",
                        handle.path,
                        on.as_deref().unwrap_or("a detached HEAD")
                    );
                }
            }
            Ok(())
        });
        if let Err(err) = setup {
            return Err(give_back_fresh_lease(&handle, treehouse, settings, paths, err));
        }
        for warning in &handle.warnings {
            tracing::warn!("{warning}");
        }
        Ok(handle)
    });
    if let Some(queue) = queue {
        queue.finish(true);
    }
    result
}

/// The tree that holds `branch` when Treehouse has it leased under `holder`
/// (see [`ensure_worktree`]), as a handle carrying that lease.
fn adopt_orphaned_lease(repo: &Workdir, branch: &str, holder: &str) -> Result<Option<WorktreeHandle>> {
    let Some(tree) = worktree_holding_branch(repo, branch)? else { return Ok(None) };
    if tree.same_location(repo) {
        return Ok(None);
    }
    Ok(lease_held_by(&tree, holder)?.map(|lease| WorktreeHandle { path: tree, lease: Some(lease), warnings: Vec::new() }))
}

/// `err`, after handing back the lease `handle` was just given when setting
/// up its tree failed. A failed return is said in the error too, never lost.
pub fn give_back_fresh_lease(
    handle: &WorktreeHandle,
    treehouse: Option<&str>,
    settings: &TodSettings,
    paths: &TodPaths,
    err: anyhow::Error,
) -> anyhow::Error {
    let Some(lease) = &handle.lease else { return err };
    match treehouse_return(&handle.path, treehouse, &lease.lease_id, settings, paths) {
        Ok(()) => err.context(format!("the lease of {} was given back to the pool", handle.path)),
        Err(back) => err.context(format!(
            "and the lease of {} (id {}) could not be given back either, so Treehouse still shows it leased to {}: {back:#}",
            handle.path, lease.lease_id, lease.lease_holder
        )),
    }
}

/// Remove a git worktree previously added for `repo`. Refuses to touch the
/// primary checkout, and never forces: uncommitted changes make git refuse.
pub fn remove_git_worktree(repo: &Workdir, worktree: &Workdir) -> Result<()> {
    if repo.same_location(worktree) {
        return Ok(());
    }
    if !is_registered_worktree(repo, worktree)? {
        // Already unregistered — e.g. an earlier removal deleted the files but a
        // process with the folder open kept it on disk. Clean up what's left.
        worktree.remove_empty_dir();
        return Ok(());
    }
    let worktree_str = git_path_arg(worktree)?;
    if let Err(err) = run_git(repo, &["worktree", "remove", &worktree_str]) {
        // git unregisters the worktree before deleting its folder; when only the
        // folder delete failed, the worktree is already gone as far as git knows.
        if is_registered_worktree(repo, worktree)? {
            return Err(err);
        }
        tracing::warn!("git removed worktree {worktree} but left its folder: {err:#}");
    }
    Ok(())
}

/// The folder git named in `fatal: '<path>' already exists`, as a worktree
/// add that met a folder nothing registers says it.
fn existing_slot_path(message: &str) -> Option<String> {
    let end = message.find("' already exists")?;
    let start = message[..end].rfind('\'')? + 1;
    let path = &message[start..end];
    path.starts_with('/').then(|| path.to_string())
}

#[cfg(test)]
pub(crate) fn existing_slot_path_for_test(message: &str) -> Option<String> {
    existing_slot_path(message)
}

/// Registers again every slot `$1/<n>/<repo>` of a Treehouse pool whose `.git`
/// file names an administrative folder that is gone, on a detached HEAD at
/// origin's default branch, except the leased slots named by the other
/// arguments: a slot in the pool is clean, a leased one holds a node's work and
/// is mended with its branch by `heal_worktree` (gap 199: this once registered
/// leased slots at origin's head too). Files are not touched. Prints the slots
/// done.
const REPAIR_POOL_SH: &str = r#"set -u
pool="$1"; shift
for g in "$pool"/*/*/.git; do
  [ -f "$g" ] || continue
  d=$(dirname "$g")
  # Leased slots ($2...) belong to a node and are never registered here.
  held=0
  for l in "$@"; do [ "$l" = "$d" ] && held=1; done
  [ "$held" = 1 ] && continue
  line=$(sed -n 's/^gitdir: //p' "$g" | head -n 1)
  case "$line" in /*) t="$line" ;; *) t="$d/$line" ;; esac
  if [ -d "$t" ]; then
    claimed=$(head -n 1 "$t/gitdir" 2>/dev/null || true)
    # Its own registration: nothing to do. Another folder's: make one of its own.
    # A registration another slot's .git also names is shared too (gap 209), even
    # when its gitdir names nothing that exists.
    shared=0
    for o in "$pool"/*/*/.git; do
      [ -f "$o" ] && [ "$o" != "$g" ] || continue
      ol=$(sed -n 's/^gitdir: //p' "$o" | head -n 1)
      case "$ol" in /*) ot="$ol" ;; *) ot="$(dirname "$o")/$ol" ;; esac
      [ "$ot" = "$t" ] && shared=1
    done
    if [ -n "$claimed" ] && [ "$claimed" -ef "$g" ]; then continue; fi
    if [ "$shared" = 0 ] && { [ -z "$claimed" ] || [ ! -e "$claimed" ]; }; then continue; fi
    t="$(dirname "$t")/tod-$(basename "$(dirname "$d")")-$(basename "$d")"
    printf 'gitdir: %s\n' "$t" > "$d/.git.tod-new" && mv "$d/.git.tod-new" "$g" || exit 1
  fi
  wt=$(dirname "$t")
  [ "$(basename "$wt")" = worktrees ] || continue
  common=$(dirname "$wt")
  [ -f "$common/HEAD" ] || continue
  sha=$(git -c safe.directory='*' --git-dir="$common" rev-parse --verify -q origin/HEAD || git -c safe.directory='*' --git-dir="$common" rev-parse --verify -q HEAD) || { echo "no commit to register $d on" >&2; exit 1; }
  mkdir -p "$t" || exit 1
  printf '%s\n' "$sha" > "$t/HEAD" || exit 1
  printf '../..\n' > "$t/commondir" || exit 1
  printf '%s/.git\n' "$d" > "$t/gitdir" || exit 1
  (cd "$d" && git -c safe.directory='*' reset -q) || { echo "git reset failed in $d" >&2; exit 1; }
  printf '%s ' "$d"
done
"#;

/// Every slot (`<pool>/<n>/<repo>`) Treehouse's state under `pool` records,
/// with whether it is leased. An unreadable or missing state is an error:
/// without it nothing can say which slots hold a node's work, and a guess would
/// register one on the wrong commit (gap 199) or delete a node's work (gap 205).
fn recorded_slots(repo: &Workdir, pool: &str) -> Result<Vec<(String, bool)>> {
    let state_path = format!("{pool}/treehouse-state.json");
    let out = repo.output("sh", &["-c", "cat \"$1\"", "sh", &state_path])?;
    if !out.status.success() {
        bail!(
            "cannot tell which slots of {pool} are leased, so none is registered again: {} ({})",
            String::from_utf8_lossy(&out.stderr).trim(),
            out.status
        );
    }
    let state: serde_json::Value = serde_json::from_slice(&out.stdout)
        .with_context(|| format!("Treehouse's state {state_path} is not valid JSON"))?;
    let entries = state
        .get("worktrees")
        .and_then(|w| w.as_array())
        .with_context(|| format!("Treehouse's state {state_path} has no worktrees list"))?;
    Ok(entries
        .iter()
        .filter_map(|e| {
            let path = e.get("path").and_then(|p| p.as_str())?.to_string();
            Some((path, e.get("leased").and_then(|l| l.as_bool()) == Some(true)))
        })
        .collect())
}

/// The slots Treehouse's state under `pool` says are leased.
fn leased_slot_paths(repo: &Workdir, pool: &str) -> Result<Vec<String>> {
    Ok(recorded_slots(repo, pool)?.into_iter().filter(|(_, leased)| *leased).map(|(p, _)| p).collect())
}

/// Resolves the orphan slots of the pool `$1`: folders `$1/<n>/<repo>` that
/// are on disk but that Treehouse's state (the other arguments: every path it
/// records, leased or free) does not know (gap 205). Treehouse offers the next
/// free number, finds the folder, and refuses "already exists" for every
/// lease after, whatever the pool repair registered. A recorded slot is never
/// looked at. For each orphan:
/// - uncommitted work (anything `git status` shows, a dirty submodule included,
///   judged only through the submodule's own registration) keeps it: it is left alone and named on stderr with its files, and the
///   script exits 3 after the others;
/// - commits no remote has are saved first as `refs/tod/rescue/orphan-slot/<n>-<time>`;
/// - then the folder and the registration only it owned are removed.
/// Prints `orphans=<count>` and the slots removed.
const RESOLVE_ORPHAN_SLOTS_SH: &str = r#"set -u
pool="${1%/}"; shift
case "$pool" in /?*) ;; *) echo "pool $pool is not an absolute path" >&2; exit 1 ;; esac
count=0; dirty=0; removed=""
# The registration folder a checkout's `.git` file names.
reg_of() {
  l=$(sed -n 's/^gitdir: //p' "$1/.git" 2>/dev/null | head -n 1)
  case "$l" in /*) printf '%s' "$l" ;; *) printf '%s' "$1/$l" ;; esac
}
# Prints the uncommitted work of the submodules of checkout $1, judged through
# each submodule's own registration (gap 210). A submodule whose `.git` names a
# registration that another checkout owns holds no work of $1 only when its
# folder is empty (gap 214: a folder with no file but `.git` holds none through
# any registration, the owner's folder gone or not) (git there reads the other checkout's index: every file a
# staged deletion); a folder with files, cross-wired or with no `.git` at all,
# is work, listed.
sub_work() {
  git -c safe.directory='*' -C "$1" ls-files -s 2>/dev/null | awk '$1=="160000"{print $4}' | while IFS= read -r p; do
    s="$1/$p"
    [ -d "$s" ] || continue
    files=$(ls -A "$s" | grep -vx '.git' | head -n 12 | tr '\n' ',')
    # No file but `.git`: nothing of the slot's is there to lose, whatever
    # registration `.git` names (gap 214: a cross-wired one's index against an
    # empty folder is 2903 staged deletions, not work).
    [ -n "$files" ] || continue
    if [ ! -e "$s/.git" ]; then
      [ -z "$files" ] || printf '%s: files with no git checkout: %s\n' "$p" "$files"
      continue
    fi
    if [ -f "$s/.git" ]; then
      st=$(reg_of "$s")
      sc=$(head -n 1 "$st/gitdir" 2>/dev/null || true)
      if [ -n "$sc" ] && [ -e "$sc" ] && [ ! "$sc" -ef "$s/.git" ]; then
        [ -z "$files" ] || printf '%s: files in a submodule wired to another slot'"'"'s registration: %s\n' "$p" "$files"
        continue
      fi
    fi
    out=$(git -c safe.directory='*' -C "$s" status --porcelain --ignore-submodules=all 2>&1) || out="git status failed: $out"
    printf '%s\n' "$out" | sed "/^$/d; s|^ *|$p: |"
    sub_work "$s"
  done
}
# Saves the commits no remote has of each submodule of $1 that has a
# registration of its own, as refs/tod/rescue/orphan-slot/<n>-<path>-<time> in
# the submodule's repository. Prints a line "FAIL ..." for one it could not save.
sub_save() {
  git -c safe.directory='*' -C "$1" ls-files -s 2>/dev/null | awk '$1=="160000"{print $4}' | while IFS= read -r p; do
    s="$1/$p"
    [ -f "$s/.git" ] || continue
    st=$(reg_of "$s")
    sc=$(head -n 1 "$st/gitdir" 2>/dev/null || true)
    # Only a registration that names this very folder is its own to save from
    # (a borrowed one, or one naming nothing, is some other slot's HEAD).
    if [ -z "$sc" ] || [ ! -e "$sc" ] || [ ! "$sc" -ef "$s/.git" ]; then continue; fi
    [ -n "$(git -c safe.directory='*' -C "$s" rev-list -n 1 HEAD --not --remotes 2>/dev/null)" ] || continue
    ref="refs/tod/rescue/orphan-slot/$(basename "$(dirname "$1")")-$(printf '%s' "$p" | tr '/' '_')-$(date +%s)"
    git -c safe.directory='*' -C "$s" update-ref "$ref" HEAD || { printf 'FAIL could not save the commits of submodule %s\n' "$p"; continue; }
    printf 'saved %s: %s\n' "$p" "$ref"
  done
}
# Prints the registrations that only a submodule of $1 owns.
sub_regs() {
  git -c safe.directory='*' -C "$1" ls-files -s 2>/dev/null | awk '$1=="160000"{print $4}' | while IFS= read -r p; do
    s="$1/$p"
    [ -f "$s/.git" ] || continue
    st=$(reg_of "$s")
    case "$st" in */worktrees/*) ;; *) continue ;; esac
    [ "$(head -n 1 "$st/gitdir" 2>/dev/null)" = "$s/.git" ] && printf '%s\n' "$st"
  done
}
for d in "$pool"/*/*; do
  [ -d "$d" ] || continue
  [ -e "$d/.git" ] || continue
  known=0
  for k in "$@"; do [ "$k" = "$d" ] && known=1; done
  [ "$known" = 1 ] && continue
  count=$((count+1))
  if [ ! -f "$d/.git" ]; then
    echo "orphan slot $d is not a linked worktree; left alone" >&2; dirty=1; continue
  fi
  status=$(git -c safe.directory='*' -C "$d" status --porcelain --ignore-submodules=all 2>&1) || { echo "orphan slot $d: git status failed, left alone: $status" >&2; dirty=1; continue; }
  subs=$(sub_work "$d")
  [ -z "$subs" ] || status=$(printf '%s\n%s' "$status" "$subs" | sed '/^$/d')
  if [ -n "$status" ]; then
    echo "orphan slot $d has uncommitted work, left alone: $(printf '%s' "$status" | head -n 12 | sed 's/^ *//' | tr '\n' ',')" >&2
    dirty=1; continue
  fi
  saved=$(sub_save "$d")
  case "$saved" in *FAIL*) echo "orphan slot $d: $(printf '%s' "$saved" | grep FAIL | head -n 1), left alone" >&2; dirty=1; continue ;; esac
  [ -z "$saved" ] || removed="$removed $d(submodule commits kept: $(printf '%s' "$saved" | tr '\n' ';'))"
  if [ -n "$(git -c safe.directory='*' -C "$d" rev-list -n 1 HEAD --not --remotes 2>/dev/null)" ]; then
    ref="refs/tod/rescue/orphan-slot/$(basename "$(dirname "$d")")-$(date +%s)"
    git -c safe.directory='*' -C "$d" update-ref "$ref" HEAD || { echo "orphan slot $d: could not save its commits, left alone" >&2; dirty=1; continue; }
    removed="$removed $d(commits kept at $ref)"
  else
    removed="$removed $d"
  fi
  line=$(sed -n 's/^gitdir: //p' "$d/.git" | head -n 1)
  case "$line" in /*) t="$line" ;; *) t="$d/$line" ;; esac
  common=$(dirname "$(dirname "$t")")
  owned=0
  # Only a registration that names this folder is its own; a shared one stays with its owner.
  [ -d "$t" ] && [ "$(head -n 1 "$t/gitdir" 2>/dev/null)" = "$d/.git" ] && owned=1
  # ...and not one another slot's `.git` also names (gap 209/210).
  for o in "$pool"/*/*/.git; do
    [ -f "$o" ] || continue
    [ "$(dirname "$o")" = "$d" ] && continue
    [ "$(reg_of "$(dirname "$o")")" = "$t" ] && owned=0
  done
  subregs=$(sub_regs "$d")
  rm -rf "$d" || { echo "could not remove $d" >&2; exit 1; }
  [ "$owned" = 1 ] && rm -rf "$t"
  for r in $subregs; do rm -rf "$r"; done
  [ -f "$common/HEAD" ] && git -c safe.directory='*' --git-dir="$common" worktree prune
done
echo "orphans=$count removed:$removed"
[ "$dirty" = 0 ] || exit 3
exit 0
"#;

/// Resolves the pool's orphan slots (see [`RESOLVE_ORPHAN_SLOTS_SH`]). An error
/// names the folders that hold work and their files.
fn resolve_orphan_slots(repo: &Workdir, pool: &str) -> Result<String> {
    let slots = recorded_slots(repo, pool)?;
    // Each orphan needs a registration of its own to be judged: `git status` in
    // a dangling or cross-wired one reads nothing, or another folder's index.
    // The repair never touches a leased slot.
    let leased: Vec<&str> = slots.iter().filter(|(_, l)| *l).map(|(p, _)| p.as_str()).collect();
    let mut repair = vec!["-c", REPAIR_POOL_SH, "sh", pool];
    repair.extend(leased);
    let mended = repo.output("sh", &repair)?;
    if !mended.status.success() {
        bail!("the pool {pool} could not be repaired before its orphan slots were judged: {}", String::from_utf8_lossy(&mended.stderr).trim());
    }
    let known: Vec<String> = slots.into_iter().map(|(p, _)| p).collect();
    let mut args = vec!["-c", RESOLVE_ORPHAN_SLOTS_SH, "sh", pool];
    args.extend(known.iter().map(String::as_str));
    let out = repo.output("sh", &args)?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        bail!(
            "the pool {pool} holds slot folders Treehouse does not record (so every lease there is refused \"already exists\") and some hold work, so they were not removed: {stderr}. Commit or discard that work (or remove the folder), then try again"
        );
    }
    Ok(stdout)
}

/// Whether a made worktree's registration is sound (gap 188).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeHealth {
    /// Git can read it (or it is not a linked worktree at all).
    Sound,
    /// Its `.git` file names an administrative folder (`<repo>/.git/worktrees/<id>`)
    /// that no longer exists, so every git call in it fails ("gitfile does not
    /// point to a valid repository"). The files are intact.
    Dangling { admin: String },
    /// Its `.git` file names a registration that exists but belongs to another
    /// folder (the registration's own `gitdir` names a different, existing
    /// path), so two folders share one registration and git reads the other's
    /// HEAD and index here (gap 200). Never repaired with `git worktree repair`,
    /// which would take the registration from its owner.
    CrossWired { admin: String },
    /// Git reads it but HEAD names no commit (the branch it is on is gone:
    /// "ambiguous argument 'HEAD': unknown revision"). `head_ref` is the ref
    /// HEAD names, when it names one.
    HeadUnresolvable { head_ref: String },
}

/// Exit codes of [`HEALTH_SH`].
const HEALTH_DANGLING: i32 = 10;
const HEALTH_CROSS_WIRED: i32 = 11;
const HEALTH_HEAD_UNRESOLVABLE: i32 = 12;

/// Run in the worktree's directory. Prints what the exit code needs.
const HEALTH_SH: &str = r#"set -u
if [ -f .git ]; then
  line=$(sed -n 's/^gitdir: //p' .git | head -n 1)
  case "$line" in /*) t="$line" ;; *) t="$PWD/$line" ;; esac
  if [ ! -d "$t" ]; then printf '%s' "$t"; exit 10; fi
  claimed=$(head -n 1 "$t/gitdir" 2>/dev/null || true)
  if [ -n "$claimed" ] && [ -e "$claimed" ] && [ ! "$claimed" -ef "$PWD/.git" ]; then printf '%s' "$t"; exit 11; fi
  # Another slot of the pool whose .git names the same registration, which
  # does not name this folder (so neither can be told to own it): shared (gap 209).
  if ! { [ -n "$claimed" ] && [ "$claimed" -ef "$PWD/.git" ]; }; then
    for o in "$PWD"/../../*/*/.git; do
      [ -f "$o" ] && ! [ "$o" -ef "$PWD/.git" ] || continue
      ol=$(sed -n 's/^gitdir: //p' "$o" | head -n 1)
      case "$ol" in /*) ot="$ol" ;; *) ot="$(dirname "$o")/$ol" ;; esac
      [ "$ot" = "$t" ] && { printf '%s' "$t"; exit 11; }
    done
  fi
fi
git -c safe.directory='*' rev-parse --git-dir >/dev/null 2>&1 || exit 0
if ! git -c safe.directory='*' rev-parse --verify -q HEAD >/dev/null 2>&1; then
  printf '%s' "$(git -c safe.directory='*' symbolic-ref -q HEAD 2>/dev/null)"
  exit 12
fi
exit 0
"#;

/// Re-creates a worktree's missing administrative folder, `$1` (named by its
/// `.git` file), with HEAD on branch `$2`; `$3` is the worktree's folder. The
/// folder holds three files (`HEAD`, `commondir`, `gitdir`); the index is
/// rebuilt by `git reset` (mixed: no file of the working tree is touched, so
/// uncommitted work stays as it was). Refused, with the reason on stdout, when
/// the branch is not in the repository or another worktree has it.
const REBUILD_REGISTRATION_SH: &str = r#"set -u
t="$1"; branch="$2"; dir="$3"
fail() { printf '%s' "$1"; exit 1; }
wt=$(dirname "$t")
[ "$(basename "$wt")" = worktrees ] || fail "the registration $t is not under a repository's worktrees folder"
common=$(dirname "$wt")
[ -f "$common/HEAD" ] || fail "$common is not a git directory"
[ -n "$branch" ] || fail "the node has no branch"
if [ "${4:-}" = cross ]; then
  # The registration named is another folder's: make one of its own and point
  # this folder's .git at it.
  t="$wt/tod-$(basename "$(dirname "$dir")")-$(basename "$dir")"
  printf 'gitdir: %s\n' "$t" > "$dir/.git.tod-new" && mv "$dir/.git.tod-new" "$dir/.git" || fail "cannot rewrite $dir/.git"
fi
git -c safe.directory='*' --git-dir="$common" rev-parse --verify -q "refs/heads/$branch" >/dev/null || fail "branch $branch is not in $common"
if git -c safe.directory='*' --git-dir="$common" worktree list --porcelain | grep -qx "branch refs/heads/$branch"; then
  fail "branch $branch is checked out in another worktree"
fi
mkdir -p "$t" || fail "cannot create $t"
printf 'ref: refs/heads/%s\n' "$branch" > "$t/HEAD" || fail "cannot write $t/HEAD"
printf '../..\n' > "$t/commondir" || fail "cannot write $t/commondir"
printf '%s/.git\n' "$dir" > "$t/gitdir" || fail "cannot write $t/gitdir"
git -c safe.directory='*' reset -q 2>&1 || fail "git reset failed in $dir"
"#;

/// Re-creates the branch `$1` HEAD names (a ref under `refs/heads/`) from
/// `origin/<branch>` and rebuilds the index with a mixed reset, which leaves
/// every file as it is. Refused when origin does not have the branch.
const REVIVE_HEAD_SH: &str = r#"set -u
ref="$1"
fail() { printf '%s' "$1"; exit 1; }
case "$ref" in refs/heads/*) b="${ref#refs/heads/}" ;; *) fail "HEAD names '$ref', not a branch" ;; esac
git -c safe.directory='*' rev-parse --verify -q "refs/remotes/origin/$b" >/dev/null || fail "origin has no branch $b to make it again from"
git -c safe.directory='*' branch "$b" "origin/$b" >/dev/null 2>&1 || fail "git branch $b failed"
git -c safe.directory='*' reset -q 2>&1 || fail "git reset failed"
"#;

/// Whether `dir` is a repository's own checkout, or a linked worktree whose
/// registration names it back: [`HEALTH_SH`]'s ordinary case, told without
/// starting a shell. `false` leaves it to the script.
#[cfg(unix)]
fn registration_is_sound(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return true;
    }
    let Ok(text) = std::fs::read_to_string(&dot_git) else { return false };
    let Some(admin) = text.lines().find_map(|l| l.strip_prefix("gitdir: ")) else { return false };
    let Ok(claimed) = std::fs::read_to_string(dir.join(admin).join("gitdir")) else { return false };
    let claimed = Path::new(claimed.lines().next().unwrap_or_default());
    match (claimed.is_absolute().then(|| std::fs::metadata(claimed)), std::fs::metadata(&dot_git)) {
        (Some(Ok(a)), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// Looks at `worktree`'s registration without changing anything. One process
/// (in a container, one `docker exec`): not on the UI thread. A folder that is
/// not there is [`WorktreeHealth::Sound`] (other paths report it).
pub fn worktree_health(worktree: &Workdir) -> Result<WorktreeHealth> {
    if !worktree.is_dir() {
        return Ok(WorktreeHealth::Sound);
    }
    #[cfg(unix)]
    if let Workdir::Host(path) = worktree
        && registration_is_sound(path)
        && crate::fleet::git_read::head_resolves(path) == Some(true)
    {
        return Ok(WorktreeHealth::Sound);
    }
    let out = worktree.output("sh", &["-c", HEALTH_SH])?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match out.status.code() {
        Some(0) => Ok(WorktreeHealth::Sound),
        Some(HEALTH_DANGLING) => Ok(WorktreeHealth::Dangling { admin: stdout }),
        Some(HEALTH_CROSS_WIRED) => Ok(WorktreeHealth::CrossWired { admin: stdout }),
        Some(HEALTH_HEAD_UNRESOLVABLE) => Ok(WorktreeHealth::HeadUnresolvable { head_ref: stdout }),
        _ => bail!(
            "look at the registration of {worktree} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// Makes a worktree whose registration [`worktree_health`] found broken
/// usable again, losing nothing: `git worktree repair` from `repo` first (it
/// fixes a registration whose back-link moved, but cannot make one git
/// deleted), then, for a registration that is gone, the folder re-created for
/// the node's `branch` ([`REBUILD_REGISTRATION_SH`]); for a HEAD on a missing
/// branch, the branch made again from origin's. Returns what was done, for the
/// Activity and the log. An error names why it could not be, and nothing has
/// been deleted: the files are where they were.
pub fn heal_worktree(repo: Option<&Workdir>, worktree: &Workdir, branch: Option<&str>) -> Result<Vec<String>> {
    let health = worktree_health(worktree)?;
    let mut notes = Vec::new();
    let reason = match &health {
        WorktreeHealth::Sound => return Ok(notes),
        WorktreeHealth::Dangling { admin } => {
            format!("its .git file names {admin}, which no longer exists, so git cannot read it")
        }
        WorktreeHealth::CrossWired { admin } => {
            format!("its .git file names {admin}, which belongs to another folder, so git reads that folder's HEAD and index here")
        }
        WorktreeHealth::HeadUnresolvable { head_ref } => {
            format!("its HEAD ({}) names no commit", if head_ref.is_empty() { "no ref" } else { head_ref })
        }
    };
    if matches!(health, WorktreeHealth::Dangling { .. })
        && let Some(repo) = repo
    {
        let path = git_path_arg(worktree)?;
        // Not an error when it does nothing: it cannot make a deleted registration.
        let _ = repo.git_output(&["worktree", "repair", &path]);
        if worktree_health(worktree)? == WorktreeHealth::Sound {
            notes.push(format!("{worktree}: {reason}; `git worktree repair` fixed it"));
            return Ok(notes);
        }
    }
    let out = match &health {
        WorktreeHealth::Dangling { admin } => worktree.output(
            "sh",
            &["-c", REBUILD_REGISTRATION_SH, "sh", admin, branch.unwrap_or(""), &worktree.path_text()],
        )?,
        WorktreeHealth::CrossWired { admin } => worktree.output(
            "sh",
            &["-c", REBUILD_REGISTRATION_SH, "sh", admin, branch.unwrap_or(""), &worktree.path_text(), "cross"],
        )?,
        WorktreeHealth::HeadUnresolvable { head_ref } => worktree.output("sh", &["-c", REVIVE_HEAD_SH, "sh", head_ref])?,
        WorktreeHealth::Sound => unreachable!(),
    };
    if !out.status.success() {
        bail!(
            "{worktree} is broken ({reason}) and could not be mended: {}. Its files were not touched",
            String::from_utf8_lossy(&out.stdout).trim().to_string()
                + String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    if worktree_health(worktree)? != WorktreeHealth::Sound {
        bail!("{worktree} is broken ({reason}) and is still unreadable by git after it was mended. Its files were not touched");
    }
    let changed = worktree
        .git(&["status", "--porcelain", "--ignore-submodules=all"])
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    notes.push(format!(
        "{worktree}: {reason}; its registration was made again on {} ({changed} uncommitted change(s) are still there, untouched)",
        branch.unwrap_or("its branch")
    ));
    Ok(notes)
}

/// Stops git's own `gc` from forgetting worktrees whose folders it cannot
/// see: `gc.worktreePruneExpire=never` in `repo`'s configuration. A
/// repository shared between this machine and a dev container holds the
/// registrations of folders each side cannot see, and a `git gc --auto` (an
/// editor's fetch, a commit) on either side prunes the other's after three
/// months (gap 188). Returns a warning when it could not be set.
pub fn protect_registrations(repo: &Workdir) -> Option<String> {
    repo.git(&["config", "gc.worktreePruneExpire", "never"])
        .err()
        .map(|err| format!("could not stop git from pruning worktrees of {repo} (gc.worktreePruneExpire): {err:#}"))
}

/// Forget worktrees of `repo` whose folders no longer exist.
///
/// Never git's own `git worktree prune`: a repository bind-mounted into a dev
/// container holds the registrations of worktrees made on both sides
/// (Treehouse's slots under the container user's home, worktrees under this
/// machine's home), and each side sees only its own folders. A plain prune on
/// either side deletes the other's registrations while they are in use. So
/// only a registration whose folder's parent exists where the prune runs and
/// whose folder does not is forgotten: [`prune_host_registrations`] on this
/// machine, [`PRUNE_REGISTRATIONS_SH`] in a container or sandbox.
pub fn prune_git_worktrees(repo: &Workdir) -> Result<()> {
    prune_registrations(repo, None)
}

/// [`prune_git_worktrees`], also forgetting `named` (a worktree folder git
/// just refused to add at, so known to be on the side the prune runs on)
/// when it is missing, whatever its parent.
fn prune_registrations(repo: &Workdir, named: Option<&Path>) -> Result<()> {
    match repo {
        Workdir::Host(dir) => prune_host_registrations(dir, named),
        Workdir::Container { .. } | Workdir::Sandbox { .. } => {
            let named = named.map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
            let output = repo.output("sh", &["-c", PRUNE_REGISTRATIONS_SH, "sh", &named])?;
            if !output.status.success() {
                bail!(
                    "prune worktree registrations in {repo} failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            Ok(())
        }
    }
}

/// [`prune_host_registrations`]'s rule as a POSIX shell script, run in the
/// repository's directory inside a container or sandbox. `$1` is the folder
/// git named (empty for none).
const PRUNE_REGISTRATIONS_SH: &str = r#"set -u
named="$1"
common=$(git -c safe.directory='*' rev-parse --path-format=absolute --git-common-dir) || exit 1
for admin in "$common"/worktrees/*/; do
  [ -d "$admin" ] || continue
  admin="${admin%/}"
  [ -f "$admin/gitdir" ] || continue
  [ -e "$admin/locked" ] && continue
  target=$(cat "$admin/gitdir")
  [ -n "$target" ] || continue
  case "$target" in
    /*) ;;
    *) target="$admin/$target" ;;
  esac
  target="${target%/.git}"
  if [ -e "$target" ] || [ -L "$target" ]; then continue; fi
  if [ -d "$(dirname "$target")" ] || [ "$target" = "$named" ]; then
    rm -rf "$admin" || exit 1
  fi
done
"#;

/// Forget the worktree registrations of the repository at `repo` (on this
/// machine) whose worktree folder's parent exists here while the folder
/// itself does not: a parent that is missing too may be a directory of
/// another machine sharing the repository (a dev container), whose
/// worktrees only that side can judge. `also` is a worktree folder known to
/// be on this side (the one git just refused to add at), forgotten when
/// missing whatever its parent. Locked registrations are kept, as git keeps
/// them; a relative `gitdir` is relative to the registration's own folder.
/// The workspace's `prune-worktrees` script applies the same rule.
fn prune_host_registrations(repo: &Path, also: Option<&Path>) -> Result<()> {
    let common = run_git(
        &Workdir::Host(repo.to_path_buf()),
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let admin_root = PathBuf::from(common).join("worktrees");
    let entries = match std::fs::read_dir(&admin_root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(anyhow!(err).context(format!("read {}", admin_root.display()))),
    };
    for entry in entries {
        let admin = entry
            .with_context(|| format!("read {}", admin_root.display()))?
            .path();
        if !admin.is_dir() || admin.join("locked").exists() {
            continue;
        }
        let Ok(gitdir) = std::fs::read_to_string(admin.join("gitdir")) else {
            continue;
        };
        let gitdir = gitdir.trim();
        if gitdir.is_empty() {
            continue;
        }
        let mut target = admin.join(gitdir);
        if target.file_name().is_some_and(|name| name == ".git") {
            target.pop();
        }
        if target.symlink_metadata().is_ok() {
            continue;
        }
        let on_this_side = target.parent().is_some_and(Path::is_dir)
            || also.is_some_and(|also| comparable_host_path(also) == comparable_host_path(&target));
        if on_this_side {
            std::fs::remove_dir_all(&admin).with_context(|| {
                format!("forget missing worktree {} ({})", target.display(), admin.display())
            })?;
        }
    }
    Ok(())
}

/// `path` with `.` and `..` resolved lexically, for comparing a registered
/// worktree folder with the one git named.
fn comparable_host_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Whether `err` is git refusing to add a worktree because its registry
/// still lists one at that path whose directory is gone (deleted by hand, or
/// by a cleanup that didn't also unregister it). `git worktree prune` clears
/// the stale entry, and the same add then succeeds — so this is recoverable
/// without the user seeing it, unlike a real conflict or permission error.
fn is_stale_worktree_registration(message: &str) -> bool {
    message.contains("is a missing but already registered worktree")
}

/// The worktree folder git named in a stale-registration refusal
/// (`fatal: '<path>' is a missing but already registered worktree`).
fn stale_worktree_path(message: &str) -> Option<PathBuf> {
    let end = message.find("' is a missing but already registered worktree")?;
    let start = message[..end].rfind('\'')? + 1;
    Some(PathBuf::from(&message[start..end]))
}

/// [`prune_git_worktrees`] for `repo`, and, best-effort, for each of its
/// already-checked-out submodules too. Treehouse pools a submodule's
/// checkout the same way it pools the superproject's, so a submodule pool
/// slot whose directory was deleted without being deregistered leaves that
/// submodule's own worktree list stale — pruning only the superproject
/// would miss it, and the retry would fail again with the same error, just
/// deeper in the setup (submodule init instead of the top-level checkout).
///
/// Every repository is pruned by [`prune_registrations`], with `named` (the
/// folder git refused to add at) forgotten whatever its parent, so worktrees
/// made on the other side of a dev container's bind mount survive.
fn prune_worktrees_recursive(repo: &Workdir, named: Option<&Path>) {
    if let Err(err) = prune_registrations(repo, named) {
        tracing::warn!("prune worktrees in {repo}: {err:#}");
    }
    // A submodule not checked out here has nothing of its own to prune yet,
    // and `git submodule foreach` merely skips it. `git rev-parse` (not the
    // shell's `pwd`) so the path is git's native one on Windows too.
    let listing = match run_git(
        repo,
        &["submodule", "foreach", "--quiet", "--recursive", "git rev-parse --show-toplevel"],
    ) {
        Ok(listing) => listing,
        Err(err) => {
            tracing::warn!("list submodules to prune in {repo}: {err:#}");
            return;
        }
    };
    for submodule in listing.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let submodule = repo.at(submodule);
        if let Err(err) = prune_registrations(&submodule, named) {
            tracing::warn!("prune worktrees in {submodule}: {err:#}");
        }
    }
}

/// Run `f` (a worktree-add attempt); if it fails only because of a stale
/// registration in `repo`'s worktree list (or one of its submodules'),
/// prune and retry once.
fn retry_after_pruning_stale_worktree<T>(
    repo: &Workdir,
    f: impl Fn() -> Result<T>,
) -> Result<T> {
    match f() {
        Err(err) if is_stale_worktree_registration(&format!("{err:#}")) => {
            let message = format!("{err:#}");
            tracing::warn!(
                "stale worktree registration in {repo}; pruning and retrying: {message}"
            );
            prune_worktrees_recursive(repo, stale_worktree_path(&message).as_deref());
            let second = f();
            // Counted: the prune and retry is a git retry (`crate::git_retries`).
            let said = second.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default();
            tod_sandbox::git_retry::report(
                &repo.to_string(),
                "worktree add",
                tod_sandbox::git_retry::CLASS_STALE_WORKTREE,
                1,
                second.is_ok(),
                &said,
            );
            second
        }
        other => other,
    }
}

/// Whether git still lists `worktree` among `repo`'s worktrees.
fn is_registered_worktree(repo: &Workdir, worktree: &Workdir) -> Result<bool> {
    let output = run_git(repo, &["worktree", "list", "--porcelain"])?;
    let target = comparable_path(worktree);
    Ok(output
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(|listed| repo.at(listed))
        .any(|listed| comparable_path(&listed) == target || listed.same_location(worktree)))
}

/// Path text normalized for comparing git's output with stored paths.
fn comparable_path(path: &Workdir) -> String {
    match path {
        Workdir::Host(path) => {
            let text = strip_verbatim(path).to_string_lossy().replace('\\', "/");
            let text = text.trim_end_matches('/');
            if cfg!(windows) {
                text.to_lowercase()
            } else {
                text.to_string()
            }
        }
        Workdir::Container { path, .. } | Workdir::Sandbox { path, .. } => {
            path.trim_end_matches('/').to_string()
        }
    }
}

/// Return a Treehouse lease so the worktree goes back to the pool.
pub fn treehouse_return(
    worktree: &Workdir,
    treehouse: Option<&str>,
    lease_id: &str,
    settings: &TodSettings,
    paths: &TodPaths,
) -> Result<()> {
    let output = match worktree {
        Workdir::Host(path) => {
            let invocation = TreehouseInvocation::resolve(settings, paths)?;
            run_tracked_treehouse(&["return", &path.to_string_lossy(), "--if-lease-id", lease_id], || {
                invocation.command().arg("return").arg(path).arg("--if-lease-id").arg(lease_id).output().context("spawn treehouse return")
            })?
        }
        Workdir::Container { path, .. } | Workdir::Sandbox { path, .. } => run_container_treehouse(
            &worktree.at("/"),
            treehouse,
            &["return", path, "--if-lease-id", lease_id],
        )?,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("treehouse return failed: {}", stderr.trim());
    }
    Ok(())
}

/// `repo` checked to be a git repository: canonicalized on this machine;
/// inside a container, as given.
pub fn validate_git_repo(repo: &Workdir) -> Result<Workdir> {
    let checked = match repo {
        Workdir::Host(path) => Workdir::Host(
            path.canonicalize()
                .with_context(|| format!("repo path {}", path.display()))?,
        ),
        Workdir::Container { .. } | Workdir::Sandbox { .. } => repo.clone(),
    };
    run_git(&checked, &["rev-parse", "--git-dir"])?;
    Ok(checked)
}

#[cfg(test)]
mod tests {
    /// Gap 171: only a state file that is not there is "unknown"; one that is
    /// there and cannot be read is an error naming what failed.
    #[test]
    fn lease_state_is_unknown_only_for_an_absent_state_file() {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("pool/1/repo");
        std::fs::create_dir_all(&tree).unwrap();
        let tree = Workdir::Host(tree);
        assert_eq!(lease_state(&tree, "l").unwrap(), LeaseState::Unknown);
        // Present but unreadable as a file (a directory): cat fails, whatever it says.
        std::fs::create_dir(root.path().join("pool/treehouse-state.json")).unwrap();
        let err = format!("{:#}", lease_state(&tree, "l").unwrap_err());
        assert!(err.contains("read Treehouse's state"), "{err}");
    }

    /// Gap 171: a tree that cannot be run in (what a missing container is) is
    /// an error, not "unknown".
    #[test]
    fn lease_state_of_a_tree_that_cannot_be_reached_is_an_error() {
        let tree = Workdir::Host(std::path::PathBuf::from("/nonexistent-171/pool/1/repo"));
        assert!(lease_state(&tree, "l").is_err());
    }

    #[test]
    fn the_quick_branch_script_retries_a_transient_fetch_failure() {
        let s = super::quick_branch_script();
        assert!(s.contains(tod_sandbox::git_retry::FETCH_RETRY_SH));
        assert!(s.contains("tod_fetch_retry git fetch --quiet --no-recurse-submodules"));
        assert!(s.contains("GnuTLS recv error") && s.contains("cannot lock ref"));
        assert!(!s.contains("out=$(git fetch"));
    }

    #[test]
    fn a_missing_treehouse_is_a_problem_only_when_it_is_required() {
        let repo = Workdir::Host(std::path::PathBuf::from("/tmp/repo"));
        let mut settings = TodSettings::default();
        settings.treehouse_executable = Some(std::path::PathBuf::from("/nonexistent/treehouse"));
        settings.worktree_backend = WorktreeBackend::TreehouseWithGitFallback;
        assert_eq!(treehouse_problem(&repo, &settings, None), None);
        settings.worktree_backend = WorktreeBackend::GitOnly;
        assert_eq!(treehouse_problem(&repo, &settings, None), None);
        settings.worktree_backend = WorktreeBackend::TreehouseRequired;
        let problem = treehouse_problem(&repo, &settings, None).expect("required and missing");
        assert!(problem.contains("Treehouse required") && problem.contains("/nonexistent/treehouse"), "{problem}");
    }

    /// A Treehouse path the location names is used as given, and one that is
    /// not there is an error (never the PATH's, never git), under either
    /// Treehouse backend. Needs `TOD_TEST_DEV_CONTAINER` (any running container).
    #[test]
    fn a_configured_container_treehouse_is_used_or_is_an_error() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            eprintln!("skipped: TOD_TEST_DEV_CONTAINER is not set");
            return;
        };
        let repo = Workdir::container(&container, "/");
        assert_eq!(remote_treehouse(&repo, Some("/bin/sh")).unwrap().as_deref(), Some("/bin/sh"));
        let err = remote_treehouse(&repo, Some("/nonexistent/treehouse")).unwrap_err();
        assert!(format!("{err:#}").contains("(/nonexistent/treehouse) is not an executable file"), "{err:#}");
        let mut settings = TodSettings::default();
        for backend in [WorktreeBackend::TreehouseWithGitFallback, WorktreeBackend::TreehouseRequired] {
            settings.worktree_backend = backend;
            assert!(!treehouse_available_for(&repo, &settings, Some("/nonexistent/treehouse")));
            let problem = treehouse_problem(&repo, &settings, Some("/nonexistent/treehouse")).expect("missing");
            assert!(problem.contains("/nonexistent/treehouse"), "{problem}");
            assert_eq!(treehouse_problem(&repo, &settings, Some("/bin/sh")), None);
        }
        settings.worktree_backend = WorktreeBackend::GitOnly;
        assert_eq!(treehouse_problem(&repo, &settings, Some("/nonexistent/treehouse")), None);
    }

    #[test]
    fn creators_queue_on_the_lock_while_the_holder_progresses() {
        let root = crate::fleet::test_util::scratch_dir("tod-wt-lock-");
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        // Four callers at once, each holding for 300ms: the last waits about
        // a second, and none gives up while the holders progress.
        let handles: Vec<_> = (0..4)
            .map(|i| {
                let root = root.clone();
                let order = order.clone();
                std::thread::spawn(move || {
                    with_creation_lock(&root, "/repo", &format!("tod-n{i}"), Duration::from_secs(30), |progress| {
                        progress.phase("working");
                        order.lock().unwrap().push(format!("in{i}"));
                        std::thread::sleep(Duration::from_millis(300));
                        order.lock().unwrap().push(format!("out{i}"));
                        Ok(i)
                    })
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap().unwrap();
        }
        // Exclusion: every "in" is followed by its own "out".
        let order = order.lock().unwrap();
        for pair in order.chunks(2) {
            assert_eq!(pair[0].replace("in", ""), pair[1].replace("out", ""), "{order:?}");
        }
    }

    #[test]
    fn a_repository_the_holder_is_not_making_a_worktree_of_is_not_waited_on() {
        let root = crate::fleet::test_util::scratch_dir("tod-wt-lock-");
        with_creation_lock(&root, "/repo-a", "tod-a", Duration::from_secs(1), |_| {
            with_creation_lock(&root, "/repo-b", "tod-b", Duration::from_millis(100), |_| Ok(()))
        })
        .unwrap();
    }

    #[test]
    fn a_stuck_holder_is_named_when_the_wait_runs_out() {
        let root = crate::fleet::test_util::scratch_dir("tod-wt-lock-");
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = {
            let root = root.clone();
            std::thread::spawn(move || {
                with_creation_lock(&root, "/repo", "tod-stuck-node on branch task/stuck", Duration::from_secs(5), |progress| {
                    progress.phase("setting up submodules");
                    held_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                })
            })
        };
        held_rx.recv().unwrap();
        let err = with_creation_lock(&root, "/repo", "tod-late", Duration::from_millis(200), |_| Ok(())).unwrap_err();
        release_tx.send(()).unwrap();
        holder.join().unwrap().unwrap();
        assert!(is_lock_busy(&err), "{err:#}");
        let message = format!("{err:#}");
        assert!(
            message.contains("tod-stuck-node on branch task/stuck") && message.contains("setting up submodules"),
            "{message}"
        );
    }

    #[test]
    fn the_ui_thread_never_waits_for_the_lock() {
        let root = crate::fleet::test_util::scratch_dir("tod-wt-lock-");
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = {
            let root = root.clone();
            std::thread::spawn(move || {
                with_creation_lock(&root, "/repo", "tod-slow on branch task/slow", Duration::from_secs(5), |progress| {
                    progress.phase("adding the worktree");
                    held_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(())
                })
            })
        };
        held_rx.recv().unwrap();
        // A thread of its own stands for the UI thread.
        let root2 = root.clone();
        let ui = std::thread::spawn(move || {
            mark_current_thread_as_ui();
            let start = std::time::Instant::now();
            let result = with_creation_lock(&root2, "/repo", "tod-ui", Duration::from_secs(60), |_| Ok(()));
            (result, start.elapsed())
        });
        let (result, took) = ui.join().unwrap();
        release_tx.send(()).unwrap();
        holder.join().unwrap().unwrap();
        let err = result.unwrap_err();
        assert!(is_lock_busy(&err) && format!("{err:#}").contains("tod-slow on branch task/slow"), "{err:#}");
        assert!(took < Duration::from_secs(2), "{took:?}");
    }

    #[test]
    fn the_same_path_in_two_places_is_two_locks() {
        let root = crate::fleet::test_util::scratch_dir("tod-wt-lock-");
        let a = Workdir::sandbox("sb-a".to_string(), "/workspace/repo").to_string();
        let b = Workdir::sandbox("sb-b".to_string(), "/workspace/repo").to_string();
        let c = Workdir::container("dev-1".to_string(), "/workspace/repo").to_string();
        assert!(a != b && a != c);
        with_creation_lock(&root, &a, "tod-a", Duration::from_secs(1), |_| {
            with_creation_lock(&root, &b, "tod-b", Duration::from_millis(100), |_| {
                with_creation_lock(&root, &c, "tod-c", Duration::from_millis(100), |_| Ok(()))
            })
        })
        .unwrap();
    }

    #[test]
    fn a_holder_that_died_leaves_no_lock_behind() {
        let root = crate::fleet::test_util::scratch_dir("tod-wt-lock-");
        let failed: Result<()> = with_creation_lock(&root, "/repo", "tod-x", Duration::from_secs(1), |_| bail!("boom"));
        assert!(failed.is_err());
        with_creation_lock(&root, "/repo", "tod-y", Duration::from_millis(100), |_| Ok(())).unwrap();
    }

    use super::*;
    use std::fs;
    use std::process::Command as StdCommand;

    fn init_temp_repo() -> PathBuf {
        let dir = crate::fleet::test_util::scratch_dir("tod-wt-");
        tod_test_util::copy_of_repos("one-commit", &dir, make_temp_repo);
        dir
    }

    fn make_temp_repo(dir: &Path) {
        StdCommand::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&dir)
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["commit", "--allow-empty", "-m", "init"])
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .current_dir(&dir)
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["branch", "feature"])
            .current_dir(&dir)
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["branch", "dev"])
            .current_dir(&dir)
            .output()
            .unwrap();
    }

    fn git_in(dir: &Workdir, args: &[&str]) -> String {
        let mut all = vec![
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "protocol.file.allow=always",
        ];
        all.extend_from_slice(args);
        let out = dir.git_output(&all).unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A superproject on `main` with two submodules, `a` and `b`, both detached.
    fn repo_with_submodules() -> Workdir {
        let root = crate::fleet::test_util::scratch_dir("tod-wt-");
        tod_test_util::copy_of_repos("two-submodules", &root, |root| {
            for name in ["sub", "top"] {
                fs::create_dir(root.join(name)).unwrap();
                make_temp_repo(&root.join(name));
            }
            let top = Workdir::host(root.join("top"));
            git_in(&top, &["submodule", "add", "-q", "../sub", "a"]);
            git_in(&top, &["submodule", "add", "-q", "../sub", "b"]);
            git_in(&top, &["commit", "-q", "-m", "subs"]);
            git_in(&top, &["submodule", "update", "-q", "--checkout"]);
        });
        Workdir::host(root.join("top"))
    }

    #[test]
    fn lists_initialized_submodules_and_skips_those_without_a_checkout() {
        let top = repo_with_submodules();
        assert_eq!(submodule_paths(&top).unwrap(), vec!["a", "b"]);
        let host = top.host_path().unwrap().to_path_buf();
        let states = submodule_states(&top).unwrap();
        assert_eq!(states, vec![("a".to_string(), true), ("b".to_string(), true)]);
        // A submodule whose checkout is gone (a new worktree shares the
        // config but not the checkout) is declared, not initialized.
        git_in(&top, &["submodule", "deinit", "-q", "-f", "b"]);
        std::fs::remove_dir_all(host.join("b")).unwrap();
        std::fs::create_dir(host.join("b")).unwrap();
        assert_eq!(
            submodule_states(&top).unwrap(),
            vec![("a".to_string(), true), ("b".to_string(), false)]
        );
        assert_eq!(submodule_paths(&top).unwrap(), vec!["a"]);
    }

    #[test]
    fn a_pooled_submodule_uses_its_checkout_instead_of_git_metadata() {
        let top = repo_with_submodules();
        let sub = top.join("a");
        let common = sub.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]).unwrap();
        let pool = tempfile::tempdir().unwrap();
        let pooled_top = Workdir::host(pool.path().join("checkout"));
        top.git(&["worktree", "add", "--detach", &pooled_top.path_text()]).unwrap();
        let pooled = pooled_top.join("a");
        sub.git(&["worktree", "add", "--detach", &pooled.path_text()]).unwrap();
        sub.git(&["config", "extensions.worktreeConfig", "true"]).unwrap();
        // Reproduce the configuration in the dev container: the absorbed
        // submodule's shared, relative core.worktree resolves to its Git dir.
        let checkout = pooled.git(&["--work-tree=.", "rev-parse", "--show-toplevel"]).unwrap();
        assert_eq!(pooled.git(&["rev-parse", "--show-toplevel"]).unwrap(), common);
        assert!(!pooled.git(&["ls-files", "-o", "--exclude-standard"]).unwrap().is_empty());
        let main_checkout = sub.git(&["rev-parse", "--show-toplevel"]).unwrap();

        assert!(branch_submodules_from_origin(&pooled_top, "repair-test").unwrap().is_empty());

        assert_eq!(pooled.git(&["rev-parse", "--show-toplevel"]).unwrap(), checkout);
        assert_eq!(current_branch(&pooled).as_deref(), Some("repair-test"));
        assert_eq!(pooled.git(&["ls-files", "-o", "--exclude-standard"]).unwrap(), "");
        assert_eq!(sub.git(&["rev-parse", "--show-toplevel"]).unwrap(), main_checkout);
    }

    #[test]
    fn a_repository_without_submodules_lists_none() {
        let top = repo_with_submodules();
        let plain = top.host_path().unwrap().join("a");
        // `a` has no `.gitmodules` of its own.
        assert!(submodule_paths(&Workdir::Host(plain)).unwrap().is_empty());
    }

    #[test]
    fn submodules_get_the_branch_and_unused_ones_are_pruned() {
        let top = repo_with_submodules();
        git_in(&top, &["switch", "-q", "-c", "tod/x"]);
        assert!(branch_submodules(&top, "tod/x").unwrap().is_empty());
        let (a, b) = (top.join("a"), top.join("b"));
        assert_eq!(current_branch(&a).as_deref(), Some("tod/x"));
        assert_eq!(current_branch(&b).as_deref(), Some("tod/x"));

        git_in(&a, &["commit", "-q", "--allow-empty", "-m", "work"]);
        prune_submodule_branches(&top, "tod/x").unwrap();
        assert_eq!(current_branch(&a).as_deref(), Some("tod/x"), "used: kept");
        assert_eq!(current_branch(&b), None, "unused: detached again");
        assert!(!branch_exists(&b, "tod/x"));
    }

    /// A clone of a repository whose `feature` has one commit more than `main`.
    fn clone_with_remote_feature() -> (Workdir, String) {
        let origin = Workdir::host(init_temp_repo());
        git_in(&origin, &["switch", "-q", "feature"]);
        git_in(&origin, &["commit", "-q", "--allow-empty", "-m", "pushed work"]);
        let tip = git_in(&origin, &["rev-parse", "HEAD"]);
        git_in(&origin, &["switch", "-q", "main"]);
        let dir = crate::fleet::test_util::scratch_dir("tod-wt-clone-");
        let out = StdCommand::new("git")
            .args(["clone", "-q"])
            .arg(origin.host_path().unwrap())
            .arg(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        (Workdir::host(dir), tip)
    }

    fn upstream_of(repo: &Workdir, branch: &str) -> Option<String> {
        run_git(repo, &["rev-parse", "--abbrev-ref", &format!("{branch}@{{upstream}}")]).ok()
    }

    #[test]
    fn a_branch_on_origin_is_checked_out_from_it_and_linked() {
        let (clone, tip) = clone_with_remote_feature();
        checkout_branch(&clone, "feature").unwrap();
        assert_eq!(current_branch(&clone).as_deref(), Some("feature"));
        assert_eq!(run_git(&clone, &["rev-parse", "HEAD"]).unwrap(), tip);
        assert_eq!(upstream_of(&clone, "feature").as_deref(), Some("origin/feature"));

        // A branch only here gets no upstream.
        checkout_branch(&clone, "local-only").unwrap();
        assert_eq!(upstream_of(&clone, "local-only"), None);
    }

    #[test]
    fn an_existing_branch_is_linked_to_origin_of_the_same_name() {
        let (clone, _) = clone_with_remote_feature();
        git_in(&clone, &["branch", "--no-track", "feature", "main"]);
        assert_eq!(upstream_of(&clone, "feature"), None);
        checkout_branch(&clone, "feature").unwrap();
        assert_eq!(upstream_of(&clone, "feature").as_deref(), Some("origin/feature"));

        // Already on it, still unlinked: linked, and nothing else changes.
        git_in(&clone, &["branch", "--unset-upstream", "feature"]);
        let head = run_git(&clone, &["rev-parse", "HEAD"]).unwrap();
        checkout_branch(&clone, "feature").unwrap();
        assert_eq!(upstream_of(&clone, "feature").as_deref(), Some("origin/feature"));
        assert_eq!(run_git(&clone, &["rev-parse", "HEAD"]).unwrap(), head);
    }

    #[test]
    fn a_new_git_worktree_of_a_branch_on_origin_tracks_it() {
        let (clone, tip) = clone_with_remote_feature();
        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        let dest = worktree_dest_for(&data_root, &clone, "feature").unwrap();
        let path = git_worktree_add(&clone, &dest, "feature").unwrap();
        assert_eq!(run_git(&path, &["rev-parse", "HEAD"]).unwrap(), tip);
        assert_eq!(upstream_of(&path, "feature").as_deref(), Some("origin/feature"));
        let _ = fs::remove_dir_all(&data_root);
    }

    #[test]
    fn a_submodule_branch_on_origin_is_linked_and_never_pruned() {
        // The submodules' origin has a `feature` branch.
        let top = repo_with_submodules();
        // Its own `feature` predates the submodules.
        git_in(&top, &["branch", "-q", "-D", "feature"]);
        git_in(&top, &["switch", "-q", "-c", "feature"]);
        assert!(branch_submodules(&top, "feature").unwrap().is_empty());
        let a = top.join("a");
        assert_eq!(current_branch(&a).as_deref(), Some("feature"));
        assert_eq!(upstream_of(&a, "feature").as_deref(), Some("origin/feature"));
        prune_submodule_branches(&top, "feature").unwrap();
        assert_eq!(current_branch(&a).as_deref(), Some("feature"));
    }

    /// The origin of submodule `a`, and the commit it gets on `branch`
    /// after the superproject's checkout was made (a pull request's head).
    fn push_to_submodule_origin(top: &Workdir, branch: &str, file: &str) -> (Workdir, String) {
        let origin = Workdir::host(PathBuf::from(run_git(&top.join("a"), &["remote", "get-url", "origin"]).unwrap()));
        let was = run_git(&origin, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap();
        if run_git(&origin, &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}")]).is_ok() {
            git_in(&origin, &["switch", "-q", branch]);
        } else {
            git_in(&origin, &["switch", "-q", "-c", branch]);
        }
        git_in(&origin, &["commit", "-q", "--allow-empty", "-m", file]);
        let tip = git_in(&origin, &["rev-parse", "HEAD"]);
        git_in(&origin, &["switch", "-q", &was]);
        (origin, tip)
    }

    #[test]
    fn a_branch_pushed_after_the_checkout_was_made_is_fetched_and_tracked() {
        let top = repo_with_submodules();
        let (_, tip) = push_to_submodule_origin(&top, "task/x", "pr work");
        assert!(branch_submodules_from_origin(&top, "task/x").unwrap().is_empty());
        let a = top.join("a");
        assert_eq!(current_branch(&a).as_deref(), Some("task/x"));
        assert_eq!(git_in(&a, &["rev-parse", "HEAD"]), tip);
        assert_eq!(upstream_of(&a, "task/x").as_deref(), Some("origin/task/x"));
        // `b` shares the same origin, so it gets the branch too.
        assert_eq!(git_in(&top.join("b"), &["rev-parse", "HEAD"]), tip);
    }

    /// A submodule cloned with only its default branch in `origin`'s fetch
    /// refspec (as the workspace golden's are): `git switch --track` refuses
    /// the explicitly fetched `origin/<branch>` ("is not a branch"), so the
    /// upstream is written as config.
    #[test]
    fn a_branch_outside_the_fetch_refspec_is_still_tracked() {
        let top = repo_with_submodules();
        for sub in ["a", "b"] {
            git_in(
                &top.join(sub),
                &["config", "remote.origin.fetch", "+refs/heads/main:refs/remotes/origin/main"],
            );
        }
        let (_, tip) = push_to_submodule_origin(&top, "task/x", "pr work");
        assert!(branch_submodules_from_origin(&top, "task/x").unwrap().is_empty());
        let a = top.join("a");
        assert_eq!(current_branch(&a).as_deref(), Some("task/x"));
        assert_eq!(git_in(&a, &["rev-parse", "HEAD"]), tip);
        assert_eq!(upstream_of(&a, "task/x").as_deref(), Some("origin/task/x"));
    }

    #[test]
    fn a_branch_origin_lacks_is_made_at_the_pinned_commit() {
        let top = repo_with_submodules();
        let pinned = git_in(&top.join("a"), &["rev-parse", "HEAD"]);
        assert!(branch_submodules_from_origin(&top, "task/none").unwrap().is_empty());
        assert_eq!(git_in(&top.join("a"), &["rev-parse", "HEAD"]), pinned);
        assert_eq!(current_branch(&top.join("a")).as_deref(), Some("task/none"));
    }

    /// The retry count's node is a thread-local, which a spawned thread does
    /// not inherit: the per-submodule threads re-enter it, so a submodule's
    /// retried fetch is counted against the node (shepherd gap 49, rework).
    #[test]
    fn a_submodule_fetch_retried_on_a_spawned_thread_is_counted_against_the_node() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        tod_sandbox::git_retry::set_sink(std::sync::Arc::new(move |r| {
            sink.lock().unwrap().push(r);
            Ok(())
        }));
        let top = repo_with_submodules();
        git_in(&top.join("a"), &["remote", "set-url", "origin", "https://tod-no-such-host.invalid/r.git"]);
        crate::fleet::workdir::shorten_fetch_retries();
        let node = uuid::Uuid::new_v4();
        let _scope = crate::fleet::workdir::scope_retries_to_node(&node.to_string());
        assert!(branch_submodules_from_origin(&top, "task/x").is_err());
        let seen = seen.lock().unwrap();
        let mine: Vec<_> = seen.iter().filter(|r| r.node.as_deref() == Some(&node.to_string()[..])).collect();
        assert_eq!(mine.len(), 1, "the submodule's fetch is counted against the node, not against none: {seen:?}");
        assert_eq!((mine[0].op.as_str(), mine[0].recovered), ("fetch", false));
        assert!(mine[0].workdir.ends_with('a') || mine[0].workdir.contains("/a"), "{}", mine[0].workdir);
    }

    #[test]
    fn a_failed_fetch_is_an_error_naming_the_submodule() {
        let top = repo_with_submodules();
        git_in(&top.join("a"), &["remote", "set-url", "origin", "/nonexistent/origin"]);
        let err = format!("{:#}", branch_submodules_from_origin(&top, "task/x").unwrap_err());
        assert!(err.contains("fetch origin task/x in submodule") && err.contains("a"), "{err}");
        assert_ne!(current_branch(&top.join("a")).as_deref(), Some("task/x"), "nothing was branched");
    }

    #[test]
    fn a_local_branch_behind_origin_is_fast_forwarded() {
        let top = repo_with_submodules();
        let a = top.join("a");
        git_in(&a, &["switch", "-q", "-c", "task/x"]);
        let (_, tip) = push_to_submodule_origin(&top, "task/x", "later");
        // Checked out: moved with the working tree.
        branch_submodules_from_origin(&top, "task/x").unwrap();
        assert_eq!(git_in(&a, &["rev-parse", "HEAD"]), tip);
        // Not checked out: the branch moves.
        git_in(&a, &["switch", "-q", "--detach"]);
        let (_, tip2) = push_to_submodule_origin(&top, "task/x", "later still");
        sync_branch_with_origin(&a, "task/x").unwrap();
        assert_eq!(git_in(&a, &["rev-parse", "refs/heads/task/x"]), tip2);
    }

    #[test]
    fn a_diverged_local_branch_is_an_error_naming_both_commits() {
        let top = repo_with_submodules();
        let a = top.join("a");
        git_in(&a, &["switch", "-q", "-c", "task/x"]);
        git_in(&a, &["commit", "-q", "--allow-empty", "-m", "mine"]);
        let local = git_in(&a, &["rev-parse", "HEAD"]);
        let (_, remote) = push_to_submodule_origin(&top, "task/x", "theirs");
        let err = format!("{:#}", branch_submodules_from_origin(&top, "task/x").unwrap_err());
        assert!(err.contains(&local) && err.contains(&remote) && err.contains("diverged"), "{err}");
        assert_eq!(git_in(&a, &["rev-parse", "HEAD"]), local, "unpushed work is left alone");
    }

    #[test]
    fn a_stale_record_of_a_deleted_origin_branch_is_dropped() {
        let top = repo_with_submodules();
        let a = top.join("a");
        let (origin, _) = push_to_submodule_origin(&top, "task/x", "pr work");
        git_in(&a, &["fetch", "-q", "origin"]);
        git_in(&origin, &["branch", "-q", "-D", "task/x"]);
        branch_submodules_from_origin(&top, "task/x").unwrap();
        assert!(run_git(&a, &["rev-parse", "--verify", "-q", "refs/remotes/origin/task/x"]).is_err());
        assert_eq!(upstream_of(&a, "task/x"), None);
    }

    /// The one-call script a sandbox runs, run here on the host.
    #[cfg(unix)]
    fn run_quick_script(top: &Workdir, branch: &str) -> std::process::Output {
        let key = start_key(branch);
        // A submodule's `git` refuses a local-path origin unless told otherwise.
        let script = format!(
            "export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=protocol.file.allow GIT_CONFIG_VALUE_0=always\n{}",
            quick_branch_script()
        );
        top.output("sh", &["-c", &script, "sh", branch, &key]).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn the_quick_script_fetches_a_branch_pushed_meanwhile_before_deciding() {
        let top = repo_with_submodules();
        let (_, tip) = push_to_submodule_origin(&top, "task/x", "pr work");
        // The branch is on origin now: the script leaves it to the careful path (exit 7)...
        let out = run_quick_script(&top, "task/x");
        assert!(!out.status.success(), "{out:?}");
        assert_ne!(out.status.code(), Some(FETCH_FAILED_EXIT), "{out:?}");
        // ...which finds it, because the script fetched it.
        assert_eq!(git_in(&top.join("a"), &["rev-parse", "refs/remotes/origin/task/x"]), tip);
        branch_submodules(&top, "task/x").unwrap();
        assert_eq!(git_in(&top.join("a"), &["rev-parse", "HEAD"]), tip);
    }

    #[cfg(unix)]
    #[test]
    fn the_quick_script_branches_every_submodule_when_origin_has_no_branch() {
        let top = repo_with_submodules();
        let out = run_quick_script(&top, "task/none");
        assert!(out.status.success(), "{out:?}");
        for sub in ["a", "b"] {
            assert_eq!(current_branch(&top.join(sub)).as_deref(), Some("task/none"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_quick_script_fails_loudly_when_a_fetch_fails() {
        let top = repo_with_submodules();
        git_in(&top.join("b"), &["remote", "set-url", "origin", "/nonexistent/origin"]);
        let out = run_quick_script(&top, "task/x");
        assert_eq!(out.status.code(), Some(FETCH_FAILED_EXIT), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("submodule b") && err.contains("failed"), "{err}");
    }

    #[test]
    fn rename_moves_the_branch_in_the_superproject_and_submodules() {
        let top = repo_with_submodules();
        git_in(&top, &["switch", "-q", "-c", "tod/x"]);
        branch_submodules(&top, "tod/x").unwrap();
        git_in(
            &top.join("a"),
            &["commit", "-q", "--allow-empty", "-m", "work"],
        );

        assert!(
            rename_branch(&top, "tod/x", "renamed/y")
                .unwrap()
                .is_empty()
        );
        for repo in [top.clone(), top.join("a"), top.join("b")] {
            assert_eq!(current_branch(&repo).as_deref(), Some("renamed/y"));
            assert!(!branch_exists(&repo, "tod/x"));
        }
        // The start mark moved with the branch, so pruning still recognizes `b`.
        prune_submodule_branches(&top, "renamed/y").unwrap();
        assert_eq!(current_branch(&top.join("b")), None);
    }

    #[test]
    fn rename_refuses_a_name_taken_in_a_submodule_and_changes_nothing() {
        let top = repo_with_submodules();
        git_in(&top, &["switch", "-q", "-c", "tod/x"]);
        branch_submodules(&top, "tod/x").unwrap();
        git_in(&top.join("b"), &["branch", "taken"]);

        let err = rename_branch(&top, "tod/x", "taken").unwrap_err();
        assert!(format!("{err:#}").contains("already exists"), "{err:#}");
        for repo in [top.clone(), top.join("a"), top.join("b")] {
            assert_eq!(current_branch(&repo).as_deref(), Some("tod/x"));
        }
    }

    #[test]
    fn git_worktree_reuses_existing_checkout() {
        let repo = Workdir::host(init_temp_repo());
        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        let dest = worktree_dest_for(&data_root, &repo, "feature").unwrap();
        let first = git_worktree_add(&repo, &dest, "feature").unwrap();
        checkout_branch(&first, "feature").unwrap();

        let dest2 = worktree_dest_for(&data_root, &repo, "feature").unwrap();
        let second = git_worktree_add(&repo, &dest2, "feature").unwrap();
        assert!(first.same_location(&second));

        let _ = fs::remove_dir_all(repo.host_path().unwrap());
        let _ = fs::remove_dir_all(&data_root);
    }

    #[test]
    fn git_worktree_reuses_primary_repo_when_branch_checked_out() {
        let repo = Workdir::host(init_temp_repo());
        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        let dest = worktree_dest_for(&data_root, &repo, "main").unwrap();
        let path = git_worktree_add(&repo, &dest, "main").unwrap();
        assert!(path.same_location(&repo));
        assert!(!dest.is_dir());
        let _ = fs::remove_dir_all(repo.host_path().unwrap());
        let _ = fs::remove_dir_all(&data_root);
    }

    /// A repository inside a dev container gets its worktree there, under
    /// `.worktrees/`, kept out of its `git status`. Needs a running container
    /// with git: `TOD_TEST_DEV_CONTAINER=<name>`.
    #[test]
    fn a_repository_in_a_dev_container_gets_its_worktree_there() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            eprintln!("skipping: TOD_TEST_DEV_CONTAINER is not set");
            return;
        };
        let dir = format!("/tmp/tod-wt-{}", uuid::Uuid::new_v4());
        let scratch = Workdir::container(&container, "/tmp");
        let out = scratch
            .output(
                "sh",
                &[
                    "-c",
                    "git init -q -b main \"$1\" && cd \"$1\" && git -c user.name=t -c user.email=t@t commit -q --allow-empty -m init",
                    "sh",
                    &dir,
                ],
            )
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

        let repo = validate_git_repo(&Workdir::container(&container, &dir)).unwrap();
        let data_root = std::env::temp_dir();
        let handle = git_worktree(&data_root, &repo, "task/in-container").unwrap();
        assert_eq!(handle.path.container_name(), Some(container.as_str()));
        assert_eq!(handle.path.path_text(), format!("{dir}/.worktrees/task_in-container"));
        assert!(handle.path.is_dir());
        assert_eq!(
            run_git(&handle.path, &["branch", "--show-current"]).unwrap(),
            "task/in-container"
        );
        assert_eq!(run_git(&repo, &["status", "--porcelain"]).unwrap(), "");

        // Asking again reuses it.
        let again = git_worktree(&data_root, &repo, "task/in-container").unwrap();
        assert!(again.path.same_location(&handle.path));

        remove_git_worktree(&repo, &handle.path).unwrap();
        assert!(!handle.path.is_dir());
        let _ = scratch.output("rm", &["-rf", &dir]);
    }

    /// Git in a dev container works on a repository some other user owns
    /// (as a bind mount can briefly report), where it would otherwise stop
    /// with "dubious ownership". Needs `TOD_TEST_DEV_CONTAINER`, as above.
    #[test]
    fn git_in_a_dev_container_ignores_who_owns_the_repository() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            eprintln!("skipping: TOD_TEST_DEV_CONTAINER is not set");
            return;
        };
        let dir = format!("/tmp/tod-own-{}", uuid::Uuid::new_v4());
        let as_root = |script: &str| {
            StdCommand::new("docker")
                .args(["exec", "-u", "root", &container, "sh", "-c", script, "sh", &dir])
                .output()
                .unwrap()
        };
        let out = as_root(
            "git init -q -b main \"$1\" && cd \"$1\" && git -c user.name=t -c user.email=t@t commit -q --allow-empty -m init && chown -R 4321 \"$1\" && chmod -R a+rwX \"$1\"",
        );
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let scratch = Workdir::container(&container, "/tmp");
        let plain = scratch.output("git", &["-C", &dir, "rev-parse", "HEAD"]).unwrap();
        assert!(!plain.status.success(), "the container's git should check ownership");

        let repo = Workdir::container(&container, &dir);
        assert_eq!(run_git(&repo, &["branch", "--show-current"]).unwrap(), "main");

        // So does git a program run there starts itself (Treehouse), and git
        // config the container already puts in the environment still applies.
        let out = scratch
            .output(
                "env",
                &[
                    "GIT_CONFIG_COUNT=1",
                    "GIT_CONFIG_KEY_0=tod.test",
                    "GIT_CONFIG_VALUE_0=kept",
                    "sh",
                    "-c",
                    CONTAINER_GIT_CONFIG_ENV,
                    "sh",
                    "sh",
                    "-c",
                    "git -C \"$1\" rev-parse --abbrev-ref HEAD && git config tod.test",
                    "sh",
                    &dir,
                ],
            )
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "main\nkept");
        as_root("rm -rf \"$1\"");
    }

    #[test]
    fn a_lease_asks_for_submodules_only_when_the_repository_has_them() {
        let repo = Workdir::host(init_temp_repo());
        assert!(!has_gitmodules(&repo));
        assert!(!lease_args("h", false).contains(&"--submodules"));
        fs::write(repo.host_path().unwrap().join(".gitmodules"), "").unwrap();
        assert!(has_gitmodules(&repo));
        assert_eq!(
            lease_args("h", true),
            ["get", "--lease", "--lease-holder", "h", "--json", "--submodules"]
        );
        let _ = fs::remove_dir_all(repo.host_path().unwrap());
    }

    /// A repository with a submodule that has its own submodule, the way a
    /// worktree comes back when nothing set its submodules up.
    fn repo_with_nested_submodules() -> (Workdir, Vec<PathBuf>) {
        // SAFETY: every test that sets it sets the same values.
        unsafe {
            std::env::set_var("GIT_CONFIG_COUNT", "1");
            std::env::set_var("GIT_CONFIG_KEY_0", "protocol.file.allow");
            std::env::set_var("GIT_CONFIG_VALUE_0", "always");
        }
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "add"];
        let url = |p: &Path| p.to_string_lossy().replace('\\', "/");
        let leaf = init_temp_repo();
        let mid = init_temp_repo();
        let mid_dir = Workdir::host(mid.clone());
        run_git(&mid_dir, &["submodule", "add", "-q", &url(&leaf), "leaf"]).unwrap();
        run_git(&mid_dir, &commit).unwrap();
        let top = init_temp_repo();
        let repo = Workdir::host(top.clone());
        run_git(&repo, &["submodule", "add", "-q", &url(&mid), "mid"]).unwrap();
        run_git(&repo, &commit).unwrap();
        (repo, vec![top, mid, leaf])
    }

    #[test]
    fn an_uninitialized_nested_submodule_is_set_up_and_put_on_the_branch() {
        let (repo, dirs) = repo_with_nested_submodules();
        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        // A bare `git worktree add`, like a pool worktree nobody initialized.
        let bare = worktree_dest_for(&data_root, &repo, "bare").unwrap();
        run_git(&repo, &["worktree", "add", "-q", "--detach", &git_path_arg(&bare).unwrap()])
            .unwrap();
        assert!(submodule_dirs(&bare).unwrap().is_empty());
        init_submodules(&bare).unwrap();
        assert_eq!(submodule_dirs(&bare).unwrap().len(), 2);

        let no_shared = |_: &str, _: &str| Ok(None);
        let settings = TodSettings::default();
        crate::paths::set_data_root(data_root.clone());
        let paths = TodPaths::discover().unwrap();
        crate::paths::clear_data_root_override();
        let handle = ensure_worktree(
            &no_shared,
            WorktreeBackend::GitOnly,
            &settings,
            &paths,
            &data_root,
            &repo,
            None,
            "task/nested",
            "tod-test",
        )
        .unwrap();
        assert!(handle.warnings.is_empty(), "{:?}", handle.warnings);
        let subs = submodule_dirs(&handle.path).unwrap();
        assert_eq!(subs.len(), 2);
        for sub in &subs {
            assert_eq!(current_branch(sub).as_deref(), Some("task/nested"), "{sub}");
        }

        for dir in dirs {
            let _ = fs::remove_dir_all(dir);
        }
        let _ = fs::remove_dir_all(&data_root);
    }

    #[test]
    fn a_new_git_worktree_has_its_submodules() {
        let sub = init_temp_repo();
        let repo = Workdir::host(init_temp_repo());
        let host = repo.host_path().unwrap().to_path_buf();
        // Submodules from a local path need the file protocol allowed, and a
        // submodule clone reads no repository config, only the environment.
        // SAFETY: every test that sets it sets the same values.
        unsafe {
            std::env::set_var("GIT_CONFIG_COUNT", "1");
            std::env::set_var("GIT_CONFIG_KEY_0", "protocol.file.allow");
            std::env::set_var("GIT_CONFIG_VALUE_0", "always");
        }
        let url = sub.to_string_lossy().replace('\\', "/");
        run_git(&repo, &["submodule", "add", "-q", &url, "sub"]).unwrap();
        run_git(
            &repo,
            &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "add sub"],
        )
        .unwrap();

        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        let handle = git_worktree(&data_root, &repo, "with-sub").unwrap();
        let subs = submodule_dirs(&handle.path).unwrap();
        assert_eq!(subs.len(), 1, "submodule not initialized in {}", handle.path);
        assert!(run_git(&subs[0], &["rev-parse", "HEAD"]).is_ok());

        let _ = fs::remove_dir_all(&host);
        let _ = fs::remove_dir_all(&sub);
        let _ = fs::remove_dir_all(&data_root);
    }

    /// Needs `TOD_TEST_DEV_CONTAINER_TREEHOUSE`: a running container with
    /// git and a `treehouse` on its `PATH`.
    #[test]
    fn a_repository_in_a_dev_container_leases_from_its_treehouse() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER_TREEHOUSE") else {
            eprintln!("skipping: TOD_TEST_DEV_CONTAINER_TREEHOUSE is not set");
            return;
        };
        let dir = format!("/tmp/tod-th-{}", uuid::Uuid::new_v4());
        let scratch = Workdir::container(&container, "/tmp");
        let out = scratch
            .output(
                "sh",
                &[
                    "-c",
                    "git init -q -b main \"$1\" && cd \"$1\" && git -c user.name=t -c user.email=t@t commit -q --allow-empty -m init",
                    "sh",
                    &dir,
                ],
            )
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

        use crate::paths::{clear_data_root_override, set_data_root};
        let repo = Workdir::container(&container, &dir);
        let data_root = tod_test_util::scratch_dir(format!("tod-th-data-{}", uuid::Uuid::new_v4()));
        set_data_root(data_root.clone());
        let paths = TodPaths::discover().unwrap();
        clear_data_root_override();
        let settings = TodSettings::default();
        assert!(treehouse_available_for(&repo, &settings, None));

        let handle = treehouse_get_lease(&repo, None, "tod-test", &settings, &paths).unwrap();
        assert_eq!(handle.path.container_name(), Some(container.as_str()));
        assert!(handle.path.is_dir());
        let lease = handle.lease.expect("a lease");
        assert_eq!(lease.lease_holder, "tod-test");

        treehouse_return(&handle.path, None, &lease.lease_id, &settings, &paths).unwrap();
        let _ = scratch.output("rm", &["-rf", &dir]);
        let _ = fs::remove_dir_all(&data_root);
    }

    /// Needs `TOD_TEST_DEV_CONTAINER_TREEHOUSE`, as above.
    #[test]
    fn a_leased_worktree_in_a_dev_container_has_its_submodules() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER_TREEHOUSE") else {
            eprintln!("skipping: TOD_TEST_DEV_CONTAINER_TREEHOUSE is not set");
            return;
        };
        let dir = format!("/tmp/tod-th-sub-{}", uuid::Uuid::new_v4());
        let scratch = Workdir::container(&container, "/tmp");
        let script = r#"set -e
mkdir -p "$1" && cd "$1"
git init -q -b main sub && git -C sub -c user.name=t -c user.email=t@t commit -q --allow-empty -m sub
git init -q -b main main && cd main
git -c protocol.file.allow=always submodule add -q "$1/sub" sub
git -c user.name=t -c user.email=t@t commit -q -m 'add sub'"#;
        let out = scratch.output("sh", &["-c", script, "sh", &dir]).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

        use crate::paths::{clear_data_root_override, set_data_root};
        let repo = Workdir::container(&container, format!("{dir}/main"));
        assert!(has_gitmodules(&repo));
        let data_root = tod_test_util::scratch_dir(format!("tod-th-data-{}", uuid::Uuid::new_v4()));
        set_data_root(data_root.clone());
        let paths = TodPaths::discover().unwrap();
        clear_data_root_override();
        let settings = TodSettings::default();

        let no_shared = |_: &str, _: &str| Ok(None);
        let handle = ensure_worktree(
            &no_shared,
            WorktreeBackend::TreehouseRequired,
            &settings,
            &paths,
            &data_root,
            &repo,
            None,
            "task/with-sub",
            "tod-test",
        )
        .unwrap();
        assert!(handle.warnings.is_empty(), "{:?}", handle.warnings);
        let subs = submodule_dirs(&handle.path).unwrap();
        assert_eq!(subs.len(), 1, "submodule not initialized in {}", handle.path);
        assert_eq!(current_branch(&subs[0]).as_deref(), Some("task/with-sub"));

        let lease = handle.lease.expect("a lease");
        treehouse_return(&handle.path, None, &lease.lease_id, &settings, &paths).unwrap();
        let _ = scratch.output("rm", &["-rf", &dir]);
        let _ = fs::remove_dir_all(&data_root);
    }

    #[test]
    fn validate_interview_workspace_accepts_existing_worktree() {
        let repo = Workdir::host(init_temp_repo());
        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        let dest = worktree_dest_for(&data_root, &repo, "feature").unwrap();
        let _ = git_worktree_add(&repo, &dest, "feature").unwrap();
        validate_interview_workspace(repo.host_path().unwrap(), "feature").unwrap();
        let _ = fs::remove_dir_all(repo.host_path().unwrap());
        let _ = fs::remove_dir_all(&data_root);
    }

    #[test]
    fn validate_interview_workspace_accepts_primary_checkout() {
        let repo = Workdir::host(init_temp_repo());
        validate_interview_workspace(repo.host_path().unwrap(), "main").unwrap();
        let _ = fs::remove_dir_all(repo.host_path().unwrap());
    }

    #[test]
    fn git_worktree_add_and_checkout() {
        let repo = Workdir::host(init_temp_repo());
        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        let dest = worktree_dest_for(&data_root, &repo, "feature").unwrap();
        let path = git_worktree_add(&repo, &dest, "feature").unwrap();
        checkout_branch(&path, "feature").unwrap();
        let branch = run_git(&path, &["branch", "--show-current"]).unwrap();
        assert_eq!(branch, "feature");
        let _ = fs::remove_dir_all(repo.host_path().unwrap());
        let _ = fs::remove_dir_all(&data_root);
    }

    /// The registrations folder of the worktree at `path` in `repo`.
    fn registration_of(repo: &Path, path: &Path) -> PathBuf {
        let name = path.file_name().unwrap();
        let admin = repo.join(".git/worktrees").join(name);
        assert!(admin.join("gitdir").is_file(), "no registration at {}", admin.display());
        admin
    }

    fn add_host_worktree(repo: &Path, path: &Path, branch: &str) {
        let out = StdCommand::new("git")
            .args(["worktree", "add", "-b", branch])
            .arg(path)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    /// Gap 188: a pool slot whose registration is gone is registered again by
    /// the pool repair, so Treehouse's add at it is no longer refused.
    #[test]
    fn the_pool_repair_registers_a_slot_whose_registration_was_deleted() {
        let repo = init_temp_repo();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let slot = pool.join("1").join("workspace");
        std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
        let out = StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(&repo).output().unwrap();
        assert!(out.status.success());
        // A second slot, leased to a node, lost its registration too (gap 199).
        let held = pool.join("2").join("workspace");
        std::fs::create_dir_all(held.parent().unwrap()).unwrap();
        let out = StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&held).current_dir(&repo).output().unwrap();
        assert!(out.status.success());
        for dir in [&slot, &held] {
            let gitfile = std::fs::read_to_string(dir.join(".git")).unwrap();
            std::fs::remove_dir_all(gitfile.trim().trim_start_matches("gitdir: ")).unwrap();
        }
        std::fs::write(
            pool.join("treehouse-state.json"),
            format!(
                r#"{{"worktrees":[{{"path":"{}","kind":"root","leased":false}},{{"path":"{}","kind":"root","leased":true,"lease_id":"l","lease_holder":"h"}}]}}"#,
                slot.display(),
                held.display()
            ),
        )
        .unwrap();
        let slot_dir = Workdir::host(slot.clone());
        let held_dir = Workdir::host(held.clone());
        assert!(matches!(worktree_health(&slot_dir).unwrap(), WorktreeHealth::Dangling { .. }));
        let pool_text = pool.to_string_lossy().into_owned();
        let leased = leased_slot_paths(&Workdir::host(repo.clone()), &pool_text).unwrap();
        assert_eq!(leased, vec![held.to_string_lossy().into_owned()]);
        let mut args = vec!["-c", REPAIR_POOL_SH, "sh", pool_text.as_str()];
        args.extend(leased.iter().map(String::as_str));
        let out = Workdir::host(repo).output("sh", &args).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(worktree_health(&slot_dir).unwrap(), WorktreeHealth::Sound);
        assert!(slot_dir.git(&["rev-parse", "HEAD"]).is_ok());
        assert!(
            matches!(worktree_health(&held_dir).unwrap(), WorktreeHealth::Dangling { .. }),
            "a leased slot was registered on origin's head"
        );
    }

    /// Gap 200: a slot whose `.git` names another folder's registration is
    /// detected, and mended by a registration of its own, leaving the owner's.
    #[test]
    fn a_cross_wired_slot_is_detected_and_given_a_registration_of_its_own() {
        let repo = init_temp_repo();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let mut slots = Vec::new();
        for n in ["1", "2"] {
            let slot = pool.join(n).join("workspace");
            std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
            let out = StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(&repo).output().unwrap();
            assert!(out.status.success());
            slots.push(slot);
        }
        let first = std::fs::read_to_string(slots[0].join(".git")).unwrap();
        std::fs::write(slots[1].join(".git"), &first).unwrap();
        let second = Workdir::host(slots[1].clone());
        assert!(matches!(worktree_health(&second).unwrap(), WorktreeHealth::CrossWired { .. }));
        assert_eq!(worktree_health(&Workdir::host(slots[0].clone())).unwrap(), WorktreeHealth::Sound);
        assert!(StdCommand::new("git").args(["branch", "node-branch"]).current_dir(&repo).output().unwrap().status.success());
        let notes = heal_worktree(Some(&Workdir::host(repo.clone())), &second, Some("node-branch")).unwrap();
        assert!(notes.iter().any(|n| n.contains("belongs to another folder")), "{notes:?}");
        assert_eq!(worktree_health(&second).unwrap(), WorktreeHealth::Sound);
        assert_eq!(worktree_health(&Workdir::host(slots[0].clone())).unwrap(), WorktreeHealth::Sound);
        assert_eq!(current_branch(&second), Some("node-branch".to_string()));
        assert_ne!(
            std::fs::read_to_string(slots[0].join(".git")).unwrap(),
            std::fs::read_to_string(slots[1].join(".git")).unwrap()
        );
    }

    /// Gap 200: the pool repair gives a free cross-wired slot a registration of its own.
    #[test]
    fn the_pool_repair_unties_a_free_cross_wired_slot() {
        let repo = init_temp_repo();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let mut slots = Vec::new();
        for n in ["1", "2"] {
            let slot = pool.join(n).join("workspace");
            std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
            assert!(StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(&repo).output().unwrap().status.success());
            slots.push(slot);
        }
        std::fs::write(slots[1].join(".git"), std::fs::read_to_string(slots[0].join(".git")).unwrap()).unwrap();
        let pool_text = pool.to_string_lossy().into_owned();
        let out = Workdir::host(repo).output("sh", &["-c", REPAIR_POOL_SH, "sh", pool_text.as_str()]).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        for slot in &slots {
            assert_eq!(worktree_health(&Workdir::host(slot.clone())).unwrap(), WorktreeHealth::Sound);
        }
    }

    /// Gap 205: a slot folder Treehouse's state does not record (a lease cut
    /// short) is removed when clean, kept with an error naming its files when
    /// it holds work, and a recorded slot is never touched.
    #[test]
    fn an_orphan_slot_is_removed_when_clean_and_kept_when_it_holds_work() {
        let repo = init_temp_repo();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let mk = |n: &str| {
            let slot = pool.join(n).join("workspace");
            std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
            let out = StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(&repo).output().unwrap();
            assert!(out.status.success());
            slot
        };
        let leased = mk("1");
        std::fs::write(leased.join("work.txt"), "a node's work").unwrap();
        let clean_orphan = mk("2");
        // The state records only slot 1.
        std::fs::write(
            pool.join("treehouse-state.json"),
            format!(r#"{{"worktrees":[{{"path":"{}","kind":"root","leased":true,"lease_id":"l","lease_holder":"h"}}]}}"#, leased.display()),
        )
        .unwrap();
        let pool_text = pool.to_string_lossy().into_owned();
        let host = Workdir::host(repo.clone());
        let done = resolve_orphan_slots(&host, &pool_text).unwrap();
        assert!(done.contains("orphans=1"), "{done}");
        assert!(!clean_orphan.exists(), "a clean orphan was kept");
        assert!(leased.join("work.txt").is_file(), "a recorded slot was touched");
        assert!(!registration_of_exists(&repo, "2"), "the orphan's registration stayed");

        // An orphan with work is refused, naming the folder and its files.
        let dirty_orphan = mk("3");
        std::fs::write(dirty_orphan.join("precious.txt"), "work").unwrap();
        let err = resolve_orphan_slots(&host, &pool_text).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains(&dirty_orphan.to_string_lossy().into_owned()) && text.contains("precious.txt"), "{text}");
        assert!(dirty_orphan.join("precious.txt").is_file());
        assert!(leased.join("work.txt").is_file());
    }

    /// Gap 205: two orphan folders sharing one registration (the cross-wired
    /// shape) are both resolved, and the pool takes a new worktree there again.
    #[test]
    fn a_cross_wired_orphan_is_removed_and_the_slot_is_free_again() {
        let repo = init_temp_repo();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let mut slots = Vec::new();
        for n in ["1", "2"] {
            let slot = pool.join(n).join("workspace");
            std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
            assert!(StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(&repo).output().unwrap().status.success());
            slots.push(slot);
        }
        std::fs::write(slots[1].join(".git"), std::fs::read_to_string(slots[0].join(".git")).unwrap()).unwrap();
        std::fs::write(pool.join("treehouse-state.json"), r#"{"worktrees":[]}"#).unwrap();
        let pool_text = pool.to_string_lossy().into_owned();
        let done = resolve_orphan_slots(&Workdir::host(repo.clone()), &pool_text).unwrap();
        assert!(done.contains("orphans=2"), "{done}");
        assert!(!slots[0].exists() && !slots[1].exists());
        let again = StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slots[1]).current_dir(&repo).output().unwrap();
        assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));
    }

    /// A pool slot of `top` at `<pool>/<n>/workspace`, detached, with a
    /// worktree of submodule `a` of its own at `a` (as Treehouse leases it).
    fn slot_with_submodule(top: &Path, pool: &Path, n: &str) -> PathBuf {
        let slot = pool.join(n).join("workspace");
        std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
        let out = StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(top).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let out = StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(slot.join("a")).current_dir(top.join("a")).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        slot
    }

    fn write_state(pool: &Path, leased: &[&Path]) {
        let entries: Vec<String> = leased
            .iter()
            .map(|p| format!(r#"{{"path":"{}","kind":"root","leased":true,"lease_id":"l","lease_holder":"h"}}"#, p.display()))
            .collect();
        std::fs::write(pool.join("treehouse-state.json"), format!(r#"{{"worktrees":[{}]}}"#, entries.join(","))).unwrap();
    }

    /// Gap 210: an orphan whose submodule `.git` names the registration of
    /// another slot (its tree empty, every file a staged deletion in the
    /// borrowed index) holds no work of its own: it is removed, the other
    /// slot's submodule registration stays, and the pool takes a lease again.
    /// A submodule that is truly dirty through its own registration still
    /// keeps the orphan, named with its files.
    #[test]
    fn an_orphan_whose_submodule_is_cross_wired_holds_no_work_and_the_owner_keeps_its_registration() {
        let top_dir = repo_with_submodules();
        let top = top_dir.host_path().unwrap().to_path_buf();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let owner = slot_with_submodule(&top, &pool, "42");
        write_state(&pool, &[&owner]);
        let orphan = pool.join("43").join("workspace");
        std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        assert!(StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&orphan).current_dir(&top).output().unwrap().status.success());
        // slot 43's submodule is slot 42's registration, with nothing checked out
        std::fs::write(orphan.join("a/.git"), std::fs::read_to_string(owner.join("a/.git")).unwrap()).unwrap();
        let sub_reg = {
            let line = std::fs::read_to_string(owner.join("a/.git")).unwrap();
            PathBuf::from(line.trim().trim_start_matches("gitdir: "))
        };
        assert!(sub_reg.is_dir());
        let pool_text = pool.to_string_lossy().into_owned();
        let done = resolve_orphan_slots(&top_dir, &pool_text).unwrap();
        assert!(done.contains("orphans=1"), "{done}");
        assert!(!orphan.exists(), "the cross-wired orphan was kept");
        assert!(sub_reg.join("gitdir").is_file(), "the owner's submodule registration was removed");
        assert!(Workdir::host(owner.join("a")).git(&["rev-parse", "HEAD"]).is_ok(), "the owner's submodule broke");
        let again = StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&orphan).current_dir(&top).output().unwrap();
        assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));

        // Truly dirty through its own registration: refused, naming the file.
        let dirty = slot_with_submodule(&top, &pool, "44");
        std::fs::write(dirty.join("a/precious.txt"), "work").unwrap();
        let err = format!("{:#}", resolve_orphan_slots(&top_dir, &pool_text).unwrap_err());
        assert!(err.contains(&dirty.to_string_lossy().into_owned()) && err.contains("precious.txt"), "{err}");
        assert!(dirty.join("a/precious.txt").is_file());
    }

    /// Gap 214 (slot 43 of the live pool): the orphan's submodule `.git` names
    /// another slot's registration whose own `gitdir` no longer names a folder
    /// that exists, and the folder is empty. Through that registration git
    /// reads every file as a staged deletion; it is no work, the orphan goes,
    /// and the borrowed registration is left exactly as it was. The same
    /// folder with a file in it is still work.
    #[test]
    fn an_orphan_with_an_empty_submodule_on_a_borrowed_registration_is_removable_and_leaves_it_alone() {
        let top_dir = repo_with_submodules();
        let top = top_dir.host_path().unwrap().to_path_buf();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let owner = slot_with_submodule(&top, &pool, "42");
        write_state(&pool, &[&owner]);
        let orphan = pool.join("43").join("workspace");
        std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        assert!(StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&orphan).current_dir(&top).output().unwrap().status.success());
        // The owner's submodule has a committed file, so through its
        // registration an empty folder reads as a staged deletion.
        let owner_sub = Workdir::host(owner.join("a"));
        std::fs::write(owner.join("a/tracked.txt"), "x").unwrap();
        git_in(&owner_sub, &["add", "tracked.txt"]);
        git_in(&owner_sub, &["commit", "-q", "-m", "tracked"]);
        let owner_git = std::fs::read_to_string(owner.join("a/.git")).unwrap();
        std::fs::write(orphan.join("a/.git"), &owner_git).unwrap();
        let sub_reg = PathBuf::from(owner_git.trim().trim_start_matches("gitdir: "));
        // The registration's gitdir names a folder that is not there.
        std::fs::write(sub_reg.join("gitdir"), "/nowhere/at/all/.git\n").unwrap();
        let snapshot = |d: &Path| {
            let mut v: Vec<(String, String)> = std::fs::read_dir(d)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    (e.file_name().to_string_lossy().into_owned(), std::fs::read_to_string(e.path()).unwrap_or_default())
                })
                .collect();
            v.sort();
            v
        };
        let before = snapshot(&sub_reg);
        let pool_text = pool.to_string_lossy().into_owned();

        // With a file in the folder it is work.
        std::fs::write(orphan.join("a/notes.txt"), "mine").unwrap();
        let err = format!("{:#}", resolve_orphan_slots(&top_dir, &pool_text).unwrap_err());
        assert!(err.contains("notes.txt"), "{err}");
        assert!(orphan.join("a/notes.txt").is_file());
        std::fs::remove_file(orphan.join("a/notes.txt")).unwrap();

        let done = resolve_orphan_slots(&top_dir, &pool_text).unwrap();
        assert!(done.contains("orphans=1"), "{done}");
        assert!(!orphan.exists(), "the empty cross-wired orphan was kept");
        assert_eq!(snapshot(&sub_reg), before, "the borrowed registration was changed");
        assert!(owner.join("a/.git").is_file());
    }

    /// Gap 210 review: a cross-wired submodule folder that holds files, a
    /// gitlink folder with files and no `.git`, and a submodule's unpushed
    /// commits are never deleted unseen.
    #[test]
    fn an_orphan_keeps_files_in_a_cross_wired_or_unregistered_submodule_and_saves_unpushed_commits() {
        let top_dir = repo_with_submodules();
        let top = top_dir.host_path().unwrap().to_path_buf();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let owner = slot_with_submodule(&top, &pool, "42");
        write_state(&pool, &[&owner]);
        let pool_text = pool.to_string_lossy().into_owned();
        let mk_top = |n: &str| {
            let slot = pool.join(n).join("workspace");
            std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
            assert!(StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(&top).output().unwrap().status.success());
            slot
        };
        // 1. cross-wired, with a real file
        let wired = mk_top("43");
        std::fs::write(wired.join("a/.git"), std::fs::read_to_string(owner.join("a/.git")).unwrap()).unwrap();
        std::fs::write(wired.join("a/notes.txt"), "mine").unwrap();
        let err = format!("{:#}", resolve_orphan_slots(&top_dir, &pool_text).unwrap_err());
        assert!(err.contains("a: ") && err.contains("notes.txt"), "{err}");
        assert!(wired.join("a/notes.txt").is_file());
        std::fs::remove_dir_all(&wired).unwrap();
        let _ = StdCommand::new("git").args(["worktree", "prune"]).current_dir(&top).output();
        // 2. no .git at all, with a file
        let bare = mk_top("44");
        std::fs::write(bare.join("a/loose.txt"), "mine").unwrap();
        let err = format!("{:#}", resolve_orphan_slots(&top_dir, &pool_text).unwrap_err());
        assert!(err.contains("loose.txt"), "{err}");
        assert!(bare.join("a/loose.txt").is_file());
        std::fs::remove_dir_all(&bare).unwrap();
        let _ = StdCommand::new("git").args(["worktree", "prune"]).current_dir(&top).output();
        // 3. unpushed commit in a submodule with its own registration
        let ahead = slot_with_submodule(&top, &pool, "45");
        let sub = Workdir::host(ahead.join("a"));
        git_in(&sub, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
        let done = resolve_orphan_slots(&top_dir, &pool_text).unwrap();
        assert!(done.contains("submodule commits kept"), "{done}");
        assert!(!ahead.exists());
        let refs = StdCommand::new("git").args(["for-each-ref", "refs/tod/rescue/orphan-slot/"]).current_dir(top.join("a")).output().unwrap();
        assert!(String::from_utf8_lossy(&refs.stdout).contains("45-a-"), "{}", String::from_utf8_lossy(&refs.stdout));
    }

    /// Gap 209: two slots whose `.git` name one registration (whose own
    /// `gitdir` names neither) are separated by healing each, and each keeps
    /// its files.
    #[test]
    fn two_slots_sharing_a_registration_are_separated_and_keep_their_files() {
        let repo = init_temp_repo();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let mut slots = Vec::new();
        for n in ["1", "2"] {
            let slot = pool.join(n).join("workspace");
            std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
            assert!(StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(&repo).output().unwrap().status.success());
            std::fs::write(slot.join(format!("scratch-{n}.txt")), n).unwrap();
            slots.push(slot);
        }
        let shared = std::fs::read_to_string(slots[0].join(".git")).unwrap();
        std::fs::write(slots[1].join(".git"), &shared).unwrap();
        let reg = PathBuf::from(shared.trim().trim_start_matches("gitdir: "));
        std::fs::write(reg.join("gitdir"), "/nowhere/at/all/.git\n").unwrap();
        for b in ["b1", "b2"] {
            assert!(StdCommand::new("git").args(["branch", b]).current_dir(&repo).output().unwrap().status.success());
        }
        let host = Workdir::host(repo.clone());
        for (slot, b) in slots.iter().zip(["b1", "b2"]) {
            let dir = Workdir::host(slot.clone());
            // Healing the first separates it; the second is then alone on the old one.
            let notes = heal_worktree(Some(&host), &dir, Some(b)).unwrap();
            let _ = notes;
        }
        let git0 = std::fs::read_to_string(slots[0].join(".git")).unwrap();
        let git1 = std::fs::read_to_string(slots[1].join(".git")).unwrap();
        assert_ne!(git0, git1, "both slots still name one registration");
        for (i, slot) in slots.iter().enumerate() {
            let dir = Workdir::host(slot.clone());
            assert_eq!(worktree_health(&dir).unwrap(), WorktreeHealth::Sound);
            assert!(dir.git(&["rev-parse", "HEAD"]).is_ok());
            assert_eq!(std::fs::read_to_string(slot.join(format!("scratch-{}.txt", i + 1))).unwrap(), (i + 1).to_string());
            assert!(!slot.join(format!("scratch-{}.txt", 2 - i)).exists(), "a file moved between slots");
        }
    }

    /// Gap 209: the pool repair separates free slots that share a registration
    /// whose `gitdir` names nothing that exists.
    #[test]
    fn the_pool_repair_unties_free_slots_sharing_a_registration_nobody_owns() {
        let repo = init_temp_repo();
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let mut slots = Vec::new();
        for n in ["1", "2"] {
            let slot = pool.join(n).join("workspace");
            std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
            assert!(StdCommand::new("git").args(["worktree", "add", "--detach"]).arg(&slot).current_dir(&repo).output().unwrap().status.success());
            slots.push(slot);
        }
        let shared = std::fs::read_to_string(slots[0].join(".git")).unwrap();
        std::fs::write(slots[1].join(".git"), &shared).unwrap();
        std::fs::write(PathBuf::from(shared.trim().trim_start_matches("gitdir: ")).join("gitdir"), "/nowhere/.git\n").unwrap();
        let pool_text = pool.to_string_lossy().into_owned();
        let out = Workdir::host(repo).output("sh", &["-c", REPAIR_POOL_SH, "sh", pool_text.as_str()]).unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_ne!(std::fs::read_to_string(slots[0].join(".git")).unwrap(), std::fs::read_to_string(slots[1].join(".git")).unwrap());
        for slot in &slots {
            assert_eq!(worktree_health(&Workdir::host(slot.clone())).unwrap(), WorktreeHealth::Sound);
        }
    }

    /// Gap 209: the rescue copy waits out a lock file another git process holds
    /// instead of failing, and a lock that never goes is still an error.
    #[test]
    fn the_rescue_copy_retries_while_a_lock_file_exists() {
        let repo = init_temp_repo();
        assert!(StdCommand::new("git").args(["checkout", "-q", "--detach"]).current_dir(&repo).output().unwrap().status.success());
        std::fs::write(repo.join("work.txt"), "w").unwrap();
        let dir = Workdir::host(repo.clone());
        let lock = repo.join(".git/tod-rescue-index.lock");
        std::fs::write(&lock, "").unwrap();
        let remover = {
            let lock = lock.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                std::fs::remove_file(lock).unwrap();
            })
        };
        let out = run_rescue_work(&dir, "refs/tod/rescue/t/1", "feature", 8, Duration::from_millis(100)).unwrap();
        remover.join().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        std::fs::write(&lock, "").unwrap();
        let stuck = run_rescue_work(&dir, "refs/tod/rescue/t/2", "feature", 2, Duration::from_millis(10)).unwrap();
        assert!(!stuck.status.success());
        assert!(String::from_utf8_lossy(&stuck.stderr).contains("File exists"));
    }

    fn registration_of_exists(repo: &Path, n: &str) -> bool {
        let dir = repo.join(".git/worktrees");
        std::fs::read_dir(dir).map(|d| d.flatten().any(|e| {
            std::fs::read_to_string(e.path().join("gitdir")).is_ok_and(|g| g.contains(&format!("/{n}/workspace/")))
        })).unwrap_or(false)
    }

    /// Gap 199: with no readable Treehouse state nothing says which slots are
    /// leased, so none is registered.
    #[test]
    fn the_pool_repair_refuses_to_guess_when_treehouse_state_is_missing() {
        let pool = crate::fleet::test_util::scratch_dir("tod-wt-pool-");
        let err = leased_slot_paths(&Workdir::host(pool.clone()), &pool.to_string_lossy()).unwrap_err();
        assert!(format!("{err:#}").contains("cannot tell which slots"), "{err:#}");
    }

    #[test]
    fn host_prune_keeps_registrations_this_machine_cannot_see() {
        let repo = init_temp_repo();
        let parent = crate::fleet::test_util::scratch_dir("tod-wt-side-");
        // Made in a dev container: its path is under a directory this machine
        // does not have (stood in for by rewriting `gitdir`).
        let container = parent.join("container");
        add_host_worktree(&repo, &container, "c");
        let container_admin = registration_of(&repo, &container);
        fs::write(
            container_admin.join("gitdir"),
            "/nonexistent-tod-test/home/vscode/worktrees/pool/1/container/.git\n",
        )
        .unwrap();
        // Genuinely stale on this machine: its folder was deleted.
        let stale = parent.join("stale");
        add_host_worktree(&repo, &stale, "s");
        let stale_admin = registration_of(&repo, &stale);
        fs::remove_dir_all(&stale).unwrap();
        // Stale too, but recorded relative to its registration folder.
        let relative = parent.join("relative");
        add_host_worktree(&repo, &relative, "r");
        let relative_admin = registration_of(&repo, &relative);
        fs::remove_dir_all(&relative).unwrap();
        let depth = relative_admin.components().count() - 1;
        let rel = "../".repeat(depth) + parent.strip_prefix("/").unwrap().to_str().unwrap() + "/relative/.git";
        fs::write(relative_admin.join("gitdir"), rel).unwrap();
        // Stale but locked: git keeps it, and so does tod.
        let locked = parent.join("locked");
        add_host_worktree(&repo, &locked, "l");
        let locked_admin = registration_of(&repo, &locked);
        fs::write(locked_admin.join("locked"), "on a removable drive").unwrap();
        fs::remove_dir_all(&locked).unwrap();
        // Alive here.
        let alive = parent.join("alive");
        add_host_worktree(&repo, &alive, "a");
        let alive_admin = registration_of(&repo, &alive);

        prune_git_worktrees(&Workdir::host(repo.clone())).unwrap();

        assert!(container_admin.is_dir(), "a container's worktree was deregistered");
        assert!(!stale_admin.exists(), "a missing host worktree stayed registered");
        assert!(!relative_admin.exists(), "a relative gitdir was not followed");
        assert!(locked_admin.is_dir(), "a locked worktree was deregistered");
        assert!(alive_admin.is_dir(), "a live worktree was deregistered");
    }

    /// The script a container or sandbox prunes with, run here on the same
    /// layout as [`host_prune_keeps_registrations_this_machine_cannot_see`]:
    /// a host-made worktree (under a directory the container lacks) is kept.
    #[cfg(unix)]
    #[test]
    fn container_prune_keeps_registrations_the_container_cannot_see() {
        let repo = init_temp_repo();
        let parent = crate::fleet::test_util::scratch_dir("tod-wt-side-");
        let host_made = parent.join("host");
        add_host_worktree(&repo, &host_made, "h");
        let host_admin = registration_of(&repo, &host_made);
        fs::write(host_admin.join("gitdir"), "/nonexistent-tod-test/Users/me/wt/host/.git\n").unwrap();
        let stale = parent.join("stale");
        add_host_worktree(&repo, &stale, "s");
        let stale_admin = registration_of(&repo, &stale);
        fs::remove_dir_all(&stale).unwrap();
        let relative = parent.join("relative");
        add_host_worktree(&repo, &relative, "r");
        let relative_admin = registration_of(&repo, &relative);
        fs::remove_dir_all(&relative).unwrap();
        let depth = relative_admin.components().count() - 1;
        let rel = "../".repeat(depth) + parent.strip_prefix("/").unwrap().to_str().unwrap() + "/relative/.git";
        fs::write(relative_admin.join("gitdir"), rel).unwrap();
        let locked = parent.join("locked");
        add_host_worktree(&repo, &locked, "l");
        let locked_admin = registration_of(&repo, &locked);
        fs::write(locked_admin.join("locked"), "").unwrap();
        fs::remove_dir_all(&locked).unwrap();
        let gone_pool = parent.join("pool");
        let named = gone_pool.join("named");
        add_host_worktree(&repo, &named, "n");
        let named_admin = registration_of(&repo, &named);
        // As git names it in its refusal: the path it registered (on macOS
        // the temp dir's real `/private/...` path).
        let named = PathBuf::from(
            fs::read_to_string(named_admin.join("gitdir")).unwrap().trim().trim_end_matches("/.git"),
        );
        fs::remove_dir_all(&gone_pool).unwrap();
        let alive = parent.join("alive");
        add_host_worktree(&repo, &alive, "a");
        let alive_admin = registration_of(&repo, &alive);

        let out = StdCommand::new("sh")
            .args(["-c", PRUNE_REGISTRATIONS_SH, "sh"])
            .arg(&named)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

        assert!(host_admin.is_dir(), "a host-made worktree was deregistered");
        assert!(!stale_admin.exists(), "a missing worktree stayed registered");
        assert!(!relative_admin.exists(), "a relative gitdir was not followed");
        assert!(locked_admin.is_dir(), "a locked worktree was deregistered");
        assert!(!named_admin.exists(), "the worktree git named stayed registered");
        assert!(alive_admin.is_dir(), "a live worktree was deregistered");
    }

    #[test]
    fn a_stale_host_registration_is_cleared_for_the_add_that_hit_it() {
        let repo = Workdir::host(init_temp_repo());
        let parent = crate::fleet::test_util::scratch_dir("tod-wt-side-");
        // The whole folder holding it is gone, so the parent rule alone would
        // keep it: git naming it in its refusal is what marks it as ours.
        let gone = parent.join("pool").join("feature");
        add_host_worktree(repo.host_path().unwrap(), &gone, "first");
        fs::remove_dir_all(parent.join("pool")).unwrap();
        let dest = Workdir::host(gone.clone());
        let made = git_worktree_add(&repo, &dest, "feature").unwrap();
        assert!(made.is_dir());
        assert!(is_registered_worktree(&repo, &made).unwrap());
    }

    #[test]
    fn remove_git_worktree_finishes_a_half_removed_worktree() {
        let repo = Workdir::host(init_temp_repo());
        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        let dest = worktree_dest_for(&data_root, &repo, "feature").unwrap();
        let path = git_worktree_add(&repo, &dest, "feature").unwrap();
        assert!(is_registered_worktree(&repo, &path).unwrap());

        // Simulate git unregistering the worktree but failing to delete its folder.
        let path_str = path.path_text();
        run_git(&repo, &["worktree", "remove", &path_str]).unwrap();
        path.create_dir_all().unwrap();
        assert!(!is_registered_worktree(&repo, &path).unwrap());

        remove_git_worktree(&repo, &path).unwrap();
        assert!(!path.is_dir());

        let _ = fs::remove_dir_all(repo.host_path().unwrap());
        let _ = fs::remove_dir_all(&data_root);
    }

    #[test]
    fn git_worktree_sharing_by_branch() {
        use crate::fleet::repos::task::{FleetTask, TaskRepo};
        use crate::fleet::repos::{cleanup_test_dir, test_writer_conn};
        use crate::paths::{clear_data_root_override, set_data_root};
        use crate::settings::TodSettings;
        use crate::settings::WorktreeBackend;
        use uuid::Uuid;

        let git_repo = Workdir::host(init_temp_repo());
        let repo_str = git_repo.storage();
        let data_root = crate::fleet::test_util::scratch_dir("tod-wt-data-");
        set_data_root(data_root.clone());
        let paths = TodPaths::discover().unwrap();
        let settings = TodSettings::default();
        let (db_dir, conn) = test_writer_conn();

        let node_main = Uuid::new_v4().to_string();
        let node_feature = Uuid::new_v4().to_string();
        let node_main2 = Uuid::new_v4().to_string();
        for (id, branch, slug) in [
            (&node_main, "feature", "feature-task"),
            (&node_feature, "dev", "dev-task"),
            (&node_main2, "feature", "feature-task-2"),
        ] {
            TaskRepo::new(&conn)
                .insert(&FleetTask {
                    id: id.clone(),
                    title: "t".into(),
                    slug: slug.into(),
                    lifecycle: "proposed".into(),
                    repo: Some(repo_str.clone()),
                    branch: Some(branch.into()),
                    ..FleetTask::new(id, "t", slug)
                })
                .unwrap();
        }

        let shared = |repo: &str, branch: &str| {
            crate::fleet::repos::files_location::FilesLocationRepo::new(&conn).worktree_for(repo, branch)
        };
        let main_handle = ensure_worktree(
            &shared,
            WorktreeBackend::GitOnly,
            &settings,
            &paths,
            &data_root,
            &git_repo,
            None,
            "feature",
            "tod-a",
        )
        .unwrap();
        let feature_handle = ensure_worktree(
            &shared,
            WorktreeBackend::GitOnly,
            &settings,
            &paths,
            &data_root,
            &git_repo,
            None,
            "dev",
            "tod-b",
        )
        .unwrap();
        assert_ne!(main_handle.path, feature_handle.path);

        crate::fleet::repos::files_location::FilesLocationRepo::new(&conn)
            .upsert(&crate::fleet::repos::files_location::FilesLocation {
                node_id: node_main.clone(),
                source_node_id: node_main.clone(),
                recipe: String::new(),
                repo: Some(repo_str.clone()),
                container: None,
                worktree_path: Some(main_handle.path.storage()),
                worktree_lease_id: None,
                worktree_lease_holder: None,
                sandbox: None,
                created_at: 0,
            })
            .unwrap();

        let reused = ensure_worktree(
            &shared,
            WorktreeBackend::GitOnly,
            &settings,
            &paths,
            &data_root,
            &git_repo,
            None,
            "feature",
            "tod-c",
        )
        .unwrap();
        assert_eq!(reused.path, main_handle.path);
        assert!(reused.lease.is_none());

        remove_git_worktree(&git_repo, &main_handle.path).unwrap();
        assert!(!main_handle.path.is_dir());
        // The primary checkout is never removed.
        remove_git_worktree(&git_repo, &git_repo).unwrap();
        assert!(git_repo.is_dir());

        let _ = fs::remove_dir_all(git_repo.host_path().unwrap());
        let _ = fs::remove_dir_all(&data_root);
        cleanup_test_dir(&db_dir);
        clear_data_root_override();
    }

    /// The quick path used to decline whenever a submodule already had the
    /// branch, which every fork of a golden does: it now switches to it.
    #[test]
    fn the_quick_branching_script_handles_a_submodule_that_already_has_the_branch() {
        let dir = tod_test_util::scratch_dir(format!("tod-quick-branch-{}", uuid::Uuid::new_v4()));
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let git = |cwd: &std::path::Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "init.defaultBranch=main"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&sub, &["init", "-q"]);
        git(&sub, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&sub, &["branch", "task/x"]);
        fs::write(dir.join(".gitmodules"), "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n").unwrap();
        let run = |branch: &str| {
            std::process::Command::new("sh")
                .args(["-c", &quick_branch_script(), "sh", branch, "tod.start.x"])
                .current_dir(&dir)
                .output()
                .unwrap()
        };
        let out = run("task/x");
        assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let head = std::process::Command::new("git").args(["symbolic-ref", "--short", "HEAD"]).current_dir(&sub).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&head.stdout).trim(), "task/x");
        // A branch no submodule has is still made by the quick path.
        let out = run("task/new");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Seen live (ENG-2506): a made location whose superproject sat on `main`
    /// while its submodules were on the node's branch; every launch only
    /// branched the submodules, so the supervisor's push refused `main`.
    #[test]
    fn a_checkout_on_the_default_branch_is_put_on_a_new_node_branch_from_origin() {
        let (clone, _) = clone_with_remote_feature();
        assert_eq!(current_branch(&clone).as_deref(), Some("main"));
        let main_tip = run_git(&clone, &["rev-parse", "origin/main"]).unwrap();
        ensure_on_branch(&clone, "task/node").unwrap();
        assert_eq!(current_branch(&clone).as_deref(), Some("task/node"));
        assert_eq!(run_git(&clone, &["rev-parse", "HEAD"]).unwrap(), main_tip);
        // Idempotent, and `main` is left where it was.
        ensure_on_branch(&clone, "task/node").unwrap();
        assert_eq!(current_branch(&clone).as_deref(), Some("task/node"));
        assert_eq!(run_git(&clone, &["rev-parse", "main"]).unwrap(), main_tip);
    }

    #[test]
    fn a_detached_checkout_returns_to_the_nodes_existing_branch() {
        let (clone, _) = clone_with_remote_feature();
        git_in(&clone, &["branch", "--no-track", "task/node", "main"]);
        git_in(&clone, &["switch", "--detach", "main"]);
        ensure_on_branch(&clone, "task/node").unwrap();
        assert_eq!(current_branch(&clone).as_deref(), Some("task/node"));
    }

    #[test]
    fn a_switch_git_refuses_is_an_error_naming_the_branch_and_where_it_was() {
        let (clone, _) = clone_with_remote_feature();
        let path = clone.host_path().unwrap().to_path_buf();
        git_in(&clone, &["switch", "-q", "-c", "task/node"]);
        fs::write(path.join("work.txt"), "committed\n").unwrap();
        git_in(&clone, &["add", "work.txt"]);
        git_in(&clone, &["commit", "-q", "-m", "work"]);
        git_in(&clone, &["switch", "-q", "main"]);
        // An untracked file the switch would overwrite: git refuses.
        fs::write(path.join("work.txt"), "local\n").unwrap();
        let err = format!("{:#}", ensure_on_branch(&clone, "task/node").unwrap_err());
        assert!(err.contains("task/node") && err.contains("it is on main"), "{err}");
        assert_eq!(current_branch(&clone).as_deref(), Some("main"));
    }
}

#[cfg(test)]
mod new_branch_base_tests {
    use super::*;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.email=t@example.com", "-c", "user.name=t", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn the_base_is_origins_head_then_main_then_master_or_none() {
        let dir = tod_test_util::scratch_dir("tod-branch-base");
        let repo = Workdir::host(&dir);
        let base = || new_branch_base(&repo).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        assert_eq!(base(), None, "a repository without an origin has no base");
        git(&dir, &["update-ref", "refs/remotes/origin/master", "HEAD"]);
        assert_eq!(base().as_deref(), Some("origin/master"));
        git(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        assert_eq!(base().as_deref(), Some("origin/main"));
        git(&dir, &["update-ref", "refs/remotes/origin/develop", "HEAD"]);
        git(&dir, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/develop"]);
        assert_eq!(base().as_deref(), Some("origin/develop"));
    }

    /// ENG-3038: with its dev container stopped, the node failed with "no
    /// origin/HEAD, origin/main or origin/master", which hid the reason.
    #[test]
    fn a_git_that_cannot_run_is_an_error_not_a_missing_base() {
        let dir = tod_test_util::scratch_dir("tod-branch-base-none");
        assert!(new_branch_base(&Workdir::host(&dir.join("gone"))).is_err());
        let stopped = Workdir::Container { container: "tod-test-no-such-container".into(), path: "/work".into() };
        assert!(new_branch_base(&stopped).is_err());
    }
}
