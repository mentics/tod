//! Launch directories from the Files capability: each node's own worktree or
//! sandbox, made when the node first needs its files, and removed (its
//! branch pushed first) when the settings it was made from change.

use crate::outline::DisplayTitle as _;
use crate::credentials::CredentialStore;
use crate::fleet::FleetStore;
use crate::fleet::node_actions::{FilesDirectory, ResolvedFiles};
use crate::fleet::repos::files_location::{FilesLocation, FilesLocationRepo};
use crate::fleet::sandbox::{self, Sandboxes};
use crate::fleet::terminal::{prune_stale_shell_sessions, prune_stale_terminal_agent_runs};
use crate::fleet::workdir::Workdir;
use tod_sandbox::blaxel::Blaxel;
use crate::fleet::worktree::{self, WorktreeHandle, validate_git_repo};
use crate::fleet::writer::FleetMutation;
use crate::paths::TodPaths;
use crate::settings::TodSettings;
use anyhow::{Context, Result, anyhow, bail};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

fn resolve_files(fleet: &FleetStore, node_id: &str) -> Result<ResolvedFiles> {
    fleet.reload_if_stale().ok();
    fleet
        .resolve_files_for_node(node_id)?
        .context("Enable Files and set a workspace directory")
}

/// Directory that shells, editors, and coding agents launched from `node_id`
/// run in: on this machine, inside the dev container the repository lives
/// in, or in the node's cloud sandbox.
///
/// When the node's Files settings give each node a worktree or sandbox of
/// its own and this node's has not been made yet, it is made now (git,
/// Docker, Treehouse, or a sandbox minutes away): call it off the UI thread.
/// [`launch_cwd_if_made`] is the check that never makes anything.
pub fn resolve_launch_cwd(fleet: &FleetStore, node_id: &str) -> Result<Workdir> {
    Ok(resolve_launch_cwd_with(fleet, node_id, &mut |step| tracing::info!("files for {node_id}: {step}"))?.0)
}

/// [`resolve_launch_cwd`], reporting what making the location is doing, and
/// what it did only in part (a submodule left off the branch) for the user.
pub fn resolve_launch_cwd_with(
    fleet: &FleetStore,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<(Workdir, Vec<String>)> {
    // The git retries this makes are counted against the node.
    let _retries = crate::fleet::workdir::scope_retries_to_node(node_id);
    // A worktree already made is used under the node's lock, which a release of
    // its lease ([`release_parked_worktree`]) also holds for all of its work: a
    // launch and a release never interleave, so the directory returned here is
    // the node's own while its caller starts using it. The use is stamped
    // ([`RELEASE_IDLE_MS`]) so a release also keeps off it while whatever was
    // launched (a shell, an editor, an agent, a run) is being registered or
    // used. Sandboxes are not given back, and their refresh below may take the
    // lock itself, so they stay outside it.
    {
        let lock = node_lock(node_id);
        let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut files = resolve_files(fleet, node_id)?;
        // A recorded tree whose lease is no longer this node's is never used
        // (gap 170): the row is forgotten and the files are made again below.
        if forget_if_lease_lost(fleet, node_id)? {
            files = resolve_files(fleet, node_id)?;
        }
        if let FilesDirectory::Ready(dir) = files.directory()
            && dir.sandbox_name().is_none()
        {
            mark_used(fleet, node_id)?;
            let warnings = put_on_branch(&files, &dir, progress)?;
            return Ok((dir, warnings));
        }
    }
    resolve_launch_cwd_unlocked(fleet, node_id, progress)
}

/// Reads `node_id`'s made worktree with `f`, without stamping a use: for what
/// only looks (a check's staleness) and must not keep a parked node's lease
/// from being given back ([`release_parked_worktree`]). The node's lock is held
/// while `f` runs, so the worktree is not returned under it. `None` when no
/// worktree is made (never or given back) or when the files are not a
/// worktree; then nothing is made. `f` must not take long.
pub fn read_made_files<T>(
    fleet: &FleetStore,
    node_id: &str,
    f: impl FnOnce(&Workdir) -> Result<T>,
) -> Result<Option<T>> {
    let made = |fleet: &FleetStore| -> Result<Option<(Workdir, bool)>> {
        let files = resolve_files(fleet, node_id)?;
        Ok(match files.directory() {
            FilesDirectory::Ready(dir) if files.per_node() && dir.sandbox_name().is_none() => {
                let leased = files.location.as_ref().is_some_and(|location| location.lease_id().is_some());
                Some((dir, leased))
            }
            _ => None,
        })
    };
    if made(fleet)?.is_none() {
        return Ok(None);
    }
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // A row whose Treehouse lease is lost names a tree another node may be
    // using: it is forgotten here, never read (gap 171). Reads Treehouse's
    // state, so this is a background path, like the launch.
    forget_if_lease_lost(fleet, node_id)?;
    // Looked at again under the lock: a release may have come first.
    match made(fleet)? {
        Some((dir, leased)) => {
            if leased {
                // Checks may read an existing worktree without launching
                // into it, so they need the same Git configuration repair.
                repair_pooled_submodules(&dir)?;
            }
            f(&dir).map(Some)
        }
        None => Ok(None),
    }
}

/// Records that something used `node_id`'s files location just now.
fn mark_used(fleet: &FleetStore, node_id: &str) -> Result<()> {
    fleet.enqueue(FleetMutation::MarkFilesUsed { node_id: node_id.to_string(), at: crate::outline::uuid_blob::now_ms() })?;
    fleet.writer().flush()?;
    Ok(())
}

/// How long a worktree must have gone unused (no launch, shell, editor,
/// terminal, check or run resolved its directory) before a parked node's lease
/// is given back. Long, because an editor or a terminal handoff stays open on
/// the directory with nothing in the store that says so: a person reading or
/// editing there is "using" it for hours after the open.
pub const RELEASE_IDLE_MS: i64 = 2 * 60 * 60 * 1000;

/// Puts the checkout on the node's branch, and its submodules (a submodule can
/// lose the branch after the location was made, so every launch puts it back;
/// a shell or editor opened on the node relies on it).
fn put_on_branch(files: &ResolvedFiles, dir: &Workdir, progress: &mut dyn FnMut(&str)) -> Result<Vec<String>> {
    if !files.per_node() {
        return Ok(Vec::new());
    }
    let branch = files
        .branch()
        .map(str::to_string)
        .filter(|b| !b.is_empty())
        .or_else(|| worktree::current_branch(dir));
    let Some(branch) = branch else { return Ok(Vec::new()) };
    // The checkout itself first: a made location can sit on the default branch
    // (only its submodules were ever put back), and the supervisor refuses to
    // push that. Never a warning: nothing runs on it.
    worktree::ensure_on_branch(dir, &branch)?;
    progress("Checking the submodules…");
    worktree::branch_submodules(dir, &branch)
}

fn resolve_launch_cwd_unlocked(
    fleet: &FleetStore,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<(Workdir, Vec<String>)> {
    let files = resolve_files(fleet, node_id)?;
    match files.directory() {
        FilesDirectory::Ready(dir) => {
            // The agent is given a placeholder for each credential its
            // sandbox's proxy holds, which Claude Code prefers to its own
            // sign-in, so a credential stored after the proxy was set up must
            // reach it. The store's change time against the location's
            // (made, or last updated) says so with no call to the sandbox.
            if files.per_node()
                && dir.sandbox_name().is_some()
                && let Some(location) = &files.location
            {
                let root = fleet.paths().root();
                let changed = CredentialStore::from_data_root(root).changed_at()?;
                let synced = fleet.read(|c| FilesLocationRepo::new(c).creds_synced_at(node_id))?;
                if changed > location.created_at.max(synced) {
                    match refresh_sandbox_proxy(fleet, node_id, false, progress)? {
                        SandboxRefresh::NotNeeded | SandboxRefresh::Updated(_) => {
                            fleet.enqueue(FleetMutation::MarkFilesCredsSynced {
                                node_id: node_id.to_string(),
                                at: changed,
                            })?;
                            fleet.writer().flush()?;
                        }
                        // Made again, its directory resolved on the way.
                        SandboxRefresh::Recreated(_) => return resolve_launch_cwd_with(fleet, node_id, progress),
                        SandboxRefresh::NeedsConfirmation(why) => bail!(
                            "the sandbox's proxy lacks the node's credentials, and giving it them means making it \
                             again: {why}. Use the credentials prompt on the node to confirm."
                        ),
                    }
                }
            }
            // Made between the locked look above and this one (a worktree):
            // go through the lock again.
            if dir.sandbox_name().is_none() {
                return resolve_launch_cwd_with(fleet, node_id, progress);
            }
            let warnings = put_on_branch(&files, &dir, progress)?;
            Ok((dir, warnings))
        }
        FilesDirectory::Missing(reason) => bail!("{reason}"),
        FilesDirectory::NotMade => {
            let paths = TodPaths::discover()?;
            let settings = TodSettings::load(&paths)?;
            make_location(fleet, &paths, &settings, node_id, progress)
        }
    }
}

/// Whether `err` says Blaxel has no sandbox by the name asked for, or lists
/// it as terminated or being deleted (a deleted sandbox lingers that way).
pub fn sandbox_is_gone(err: &anyhow::Error) -> bool {
    let text = format!("{err:#}");
    text.contains("no sandbox named ") || text.contains(" is TERMINATED") || text.contains(" is DELETING")
}

/// Whether `error` says the sandbox called `sandbox` is gone.
pub fn says_sandbox_gone(error: &str, sandbox: &str) -> bool {
    error.contains(&format!("no sandbox named {sandbox}"))
        || error.contains(&format!("sandbox {sandbox} is TERMINATED"))
        || error.contains(&format!("sandbox {sandbox} is DELETING"))
}

/// Recovery for a launch that failed reaching `sandbox`: when `error` says
/// Blaxel has no sandbox by that name and it is still `node_id`'s recorded
/// one, forget the location so the next launch makes the node a new sandbox
/// (its session logs are restored there). Returns whether it did. Costs
/// nothing on the normal path: it runs only after a failure.
pub fn forget_lost_sandbox(fleet: &FleetStore, node_id: &str, sandbox: &str, error: &str) -> Result<bool> {
    if !says_sandbox_gone(error, sandbox) {
        return Ok(false);
    }
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let files = resolve_files(fleet, node_id)?;
    if files.location.as_ref().and_then(|l| l.sandbox.as_deref()) != Some(sandbox) {
        return Ok(false);
    }
    // Recorded first, and a failure to record stops the forgetting: the
    // measure of lost work must not depend on the launch that finds the loss.
    record_sandbox_lost(fleet, node_id, sandbox, error)?;
    fleet.enqueue(FleetMutation::DeleteFilesLocation { node_id: node_id.to_string() })?;
    fleet.writer().flush()?;
    fleet.reload_if_stale()?;
    // A sandbox that is gone cannot hold sessions the next one should resume.
    sandbox::forget_cached(sandbox);
    Ok(true)
}

/// The title of the note [`forget_lost_sandbox`] leaves on the node's activity.
pub const SANDBOX_LOST_TITLE: &str = "Sandbox lost";

/// Leaves a note on the node's activity that its sandbox was found gone by a
/// launch, with how many implementation steps were done there. What the old
/// sandbox held cannot be read any more, so this counts the loss (and what
/// was at stake); `tod_core::lost_work::record_replacement` records what the
/// replacement holds when the background repair makes it.
fn record_sandbox_lost(fleet: &FleetStore, node_id: &str, sandbox: &str, error: &str) -> Result<()> {
    use crate::outline::repos::PlanStepRepo;
    use crate::outline::repos::plan_steps::{PHASE_ACTIVE, PHASE_VERIFYING, STATUS_IMPLEMENTED, STATUS_VERIFIED};
    let id: uuid::Uuid = node_id.parse().with_context(|| format!("node id {node_id}"))?;
    let done = fleet.read(|conn| {
        Ok(PlanStepRepo::new(conn)
            .list_for_node(id)?
            .iter()
            .filter(|s| matches!(s.phase.as_str(), PHASE_ACTIVE | PHASE_VERIFYING) && matches!(s.status.as_str(), STATUS_IMPLEMENTED | STATUS_VERIFIED))
            .count())
    })?;
    let lifecycle = fleet.get_node(node_id)?.map(|n| n.lifecycle).unwrap_or_default();
    let detail = format!(
        "Sandbox {sandbox} was found gone ({error}). {done} implementation step(s) were done in it; commits it held that no remote branch had are gone with it, in the repository and in each submodule."
    );
    let entry = crate::node_timeline::TimelineEntry::new(id, crate::node_timeline::KIND_NOTE, &lifecycle, SANDBOX_LOST_TITLE, done > 0, detail);
    fleet.enqueue(FleetMutation::RecordTimeline(Box::new(entry)))?;
    Ok(())
}

/// Runs `op` (which resolves the node's launch directory and uses it); when
/// it fails because the node's recorded sandbox no longer exists, forgets
/// that sandbox and runs `op` once more, which makes a new one. The normal
/// path costs nothing.
pub fn retry_if_sandbox_lost<T>(
    fleet: &FleetStore,
    node_id: &str,
    mut op: impl FnMut() -> Result<T>,
) -> Result<T> {
    match op() {
        Ok(value) => Ok(value),
        Err(err) => {
            let sandbox = node_location(fleet, node_id).ok().flatten().and_then(|l| l.sandbox);
            let lost = match sandbox {
                Some(name) => forget_lost_sandbox(fleet, node_id, &name, &format!("{err:#}"))
                    .with_context(|| format!("the sandbox {name} is gone ({err:#}) but could not be forgotten"))?,
                None => false,
            };
            if lost {
                tracing::warn!("sandbox of node {node_id} is gone; making a new one");
                op()
            } else {
                Err(err)
            }
        }
    }
}

/// Where `node_id` launches, without making anything: `Ok(Some)` when ready,
/// `Ok(None)` when its worktree or sandbox will be made on first launch,
/// `Err` with the user-facing reason it can't launch. Cheap enough for the
/// UI thread when the directory is on this machine. It trusts the
/// recorded row and does not ask Treehouse whether the lease is still held
/// (that reads a file, in a container through docker): background callers use
/// [`launch_cwd_if_made_checked`].
pub fn launch_cwd_if_made(fleet: &FleetStore, node_id: &str) -> Result<Option<Workdir>> {
    let files = resolve_files(fleet, node_id)?;
    if let Some(stale) = &files.stale_location
        && files.location.is_none()
        && files.per_node()
    {
        bail!("{}", stale_message(&files, stale));
    }
    match files.directory() {
        FilesDirectory::Ready(dir) => Ok(Some(dir)),
        FilesDirectory::NotMade => Ok(None),
        FilesDirectory::Missing(reason) => bail!("{reason}"),
    }
}

/// [`launch_cwd_if_made`] for background threads: under the node's lock, a
/// row whose Treehouse lease is no longer the node's is forgotten first
/// ([`forget_if_lease_lost`]), so the directory returned is never a tree some
/// other node has leased (gap 171). It reads Treehouse's state (a process, or
/// `docker exec` for a dev container), so it must never run on the UI thread;
/// [`launch_cwd_if_made`] stays the UI thread's cheap, store-only answer. It has
/// no UI-thread caller today (`lifecycle::implement_directory`, its only
/// non-test one, has no callers); every background or off-thread caller, the
/// Lessons view's `changes_text` included, uses this one.
pub fn launch_cwd_if_made_checked(fleet: &FleetStore, node_id: &str) -> Result<Option<Workdir>> {
    {
        let lock = node_lock(node_id);
        let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        forget_if_lease_lost(fleet, node_id)?;
    }
    launch_cwd_if_made(fleet, node_id)
}

fn stale_message(files: &ResolvedFiles, stale: &FilesLocation) -> String {
    format!(
        "This node's {} was made from Files settings that have since changed \
         (now {}'s). Reset environment removes it (the runner menu, or `tod-cli runner reset-environment <node>`): \
         its branch is pushed before it goes, and uncommitted work is committed on it first. The next launch makes a \
         fresh one.",
        stale.describe(),
        files.source_title
    )
}

/// One lock per node, so two launches at once don't both make its location.
pub(super) fn node_lock(node_id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS
        .get_or_init(Default::default)
        .lock()
        .expect("files location locks")
        .entry(node_id.to_string())
        .or_default()
        .clone()
}

/// The branch `node_id` works on: its own, else the one `template` (the
/// `branch_template` setting) makes from the node, recorded.
fn node_branch(fleet: &FleetStore, files: &ResolvedFiles, template: &str) -> Result<String> {
    if let Some(branch) = files.branch() {
        return Ok(branch.to_string());
    }
    let branch = branch_from_template(fleet, &files.node_id, template)?;
    fleet.enqueue(FleetMutation::UpdateTaskBranch {
        id: files.node_id.clone(),
        branch: Some(branch.clone()),
    })?;
    fleet.writer().flush()?;
    Ok(branch)
}

/// The branch name `template` makes for `node_id`, from its slug, title and
/// ticket.
pub fn branch_from_template(fleet: &FleetStore, node_id: &str, template: &str) -> Result<String> {
    let node = fleet.get_node(node_id)?.ok_or_else(|| anyhow!("no node {node_id}"))?;
    crate::branch_name::render(
        template,
        &crate::branch_name::BranchVars {
            id: &node.id,
            slug: &node.slug,
            title: &crate::outline::slug::slugify(&node.title),
            ticket: node.ticket.as_deref(),
        },
    )
}

/// Make `node_id`'s worktree or sandbox from the Files settings it resolves
/// to, and record it. Slow: never on the UI thread.
pub fn make_location(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<(Workdir, Vec<String>)> {
    let _retries = crate::fleet::workdir::scope_retries_to_node(node_id);
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Another launch may have made it while this one waited.
    let files = resolve_files(fleet, node_id)?;
    match files.directory() {
        FilesDirectory::Ready(dir) => {
            if dir.sandbox_name().is_none() {
                mark_used(fleet, node_id)?;
            }
            return Ok((dir, Vec::new()));
        }
        FilesDirectory::Missing(reason) => bail!("{reason}"),
        FilesDirectory::NotMade => {}
    }
    if let Some(stale) = &files.stale_location {
        bail!("{}", stale_message(&files, stale));
    }
    let branch = node_branch(fleet, &files, &settings.branch_template)?;
    let location = FilesLocation {
        node_id: node_id.to_string(),
        source_node_id: files.source_node_id.clone(),
        recipe: files.recipe_key(),
        repo: files.repo.clone(),
        container: files.repo_container().map(str::to_string),
        worktree_path: None,
        worktree_lease_id: None,
        worktree_lease_holder: None,
        sandbox: None,
        created_at: 0,
    };
    // What a sandbox made now already found out about saved work, while it
    // was being set up ([`node_checkpoint::nothing_saved_in_sandbox`]).
    let mut none_saved = None;
    let (location, warnings) = if files.runs_in_sandbox() {
        make_sandbox(fleet, &files, location, &branch, &mut none_saved, progress)?
    } else {
        make_worktree(fleet, paths, settings, &files, location, &branch, progress)?
    };
    let dir = location
        .directory()
        .ok_or_else(|| anyhow!("made {} but found no directory in it", location.describe()))?;
    let mut warnings = warnings;
    // Where the node's branch started, before anything is restored into it:
    // what the lost-work rule tells a stub from merged work by. A failure
    // leaves no record (the rule then proves nothing) and is shown.
    match crate::fleet::checkout_start::capture(&dir, &branch) {
        Ok(starts) if !starts.is_empty() => {
            fleet.enqueue(FleetMutation::RecordBranchStarts { node_id: node_id.to_string(), branch: branch.clone(), starts })?;
            fleet.writer().flush()?;
        }
        Ok(_) => {}
        Err(err) => warnings.push(format!("Where the branch started was not recorded, so lost work cannot be told from merged work: {err:#}")),
    }
    if location.sandbox().is_some() {
        // A sandbox that expired took its uncommitted work with it; the
        // last checkpoint is on the remote (`fleet::checkpoint`).
        progress("Looking for saved work…");
        let notes = crate::fleet::node_checkpoint::restore_into(&dir, node_id, none_saved);
        for restored in &notes.restored {
            progress(restored.as_str());
        }
        warnings.extend(notes.failures);
    }
    Ok((dir, warnings))
}

fn record(fleet: &FleetStore, location: &FilesLocation) -> Result<()> {
    fleet.enqueue(FleetMutation::RecordFilesLocation { location: location.clone() })?;
    fleet.writer().flush()?;
    fleet.reload_if_stale()?;
    Ok(())
}

fn make_worktree(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    files: &ResolvedFiles,
    mut location: FilesLocation,
    branch: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<(FilesLocation, Vec<String>)> {
    let repo = files
        .repo_dir()
        .context("Set a workspace directory before a worktree can be made")?;
    let repo_path = crate::resume_activity::measure("Locate the workspace Git repository", || validate_git_repo(&repo))?;
    let node = fleet
        .get_node(&files.node_id)?
        .ok_or_else(|| anyhow!("no node {}", files.node_id))?;
    let lease_holder = format!("tod-{}", node.slug);
    let data_root = settings.resolve_fleet_storage_root(paths)?;
    progress(&format!("making a worktree of {repo_path} on {branch}…"));
    // No store lock is held while git, Docker, or Treehouse run: the UI reads
    // the store on every frame.
    let ensure = || {
        worktree::ensure_worktree(
            &|repo, branch| fleet.read(|conn| FilesLocationRepo::new(conn).worktree_for(repo, branch)),
            settings.worktree_backend,
            settings,
            paths,
            &data_root,
            &repo_path,
            files.dev_container.as_ref().and_then(|dev| dev.treehouse()),
            branch,
            &lease_holder,
        )
    };
    let mut why_none_freed = Vec::new();
    let handle: WorktreeHandle = match ensure() {
        // A full pool is never this node's failure (gap 169): give back the
        // longest-unused parked lease that is clean and pushed, and try again.
        Err(err) if format!("{err:#}").contains(POOL_FULL) => {
            progress("the worktree pool is full; giving back a parked node's lease…");
            let reclaim = crate::resume_activity::begin("Look for a parked worktree to reclaim (pool full)");
            let released = release_for_full_pool(fleet, paths, settings, &files.node_id);
            reclaim.finish(!released.as_ref().is_ok_and(|(freed, _)| freed.is_some()));
            let (freed, kept) = released?;
            why_none_freed = kept;
            match freed {
                Some(_) => ensure(),
                None => Err(err),
            }
        }
        other => other,
    }
    .map_err(|err| name_pool_holders(fleet, &files.node_id, err, &why_none_freed))?;
    location.worktree_path = Some(handle.path.storage());
    location.worktree_lease_id = handle.lease.as_ref().map(|l| l.lease_id.clone());
    location.worktree_lease_holder = handle.lease.as_ref().map(|l| l.lease_holder.clone());
    // Until the row is recorded nothing knows the lease, so a failure before
    // it gives the lease back (gap 180: a lease no row names is never returned).
    let treehouse = files.dev_container.as_ref().and_then(|dev| dev.treehouse());
    let recorded = (|| -> Result<()> {
        // Two nodes never share a tree (gap 170): a tree Treehouse has just
        // leased to this node cannot still be another node's, so a row that
        // names it is a stale record of a lease that went back to the pool.
        // Forgotten, loudly.
        if handle.lease.is_some() {
            forget_stale_rows_for_path(fleet, &files.node_id, &location)?;
        }
        if !handle.path.is_dir() {
            bail!("the worktree made for this node is missing at {}", handle.path);
        }
        crate::overlay::ensure_mode(paths.data_root(), &handle.path, files.agent_docs)?;
        record(fleet, &location)
    })();
    if let Err(err) = recorded {
        return Err(worktree::give_back_fresh_lease(&handle, treehouse, settings, paths, err));
    }
    Ok((location, handle.warnings))
}

/// Mends `location`'s worktree when git can no longer read it (gap 188): its
/// administrative folder under the repository's `.git/worktrees` is gone (every
/// git call fails with "gitfile does not point to a valid repository"), or its
/// HEAD names a branch that is gone. **The one place every path that touches a
/// made worktree goes through**: [`resolve_launch_cwd_with`] (launch, shell,
/// editor, Check now, Reset environment), [`read_made_files`],
/// [`launch_cwd_if_made_checked`], [`push_node_branch_notifying`] (all through
/// [`forget_if_lease_lost`]) and [`location_state`] ([`release_worktree`],
/// [`remove_location`]). The tree keeps its lease and every file in it
/// (uncommitted work included; the count is noted on the node's Activity);
/// what cannot be mended is an error naming why, never a silent delete. The
/// node's lock is held. Runs one process (in a container, a `docker exec`).
fn heal_location(fleet: &FleetStore, node_id: &str, location: &FilesLocation) -> Result<()> {
    if location.sandbox().is_some() || location.worktree_path().is_none() {
        return Ok(());
    }
    let dir = location_dir(location)?;
    let repo = location.repo_dir();
    let branch = resolve_files(fleet, node_id)?.branch().map(str::to_string).filter(|b| !b.is_empty());
    let notes = worktree::heal_worktree(repo.as_ref(), &dir, branch.as_deref())
        .with_context(|| format!("files for {node_id}: its worktree is broken"))?;
    let mut notes = notes;
    // Gap 199: a held worktree on a detached HEAD with uncommitted work is put
    // back on the node's branch, losing none of it, before anything switches it.
    if let Some(branch) = branch.as_deref()
        && let Some(note) = worktree::reattach_dirty_detached_head(&dir, branch)
            .with_context(|| format!("files for {node_id}: its worktree is on a detached HEAD"))?
    {
        notes.push(note);
    }
    if notes.is_empty() {
        return Ok(());
    }
    for note in &notes {
        tracing::warn!("files for {node_id}: {note}");
    }
    let id: uuid::Uuid = node_id.parse().with_context(|| format!("node id {node_id}"))?;
    let lifecycle = fleet.get_node(node_id)?.map(|n| n.lifecycle).unwrap_or_default();
    let entry = crate::node_timeline::TimelineEntry::new(
        id,
        crate::node_timeline::KIND_NOTE,
        &lifecycle,
        "Mended the node's worktree (git could not read it, or it was on the wrong commit)",
        false,
        notes.join("\n"),
    );
    fleet.enqueue(FleetMutation::RecordTimeline(Box::new(entry)))?;
    Ok(())
}

/// Forgets `node_id`'s location row when it records a Treehouse lease that
/// Treehouse no longer holds for it (its own state says the tree is back in
/// the pool, or leased under another id), so the tree is never used or pushed
/// from: another node may lease it at any moment (gap 170). The node's lock
/// must be held. True when the row was forgotten; the node is then "not made"
/// and its next launch leases again, checking the branch out from the shared
/// repository (its commits are in the branch, not in the tree).
fn forget_if_lease_lost(fleet: &FleetStore, node_id: &str) -> Result<bool> {
    let Some(location) = node_location(fleet, node_id)? else { return Ok(false) };
    let Some(lease_id) = location.lease_id().map(str::to_string) else {
        // No lease to lose: before anything runs git in the tree, mend a
        // registration git lost (gap 188).
        heal_location(fleet, node_id, &location)?;
        return Ok(false);
    };
    if location.sandbox().is_some() {
        return Ok(false);
    }
    let dir = location_dir(&location)?;
    match worktree::lease_state(&dir, &lease_id)? {
        worktree::LeaseState::Held => {
            // Only a tree the node still holds is mended onto its branch: one
            // re-leased to another node is never touched (the lease state is
            // Treehouse's file, readable with git's registration gone).
            heal_location(fleet, node_id, &location)?;
            forget_duplicate_lease(fleet, node_id, &location, &dir, &lease_id)
        }
        worktree::LeaseState::Unknown => {
            heal_location(fleet, node_id, &location)?;
            Ok(false)
        }
        worktree::LeaseState::Lost(why) => {
            tracing::warn!("files for {node_id}: its recorded worktree is no longer its own ({why}); the record is forgotten and the files are made again");
            forget_removed_location(fleet, node_id, &location)?;
            Ok(true)
        }
    }
}

/// Gap 180: heals a node that holds two leases under its own holder name, the
/// recorded one (`dir`) not on the node's branch and another tree, leased under
/// the same holder, holding it (a make that failed after leasing left the
/// second; git lets one tree hold a branch, so the recorded one can never be
/// put on it). When the recorded tree is clean with no commit of its own, its
/// lease is returned and the row forgotten, so the files are made again and
/// the other tree is adopted ([`worktree::ensure_worktree`]). Otherwise it is
/// an error naming both trees: nothing is discarded. The node's lock is held.
/// True when the row was forgotten.
fn forget_duplicate_lease(
    fleet: &FleetStore,
    node_id: &str,
    location: &FilesLocation,
    dir: &Workdir,
    lease_id: &str,
) -> Result<bool> {
    let files = resolve_files(fleet, node_id)?;
    let (Some(holder), Some(repo_dir)) = (location.worktree_lease_holder.clone(), files.repo_dir()) else {
        return Ok(false);
    };
    let Some(branch) = files.branch().map(str::to_string).filter(|b| !b.is_empty()) else { return Ok(false) };
    if worktree::current_branch(dir).as_deref() == Some(branch.as_str()) {
        return Ok(false);
    }
    let Some(other) = worktree::worktree_holding_branch(&repo_dir, &branch)? else { return Ok(false) };
    if other.same_location(dir) || other.same_location(&repo_dir) {
        return Ok(false);
    }
    if worktree::lease_held_by(&other, &holder)?.is_none() {
        return Ok(false);
    }
    let clean = location_state_is_clean(dir)?;
    let unpushed = unpushed_commits_in(dir, UnpushedScope::Checkout)?;
    if !clean || !unpushed.is_empty() {
        bail!(
            "{holder} holds two worktrees: {dir} (recorded, not on {branch}; it has uncommitted or unpushed work) and {other}, which has {branch} checked out. Nothing was discarded: move the work between them, then give one lease back"
        );
    }
    let paths = TodPaths::discover()?;
    let settings = TodSettings::load(&paths)?;
    let treehouse = configured_treehouse(fleet, location)?;
    tracing::warn!("files for {node_id}: {holder} holds two worktrees; {dir} (not on {branch}, clean) is given back and {other}, which has the branch, is used");
    forget_removed_location(fleet, node_id, location)?;
    if let Err(err) = worktree::treehouse_return(dir, treehouse.as_deref(), lease_id, &settings, &paths)
        .with_context(|| format!("give back the duplicate lease of {dir}"))
    {
        record(fleet, location).with_context(|| format!("{err:#}; and the location could not be recorded again"))?;
        return Err(err);
    }
    Ok(true)
}

/// Forgets every other node's location row that names the tree just leased to
/// `owner` (see [`make_worktree`]): the lease it recorded is gone, so the
/// node is simply "not made" and leases again when it next needs files.
fn forget_stale_rows_for_path(fleet: &FleetStore, owner: &str, location: &FilesLocation) -> Result<()> {
    let Some(path) = location.worktree_path.as_deref() else { return Ok(()) };
    let rows = fleet.read(|c| FilesLocationRepo::new(c).list_all())?;
    for stale in rows.into_iter().filter(|l| {
        l.node_id != owner && l.worktree_path.as_deref() == Some(path) && l.repo == location.repo && l.container == location.container
    }) {
        tracing::warn!(
            "files for {owner}: Treehouse leased {path}, which node {} still recorded as its own (lease {:?}); that record is stale, a lease that went back to the pool, and is forgotten",
            stale.node_id,
            stale.worktree_lease_id
        );
        forget_removed_location(fleet, &stale.node_id, &stale)?;
    }
    Ok(())
}

/// Treehouse's refusal when every worktree of its pool is leased or dirty.
/// This is a substring of the message `treehouse get --lease` prints on stderr
/// ("all N worktrees are in use or dirty (max_trees = N)", from Treehouse's pool
/// code, not tod's), matched as text because Treehouse gives no error code;
/// `the_treehouse_pool_full_message_is_recognised` pins the exact wording.
const POOL_FULL: &str = "in use or dirty";

/// Treehouse's pool is full and no parked node's lease could be given back:
/// the node's files are not available *yet*. A wait, never a failure of the
/// node's own work (gap 169): callers that can retry later (the autopilot)
/// treat it like [`worktree::WorktreeLockBusy`] ([`worktree::is_lock_busy`]).
#[derive(Debug, Clone)]
pub struct WorktreePoolFull {
    /// The nodes holding leases, `"<ticket or slug> (<state>)"`.
    pub holders: Vec<String>,
    /// Why each parked holder could not be released.
    pub kept: Vec<String>,
    /// Treehouse's own message.
    pub treehouse: String,
}

impl std::fmt::Display for WorktreePoolFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.holders.is_empty() {
            write!(f, "no node of this app holds a lease: the worktrees are dirty or leased by something else")?;
        } else {
            write!(f, "the worktree pool is held by {} node(s): {}", self.holders.len(), self.holders.join(", "))?;
        }
        if !self.kept.is_empty() {
            write!(f, "; none could be given back yet ({})", self.kept.join("; "))?;
        }
        write!(f, ". Waiting for a lease: {}", self.treehouse)
    }
}

impl std::error::Error for WorktreePoolFull {}

/// A full Treehouse pool, as a [`WorktreePoolFull`] naming who holds it
/// (shepherd gap 68: "all 16 worktrees are in use or dirty" named nobody).
/// Any other error is returned as it came.
fn name_pool_holders(fleet: &FleetStore, node_id: &str, err: anyhow::Error, kept: &[String]) -> anyhow::Error {
    if !format!("{err:#}").contains(POOL_FULL) {
        return err;
    }
    match pool_holders(fleet, node_id) {
        Ok(holders) => anyhow::Error::new(WorktreePoolFull { holders, kept: kept.to_vec(), treehouse: format!("{err:#}") }),
        Err(read) => err.context(format!("who holds the pool could not be read: {read:#}")),
    }
}

/// `"<ticket or slug> (<state>)"` for every node other than `except` whose
/// Files location holds a Treehouse lease.
fn pool_holders(fleet: &FleetStore, except: &str) -> Result<Vec<String>> {
    let leased: Vec<FilesLocation> = fleet
        .read(|c| FilesLocationRepo::new(c).list_all())?
        .into_iter()
        .filter(|l| l.lease_id().is_some() && l.node_id != except)
        .collect();
    let mut out = Vec::new();
    for location in leased {
        match fleet.get_node(&location.node_id)? {
            Some(node) => out.push(format!("{} ({})", node.ticket.as_deref().unwrap_or(&node.slug), node.lifecycle)),
            None => out.push(format!("a deleted node {}", location.node_id)),
        }
    }
    out.sort();
    Ok(out)
}

/// What [`release_parked_worktree`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Release {
    /// The lease went back to the pool and the location was forgotten: the
    /// node is "not made yet", and its next launch, check or cwd leases again
    /// ([`make_location`], which checks the pushed branch out from origin).
    Released,
    /// Left as it was, for this reason.
    Kept(String),
}

/// Give a parked node's Treehouse lease back (shepherd gap 68): a node that
/// waits for days on a person or an outside process (a review, a merge, a
/// release) must not hold one of the pool's few worktrees. Only for a node
/// whose Files location holds a lease, nothing running in it, and a checkout
/// that is clean and fully pushed (the checkout and every submodule: no
/// uncommitted or untracked file, and [`unpushed_commits`] empty). Anything
/// else is [`Release::Kept`]; a git failure while looking is an error, never
/// a release. Nothing is pushed here: the branch is already on the remote, or
/// the worktree stays. The location row goes with the lease, so the worktree
/// is simply not made yet, and never stale. Slow: not on the UI thread.
pub fn release_parked_worktree(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    node_id: &str,
) -> Result<Release> {
    release_worktree(fleet, paths, settings, node_id, RELEASE_IDLE_MS, true)
}

/// [`release_parked_worktree`] for a node that is `done` (gap 169): nothing
/// will use its files again, so the idle rule does not apply, only "clean and
/// pushed".
pub fn release_done_worktree(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    node_id: &str,
) -> Result<Release> {
    release_worktree(fleet, paths, settings, node_id, 0, true)
}

/// The states where a node's remaining waits are on others, so its lease may
/// be given back on demand ([`release_for_full_pool`]).
fn is_parked_state(state: &str) -> bool {
    matches!(state, "pr_draft" | "pr_review" | "approved" | "merged" | "released" | "learn" | "done")
}

/// How long a parked node's worktree must have gone unused before a full pool
/// takes its lease on demand: far shorter than [`RELEASE_IDLE_MS`], since
/// someone is waiting for the lease, but long enough to keep off what was just
/// launched.
pub const ON_DEMAND_IDLE_MS: i64 = 5 * 60 * 1000;

/// The pool is full and `except` needs a worktree (gap 169): give back the
/// lease of the longest-unused parked node whose checkout is clean and fully
/// pushed, ahead of the idle rule. A `done` node's goes first. Returns the
/// node released (ticket or slug), `None` when nothing could be, with why
/// each candidate was kept in the second part. A candidate whose lock is
/// held by a launch or another release is skipped, never waited for: this
/// runs while `except`'s own lock is held, so waiting could deadlock.
fn release_for_full_pool(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    except: &str,
) -> Result<(Option<String>, Vec<String>)> {
    let mut candidates = Vec::new();
    let locations = fleet.read(|c| FilesLocationRepo::new(c).list_all())?;
    for location in locations.into_iter().filter(|l| l.lease_id().is_some() && l.sandbox().is_none() && l.node_id != except) {
        let used_at = fleet.read(|c| FilesLocationRepo::new(c).used_at(&location.node_id))?.unwrap_or(0);
        let Some(node) = fleet.get_node(&location.node_id)? else {
            // An orphan (its node was deleted): nothing will use it, so it
            // is given back like a done node's, once clean and pushed.
            candidates.push((false, used_at, location.node_id.clone(), format!("deleted node {}", location.node_id)));
            continue;
        };
        if !is_parked_state(&node.lifecycle) {
            continue;
        }
        let done = node.lifecycle == "done";
        candidates.push((!done, used_at, location.node_id.clone(), node.ticket.unwrap_or(node.slug)));
    }
    candidates.sort();
    let mut kept = Vec::new();
    for (not_done, _, node_id, name) in candidates {
        let min_idle = if not_done { ON_DEMAND_IDLE_MS } else { 0 };
        match release_worktree(fleet, paths, settings, &node_id, min_idle, false) {
            Ok(Release::Released) => {
                tracing::info!("worktree release: the pool was full; {name}'s lease went back to it");
                return Ok((Some(name), kept));
            }
            Ok(Release::Kept(why)) => kept.push(format!("{name}: {why}")),
            Err(err) => kept.push(format!("{name}: {err:#}")),
        }
    }
    Ok((None, kept))
}

fn release_worktree(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    node_id: &str,
    min_idle_ms: i64,
    wait_for_lock: bool,
) -> Result<Release> {
    let _retries = crate::fleet::workdir::scope_retries_to_node(node_id);
    let lock = node_lock(node_id);
    let _held = if wait_for_lock {
        lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    } else {
        match lock.try_lock() {
            Ok(held) => held,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Ok(Release::Kept("being launched or released".into())),
        }
    };
    // Everything below is read under the lock, so a launch that resolved this
    // directory first is seen (its stamp), and one that comes later waits and
    // then finds the location not made.
    let Some(location) = node_location(fleet, node_id)? else {
        return Ok(Release::Kept("no files of its own".into()));
    };
    let Some(lease_id) = location.lease_id().map(str::to_string) else {
        return Ok(Release::Kept("no Treehouse lease".into()));
    };
    if location.sandbox().is_some() {
        return Ok(Release::Kept("its files are a sandbox".into()));
    }
    let used_at = fleet
        .read(|c| FilesLocationRepo::new(c).used_at(node_id))?
        .context("the location vanished while it was being read")?;
    let idle = crate::outline::uuid_blob::now_ms() - used_at;
    if idle < min_idle_ms {
        return Ok(Release::Kept(format!(
            "used {} minute(s) ago (released after {} minutes unused)",
            idle.max(0) / 60_000,
            min_idle_ms / 60_000
        )));
    }
    let dir = location_dir(&location)?;
    let mut state = location_state(fleet, paths, node_id)?;
    // A parked checkout may never launch again to repair this Git
    // configuration. Recheck its actual files before keeping the lease.
    if matches!(state, LocationState::Dirty(_)) && repair_pooled_submodules(&dir)? {
        state = location_state(fleet, paths, node_id)?;
    }
    match state {
        LocationState::Clean => {}
        LocationState::Busy(reason) => return Ok(Release::Kept(reason)),
        LocationState::Dirty(lines) => {
            return Ok(Release::Kept(format!("{} uncommitted change(s)", lines.len())));
        }
        LocationState::Gone => return Ok(Release::Kept("its directory is gone".into())),
    }
    // Nothing about which commit a submodule is on is asked: tod never commits
    // a submodule pointer, so every node with work in a submodule shows a
    // moved pointer. What matters is that nothing is lost, which `location_state`
    // (no uncommitted or untracked file in the checkout or any submodule) and
    // `unpushed_commits` (no commit in any of them that no remote has) say.
    let unpushed = unpushed_commits_in(&dir, UnpushedScope::Checkout)?;
    if !unpushed.is_empty() {
        return Ok(Release::Kept(unpushed.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")));
    }
    let treehouse = configured_treehouse(fleet, &location)?;
    // The location is forgotten BEFORE the lease goes back (gap 170): Treehouse
    // detaches the tree and checks out origin/main when it takes it back, and a
    // daemon stopped between the two (a deploy's handover) left a row that
    // still pointed at a tree in the pool, which the next push found detached.
    // Stopped in between now, the lease is orphaned (the pool's, never a node's
    // and never shared); a failed return puts the row back.
    forget_removed_location(fleet, node_id, &location)?;
    if let Err(err) = worktree::treehouse_return(&dir, treehouse.as_deref(), &lease_id, settings, paths)
        .with_context(|| format!("give back the lease of {}", location.describe()))
    {
        record(fleet, &location).with_context(|| format!("{err:#}; and the location could not be recorded again"))?;
        return Err(err);
    }
    // Any other row naming the tree just given back is as stale (no lease).
    forget_stale_rows_for_path(fleet, node_id, &location)?;
    Ok(Release::Released)
}

fn repair_pooled_submodules(dir: &Workdir) -> Result<bool> {
    let mut repaired = false;
    for submodule in worktree::submodule_dirs(dir)? {
        repaired |= worktree::repair_submodule_worktree(&submodule)?;
    }
    Ok(repaired)
}

/// The head commit of `node_id`'s branch on `origin`, for a node whose
/// worktree is not made (never, or given back by [`release_parked_worktree`]),
/// asked of the remote without making anything: no lease, no checkout. `None`
/// when the node's files are made, a sandbox or shared, when it has no branch
/// or repository yet, or when the remote does not have the branch. An error
/// (the remote cannot be reached) is returned, never read as "unchanged".
/// Network: not on the UI thread.
pub fn unmade_branch_head(fleet: &FleetStore, node_id: &str) -> Result<Option<String>> {
    let files = resolve_files(fleet, node_id)?;
    if !files.per_node() || files.runs_in_sandbox() || files.stale_location.is_some() {
        return Ok(None);
    }
    if !matches!(files.directory(), FilesDirectory::NotMade) {
        return Ok(None);
    }
    let (Some(branch), Some(repo)) = (files.branch(), files.repo_dir()) else {
        return Ok(None);
    };
    let listed = repo
        .git(&["ls-remote", "origin", &format!("refs/heads/{branch}")])
        .with_context(|| format!("ask origin for the head of {branch} in {repo}"))?;
    let Some(head) = listed.lines().next().and_then(|line| line.split_whitespace().next()).map(str::to_string) else {
        return Ok(None);
    };
    unmade_heads_key(&repo, &branch, &head)
}

/// What names a checkout's commits for the checks ([`unmade_branch_head`],
/// [`clean_heads_key`]): the superproject's head, and when it has submodules
/// each one's path and head commit, sorted by path. A submodule's pointer is
/// not used: tod never commits it, so the commit a node's work is on is the
/// submodule's own head.
pub fn heads_key(head: &str, mut submodules: Vec<(String, String)>) -> String {
    if submodules.is_empty() {
        return head.to_string();
    }
    submodules.sort();
    let parts: Vec<String> = submodules.iter().map(|(path, sha)| format!("{path}={sha}")).collect();
    format!("{head}+{}", parts.join(";"))
}

/// The submodules (`path`, commit recorded) `rev` holds, or `None` when a path
/// is one this cannot read plainly (git quotes it).
fn gitlinks(dir: &Workdir, rev: &str) -> Result<Option<Vec<(String, String)>>> {
    let listed = dir.git(&["ls-tree", "-r", rev])?;
    let mut out = Vec::new();
    for line in listed.lines() {
        let Some((meta, path)) = line.split_once('\t') else { continue };
        let mut fields = meta.split_whitespace();
        if fields.next() != Some("160000") {
            continue;
        }
        let Some(sha) = fields.nth(1) else { continue };
        if path.starts_with('"') {
            return Ok(None);
        }
        out.push((path.to_string(), sha.to_string()));
    }
    Ok(Some(out))
}

/// The key ([`heads_key`]) of a checkout that is exactly its commits: nothing
/// uncommitted or untracked in it or any submodule (the test
/// [`location_state`] applies, so a submodule pointer that moved does not
/// count), each submodule at its own head. `None` when it is not clean.
pub fn clean_heads_key(dir: &Workdir) -> Result<Option<String>> {
    let status = dir.git(&["status", "--porcelain", "--ignore-submodules=all"])?;
    if !status.trim().is_empty() || !submodule_dirty_lines(dir)?.is_empty() {
        return Ok(None);
    }
    let head = dir.git(&["rev-parse", "HEAD"]).with_context(|| format!("read HEAD in {dir}"))?;
    let Some(links) = gitlinks(dir, "HEAD")? else { return Ok(None) };
    let initialized: BTreeSet<String> = worktree::submodule_paths(dir)?.into_iter().collect();
    let mut submodules = Vec::new();
    for (path, recorded) in links {
        let sha = if initialized.contains(&path) {
            dir.join(&path).git(&["rev-parse", "HEAD"]).with_context(|| format!("read HEAD in submodule {path}"))?
        } else {
            recorded
        };
        submodules.push((path, sha));
    }
    Ok(Some(heads_key(&head, submodules)))
}

/// [`heads_key`] for the node branch `branch` at `head` on `origin`, asked of
/// the remotes without a worktree: the superproject's tree at `head` (fetched
/// into the shared repository if it lacks it) says which submodules there are
/// and where; each one's key part is its `origin` branch of the same name when
/// that exists, else the commit `head` records for it. `None` when any of it
/// cannot be determined (an unreadable `.gitmodules`, a remote that cannot be
/// asked): the caller then makes the files, which costs one lease; nothing is
/// guessed.
fn unmade_heads_key(repo: &Workdir, branch: &str, head: &str) -> Result<Option<String>> {
    let have = repo.git_output(&["cat-file", "-e", &format!("{head}^{{commit}}")])?;
    if !have.status.success() {
        repo.git(&["fetch", "-q", "origin", &format!("refs/heads/{branch}")])
            .with_context(|| format!("fetch {branch} from origin in {repo}"))?;
    }
    let Some(links) = gitlinks(repo, head)? else { return Ok(None) };
    if links.is_empty() {
        return Ok(Some(head.to_string()));
    }
    let Ok(configured) = repo.git(&["config", "--blob", &format!("{head}:.gitmodules"), "--get-regexp", r"^submodule\..*\.(path|url)$"]) else {
        return Ok(None);
    };
    let (mut paths, mut urls): (HashMap<String, String>, HashMap<String, String>) = Default::default();
    for line in configured.lines() {
        let Some((key, value)) = line.split_once(' ') else { continue };
        let Some(key) = key.strip_prefix("submodule.") else { continue };
        if let Some(name) = key.strip_suffix(".path") {
            paths.insert(name.to_string(), value.trim().to_string());
        } else if let Some(name) = key.strip_suffix(".url") {
            urls.insert(name.to_string(), value.trim().to_string());
        }
    }
    let url_of_path: HashMap<&String, &String> = paths.iter().filter_map(|(name, path)| urls.get(name).map(|u| (path, u))).collect();
    let origin = repo.git(&["remote", "get-url", "origin"])?;
    let mut submodules = Vec::new();
    for (path, recorded) in links {
        let Some(url) = url_of_path.get(&path) else { return Ok(None) };
        let url = resolve_submodule_url(origin.trim(), url);
        let Ok(listed) = repo.git(&["ls-remote", &url, &format!("refs/heads/{branch}")]) else {
            return Ok(None);
        };
        let sha = listed.lines().next().and_then(|l| l.split_whitespace().next()).map(str::to_string).unwrap_or(recorded);
        submodules.push((path, sha));
    }
    Ok(Some(heads_key(head, submodules)))
}

/// A submodule url as git resolves it: one starting `./` or `../` is relative
/// to the superproject's own remote url.
fn resolve_submodule_url(origin: &str, url: &str) -> String {
    if !url.starts_with("./") && !url.starts_with("../") {
        return url.to_string();
    }
    let mut base = origin.trim_end_matches('/').to_string();
    let mut rest = url;
    loop {
        if let Some(r) = rest.strip_prefix("./") {
            rest = r;
        } else if let Some(r) = rest.strip_prefix("../") {
            rest = r;
            match (base.rfind('/'), base.rfind(':')) {
                (Some(i), _) => base.truncate(i),
                (None, Some(i)) => base.truncate(i + 1),
                (None, None) => {}
            }
        } else {
            break;
        }
    }
    if base.ends_with(':') { format!("{base}{rest}") } else { format!("{base}/{rest}") }
}

/// The longest a sandbox name made here may be (the name also goes into the
/// sandbox's host name; Blaxel itself accepts more).
pub const SANDBOX_NAME_MAX: usize = 48;

/// The name of `node_id`'s sandbox: `tod-<slug>-<6 hex of the node's id>`, at
/// most [`SANDBOX_NAME_MAX`] characters. The id part makes it unique across a
/// workspace several users share, so there is never a numeric suffix: a name
/// that is taken is [`NameDecision::Lost`], not something to count past.
pub fn sandbox_name(slug: &str, node_id: &str) -> Result<String> {
    let hex: String = node_id.chars().filter(char::is_ascii_hexdigit).take(6).collect::<String>().to_ascii_lowercase();
    if hex.len() < 6 {
        bail!("node id {node_id:?} has fewer than six hex digits, so it cannot name a sandbox");
    }
    let room = SANDBOX_NAME_MAX - "tod-".len() - 1 - hex.len();
    let cut: String = sandbox::label_value(slug).chars().take(room).collect();
    let cut = cut.trim_matches('-');
    let slug = if cut.is_empty() { "node" } else { cut };
    Ok(format!("tod-{slug}-{hex}"))
}

/// What to do about the sandbox name a node is about to get.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameDecision {
    /// Blaxel has none by that name (or one already terminated): make it.
    Make,
    /// The node's record names it and it can run: it is the node's sandbox.
    Reuse,
    /// The node's record names it, but it can no longer run: delete it, then make it.
    ReplaceDead,
    /// It is being deleted: wait for it to go.
    WaitForDelete,
    /// Blaxel has one by that name that this node made (its `tod-kind=node`
    /// and `tod-node` labels) but whose setup failed, so the location does
    /// not record it: it was kept to find the cause. Starting again deletes
    /// it, then makes a fresh one.
    ReplaceFailed,
    /// Blaxel has one by that name and the node's record does not name it:
    /// tod lost track of a sandbox. Nothing is made.
    Lost,
}

/// Decides what to do about `name`, given the sandboxes the node's record
/// names (`recorded`) and what Blaxel has by that name (`existing`).
pub fn decide_name(name: &str, node_id: &str, recorded: &[String], existing: Option<&tod_sandbox::blaxel::SandboxInfo>) -> NameDecision {
    let Some(info) = existing else { return NameDecision::Make };
    match info.status.to_ascii_uppercase().as_str() {
        "TERMINATED" => return NameDecision::Make,
        "DELETING" => return NameDecision::WaitForDelete,
        _ => {}
    }
    if !recorded.iter().any(|r| r == name) {
        let ours = tod_sandbox::provision::is_node_kind(info.label("tod-kind")) && info.label("tod-node") == Some(node_id);
        return if ours { NameDecision::ReplaceFailed } else { NameDecision::Lost };
    }
    if sandbox::dead_reason(info).is_some() { NameDecision::ReplaceDead } else { NameDecision::Reuse }
}

/// The error for [`NameDecision::Lost`].
fn lost_track_error(name: &str, slug: &str, node_id: &str, status: &str) -> anyhow::Error {
    let short: String = node_id.chars().take(6).collect();
    anyhow!(
        "Cannot make sandbox {name} for node \"{slug}\" ({short}…): a sandbox by that name already exists ({status}), \
         but this node's Files location does not point at it, so tod lost track of it. Check `tod-sandbox list` \
         and the node's Files location; delete or adopt the sandbox (`tod-sandbox delete {name}`), then try again. \
         Nothing was made, renamed or deleted."
    )
}

/// The sandbox `node_id`'s Files location records: **the one record** of
/// which sandbox belongs to the node (runner-menu plan, B3). The
/// `cloud_nodes` row keeps a copy for the orchestrator, written from this and
/// never read to decide anything here. At most one name.
pub fn recorded_sandboxes(fleet: &FleetStore, node_id: &str) -> Result<Vec<String>> {
    let location = fleet.read(|conn| FilesLocationRepo::new(conn).get(node_id))?;
    Ok(location.and_then(|l| l.sandbox().map(str::to_string)).into_iter().collect())
}

fn sandbox_exists(info: Option<&tod_sandbox::blaxel::SandboxInfo>) -> bool {
    info.is_some_and(|i| !i.status.eq_ignore_ascii_case("TERMINATED"))
}

/// Waits (up to two minutes) for `name` to leave Blaxel's list.
/// Blaxel's not-ready 404 during the deletion is waited out, not taken for
/// gone or for a failure, until the bound.
fn wait_gone(bx: &Blaxel, name: &str) -> Result<()> {
    wait_gone_within(bx, name, std::time::Duration::from_secs(120))
}

fn wait_gone_within(bx: &Blaxel, name: &str, bound: std::time::Duration) -> Result<()> {
    match bx.wait_until_gone(name, bound, |found| !sandbox_exists(found))? {
        None => Ok(()),
        Some(why) => bail!("sandbox {name} is still being deleted after {}s ({why})", bound.as_secs()),
    }
}

/// What [`choose_sandbox`] settled.
enum Chosen {
    /// The node's own, running sandbox.
    Reuse(String),
    /// Nothing is in the way: make the sandbox under this name.
    Make(String),
}

/// Settles which sandbox is the node's: one its records name that Blaxel
/// still has, else the one the naming scheme gives ([`sandbox_name`]). A name
/// taken by a sandbox the records do not name is [`NameDecision::Lost`]: an
/// error, nothing made.
fn choose_sandbox(
    bx: &Blaxel,
    recorded: &[String],
    slug: &str,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<Chosen> {
    choose_sandbox_within(bx, recorded, slug, node_id, progress, std::time::Duration::from_secs(120))
}

/// [`choose_sandbox`] with the bound of its waits given. Blaxel's not-ready
/// 404 is waited out within it (never taken for gone, which would make a
/// sandbox under a name that is taken), and an error after.
fn choose_sandbox_within(
    bx: &Blaxel,
    recorded: &[String],
    slug: &str,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
    wait: std::time::Duration,
) -> Result<Chosen> {
    // One deadline for everything below: lookups and the delete wait together.
    let deadline = std::time::Instant::now() + wait;
    let left = || deadline.saturating_duration_since(std::time::Instant::now()).max(bx.poll_interval());
    let mut candidate = sandbox_name(slug, node_id)?;
    for name in recorded {
        if sandbox_exists(bx.get_waiting_not_ready(name, left())?.as_ref()) {
            candidate = name.clone();
            break;
        }
    }
    loop {
        let existing = bx.get_waiting_not_ready(&candidate, left())?;
        match decide_name(&candidate, node_id, recorded, existing.as_ref()) {
            NameDecision::Make => return Ok(Chosen::Make(candidate)),
            NameDecision::Reuse => return Ok(Chosen::Reuse(candidate)),
            NameDecision::ReplaceFailed => {
                // Labelled as this node's but not recorded: it may be live and
                // hold the node's work (a lost or never-written location), so
                // it goes through the same guard as every node-sandbox delete.
                progress(&format!("checking {candidate} for commits no remote has before deleting it…"));
                let cleared = secure_sandbox_commits(existing.as_ref(), &candidate, None, Uncommitted::Checkpoint(node_id))?;
                progress(&format!("deleting {candidate}, kept after its setup failed, to make a fresh one…"));
                sandbox::delete_cleared(bx, &cleared)?;
            }
            NameDecision::ReplaceDead => {
                // An expiring sandbox is still running: the guard inspects it.
                let cleared = secure_sandbox_commits(existing.as_ref(), &candidate, None, Uncommitted::Checkpoint(node_id))?;
                progress(&format!("removing the dead sandbox {candidate}…"));
                sandbox::delete_cleared(bx, &cleared)?;
            }
            NameDecision::WaitForDelete => {
                if std::time::Instant::now() > deadline {
                    let status = existing.map(|i| i.status).unwrap_or_default();
                    return Err(lost_track_error(&candidate, slug, node_id, &status));
                }
                std::thread::sleep(bx.poll_interval());
            }
            NameDecision::Lost => {
                let status = existing.map(|i| i.status).unwrap_or_default();
                return Err(lost_track_error(&candidate, slug, node_id, &status));
            }
        }
    }
}

/// Everything that belongs in a node sandbox's proxy: the user's
/// GitHub, Linear, and Claude tokens (as autonomous nodes get them) and the
/// node's Environment secrets with hosts. A failure reading the Environment
/// is reported through `progress` and leaves those out. Reads the credential
/// store: never on the UI thread.
fn sandbox_proxy_credentials(
    fleet: &FleetStore,
    sandboxes: &Sandboxes,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<tod_sandbox::node::NodeCredentials> {
    let node: uuid::Uuid = node_id.parse().context("node id")?;
    let store = sandboxes.credentials();
    let custom = match fleet.read(|conn| crate::environment::sandbox_credentials(conn, &store, node)) {
        Ok(custom) => custom,
        Err(err) => {
            progress(&format!("warning: the node's Environment was not applied: {err:#}"));
            Vec::new()
        }
    };
    let creds = sandboxes.node_credentials(custom);
    if creds.github_token.is_none() {
        progress("warning: no GitHub token stored; the sandbox's agent cannot push or open a pull request");
    }
    if creds.claude_oauth_token.as_deref().is_none_or(|t| t.trim().is_empty()) {
        progress(
            "warning: no Claude subscription token stored; Claude Code in the sandbox is not signed in              (Settings → Cloud sandboxes → Claude subscription)",
        );
    }
    Ok(creds)
}

/// What [`refresh_sandbox_proxy`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxRefresh {
    /// No live sandbox of its own, or its proxy already has every credential.
    NotNeeded,
    /// Its proxy rules were replaced in place (this is the sandbox's name).
    Updated(String),
    /// Deleted and made again (this is the new one's name).
    Recreated(String),
    /// Left alone because deleting it could lose work; `force` goes on.
    NeedsConfirmation(String),
}

/// A node's own Files sandbox has the proxy it was made with, so a credential
/// provided or changed afterwards does not reach it. When its `tod-creds`
/// label differs from the node's credentials, its proxy rules are replaced in
/// place ([`Blaxel::update_proxy`]): the new secrets are in effect within a
/// second, and the checkout, the processes, and the sandbox's name and URL
/// are untouched, so nothing is lost and nothing needs confirming.
///
/// Only when that update is refused (a sandbox made without a proxy cannot
/// take one) does it fall back to deleting the sandbox and making it again:
/// push its branch (uncommitted changes or a failed push need `force`),
/// delete it, forget the location, and make it again
/// ([`resolve_launch_cwd_with`]). Anything running inside it is then gone.
/// Either way the caller closes the node's live agent sessions, since an
/// agent's environment depends on which credentials exist. Blocks on the
/// network and git: never on the UI thread.
pub fn refresh_sandbox_proxy(
    fleet: &FleetStore,
    node_id: &str,
    force: bool,
    progress: &mut dyn FnMut(&str),
) -> Result<SandboxRefresh> {
    refresh_sandbox_proxy_with(fleet, node_id, force, true, progress)
}

/// Rotate managed credentials on the node VMs currently recorded by this
/// fleet. A legacy VM that needs recreation is handled at its next launch.
pub fn rotate_cloud_codex_credentials(fleet: &FleetStore) -> Result<usize> {
    let locations = fleet.read(|conn| FilesLocationRepo::new(conn).list_all())?;
    let mut updated = 0;
    let mut errors = Vec::new();
    for location in locations.iter().filter(|location| location.sandbox().is_some()) {
        match refresh_sandbox_proxy_with(fleet, &location.node_id, false, false, &mut |_| {}) {
            Ok(SandboxRefresh::Updated(_)) => updated += 1,
            Ok(SandboxRefresh::NeedsConfirmation(reason)) => errors.push(reason),
            Ok(_) => {}
            Err(err) => errors.push(format!("{}: {err:#}", location.describe())),
        }
    }
    anyhow::ensure!(errors.is_empty(), "updated {updated} sandbox(es); {}", errors.join("; "));
    Ok(updated)
}

/// Remove only TOD's managed cached sign-in from currently recorded nodes.
pub fn clear_cloud_codex_cached_sign_in(fleet: &FleetStore) -> Result<()> {
    let locations = fleet.read(|conn| FilesLocationRepo::new(conn).list_all())?;
    let mut errors = Vec::new();
    for location in &locations {
        if let Some(sandbox) = location.sandbox()
            && let Err(err) = super::codex_cloud_auth::clear(fleet.paths().root(), &location.node_id, sandbox)
        {
            errors.push(format!("{sandbox}: {err:#}"));
        }
    }
    anyhow::ensure!(errors.is_empty(), "Could not clear the cached Codex sign-in on {}", errors.join(", "));
    Ok(())
}

fn refresh_sandbox_proxy_with(
    fleet: &FleetStore,
    node_id: &str,
    force: bool,
    recreate: bool,
    progress: &mut dyn FnMut(&str),
) -> Result<SandboxRefresh> {
    let Some(location) = node_location(fleet, node_id)? else {
        return Ok(SandboxRefresh::NotNeeded);
    };
    let Some(name) = location.sandbox().map(str::to_string) else {
        return Ok(SandboxRefresh::NotNeeded);
    };
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut sandboxes = Sandboxes::load(fleet.paths().root())?;
    let bx = sandboxes.blaxel()?;
    let Some(info) = bx.get_waiting_not_ready(&name, tod_sandbox::blaxel::NOT_READY_WAIT)? else {
        return Ok(SandboxRefresh::NotNeeded);
    };
    if matches!(info.status.to_ascii_uppercase().as_str(), "FAILED" | "TERMINATED" | "DELETING" | "DELETED") {
        return Ok(SandboxRefresh::NotNeeded);
    }
    // The one comparison for every node sandbox: the rules its proxy is made
    // with ([`tod_sandbox::node::proxy_rules`], the orchestrator's and
    // Blaxel's included, which a supervised node needs), fingerprinted in its
    // `tod-creds` label.
    let creds = node_proxy_credentials(fleet, &sandboxes, &bx, node_id, progress)?;
    let orchestrator = orchestrator_of(&mut sandboxes, &bx)?;
    let rules = tod_sandbox::node::proxy_rules(&creds, &orchestrator.host, sandboxes.claude_token_via());
    let fingerprint = tod_sandbox::node::rules_fingerprint(&rules);
    let url = info.url.as_deref().with_context(|| format!("sandbox {name} has no URL"))?;
    if info.label(tod_sandbox::node::CREDS_LABEL) == Some(fingerprint.as_str()) {
        // Retry the VM-side mode change if a previous proxy update succeeded
        // but the relay or process API was temporarily unavailable.
        tod_sandbox::node::sync_codex_auth(&bx, url, &creds)?;
        return Ok(SandboxRefresh::NotNeeded);
    }
    // A sandbox made with a proxy takes new rules in place; one made without
    // cannot get a proxy at all, so only that one is made again.
    let has_proxy = bx
        .get_json(&name)?
        .is_some_and(|record| record["spec"]["network"]["proxy"].is_object());
    if has_proxy {
        let env_label = tod_sandbox::node::env_fingerprint(&creds.custom);
        progress(&format!("updating {name}'s proxy with the node's credentials…"));
        bx.update_proxy(
            &name,
            &tod_sandbox::node::proxy_spec(&rules),
            &[
                (tod_sandbox::node::CREDS_LABEL, fingerprint.as_str()),
                (tod_sandbox::node::ENV_LABEL, env_label.as_str()),
            ],
        )
        .with_context(|| format!("update sandbox {name}'s proxy"))?;
        tod_sandbox::node::sync_codex_auth(&bx, url, &creds)?;
        return Ok(SandboxRefresh::Updated(name));
    }
    if !recreate {
        return Ok(SandboxRefresh::NeedsConfirmation(format!(
            "{name} needs VM replacement to receive the new credentials"
        )));
    }
    // The erroring lookup, not `FilesLocation::directory` (None for an empty
    // `repo`): a location with no directory cannot be checked, so it is
    // refused here, never skipped on the way to the delete.
    let dir = location_dir(&location)?;
    // Work the delete would lose: uncommitted files, or a branch that
    // will not push. The agent itself is running here, so a blocker
    // (`location_blocker`) is not a reason to refuse.
    let dirty = dir
        .git(&["status", "--porcelain", "--ignore-submodules=all"])
        .map(|out| out.lines().any(|l| !l.trim().is_empty()));
    if !force {
        match dirty {
            Ok(true) => {
                return Ok(SandboxRefresh::NeedsConfirmation(format!(
                    "{name} holds uncommitted changes that recreating it would lose"
                )));
            }
            Ok(false) => {}
            Err(_) => {
                return Ok(SandboxRefresh::NeedsConfirmation(format!(
                    "{name} could not be checked for unpushed work"
                )));
            }
        }
    }
    // Commits are never given up, not even when the user agreed to lose
    // uncommitted files: pushed, or an error and nothing is deleted.
    progress(&format!("pushing the branches in {name}…"));
    // Not forced: it was clean above, so this keeps what appeared since. Forced:
    // the user agreed to lose the uncommitted files.
    let how = if force { Uncommitted::Discard } else { Uncommitted::Checkpoint(node_id) };
    let cleared = secure_sandbox_commits(Some(&info), &name, Some(&location), how)?;
    // Its agent's session logs outlive it: the new sandbox gets them back
    // ([`make_sandbox`]), so the conversation resumes the same session.
    progress(&format!("saving {name}'s agent session logs…"));
    super::session_log::pull_node_for_fleet(fleet, node_id, &name)
        .with_context(|| format!("save {name}'s agent sessions before replacing it"))?;
    progress(&format!("deleting {name} to give it the node's credentials…"));
    sandboxes.delete(&bx, &cleared).with_context(|| format!("delete sandbox {name}"))?;
    // Not-ready answers during the deletion are waited out; the location is
    // cleared either way. The next start's name is the same (`sandbox_name` is
    // deterministic), so it waits up to its bound for this one to go and
    // errors if it has not; a wait that ran out here is said, not dropped.
    if let Some(why) = bx.wait_until_gone(&name, std::time::Duration::from_secs(120), |found| !sandbox_exists(found))? {
        progress(&format!("warning: {name} was deleted but is not gone yet ({why}); the next start waits up to two minutes for it to go, and stops with an error if it has not"));
    }
    fleet.enqueue(FleetMutation::DeleteFilesLocation { node_id: node_id.to_string() })?;
    fleet.writer().flush()?;
    fleet.reload_if_stale()?;
    drop(_held);
    let (dir, _warnings) = resolve_launch_cwd_with(fleet, node_id, progress)?;
    let made = node_location(fleet, node_id)?
        .and_then(|l| l.sandbox().map(str::to_string))
        .unwrap_or_else(|| dir.to_string());
    Ok(SandboxRefresh::Recreated(made))
}

/// Puts a new sandbox's checkout on the node's branch: `origin` fetched, the
/// branch checked out, and the submodules on it. Returns warnings for what was
/// done only in part.
fn prepare_sandbox_checkout(
    dir: &Workdir,
    name: &str,
    repo: &str,
    branch: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<Vec<String>> {
    dir.git(&["rev-parse", "--show-toplevel"]).with_context(|| {
        format!(
            "sandbox {name} has no git repository at {repo}: the image or the forked \
             sandbox must hold it there"
        )
    })?;
    progress(&format!("fetching origin in {name}…"));
    worktree::fetch_origin(dir)?;
    progress(&format!("checking out {branch} in {name}…"));
    worktree::checkout_branch(dir, branch)?;
    let mut warnings = Vec::new();
    if let Err(err) = worktree::init_submodules(dir) {
        warnings.push(format!("{err:#}"));
    }
    warnings.extend(worktree::branch_submodules_from_origin(dir, branch)?);
    Ok(warnings)
}

/// The orchestrator a node's sandbox reports to: its host (which goes in the
/// sandbox's proxy) and its `/cli` URL (which goes in its environment).
struct Orchestrator {
    host: String,
    cli_url: String,
}

/// Finds the orchestrator, or fails before anything is made: a sandbox made
/// without one could not run the supervisor.
fn orchestrator_of(sandboxes: &mut Sandboxes, bx: &Blaxel) -> Result<Orchestrator> {
    let none = |why: String| {
        anyhow!(
            "No orchestrator is reachable, so this node's sandbox cannot be made. Start the app (it deploys the \
             orchestrator) or run `tod-sandbox orchestrator`, then try again. ({why})"
        )
    };
    let name = sandboxes.account()?.orchestrator.clone();
    match bx.get(&name)? {
        None => return Err(none(format!("there is no sandbox named {name}"))),
        Some(info) => {
            if let Some(why) = sandbox::dead_reason(&info) {
                return Err(none(why));
            }
        }
    }
    let url = sandboxes.url(bx, &name).map_err(|e| none(format!("{e:#}")))?;
    let host = url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or_default()
        .to_string();
    let cli_url = format!("{}/port/{}/cli", url.trim_end_matches('/'), tod_sandbox::orchestrator::PORT);
    Ok(Orchestrator { host, cli_url })
}

/// Everything a node's sandbox's proxy holds: [`sandbox_proxy_credentials`]
/// and, for the supervisor, the Blaxel token.
fn node_proxy_credentials(
    fleet: &FleetStore,
    sandboxes: &Sandboxes,
    bx: &Blaxel,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<tod_sandbox::node::NodeCredentials> {
    let mut creds = sandbox_proxy_credentials(fleet, sandboxes, node_id, progress)?;
    creds.blaxel_token = bx.token().to_string();
    Ok(creds)
}

fn health_spec<'a>(
    label: &'a str,
    node: &'a str,
    repo_url: &'a str,
    expected_manifest: Option<&'a str>,
    probe_delays: &'a [u64],
) -> tod_sandbox::health::HealthSpec<'a> {
    tod_sandbox::health::HealthSpec {
        label,
        node,
        repo_url,
        min_free: SETUP_MIN_FREE,
        reachable_wait: tod_sandbox::blaxel::WAKE_CEILING,
        expected_manifest,
        probe_delays,
        setup: tod_sandbox::health::Setup::New,
    }
}

/// Free space a sandbox's setup needs on its root filesystem.
const SETUP_MIN_FREE: u64 = 128 * 1024 * 1024;

/// Where the checkout is in the sandbox `name`: the clone's, else the image's
/// own ([`tod_sandbox::node::WORKSPACE_PROBE`]). Asked of the sandbox through
/// its relay, so a relay that does not answer is the error.
pub fn find_sandbox_checkout(name: &str) -> Result<String> {
    let probe = format!("echo {}", tod_sandbox::node::WORKSPACE_PROBE);
    let out = sandbox::SandboxExec::new(name)
        .output_within(std::time::Duration::from_secs(60), "/", "sh", &["-c", &probe])
        .with_context(|| format!("find the checkout in sandbox {name}"))?;
    let repo = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || repo.is_empty() {
        bail!("could not find the checkout in sandbox {name}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(repo)
}

/// Every git checkout in sandbox `name`: the clone's ([`tod_sandbox::node::WORKSPACE_DIR`])
/// and the image's own ([`tod_sandbox::node::FORKED_WORKSPACE_DIR`]), each when
/// it is one. For a sandbox with no location, where which of the two holds
/// the node's work is unknown, the commit guard inspects all of them (the
/// probe of [`find_sandbox_checkout`] returns only one). None at all is an
/// error, never a pass.
pub fn find_sandbox_checkouts(name: &str) -> Result<Vec<String>> {
    let probe = format!(
        "for d in {} {}; do if [ -e \"$d/.git\" ]; then echo \"$d\"; fi; done",
        tod_sandbox::node::WORKSPACE_DIR,
        tod_sandbox::node::FORKED_WORKSPACE_DIR
    );
    let out = sandbox::SandboxExec::new(name)
        .output_within(std::time::Duration::from_secs(60), "/", "sh", &["-c", &probe])
        .with_context(|| format!("find the checkouts in sandbox {name}"))?;
    let found: Vec<String> =
        String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    if !out.status.success() || found.is_empty() {
        bail!(
            "could not find a git checkout in sandbox {name}, so its work cannot be checked: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(found)
}

/// The branch the checkout at `repo` in sandbox `name` is on (`HEAD` when
/// detached). Reads only.
pub fn sandbox_checkout_branch(name: &str, repo: &str) -> Result<String> {
    let dir = Workdir::sandbox(name, repo);
    dir.git(&["rev-parse", "--show-toplevel"])
        .with_context(|| format!("sandbox {name} has no git repository at {repo}"))?;
    let branch = dir
        .git(&["rev-parse", "--abbrev-ref", "HEAD"])
        .with_context(|| format!("read the branch in sandbox {name}"))?;
    Ok(branch.trim().to_string())
}

/// **Adopts a sandbox made before the location was the one record of it**
/// (`doc/runner-menu/implementation.md`, B5): records `node_id`'s Files
/// location naming `sandbox`, its checkout at `repo`. The caller has already
/// verified the sandbox is the node's and answers; this only writes. The row
/// goes through [`FleetMutation::RecordFilesLocation`], so an existing
/// `cloud_nodes` row's copy follows in the same transaction.
///
/// Idempotent: a location that already records `sandbox` is returned as it
/// is. It refuses, naming why, when the node's Files do not resolve to a
/// sandbox location, when its location records another sandbox, and when the
/// location it has was made from other settings (stale). Nothing is guessed.
pub fn adopt_location(fleet: &FleetStore, node_id: &str, sandbox: &str, repo: &str) -> Result<FilesLocation> {
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let files = resolve_files(fleet, node_id)?;
    if !files.runs_in_sandbox() {
        bail!(
            "node {node_id}'s Files do not run in a cloud sandbox, so there is no sandbox location to adopt {sandbox} into"
        );
    }
    if let Some(stale) = &files.stale_location {
        bail!("{}", stale_message(&files, stale));
    }
    if let Some(existing) = &files.location {
        return match existing.sandbox() {
            Some(name) if name == sandbox => Ok(existing.clone()),
            Some(other) => bail!("node {node_id}'s Files location already records sandbox {other}, not {sandbox}"),
            None => bail!("node {node_id}'s Files location is not a sandbox's, so {sandbox} is not adopted"),
        };
    }
    let location = FilesLocation {
        node_id: node_id.to_string(),
        source_node_id: files.source_node_id.clone(),
        recipe: files.recipe_key(),
        repo: Some(repo.to_string()),
        container: None,
        worktree_path: None,
        worktree_lease_id: None,
        worktree_lease_holder: None,
        sandbox: Some(sandbox.to_string()),
        created_at: 0,
    };
    record(fleet, &location)?;
    Ok(location)
}

/// Uses the sandbox the node's records already name (`name`, running): its
/// checkout is found, put on the node's branch, and recorded.
fn reuse_sandbox(
    fleet: &FleetStore,
    name: &str,
    mut location: FilesLocation,
    branch: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<(FilesLocation, Vec<String>)> {
    progress(&format!("using the node's sandbox {name}…"));
    let repo = find_sandbox_checkout(name)?;
    let dir = Workdir::sandbox(name, &repo);
    // Not deleted on failure, unlike a sandbox made here: it is the node's own.
    let warnings = prepare_sandbox_checkout(&dir, name, &repo, branch, progress)
        .with_context(|| format!("use the node's sandbox {name}"))?;
    location.sandbox = Some(name.to_string());
    location.repo = Some(repo);
    record(fleet, &location)?;
    Ok((location, warnings))
}

/// **The one creator of a node's sandbox.** Every sandbox tod makes for a
/// node comes from here, and every one can host the supervisor.
///
/// - Before anything is made: the orchestrator must be reachable
///   ([`orchestrator_of`]) and the name settled ([`choose_sandbox`]): a
///   sandbox the node's records name is reused; one by the scheme's name that
///   they do not name is an error ("tod lost track of a sandbox"), nothing made.
/// - From a **fork** (the project's golden, current for this build through
///   [`SandboxHost::current_golden`](super::sandbox_host::SandboxHost), or a
///   sandbox the Files setting names): the node's environment, proxy rules and
///   labels ([`tod_sandbox::node::fork_golden`]) and then only the node's own
///   setup. The fork keeps the golden's files across the proxy update that
///   ends `fork_golden`; one that does not carry this build's manifest gets
///   tod's files without packages ([`tod_sandbox::node::install_into_fork`]).
///   That reinstall is a cheap safety net: a golden made before Blaxel's
///   2026-11-11 fix still loses its files in that update. The relay is then
///   restarted, and a fork that does not answer with this build's manifest
///   fails its check.
/// - From an **image**: [`tod_sandbox::node::create`], the image's own
///   dependencies, and the full [`tod_sandbox::node::install`].
/// - The node's own setup, either way: the branch and its submodules, the
///   relay started with the supervisor's environment, session logs and runner
///   state sent. The supervisor itself starts only when asked
///   (`cloud_sync::ensure_supervisor`'s `wake`).
///
/// The location is recorded as soon as the sandbox exists; a failure after
/// that deletes it and forgets the location when the failure is temporary,
/// and keeps it for inspection (location forgotten) when its cause is not
/// known: see [`discard_failed_sandbox`].
fn make_sandbox(
    fleet: &FleetStore,
    files: &ResolvedFiles,
    location: FilesLocation,
    branch: &str,
    none_saved: &mut Option<bool>,
    progress: &mut dyn FnMut(&str),
) -> Result<(FilesLocation, Vec<String>)> {
    retry_transient(
        SANDBOX_RETRY_DELAYS,
        std::thread::sleep,
        progress,
        |progress| {
            *none_saved = None;
            make_sandbox_once(fleet, files, location.clone(), branch, none_saved, progress)
        },
    )
}

/// How long to wait before each further attempt at making a node's sandbox
/// after a temporary failure (the network or Blaxel): four attempts over about
/// three and a half minutes, then the node stops with the error.
const SANDBOX_RETRY_DELAYS: &[std::time::Duration] = &[
    std::time::Duration::from_secs(20),
    std::time::Duration::from_secs(60),
    std::time::Duration::from_secs(120),
];

/// A failed attempt at making a sandbox. `retryable` is true only when the
/// failure is temporary ([`tod_sandbox::blaxel::error_is_transient`], the
/// classification the orchestrator feed's retries use too) **and** the attempt
/// cleaned up after itself (the half-made sandbox deleted, the location
/// forgotten): then, and only then, another attempt cannot double-create. A
/// kept sandbox, a failed delete or a failed check is never retried.
struct Attempt {
    err: anyhow::Error,
    retryable: bool,
}

impl From<anyhow::Error> for Attempt {
    fn from(err: anyhow::Error) -> Self {
        Attempt { err, retryable: false }
    }
}

/// Runs `op`, again after each of `delays` while it fails retryably (see
/// [`Attempt`]); the last failure is returned with how many attempts were made.
fn retry_transient<T>(
    delays: &[std::time::Duration],
    sleep: impl Fn(std::time::Duration),
    progress: &mut dyn FnMut(&str),
    mut op: impl FnMut(&mut dyn FnMut(&str)) -> std::result::Result<T, Attempt>,
) -> Result<T> {
    let mut attempt = 0usize;
    loop {
        attempt += 1;
        match op(progress) {
            Ok(done) => return Ok(done),
            Err(failed) => match delays.get(attempt - 1) {
                Some(wait) if failed.retryable => {
                    progress(&format!(
                        "making the sandbox failed temporarily (attempt {attempt} of {}); trying again in {}s: {:#}",
                        delays.len() + 1,
                        wait.as_secs(),
                        failed.err
                    ));
                    tracing::warn!("making a node's sandbox failed temporarily (attempt {attempt}): {:#}", failed.err);
                    sleep(*wait);
                }
                _ if failed.retryable => {
                    return Err(failed.err.context(format!("tried {attempt} times over a few minutes")));
                }
                _ => return Err(failed.err),
            },
        }
    }
}

/// A failure before this attempt made the node's sandbox (the name settled,
/// the golden resolved, credentials read, an existing sandbox reused). Another
/// attempt starts over from `choose_sandbox`, which decides again from what is
/// there now, so it is safe when the failure is temporary, with one exception:
/// the golden step may have made a half-made golden it could not remove (a
/// kept one, a failed delete), and a second attempt would make another golden
/// beside it; that error carries [`tod_sandbox::golden::LeftBehind`] and is not
/// retried. (`choose_sandbox`'s replacement of a failed or dead sandbox deletes
/// only after the commits guard, and repeats the same decision when tried
/// again.)
fn before_anything_is_made(err: anyhow::Error) -> Attempt {
    let retryable = tod_sandbox::blaxel::error_is_transient(&err) && err.downcast_ref::<tod_sandbox::golden::LeftBehind>().is_none();
    Attempt { err, retryable }
}

fn make_sandbox_once(
    fleet: &FleetStore,
    files: &ResolvedFiles,
    mut location: FilesLocation,
    branch: &str,
    none_saved: &mut Option<bool>,
    progress: &mut dyn FnMut(&str),
) -> std::result::Result<(FilesLocation, Vec<String>), Attempt> {
    use tod_sandbox::node;
    let host = super::sandbox_host::host()?;
    let dev = files.dev_container.clone().unwrap_or_default();
    let root = fleet.paths().root().to_path_buf();
    let node_id = files.node_id.as_str();
    let node_row = fleet.get_node(node_id)?.ok_or_else(|| anyhow!("no node {node_id}"))?;
    let mut sandboxes = Sandboxes::load(&root)?;
    let account = sandboxes.account()?.clone();
    let bx = sandboxes.blaxel()?;
    // Before anything is made.
    let orchestrator = orchestrator_of(&mut sandboxes, &bx).map_err(before_anything_is_made)?;
    let user = host.orchestrator_user(&root)?;
    let recorded = recorded_sandboxes(fleet, node_id)?;
    let name = match choose_sandbox(&bx, &recorded, &node_row.slug, node_id, progress).map_err(before_anything_is_made)? {
        // Makes nothing and deletes nothing (the node's own sandbox), so a
        // temporary failure is simply tried again.
        Chosen::Reuse(name) => {
            return reuse_sandbox(fleet, &name, location, branch, progress).map_err(before_anything_is_made);
        }
        Chosen::Make(name) => name,
    };

    let repo = host.node_repo(fleet, node_id)?;
    let creds = node_proxy_credentials(fleet, &sandboxes, &bx, node_id, progress).map_err(before_anything_is_made)?;
    let node_files = host.node_files(fleet.paths().root())?;
    let source = dev.sandbox_from.source();
    let agent = host.supervisor_agent();
    // What the golden is: named only for a fork, and resolved before the
    // sandbox is made (it may refresh the golden, which is slow and says so).
    let fork_from = match &source {
        sandbox::NewSandboxSource::Fork(from) if from.trim() == tod_sandbox::config::GOLDEN => {
            // `repo` is the location's (`DevContainerSetting::repo_url`): whose golden.
            Some(host.current_golden(&mut sandboxes, &bx, &repo.slug, progress).map_err(before_anything_is_made)?)
        }
        sandbox::NewSandboxSource::Fork(from) => Some(from.trim().to_string()),
        sandbox::NewSandboxSource::Image(_) => None,
    };
    // A golden tod made by forking the workspace's original already carries
    // tod's files, and the node's own fork keeps them through its one network
    // update (that fork's source was never updated); any other golden's fork
    // gets them uploaded.
    let golden_has_tod_files = match &fork_from {
        Some(golden) => {
            let info = bx.get(golden).map_err(before_anything_is_made)?;
            // Before anything is made: never fork a node's sandbox into a node.
            if let Some(why) = info
                .as_ref()
                .and_then(|i| tod_sandbox::provision::fork_source_refusal(golden, i.label("tod-kind")))
            {
                return Err(before_anything_is_made(anyhow!("{why}")));
            }
            info.is_some_and(|info| {
                info.label("tod-kind") == Some(tod_sandbox::golden::KIND_GOLDEN)
                    && info.label(tod_sandbox::golden::LABEL_FROM).is_some_and(|v| !v.is_empty())
            })
        }
        None => false,
    };
    let image = match &source {
        sandbox::NewSandboxSource::Image(image) => sandboxes.runtime_image(image, false, progress).map_err(before_anything_is_made)?,
        // Not used: a fork is made from its source, not from an image.
        sandbox::NewSandboxSource::Fork(_) => String::new(),
    };
    let spec = node::NodeSandboxSpec {
        name: &name,
        image: &image,
        region: &account.region,
        memory_mb: account.memory_mb,
        user: &user,
        node: node_id,
        orchestrator_host: &orchestrator.host,
        orchestrator_cli_url: &orchestrator.cli_url,
        agent: agent.as_deref(),
        claude_via: account.claude_token_via,
        scheduler: sandboxes.config.scheduler,
        workspace: &account.workspace,
    };

    // Before the first call that changes anything at Blaxel: a crash from
    // here on leaves a record of the sandbox that may exist.
    host.record_intent(&root, node_id, &name)?;
    let started = std::time::Instant::now();
    let created = match &fork_from {
        Some(golden) => {
            progress(&format!("forking {name} from {golden}…"));
            node::fork_golden(&bx, golden, &spec, &creds).with_context(|| format!("fork {name} from {golden}"))
        }
        None => {
            progress(&format!("creating {name} from {}…", dev.sandbox_from.describe()));
            node::create(&bx, &spec, &creds).with_context(|| format!("create {name} from {image}"))
        }
    };
    if let Err(err) = created {
        return Err(discard_failed_sandbox(fleet, &mut sandboxes, &bx, &root, node_id, &name, false, err));
    }
    location.sandbox = Some(name.clone());
    // Recorded before anything else can fail, so the sandbox is never lost track of.
    record(fleet, &location)?;
    host.clear_intent(&root, node_id)?;

    let supervisor_env = node::supervisor_env(&creds, account.claude_token_via);
    let delays = if fork_from.is_some() { node::FORK_PROBE_DELAYS } else { node::IMAGE_PROBE_DELAYS };
    let mut setup = |sandboxes: &mut Sandboxes, location: &mut FilesLocation, progress: &mut dyn FnMut(&str)| -> Result<Vec<String>> {
        progress(&format!("waiting for {name}…"));
        let info = bx.wait_deployed(&name, std::time::Duration::from_secs(300))?;
        let url = info.url.clone().ok_or_else(|| anyhow!("sandbox {name} has no URL"))?;
        progress(&format!("{name} is up after {:.1}s", started.elapsed().as_secs_f64()));
        sandboxes.config.upsert(tod_sandbox::config::Sandbox { name: name.clone(), image: info.image, url: Some(url.clone()), agents: true });
        sandboxes.save()?;

        // is not reachable until it has resumed.
        bx.wait_reachable(&url, tod_sandbox::blaxel::WAKE_CEILING).with_context(|| format!("wake {name}"))?;
        // The golden's label says the golden has tod's files, not that this
        // fork kept them: a fork of a golden made before Blaxel's 2026-11-11
        // fix loses them in its proxy update. Only this build's node manifest
        // in the fork is taken as the files being there.
        let golden_has_tod_files = golden_has_tod_files && {
            // Read from the file, not asked of the relay: a golden runs no
            // relay (a fork starts its own below), and asking one that is not
            // there waits out the relay's whole timeout.
            let expected = tod_sandbox::provision::node_manifest(&node_files.relay);
            let carried = bx
                .run(&url, &format!("cat {} 2>/dev/null", tod_sandbox::provision::MANIFEST_PATH), 30)
                .with_context(|| format!("read {name}'s tod manifest"))?;
            let reported = carried.output().trim().to_string();
            let needs = tod_sandbox::provision::fork_needs_tod_files(true, Some(&reported), &expected);
            if needs {
                progress(&format!("{name} does not carry this build's tod files (its manifest says {reported:?}); installing them…"));
            }
            !needs
        };
        if fork_from.is_none() {
            // An image holds only what it was built with: tod's dependencies
            // first, then its own files.
            sandboxes.ensure_node_as(&bx, &name, tod_sandbox::provision::Mode::Install, progress)?;
        }
        let install_identity = host.git_identity(fleet)?;
        let payload = node::NodePayload {
            relay: &node_files.relay,
            shim: super::cli_relay::HTTP_SHIM_SCRIPT.as_bytes(),
            local_cli: node_files.local_cli.as_deref(),
            supervisor: node_files.supervisor.as_deref(),
            repo_url: &repo.url,
            branch,
            git_identity: &install_identity,
            bundles: &node_files.bundles,
            supervisor_env: &supervisor_env,
        };
        if fork_from.is_none() {
            progress("installing tod's files…");
            node::install(&bx, &url, &payload, progress)?;
        } else if golden_has_tod_files {
            // Nothing to upload: the fork just reported this build's
            // manifest (`golden_has_tod_files` is true only then), so the
            // golden's files came through the network update, as they do on
            // a golden made after Blaxel's 2026-11-11 fix. When they did not,
            // the files are put in below, with the user told.
            node::prepare_shell(&bx, &url, progress)?;
            node::start_relay(&bx, &url, &supervisor_env)?;
        } else {
            progress("installing tod's files…");
            // The safety net: the golden carries another build's files, or
            // its lineage predates Blaxel's 2026-11-11 fix and the proxy
            // update that ends `fork_golden` dropped them (before the fix: a
            // plain fork of the golden had the node manifest, relay and
            // bundles; the node's fork, after its proxy update, had none).
            // tod's own bundle goes in; no package is installed here: the
            // golden has them.
            node::install_into_fork(&bx, &url, &payload, progress)?;
            // The relay must run the binary just installed, and the steps
            // below reach the sandbox through it.
            node::start_relay(&bx, &url, &supervisor_env)?;
        }
        node::sync_codex_auth(&bx, &url, &creds)?;
        super::codex_cloud_auth::sync(&root, node_id, &name)
            .context("copy this computer's Codex sign-in to the node VM")?;
        // A fork is "deployed" before its proxy rules and environment are in
        // effect; the checkout needs both.
        let health = |expected_manifest| health_spec(&name, node_id, &repo.url, expected_manifest, delays);
        let expected = tod_sandbox::provision::node_manifest(&node_files.relay);
        let ready = |progress: &mut dyn FnMut(&str)| -> Result<()> {
            progress(&format!("checking {name} is healthy…"));
            tod_sandbox::health::probe(&bx, &url, tod_sandbox::health::Stage::Ready, &health(Some(&expected)), progress)
                .map_err(|failure| match &fork_from {
                    Some(from) => anyhow::Error::new(failure).context(format!(
                        "{name} was forked from {from}, which should carry this build's relay, supervisor and tod-cli; \
                         refresh it (`tod-sandbox golden refresh`) or point the Files setting at the project's golden"
                    )),
                    None => anyhow::Error::new(failure),
                })
        };
        // A fork of a tod golden runs the relay the golden gave it and nothing
        // below changes it, so the one probe that checks the relay's manifest
        // as well comes first, instead of a base probe now and a second probe
        // after the checkout (each is a round trip to the sandbox). For a fork
        // of a tod golden it runs while the checkout does (below).
        if !golden_has_tod_files {
            progress(&format!("checking {name} can reach {}…", repo.url));
            tod_sandbox::health::probe(&bx, &url, tod_sandbox::health::Stage::Base, &health(None), progress)?;
        }
        let identity = host.git_identity(fleet)?;
        // Where the checkout is: the clone's, else the image's own. A fork's
        // is there before the checkout runs, and so are its submodules, so
        // both are dealt with while the checkout runs: each is a round trip
        // that does not depend on it. A fork of a tod golden is also probed
        // meanwhile: the probe and the checkout both only read the
        // sandbox, and the probe's verdict wins when it fails (the sandbox is
        // discarded either way). The checkout's own retry covers a proxy that
        // is still taking effect.
        let mut warnings = Vec::new();
        let (dir_path, quick) = if fork_from.is_some() {
            // A thread-local does not reach spawned threads: each re-enters it.
            let retry_node = crate::fleet::workdir::current_retry_node();
            let (probed, checked, checked_said, beside) = std::thread::scope(|scope| {
                let beside = scope.spawn(|| -> Result<(String, worktree::QuickBranch, bool)> {
                    let _retries = tod_sandbox::git_retry::scope_node(retry_node.clone());
                    let dir = find_sandbox_checkout(&name)?;
                    let at = Workdir::sandbox(&name, &dir);
                    // Whether the node has saved work on the remote
                    // (`node_checkpoint::restore_into` would ask after the
                    // checkout): a question about origin and the submodule
                    // list, neither of which the checkout changes, so it
                    // is asked meanwhile, and the answer used afterwards.
                    let (quick, none_saved) = std::thread::scope(|inner| {
                        let saved = inner.spawn(|| {
                            let _retries = tod_sandbox::git_retry::scope_node(retry_node.clone());
                            crate::fleet::node_checkpoint::nothing_saved_in_sandbox(&at, node_id)
                        });
                        let quick = worktree::branch_submodules_quickly(&at, branch);
                        (quick, saved.join().unwrap_or(false))
                    });
                    Ok((dir, quick?, none_saved))
                });
                let checkout = scope.spawn(|| {
                    let _retries = tod_sandbox::git_retry::scope_node(retry_node.clone());
                    let mut said = Vec::new();
                    let checked = node::checkout(&bx, &url, &repo.url, branch, &identity, false, &mut |m: &str| said.push(m.to_string()));
                    (checked, said)
                });
                let probed = if golden_has_tod_files { ready(progress) } else { Ok(()) };
                let (checked, said) = checkout.join().unwrap_or_else(|_| (Err(anyhow!("the checkout panicked")), Vec::new()));
                (probed, checked, said, beside.join().unwrap_or_else(|_| Err(anyhow!("looking at the checkout panicked"))))
            });
            for message in &checked_said {
                progress(message);
            }
            probed?;
            checked?;
            let (dir, quick, saved) = beside?;
            *none_saved = Some(saved);
            (dir, Some(quick))
        } else {
            node::checkout(&bx, &url, &repo.url, branch, &identity, true, progress)?;
            (find_sandbox_checkout(&name)?, None)
        };
        location.repo = Some(dir_path.clone());
        record(fleet, &*location)?;
        let dir = Workdir::sandbox(&name, &dir_path);
        // Anything the one-call way did not complete is said, not hidden: the
        // step-by-step way then does the work, and it fails loudly if the
        // sandbox is really wrong.
        match &quick {
            Some(worktree::QuickBranch::Declined(why)) => {
                tracing::warn!(sandbox = %name, "the one-call submodule branching did not complete: {why}");
                progress(&format!("warning: the one-call submodule branching did not complete ({why}); doing it step by step"));
            }
            Some(worktree::QuickBranch::Careful(why)) => {
                tracing::info!(sandbox = %name, "submodules already have the branch ({why}); branching step by step");
                progress(&format!("submodules already have the branch ({why}); doing it step by step"));
            }
            _ => {}
        }
        if !matches!(quick, Some(worktree::QuickBranch::Done)) {
            if let Err(err) = worktree::init_submodules(&dir) {
                warnings.push(format!("{err:#}"));
            }
            warnings.extend(worktree::branch_submodules_from_origin(&dir, branch)?);
        }
        if !golden_has_tod_files {
            // Restarted, so it runs the binary the install gave it. Adopted
            // as good only now: the relay answers with this build's manifest,
            // which a fork of a golden without tod's files cannot.
            node::start_relay(&bx, &url, &supervisor_env)?;
            ready(progress)?;
        }
        host.record_install(&root, node_id)?;
        progress(&format!(
            "{name} {} and set up after {:.1}s",
            if fork_from.is_some() { "forked" } else { "created" },
            started.elapsed().as_secs_f64()
        ));
        Ok(warnings)
    };
    let mut warnings = match setup(&mut sandboxes, &mut location, progress) {
        Ok(warnings) => warnings,
        Err(err) => {
            return Err(discard_failed_sandbox(fleet, &mut sandboxes, &bx, &root, node_id, &name, true, err));
        }
    };
    // A sandbox replacing one (a changed credential, a lost sandbox) gets the
    // agent's session logs back where the provider resumes from, so the
    // conversation's recorded session id resumes the same session. Without
    // them it falls back to a fresh session (rotation).
    match super::session_log::restore_node_with(&root, node_id, &name, progress) {
        Ok(0) => {}
        Ok(n) => progress(&format!("restored {n} agent session log(s) in {name}")),
        Err(err) => warnings.push(format!(
            "the agent's session logs could not be restored ({err:#}); its conversations start a new session"
        )),
    }
    // A node migrated here keeps its runner state too (the autopilot's
    // position and the supervisor's grants), before its first wake.
    match super::session_log::place_node_state(fleet, node_id, &name) {
        Ok(0) => {}
        Ok(n) => progress(&format!("sent {n} runner state file(s) to {name}")),
        Err(err) => warnings.push(format!("the runner state could not be sent ({err:#}); the runner starts over")),
    }
    Ok((location, warnings))
}

/// What a failed [`make_sandbox`] returns: `err`, with what became of the
/// sandbox it made and what the user should do next (always the last line,
/// after "What to do:").
///
/// - A **temporary** failure (the network or Blaxel not ready:
///   [`tod_sandbox::blaxel::error_is_transient`]): the sandbox is deleted (and,
///   with `recorded`, the location forgotten), so the next start makes another.
///   Nothing about it is worth investigating.
/// - **Any other** failure, which tod does not know the cause of: the sandbox is
///   kept so the cause can be found in it (`tod-sandbox shell`), and the
///   location is forgotten so the next start cannot adopt a half-made one: the
///   next start deletes it and makes a fresh one (`NameDecision::ReplaceFailed`).
///   `TOD_KEEP_FAILED_SANDBOX` keeps it for a temporary failure too.
///
/// A failed delete is part of the error, never dropped. The result says whether
/// [`make_sandbox`] may try again (a temporary failure that left nothing behind).
#[allow(clippy::too_many_arguments)]
fn discard_failed_sandbox(
    fleet: &FleetStore,
    sandboxes: &mut Sandboxes,
    bx: &Blaxel,
    root: &std::path::Path,
    node_id: &str,
    name: &str,
    recorded: bool,
    err: anyhow::Error,
) -> Attempt {
    // Set only when the failure is temporary and everything was cleaned up.
    let mut retryable = false;
    // Whether Blaxel has a sandbox of that name: a fork or create that failed
    // before Blaxel made one leaves nothing, and the message must not say it
    // was deleted or kept.
    let todo = tod_sandbox::health::WHAT_TO_DO;
    let transient = tod_sandbox::blaxel::error_is_transient(&err);
    let mut existing = bx.get(name).map(|info| info.is_some());
    // A fork that failed on a deadline may still be appearing at Blaxel: one
    // look right after is not proof it is absent. A look that itself failed
    // temporarily is repeated too.
    for _ in 0..3 {
        let look_again = match &existing {
            Ok(false) => transient,
            Err(e) => tod_sandbox::blaxel::error_is_transient(e),
            Ok(true) => false,
        };
        if !look_again {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
        existing = bx.get(name).map(|info| info.is_some());
    }
    let keep = matches!(existing, Ok(true)) && (!transient || std::env::var_os("TOD_KEEP_FAILED_SANDBOX").is_some());
    let forget = || -> Result<()> {
        if recorded {
            fleet.enqueue(FleetMutation::DeleteFilesLocation { node_id: node_id.to_string() })?;
            fleet.writer().flush()?;
        }
        // Deleted, kept or never made: the sweeper has nothing to look for.
        super::sandbox_host::host()?.clear_intent(root, node_id)
    };
    let cleaned = match existing {
        Err(e) => format!(
            "tod could not check whether {name} exists ({e:#}). {todo} check this machine's network \
             connection and Blaxel's status; if `tod-sandbox list` shows {name}, delete it with \
             `tod-sandbox delete {name}`; then start the node again"
        ),
        Ok(_) if keep => match forget() {
            Ok(()) => format!(
                "{name} was kept so the cause can be found in it. {todo} open it with \
                 `tod-sandbox shell {name}` (the relay's log is in its process API, \
                 `curl 127.0.0.1:8080/process/tod-relay/logs`), or send this error to whoever maintains tod; \
                 when you are done, delete it with `tod-sandbox delete {name}` and start the node again"
            ),
            Err(e) => format!("{name} was kept, but its record could not be cleared ({e:#}); delete it with `tod-sandbox delete {name}`"),
        },
        Ok(existed) => {
            // A sandbox this call just made: see `Sandboxes::delete_just_made`.
            let deleted = if existed { sandboxes.delete_just_made(bx, name) } else { Ok(()) };
            match deleted {
                Err(e) => format!(
                    "{name} could not be deleted ({e:#}). {todo} delete it with `tod-sandbox delete {name}` \
                     and the node's location in its Files settings, then start the node again"
                ),
                Ok(()) => match forget() {
                    Ok(()) => {
                        let what = if existed {
                            format!("{name} was deleted")
                        } else {
                            format!("{name} was never made (Blaxel has no sandbox of that name), so nothing was deleted")
                        };
                        if transient {
                            retryable = true;
                            format!(
                                "{what}. This looks temporary (the network or Blaxel). {todo} start the node \
                                 again, which makes a fresh sandbox"
                            )
                        } else {
                            format!(
                                "{what}. {todo} start the node again; if it fails the same way, send this \
                                 error to whoever maintains tod"
                            )
                        }
                    }
                    Err(e) => format!("{name} was deleted, but its record could not be cleared ({e:#})"),
                },
            }
        }
    };
    Attempt { err: err.context(cleaned), retryable }
}

/// What [`retire_unusable_sandbox`] did about the sandbox a node's records name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retired {
    /// The records name none.
    NoneRecorded,
    /// It is the node's own and fine as it is.
    Current(String),
    /// It was gone or dead; the location was forgotten, so the next
    /// [`resolve_launch_cwd_with`] makes a new one.
    Replaced(String),
    /// It was made before the one creator (its `tod-kind` is not `node`) and
    /// was replaced once: logs pulled, work checkpointed, deleted, location
    /// forgotten. The next [`resolve_launch_cwd_with`] makes the new one and
    /// restores both.
    Upgraded(String),
}

/// Gets rid of what stands between a node and a working sandbox, so the
/// creator can make one: a recorded sandbox that is gone or dead is forgotten
/// (deleting a dead one), and one made by the creator before it made every
/// sandbox able to host the supervisor is replaced once (design.md, "A
/// one-time upgrade of existing sandboxes"): its session logs are pulled and
/// its work checkpointed first, and **a failure of either deletes nothing**
/// and says why. Nothing is made here.
pub fn retire_unusable_sandbox(fleet: &FleetStore, node_id: &str, progress: &mut dyn FnMut(&str)) -> Result<Retired> {
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let recorded = recorded_sandboxes(fleet, node_id)?;
    let Some(name) = recorded.first().cloned() else { return Ok(Retired::NoneRecorded) };
    let root = fleet.paths().root().to_path_buf();
    let mut sandboxes = Sandboxes::load(&root)?;
    let bx = sandboxes.blaxel()?;
    let location = node_location(fleet, node_id)?;
    let forget_location = |sandboxes: &mut Sandboxes| -> Result<()> {
        if location.as_ref().is_some_and(|l| l.sandbox.as_deref() == Some(name.as_str())) {
            fleet.enqueue(FleetMutation::DeleteFilesLocation { node_id: node_id.to_string() })?;
            fleet.writer().flush()?;
            fleet.reload_if_stale()?;
        }
        sandboxes.forget(&name)
    };
    let info = bx
        .get_waiting_not_ready(&name, tod_sandbox::blaxel::NOT_READY_WAIT)?
        .filter(|i| !i.status.eq_ignore_ascii_case("TERMINATED"));
    let Some(info) = info else {
        forget_location(&mut sandboxes)?;
        return Ok(Retired::Replaced(name));
    };
    if let Some(why) = sandbox::dead_reason(&info) {
        progress(&format!("removing {name}: {why}…"));
        // Dead: nothing to inspect (see `secure_sandbox_commits`, which says so).
        let cleared = secure_sandbox_commits(Some(&info), &name, location.as_ref(), Uncommitted::Checkpoint(node_id))?;
        sandbox::delete_cleared(&bx, &cleared).with_context(|| format!("delete sandbox {name}"))?;
        wait_gone(&bx, &name)?;
        forget_location(&mut sandboxes)?;
        return Ok(Retired::Replaced(name));
    }
    if info.label("tod-kind") == Some("node") {
        return Ok(Retired::Current(name));
    }
    progress("Upgrading the node's sandbox so it can run its autopilot…");
    super::session_log::pull_node_for_fleet(fleet, node_id, &name)
        .with_context(|| format!("save {name}'s agent session logs; nothing was deleted"))?;
    let cleared = secure_sandbox_commits(Some(&info), &name, location.as_ref(), Uncommitted::Checkpoint(node_id))?;
    super::node_checkpoint::checkpoint_node(fleet, node_id)
        .with_context(|| format!("checkpoint {name}'s uncommitted work; nothing was deleted"))?;
    sandbox::delete_cleared(&bx, &cleared).with_context(|| format!("delete sandbox {name}"))?;
    wait_gone(&bx, &name)?;
    forget_location(&mut sandboxes)?;
    Ok(Retired::Upgraded(name))
}

/// Change `node_id`'s branch while it has a worktree or sandbox: the branch
/// is renamed in place there, in the superproject and every submodule that
/// has it (see [`worktree::rename_branch`]), then recorded on the node.
/// Returns warnings the user should see (a renamed branch that was already
/// pushed).
pub fn rename_branch_for_node(fleet: &FleetStore, node_id: &str, new: &str) -> Result<Vec<String>> {
    let files = resolve_files(fleet, node_id)?;
    let path = files
        .location
        .as_ref()
        .and_then(FilesLocation::directory)
        .context("This node's files have not been made yet")?;
    if new.is_empty() {
        bail!("A node with its own files needs a branch");
    }
    let old = match files.branch().filter(|b| !b.is_empty()) {
        Some(branch) => branch.to_string(),
        None => worktree::current_branch(&path)
            .context("The worktree is on a detached HEAD; there is no branch to rename")?,
    };
    let warnings = worktree::rename_branch(&path, &old, new)?;
    fleet.enqueue(FleetMutation::UpdateTaskBranch {
        id: node_id.to_string(),
        branch: Some(new.to_string()),
    })?;
    fleet.writer().flush()?;
    fleet.reload_if_stale()?;
    Ok(warnings)
}

/// Drop shells and terminal agents whose processes have exited (closed outside
/// the app), so they don't block a removal.
fn prune_stale_sessions(fleet: &FleetStore, paths: &TodPaths) {
    let mut nodes = BTreeSet::new();
    nodes.extend(
        fleet
            .list_all_shells()
            .unwrap_or_default()
            .into_iter()
            .map(|shell| shell.node_id),
    );
    nodes.extend(
        fleet
            .list_unended_runs()
            .unwrap_or_default()
            .into_iter()
            .map(|run| run.node_id),
    );
    for node_id in nodes {
        let _ = prune_stale_shell_sessions(fleet, paths, &node_id);
        let _ = prune_stale_terminal_agent_runs(fleet, paths, &node_id);
    }
    let _ = fleet.reload_if_stale();
}

/// Whether a node's location can be removed now, as far as its files go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocationState {
    /// Nothing uncommitted: removing it pushes the branch and deletes it.
    Clean,
    /// Uncommitted changes (`git status --porcelain` lines).
    Dirty(Vec<String>),
    /// Something still runs in it (user-facing).
    Busy(String),
    /// It is already gone; removing it only forgets it.
    Gone,
}

/// `node_id`'s location, current or stale.
pub fn node_location(fleet: &FleetStore, node_id: &str) -> Result<Option<FilesLocation>> {
    fleet.reload_if_stale().ok();
    fleet.read(|conn| FilesLocationRepo::new(conn).get(node_id))
}

/// The Treehouse path `location`'s container is configured with
/// ([`crate::fleet::repos::node_files::DevContainerSetting::treehouse`]): the
/// one the location (`files_places`) picked by the node it was made from names,
/// while that is still for the same container. `None` finds it on the
/// container's `PATH`, as when no path is configured.
fn configured_treehouse(fleet: &FleetStore, location: &FilesLocation) -> Result<Option<String>> {
    use crate::fleet::repos::files_place::FilesPlaceRepo;
    use crate::fleet::repos::node_files::NodeFilesRepo;
    let Some(container) = location.container.as_deref().map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    fleet.read(|conn| {
        let Some(place_id) = NodeFilesRepo::new(conn).get(&location.source_node_id)?.and_then(|f| f.place_id) else {
            return Ok(None);
        };
        Ok(FilesPlaceRepo::new(conn)
            .get(&place_id)?
            .and_then(|place| place.dev_container)
            .filter(|dev| dev.repo_container() == Some(container))
            .and_then(|dev| dev.treehouse().map(str::to_string)))
    })
}

pub(super) fn location_dir(location: &FilesLocation) -> Result<Workdir> {
    location
        .directory()
        .ok_or_else(|| anyhow!("{} has no directory recorded", location.describe()))
}

/// Check `node_id`'s location before removing it: git and maybe the
/// network, so never on the UI thread.
pub fn location_state(fleet: &FleetStore, paths: &TodPaths, node_id: &str) -> Result<LocationState> {
    let location = node_location(fleet, node_id)?.context("This node has no files of its own")?;
    prune_stale_sessions(fleet, paths);
    if let Some(reason) = fleet.location_blocker(node_id)? {
        return Ok(LocationState::Busy(reason));
    }
    let dir = location_dir(&location)?;
    if !dir.is_dir() {
        return Ok(LocationState::Gone);
    }
    // Only a tree the node still holds is mended (see `forget_if_lease_lost`);
    // one whose lease is lost is left as it is.
    let holds = match location.lease_id() {
        Some(lease_id) => !matches!(worktree::lease_state(&dir, lease_id)?, worktree::LeaseState::Lost(_)),
        None => true,
    };
    if holds {
        heal_location(fleet, node_id, &location)?;
    }
    // A submodule's recorded commit is not work worth keeping (it moves
    // whenever the submodule does), so the parent ignores submodules
    // altogether and each one is checked for its own uncommitted files.
    let status = dir.git(&["status", "--porcelain", "--ignore-submodules=all"])?;
    let mut lines: Vec<String> = status.lines().map(str::to_string).filter(|l| !l.trim().is_empty()).collect();
    lines.extend(submodule_dirty_lines(&dir)?);
    Ok(if lines.is_empty() { LocationState::Clean } else { LocationState::Dirty(lines) })
}

/// Uncommitted files inside every initialized submodule (recursively), as
/// `git status --porcelain` lines with the submodule's path prepended.
/// Which commit a submodule is on is not reported.
fn submodule_dirty_lines(dir: &Workdir) -> Result<Vec<String>> {
    const SCRIPT: &str = r#"git status --porcelain --ignore-submodules=all | while IFS= read -r l; do rest=${l#???}; printf '%s%s/%s\n' "${l%"$rest"}" "$displaypath" "$rest"; done"#;
    if !dir.has_submodules()? {
        return Ok(Vec::new());
    }
    let out = dir.git(&["submodule", "foreach", "--quiet", "--recursive", SCRIPT])?;
    Ok(out.lines().map(str::to_string).filter(|l| !l.trim().is_empty()).collect())
}

/// Every repository in `dir`'s checkout, submodules (recursively) first and
/// `dir` itself last, so a change in a submodule is dealt with before the
/// parent that records it.
pub(super) fn repos_deepest_first(dir: &Workdir) -> Result<Vec<Workdir>> {
    let mut repos = worktree::submodule_dirs(dir)?;
    repos.reverse();
    repos.push(dir.clone());
    Ok(repos)
}

/// Commit everything uncommitted in `node_id`'s location on its branch, and
/// in each of its submodules on theirs, so removing it loses nothing. Which
/// commit a submodule is on is not recorded in the parent (it is not work
/// worth keeping, and the check for uncommitted changes ignores it).
pub fn commit_location_changes(fleet: &FleetStore, node_id: &str) -> Result<()> {
    let location = node_location(fleet, node_id)?.context("This node has no files of its own")?;
    let dir = location_dir(&location)?;
    for repo in repos_deepest_first(&dir)? {
        super::checkpoint::stage_all(&repo)?;
        // Unstage any submodule pointer `add -A` picked up.
        let staged = repo.git(&["diff", "--cached", "--raw", "--no-renames"])?;
        for line in staged.lines() {
            let Some((meta, path)) = line.split_once('\t') else { continue };
            let mut modes = meta.trim_start_matches(':').split(' ');
            if modes.next() == Some("160000") || modes.next() == Some("160000") {
                repo.git(&["reset", "-q", "--", path])?;
            }
        }
        if repo.git(&["diff", "--cached", "--name-only"])?.is_empty() {
            continue;
        }
        repo.git(&["commit", "--no-verify", "-m", "tod: save work before this node's files were removed"])?;
    }
    Ok(())
}

/// Throw away everything uncommitted in `node_id`'s location and in each of
/// its submodules.
pub fn discard_location_changes(fleet: &FleetStore, node_id: &str) -> Result<()> {
    let location = node_location(fleet, node_id)?.context("This node has no files of its own")?;
    let dir = location_dir(&location)?;
    for repo in repos_deepest_first(&dir)? {
        repo.git(&["reset", "--hard", "-q"])?;
        repo.git(&["clean", "-fdq"])?;
    }
    if location.sandbox().is_some() {
        // Discarded on purpose: a checkpoint must not bring it back.
        crate::fleet::node_checkpoint::delete_in(&dir, node_id)
            .context("the changes were discarded, but their checkpoint could not be deleted")?;
    }
    Ok(())
}

/// Whether the repository in `dir` has an `origin` with a url. (`git remote`
/// is not asked: a global `remote.origin.prune` makes it list `origin` for a
/// repository that has none.)
fn has_origin(dir: &Workdir) -> Result<bool> {
    Ok(dir.git_output(&["config", "--get", "remote.origin.url"])?.status.success())
}

/// Push the branch checked out in `dir` to `origin`, setting it upstream.
fn push_branch(dir: &Workdir) -> Result<()> {
    let branch = worktree::current_branch(dir)
        .context("its checkout is on a detached HEAD, so there is no branch to push")?;
    push_named_branch(dir, &branch)
}

fn push_named_branch(dir: &Workdir, branch: &str) -> Result<()> {
    if !has_origin(dir)? {
        bail!("it has no origin remote to push {branch} to");
    }
    ensure_submodule_commits(dir)?;
    // `check`: git refuses the push when a submodule commit this branch
    // records is on none of that submodule's remotes, which is the loud
    // answer (tod pushes each submodule's own branch first, deepest first).
    dir.git(&[
        "push",
        "--quiet",
        "--recurse-submodules=check",
        "-u",
        "origin",
        &format!("HEAD:refs/heads/{branch}"),
    ])
    .with_context(|| format!("push {branch}"))?;
    Ok(())
}

/// Make sure every initialized submodule of `repo` has the commit `repo`'s
/// HEAD records for it. A fetch that skips submodules
/// (`--no-recurse-submodules`) brings in a base branch's new gitlinks
/// without their commits (a merge of the base does this), and git's push
/// check then dies with "bad object" on a commit that is only not fetched
/// here. Fetch it from the submodule's own `origin`; a commit that cannot
/// be had there is an error naming the submodule and the commit.
fn ensure_submodule_commits(repo: &Workdir) -> Result<()> {
    for line in repo.git(&["ls-tree", "-r", "HEAD"])?.lines() {
        let Some((meta, path)) = line.split_once('\t') else { continue };
        let mut parts = meta.split(' ');
        let (Some("160000"), Some(_), Some(sha)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let sub = repo.join(path);
        if sub.git(&["rev-parse", "--git-dir"]).is_err() {
            continue; // not initialized here: nothing to check
        }
        let commit = format!("{sha}^{{commit}}");
        if sub.git(&["cat-file", "-e", &commit]).is_ok() {
            continue;
        }
        // By id first (the server may allow it), else everything.
        if sub.git(&["fetch", "--quiet", "--no-recurse-submodules", "origin", sha]).is_err() {
            sub.git(&["fetch", "--quiet", "--no-recurse-submodules", "origin", "+refs/heads/*:refs/remotes/origin/*"])
                .with_context(|| format!("fetch submodule {path} in {repo}"))?;
        }
        sub.git(&["cat-file", "-e", &commit]).with_context(|| {
            format!(
                "submodule {path} in {repo}: the branch records commit {sha}, which is not in its checkout or on its origin"
            )
        })?;
    }
    Ok(())
}

/// Push `node_id`'s own branch (`doc/agentd.md`, "Pushing the branch"): at a
/// step boundary, before a run stops, before the node moves. `None` when the
/// node has no checkout of its own (it shares the workspace, so whatever is
/// checked out there is not its branch). Refuses a default branch. Runs git
/// and the network: never on the UI thread.
pub fn push_node_branch(fleet: &FleetStore, node_id: &str) -> Result<Option<String>> {
    push_node_branch_notifying(fleet, node_id, || {})
}

/// [`push_node_branch`], calling `on_push` just before a push that is really
/// needed (the remote lacks something), never for the look that finds it has
/// everything. A run that is only waiting says it is working only from then.
pub fn push_node_branch_notifying(fleet: &FleetStore, node_id: &str, on_push: impl FnOnce()) -> Result<Option<String>> {
    let _retries = crate::fleet::workdir::scope_retries_to_node(node_id);
    // Under the node's lock, so a release ([`release_parked_worktree`]) cannot
    // give the worktree back mid-push; one that came first has removed the
    // location, which is then nothing to push, not a failure.
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(location) = node_location(fleet, node_id)? else {
        return Ok(None);
    };
    // A tree that is no longer this node's has nothing of the node's to push:
    // its commits are in the branch, which the next launch checks out again.
    if forget_if_lease_lost(fleet, node_id)? {
        return Ok(None);
    }
    let dir = location_dir(&location)?;
    // A detached HEAD is put back on the node's branch when that loses nothing
    // (gap 170); otherwise the error names why.
    if worktree::current_branch(&dir).is_none() {
        match resolve_files(fleet, node_id)?.branch().filter(|b| !b.is_empty()) {
            Some(node_branch) => worktree::reattach_detached_head(&dir, node_branch)?,
            None => bail!("its checkout is on a detached HEAD, so there is no branch to push"),
        }
    }
    let branch = worktree::current_branch(&dir)
        .context("its checkout is on a detached HEAD, so there is no branch to push")?;
    let default = dir
        .git(&["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"])
        .ok()
        .map(|r| r.trim().trim_start_matches("origin/").to_string());
    if matches!(branch.as_str(), "main" | "master") || default.as_deref() == Some(branch.as_str()) {
        bail!("{branch} is a default branch; a node pushes only its own");
    }
    // The autopilot calls this at every step, and a push costs seconds in
    // each repository (the fetch of submodule commits, the network, the LFS
    // pre-push hook) even when it has nothing to send, so it runs only when a
    // repository's HEAD is not what its remote-tracking branch already has.
    if needs_push(&dir)? {
        on_push();
        let mut synced = Vec::new();
        let pushed = push_branches_noting(&dir, &mut synced);
        if !synced.is_empty() {
            record_origin_sync(fleet, node_id, &synced)?;
        }
        pushed?;
    }
    // Everything is committed and pushed: a checkpoint of work that has
    // since been committed would only bring it back a second time.
    if location.sandbox().is_some() && location_state_is_clean(&dir)? {
        crate::fleet::node_checkpoint::delete_in(&dir, node_id)?;
    }
    Ok(Some(branch))
}

/// Leaves a note on the node's Activity that origin's branch was brought in.
fn record_origin_sync(fleet: &FleetStore, node_id: &str, synced: &[String]) -> Result<()> {
    let id: uuid::Uuid = node_id.parse().with_context(|| format!("node id {node_id}"))?;
    let lifecycle = fleet.get_node(node_id)?.map(|n| n.lifecycle).unwrap_or_default();
    let entry = crate::node_timeline::TimelineEntry::new(
        id,
        crate::node_timeline::KIND_NOTE,
        &lifecycle,
        "Brought origin's branch into the checkout",
        false,
        synced.join("\n"),
    );
    fleet.enqueue(FleetMutation::RecordTimeline(Box::new(entry)))?;
    Ok(())
}

/// What a push error says when its branch and the remote's have each moved
/// (`push_branches` writes it; [`is_transient_push_error`] reads it).
const DIVERGED_MARKER: &str = "has diverged from origin/";

/// Whether a failed push (or the look at the remote before it, in
/// [`push_node_branch`]) is worth asking again. **Persistent is the exception
/// and is named; everything else is transient** and retried a bounded number
/// of times (`autopilot::branch_push_failed`), because the person is told in
/// the end either way and a false "failed" on a node that only met a network
/// blip is the worse mistake (shepherd gap 71 review: about 30 nodes push 3
/// submodules each, over ssh and https, through a dev container).
///
/// Persistent: what the same push meets every time: the server refusing us
/// (authentication, permission, a protected branch or a declining hook, a
/// repository that is not found), a branch whose history and the remote's have
/// diverged (which [`push_branches`] decides *after* a fresh fetch, never from
/// git's "rejected" alone: that is also what a remote that moved a moment ago
/// says), and what tod itself refuses (no origin, a default branch, a detached
/// HEAD, a submodule commit that exists nowhere).
pub fn is_transient_push_error(message: &str) -> bool {
    const PERSISTENT: &[&str] = &[
        DIVERGED_MARKER,
        UNCOMMITTED_MARKER,
        // The server refusing this user or this branch.
        "authentication failed",
        "permission denied (publickey",
        "host key verification failed",
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "invalid username or password",
        "password authentication was removed",
        "repository not found",
        "denied to ", // "Permission to o/r.git denied to <user>"
        "protected branch",
        "gh006",
        "gh013",
        "repository rule violations",
        "hook declined",
        "[remote rejected]",
        "refusing to update checked out branch",
        "returned error: 401",
        // What tod itself refuses.
        "has no origin remote",
        "is a default branch",
        "detached head",
        "is not in its checkout or on its origin",
        "not a git repository",
        // A worktree git cannot read: asking again changes nothing (gap 188).
        "gitfile does not point to a valid repository",
        "could not be mended",
        "ambiguous argument 'head'",
    ];
    let lower = message.to_lowercase();
    // The branch created on the remote by someone else a moment ago: a race
    // ([`is_rejection`]), though the remote words it as a rejection.
    if is_branch_race(&lower) {
        return true;
    }
    // A 403 is a refusal, except GitHub's rate limits, which pass.
    let refused_403 = lower.contains("returned error: 403") && !lower.contains("rate limit");
    !(refused_403 || PERSISTENT.iter().any(|m| lower.contains(m)))
}

/// Whether a push error is git's "your branch is not what the remote has":
/// the case [`push_branches`] re-decides from a fresh fetch.
fn is_rejection(message: &str) -> bool {
    let lower = message.to_lowercase();
    is_branch_race(&lower)
        || ((lower.contains("[rejected]") || lower.contains("non-fast-forward") || lower.contains("fetch first"))
            && !lower.contains("[remote rejected]"))
}

/// The remote branch was created between the look at it and the push.
fn is_branch_race(lower: &str) -> bool {
    lower.contains("reference already exists") || lower.contains("cannot lock ref")
}

/// `(ahead, behind)`: the commits of `repo`'s HEAD that `origin/<branch>`
/// does not have, and the commits of `origin/<branch>` that HEAD does not.
fn ahead_behind(repo: &Workdir, branch: &str) -> Result<(u64, u64)> {
    let range = format!("HEAD...refs/remotes/origin/{branch}");
    let out = repo.git(&["rev-list", "--left-right", "--count", &range])?;
    let mut parts = out.split_whitespace().map(str::parse::<u64>);
    match (parts.next(), parts.next()) {
        (Some(Ok(ahead)), Some(Ok(behind))) => Ok((ahead, behind)),
        _ => bail!("git rev-list --left-right --count printed `{}` in {repo}", out.trim()),
    }
}

/// Brings `origin/<branch>` (as last fetched) into `repo`'s checked-out branch
/// when origin has commits it lacks: a fast-forward when HEAD is behind, else a
/// merge commit. `None` when origin has nothing new (or no such branch). A merge
/// that conflicts (or cannot be made) is aborted, leaving the checkout as it
/// was, and is the divergence error naming both sides; **never** a rebase (git
/// filters and LFS can fail one on a clean tree) and never a force.
///
/// This is the one place tod brings origin's branch into a node's checkout, for
/// every path that pushes it (shepherd gap 151, ENG-3417: tod's own Update
/// branch on GitHub had put 11 commits on the branch, the worktree never had
/// them, the quick fix's commit was refused as diverged, though
/// `git merge origin/<branch>` was clean).
pub fn bring_in_origin(repo: &Workdir, branch: &str, label: &str) -> Result<Option<String>> {
    let tracking = format!("refs/remotes/origin/{branch}");
    if repo.git(&["rev-parse", "--verify", "-q", &tracking]).is_err() {
        return Ok(None);
    }
    let (ahead, behind) = ahead_behind(repo, branch)?;
    if behind == 0 {
        return Ok(None);
    }
    let origin_ref = format!("origin/{branch}");
    let out = if ahead == 0 {
        repo.git_output(&["merge", "--ff-only", "--quiet", &origin_ref])?
    } else {
        repo.git_output(&["merge", "--no-edit", "--quiet", &origin_ref])?
    };
    if out.status.success() {
        let how = if ahead == 0 { "fast-forwarded" } else { "merged" };
        return Ok(Some(format!(
            "{label}: origin/{branch} had {behind} commit(s) this checkout lacked (a merge of the base on GitHub, or a push by someone else); tod {how} them in before pushing, with no conflict. The checkout had {ahead} commit(s) of its own."
        )));
    }
    let why = format!(
        "{} {}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    // Git refuses a merge over uncommitted edits before it starts: that is not a
    // divergence and not a conflict, it is work left in the tree that only its
    // owner can commit or drop (gap 176). Name the files; never stash them.
    let lower = why.to_lowercase();
    if lower.contains("would be overwritten") || lower.contains("local changes") || lower.contains("uncommitted changes") {
        let mut files = merge_blockers(repo, branch).unwrap_or_default();
        if files.is_empty() {
            files = dirty_files(repo)?;
        }
        if !files.is_empty() {
            return Err(anyhow::Error::new(UncommittedBlocksMerge {
                label: label.to_string(),
                repo: repo.to_string(),
                branch: branch.to_string(),
                behind,
                files,
            }));
        }
    }
    let abort_note = match repo.git_output(&["merge", "--abort"]) {
        Ok(a) if a.status.success() => String::new(),
        // No merge was in progress (git refused before starting): nothing to undo.
        Ok(a) if String::from_utf8_lossy(&a.stderr).contains("MERGE_HEAD missing") => String::new(),
        Ok(a) => format!(" `git merge --abort` also failed: {}.", String::from_utf8_lossy(&a.stderr).trim()),
        Err(err) => format!(" `git merge --abort` also failed: {err:#}."),
    };
    Err(diverged_error(label, repo, branch, ahead, behind)
        .context(format!("merging origin/{branch} in was not possible ({}).{abort_note}", why.trim())))
}

/// Marker in the message of [`UncommittedBlocksMerge`] (read by
/// [`is_transient_push_error`]: asking again changes nothing until the files are
/// dealt with).
const UNCOMMITTED_MARKER: &str = "blocked by uncommitted changes";

/// Origin's branch has commits this checkout lacks, and merging them in is
/// refused by git because of uncommitted changes in `repo` (the checkout or a
/// submodule; shepherd gap 176, ENG-2927: a staged edit left in a submodule
/// failed every push, and a resume failed at the same boundary before any agent
/// turn could commit it). Typed so a runner can hand the agent a turn about
/// exactly these files rather than stop; its message is what a person sees when
/// no agent can take the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncommittedBlocksMerge {
    pub label: String,
    pub repo: String,
    pub branch: String,
    pub behind: u64,
    pub files: Vec<String>,
}

impl UncommittedBlocksMerge {
    /// What an agent is told: which files, where, and what to do. Its own
    /// judgment decides commit or discard (a staged diff may be stale).
    pub fn agent_note(&self) -> String {
        format!(
            "{} uncommitted file(s) in {} (branch {}): {}. origin/{} has {} commit(s) tod must merge into this checkout \
             before it can push, and git refuses while these are uncommitted. Look at each (`git diff HEAD -- <file>` shows \
             staged and unstaged edits): commit it if the work is wanted and current, or discard it if it is stale \
             (`git restore --staged --worktree -- <file>`). tod never stashes or discards your work itself.",
            self.files.len(),
            self.repo,
            self.branch,
            self.files.join(", "),
            self.branch,
            self.behind
        )
    }
}

impl std::fmt::Display for UncommittedBlocksMerge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: merging origin/{} ({} new commit(s)) is {UNCOMMITTED_MARKER}: {}. In {}: commit them or discard them \
             (`git restore --staged --worktree -- <file>`), then resume the node. tod never stashes or discards work itself",
            self.label,
            self.branch,
            self.behind,
            self.files.join(", "),
            self.repo
        )
    }
}

impl std::error::Error for UncommittedBlocksMerge {}

/// Whether `message` (an error rendered, possibly joined with others) says a
/// merge is blocked by uncommitted changes.
pub fn is_uncommitted_block_message(message: &str) -> bool {
    message.contains(UNCOMMITTED_MARKER)
}

/// The [`UncommittedBlocksMerge`] an error (or the context around it) carries.
pub fn uncommitted_blocker(err: &anyhow::Error) -> Option<&UncommittedBlocksMerge> {
    err.downcast_ref::<UncommittedBlocksMerge>()
}

/// Uncommitted paths in `repo`, submodules aside (each is its own repository).
fn dirty_files(repo: &Workdir) -> Result<Vec<String>> {
    let out = repo.git(&["status", "--porcelain", "--ignore-submodules=all"])?;
    Ok(out
        .lines()
        .filter(|l| l.len() > 3)
        .map(|l| {
            let path = &l[3..];
            path.rsplit_once(" -> ").map_or(path, |(_, to)| to).trim_matches('"').to_string()
        })
        .collect())
}

/// The uncommitted paths of `repo` that origin's branch also changed since the
/// two diverged: the ones a merge cannot go over.
fn merge_blockers(repo: &Workdir, branch: &str) -> Result<Vec<String>> {
    let range = format!("HEAD...refs/remotes/origin/{branch}");
    let theirs = repo.git(&["diff", "--name-only", &range])?;
    let theirs: std::collections::HashSet<&str> = theirs.lines().collect();
    Ok(dirty_files(repo)?.into_iter().filter(|f| theirs.contains(f.as_str())).collect())
}

/// Every repository of `dir` (itself and its submodules, on a branch) whose
/// merge of origin's branch git would refuse over uncommitted files, from what
/// was last fetched. Empty when none. Runs git: never on the UI thread.
pub fn uncommitted_blockers(dir: &Workdir) -> Result<Vec<UncommittedBlocksMerge>> {
    let mut found = Vec::new();
    // Not a repository (a data root, a directory with no checkout yet): nothing to merge.
    if dir.git(&["rev-parse", "--is-inside-work-tree"]).is_err() {
        return Ok(found);
    }
    for repo in repos_deepest_first(dir)? {
        let Some(branch) = worktree::current_branch(&repo) else { continue };
        let tracking = format!("refs/remotes/origin/{branch}");
        if repo.git(&["rev-parse", "--verify", "-q", &tracking]).is_err() {
            continue;
        }
        let (_, behind) = ahead_behind(&repo, &branch)?;
        if behind == 0 {
            continue;
        }
        let files = merge_blockers(&repo, &branch)?;
        if !files.is_empty() {
            let label = if repo == *dir { format!("repository {repo}") } else { format!("submodule {repo}") };
            found.push(UncommittedBlocksMerge { label, repo: repo.to_string(), branch, behind, files });
        }
    }
    Ok(found)
}

/// After the superproject's HEAD moved (origin brought in by [`bring_in_origin`]),
/// puts every initialized submodule's working tree on the commit the merged
/// HEAD records for it, recursively. Without it a submodule left at the old
/// commit shows as modified, and the next `git add -A && git commit` (tod's
/// checkpoint, the fixer, an agent's `commit -a`) silently records the old
/// pointer again, reverting origin's bump (shepherd gap 151 follow-up).
///
/// Per submodule: already at the recorded commit, or on a branch that contains
/// it (its own merge of origin brought it in): left alone. At an ancestor of
/// it: the node's branch is fast-forwarded to it (a detached HEAD is checked
/// out there), keeping tod's rule that a submodule is on the node's branch.
/// Neither (the submodule has work the recorded commit lacks, and the recorded
/// commit has history the submodule lacks): an error naming the submodule and
/// both commits. A missing recorded commit is fetched; failing that, an error.
///
/// **Idempotent, and run on every push attempt and before every tod stage-all
/// commit, not only right after a merge** (shepherd gap 155): a sync that failed
/// after the merge commit (a diverged gitlink, a failed fetch, an uncommitted
/// edit git would not move over, a process that died between the two) is found
/// again and finished by the next attempt, since the merge itself is never
/// repeated. A submodule at or ahead of the recorded commit (the node's own
/// unrecorded work) is never touched.
pub fn sync_submodules_to_recorded(repo: &Workdir) -> Result<()> {
    if repo.git(&["rev-parse", "--verify", "-q", "HEAD"]).is_err() {
        return Ok(()); // no commit yet: nothing is recorded
    }
    let listed = repo.git(&["ls-tree", "HEAD"])?;
    let initialized = worktree::submodule_paths(repo)?;
    for line in listed.lines() {
        let Some((meta, path)) = line.split_once('\t') else { continue };
        let mut fields = meta.split_whitespace();
        if fields.next() != Some("160000") {
            continue;
        }
        let Some(recorded) = fields.nth(1) else { continue };
        if !initialized.iter().any(|p| p == path) {
            continue; // not set up: nothing checked out to be wrong
        }
        let sub = repo.join(path);
        let head = sub.git(&["rev-parse", "HEAD"])?;
        let head = head.trim();
        if head != recorded {
            let commit = format!("{recorded}^{{commit}}");
            if sub.git(&["cat-file", "-e", &commit]).is_err() {
                sub.git(&["fetch", "--quiet", "--no-recurse-submodules", "origin"])
                    .with_context(|| format!("fetch submodule {path} in {repo} for the commit {recorded} origin's branch records"))?;
                if sub.git(&["cat-file", "-e", &commit]).is_err() {
                    sub.git(&["fetch", "--quiet", "--no-recurse-submodules", "origin", recorded]).with_context(|| {
                        format!("fetch commit {recorded} of submodule {path} in {repo}, which origin's branch records")
                    })?;
                }
            }
            let contains = |ancestor: &str, descendant: &str| -> Result<bool> {
                let out = sub.git_output(&["merge-base", "--is-ancestor", ancestor, descendant])?;
                match out.status.code() {
                    Some(0) => Ok(true),
                    Some(1) => Ok(false),
                    _ => bail!("git merge-base failed in {sub}: {}", String::from_utf8_lossy(&out.stderr).trim()),
                }
            };
            if contains(recorded, head)? {
                // Its own branch already has the recorded commit (merged first).
            } else if contains(head, recorded)? {
                let moved = if worktree::current_branch(&sub).is_some() {
                    sub.git_output(&["merge", "--ff-only", "--quiet", recorded])?
                } else {
                    sub.git_output(&["checkout", "--quiet", "--detach", recorded])?
                };
                if !moved.status.success() {
                    // Uncommitted edits git will not move over are named, with what to do (gap 176).
                    let dirty = dirty_files(&sub).unwrap_or_default();
                    let uncommitted = if dirty.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " (uncommitted in {sub}: {}; commit them or discard them with `git restore --staged --worktree -- <file>`, then resume the node; tod never stashes or discards work itself)",
                            dirty.join(", ")
                        )
                    };
                    bail!(
                        "submodule {path} in {repo} could not be moved from {head} to {recorded}, the commit the merged branch records: {}{uncommitted}",
                        String::from_utf8_lossy(&moved.stderr).trim()
                    );
                }
            } else {
                // Diverged: the node's own commits in the submodule, and a
                // recorded commit that came with origin's merge (the base's pin
                // or someone's push). Neither is lost by merging the recorded
                // commit into the node's submodule branch, which is what tod does
                // for the superproject (`bring_in_origin`); the push then sends
                // the merge. Only a branch can take a merge, and only a clean one
                // is made: a conflict is aborted and left to the agent, as work.
                merge_recorded_into_submodule(repo, path, &sub, head, recorded)?;
            }
        }
        sync_submodules_to_recorded(&sub)?;
    }
    Ok(())
}

/// Merges `recorded` (the commit the superproject's merged HEAD records for the
/// submodule at `path`) into the submodule's checked-out branch, whose HEAD
/// (`head`) and `recorded` each hold commits the other lacks (shepherd gap 223,
/// ENG-3055: the push failed on "neither contains the other" with a clean merge
/// one command away). A conflict, a detached HEAD or uncommitted files git will
/// not merge over is an error that says so and what the agent does; a failed
/// merge is aborted so the checkout is as it was.
fn merge_recorded_into_submodule(repo: &Workdir, path: &str, sub: &Workdir, head: &str, recorded: &str) -> Result<()> {
    let by_hand = format!(
        "In {sub}: `git merge {recorded}` (or `git log --oneline --left-right {head}...{recorded}` to look), resolve it, commit, then resume the node"
    );
    let Some(branch) = worktree::current_branch(sub) else {
        bail!(
            "submodule {path} in {repo} is at {head} on a detached HEAD, and the merged branch records {recorded}; neither contains the other, \
             so tod cannot put the submodule on the recorded commit without losing one of them. {by_hand}"
        );
    };
    let out = sub.git_output(&["merge", "--no-edit", "--quiet", recorded])?;
    if out.status.success() {
        return Ok(());
    }
    let why = format!("{} {}", String::from_utf8_lossy(&out.stdout).trim(), String::from_utf8_lossy(&out.stderr).trim());
    let dirty = dirty_files(sub).unwrap_or_default();
    let lower = why.to_lowercase();
    let blocked = lower.contains("would be overwritten") || lower.contains("local changes") || lower.contains("uncommitted changes");
    let abort_note = match sub.git_output(&["merge", "--abort"]) {
        Ok(a) if a.status.success() => String::new(),
        Ok(a) if String::from_utf8_lossy(&a.stderr).contains("MERGE_HEAD missing") => String::new(),
        Ok(a) => format!(" `git merge --abort` also failed: {}.", String::from_utf8_lossy(&a.stderr).trim()),
        Err(err) => format!(" `git merge --abort` also failed: {err:#}."),
    };
    if blocked && !dirty.is_empty() {
        bail!(
            "submodule {path} in {repo} (branch {branch}) is at {head} and the merged branch records {recorded}; neither contains the other, \
             and merging is {UNCOMMITTED_MARKER}: {}. In {sub}: commit them or discard them (`git restore --staged --worktree -- <file>`), \
             then resume the node; tod never stashes or discards work itself",
            dirty.join(", ")
        );
    }
    bail!(
        "submodule {path} in {repo} (branch {branch}) is at {head} and the merged branch records {recorded}; neither contains the other, \
         and merging {recorded} in conflicts ({}).{abort_note} The agent resolves it: {by_hand}",
        why.trim()
    )
}

/// The error for a branch that has diverged from the remote's: never forced,
/// and says what a person runs.
fn diverged_error(label: &str, repo: &Workdir, branch: &str, ahead: u64, behind: u64) -> anyhow::Error {
    anyhow::anyhow!(
        "{label}: {branch} {DIVERGED_MARKER}{branch}: it has {ahead} commit(s) that origin does not, and origin has {behind} \
         that it does not. tod never force-pushes. To resolve it, in {repo}: `git log --oneline --left-right \
         HEAD...origin/{branch}` shows both sides; `git rebase origin/{branch}` (or `git merge origin/{branch}`) puts the \
         node's commits on top of origin's, and the node's next push then goes through. If the history was rewritten on \
         purpose and origin's {behind} commit(s) are to go, `git push --force-with-lease origin \
         HEAD:refs/heads/{branch}`. Then resume the node"
    )
}

fn location_state_is_clean(dir: &Workdir) -> Result<bool> {
    let mut lines = dir.git(&["status", "--porcelain", "--ignore-submodules=all"])?.lines().count();
    lines += submodule_dirty_lines(dir)?.len();
    Ok(lines == 0)
}

/// Whether any repository of the checkout (itself, or a submodule that is on a
/// branch) has a HEAD that its `origin/<branch>` does not: a commit to push,
/// or a branch the remote lacks. Reads only local refs, so a stale
/// remote-tracking ref can only make this say yes (a push that is not
/// needed), never skip a push that is.
fn needs_push(dir: &Workdir) -> Result<bool> {
    for repo in repos_deepest_first(dir)? {
        if repo_needs_push(&repo)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `repo`'s HEAD is something its `origin/<branch>` does not have. A
/// repository on a detached HEAD has nothing of its own to push.
///
/// **The one place "the remote already has it" is decided**, for every path
/// that pushes before it removes or recreates a location (`push_branches`:
/// `remove_location`, `ensure_work_pushed_in` and so the sandbox delete guard,
/// the stale-location removal, Reset environment, Migrate, and the step-boundary
/// `push_node_branch`). A local tracking ref equal to HEAD answers without the
/// network (the autopilot asks at every step). Otherwise the remote branch is
/// fetched, so the answer is current, and HEAD counts as already pushed when it
/// is an ancestor of the remote branch (or equal): a push of it would be
/// refused non-fast-forward though there is nothing of ours to send (shepherd
/// gap 69, ENG-2157: a `ui` submodule 2 commits behind its branch kept the
/// worktree). A branch ahead of or diverged from the remote still needs a push,
/// which is never forced. A failed look at the remote is an error.
fn repo_needs_push(repo: &Workdir) -> Result<bool> {
    let Some(branch) = worktree::current_branch(repo) else {
        return Ok(false);
    };
    let head = repo.git(&["rev-parse", "HEAD"])?;
    let tracking_ref = format!("refs/remotes/origin/{branch}");
    let tracking = repo.git(&["rev-parse", "--verify", "-q", &tracking_ref]).ok();
    if tracking.as_deref().map(str::trim) == Some(head.trim()) {
        return Ok(false);
    }
    if !has_origin(repo)? {
        // Nothing to compare with; the push says so.
        return Ok(true);
    }
    let heads_ref = format!("refs/heads/{branch}");
    let listed = repo
        .git(&["ls-remote", "--heads", "origin", &heads_ref])
        .with_context(|| format!("look for {branch} on origin in {repo}"))?;
    if listed.trim().is_empty() {
        return Ok(true); // the remote lacks the branch
    }
    repo.git(&["fetch", "--quiet", "--no-recurse-submodules", "origin", &format!("+{heads_ref}:{tracking_ref}")])
        .with_context(|| format!("fetch {branch} from origin in {repo}"))?;
    let out = repo.git_output(&["merge-base", "--is-ancestor", head.trim(), &tracking_ref])?;
    match out.status.code() {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => bail!("git merge-base failed in {repo}: {}", String::from_utf8_lossy(&out.stderr).trim()),
    }
}

/// Push the branch of `dir` and of each submodule that is on one (a
/// submodule left on a detached HEAD has nothing of its own to push), the
/// submodules first.
fn push_branches(dir: &Workdir) -> Result<()> {
    let mut synced = Vec::new();
    let result = push_branches_noting(dir, &mut synced);
    for note in &synced {
        tracing::info!("{note}");
    }
    result
}

/// [`push_branches`], adding to `synced` one line for each repository where
/// origin's branch had moved and was brought in before the push
/// ([`bring_in_origin`]); the lines are kept even when a later repository fails.
fn push_branches_noting(dir: &Workdir, synced: &mut Vec<String>) -> Result<()> {
    // Finish any earlier sync that failed after a merge (gap 155): the merge is
    // not repeated, so nothing else would put a stale submodule forward.
    sync_submodules_to_recorded(dir).with_context(|| format!("repository {dir}"))?;
    for repo in repos_deepest_first(dir)? {
        if repo != *dir && submodule_has_no_work_to_push(dir, &repo)? {
            continue;
        }
        // A repository whose commits the remote already has is left alone: a
        // push of it is refused as "fetch first" when someone else has since
        // added to the branch, though there is nothing of ours to send.
        if !repo_needs_push(&repo)? {
            continue;
        }
        // Names the repository: a person reading "rejected" must know which
        // repository refused.
        let (label, branch) = if repo == *dir {
            (format!("repository {repo}"), None)
        } else if let Some(branch) = worktree::current_branch(&repo) {
            (format!("submodule {repo}"), Some(branch))
        } else {
            continue;
        };
        // `repo_needs_push` has just fetched origin's branch. When origin has
        // moved (tod's Update branch on GitHub, a person's push) and the
        // histories merge cleanly, bring it in now: a push would be refused,
        // and nothing in a clean merge needs a person (gap 151).
        if let Some(branch) = worktree::current_branch(&repo) {
            if let Some(note) = bring_in_origin(&repo, &branch, &label)? {
                synced.push(note);
                if repo == *dir {
                    sync_submodules_to_recorded(&repo).with_context(|| label.clone())?;
                }
            }
        }
        let push = || -> Result<()> {
            match &branch {
                None => push_branch(&repo),
                Some(branch) => push_named_branch(&repo, branch),
            }
        };
        let Err(first) = push() else { continue };
        if !is_rejection(&format!("{first:#}")) {
            return Err(first.context(label));
        }
        // The remote may have moved between the look in `repo_needs_push` and
        // the push (another push, a merge): fetch again and decide again,
        // once, before calling it a divergence.
        let branch = match &branch {
            Some(branch) => branch.clone(),
            None => worktree::current_branch(&repo).context("its checkout is on a detached HEAD")?,
        };
        let heads_ref = format!("refs/heads/{branch}");
        repo.git(&[
            "fetch",
            "--quiet",
            "--no-recurse-submodules",
            "origin",
            &format!("+{heads_ref}:refs/remotes/origin/{branch}"),
        ])
        .with_context(|| format!("fetch {branch} from origin in {repo} after its push was rejected"))
        .with_context(|| label.clone())?;
        // Moved after all (the look and the push were seconds apart): merge
        // it in if it is clean, else it is a real divergence.
        if let Some(note) = bring_in_origin(&repo, &branch, &label)? {
            synced.push(note);
            if repo == *dir {
                sync_submodules_to_recorded(&repo).with_context(|| label.clone())?;
            }
        }
        match ahead_behind(&repo, &branch)? {
            // The remote has everything of ours (and more): nothing to send.
            (0, _) => {}
            (ahead, behind) if behind > 0 => return Err(diverged_error(&label, &repo, &branch, ahead, behind)),
            // Ahead only: the remote went back, or moved and came back. Once more.
            _ => push().map_err(|e| e.context(label))?,
        }
    }
    Ok(())
}

/// A submodule with no `origin` can be neither pushed nor fetched, so tod
/// cannot save it. That is an error only when it holds something of the
/// node's: HEAD beyond what the superproject's own upstream (the node's branch
/// on origin, else the default branch) records for it. A submodule that is
/// just a local dependency, at the commit the parent already records, has
/// nothing to lose, and stopping the node for it would be a false stop that no
/// retry can clear. (The supervisor makes the same distinction: it fails only
/// for commits no remote has.) A submodule with an origin is never skipped
/// here: `repo_needs_push` decides it.
fn submodule_has_no_work_to_push(parent: &Workdir, sub: &Workdir) -> Result<bool> {
    if has_origin(sub)? {
        return Ok(false);
    }
    let rel = {
        let (root, here) = (parent.path_text(), sub.path_text());
        here.strip_prefix(root.trim_end_matches('/')).unwrap_or("").trim_matches('/').to_string()
    };
    let mut upstreams = Vec::new();
    if let Some(branch) = worktree::current_branch(parent) {
        upstreams.push(format!("refs/remotes/origin/{branch}"));
    }
    upstreams.push("refs/remotes/origin/HEAD".to_string());
    let head = sub.git(&["rev-parse", "HEAD"])?;
    for upstream in &upstreams {
        let Ok(listed) = parent.git(&["ls-tree", upstream, "--", &rel]) else { continue };
        let Some(recorded) = listed.split_whitespace().nth(2) else { continue };
        let commit = format!("{recorded}^{{commit}}");
        if sub.git(&["cat-file", "-e", &commit]).is_err() {
            return Ok(false); // it holds something the upstream's record is not
        }
        let out = sub.git_output(&["merge-base", "--is-ancestor", head.trim(), recorded])?;
        return Ok(out.status.code() == Some(0));
    }
    Ok(false)
}

/// Commits that no remote has, in one repository of a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpushed {
    /// The repository's path from the checkout (`.` is the checkout itself).
    pub repo: String,
    /// How many commits, on HEAD or any local branch, no remote-tracking ref has.
    pub count: u64,
    /// The newest few, as `<short sha> <subject>`.
    pub newest: Vec<String>,
}

impl std::fmt::Display for Unpushed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} commit(s) in {} that no remote has (newest: {})", self.count, self.repo, self.newest.join("; "))
    }
}

/// The commits in `dir` and each submodule (recursively) that no remote has:
/// reachable from HEAD or a local branch, from no remote-tracking ref. A
/// repository with no `origin` is an error (nothing could ever save its
/// commits), and so is any git failure; never "none".
pub fn unpushed_commits(dir: &Workdir) -> Result<Vec<Unpushed>> {
    unpushed_commits_in(dir, UnpushedScope::AllBranches)
}

/// Which commits [`unpushed_commits_in`] looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnpushedScope {
    /// Everything on any local branch of the repository (right for a sandbox,
    /// which is its own repository: deleting it loses every branch in it).
    AllBranches,
    /// Only what this checkout's own HEAD holds. A Treehouse or git worktree
    /// shares its repository (and so its local branches) with every other
    /// worktree: another node's unpushed branch is not lost by returning this
    /// lease, and counting it kept every node's lease whenever any one local
    /// branch of the shared repository had a commit no remote had (gap 169:
    /// `feat/kb-iam-db-auth` alone kept 30 leases).
    Checkout,
}

/// [`unpushed_commits`] for `scope`.
pub fn unpushed_commits_in(dir: &Workdir, scope: UnpushedScope) -> Result<Vec<Unpushed>> {
    let refs: &[&str] = match scope {
        UnpushedScope::AllBranches => &["HEAD", "--branches"],
        UnpushedScope::Checkout => &["HEAD"],
    };
    let mut out = Vec::new();
    for repo in repos_deepest_first(dir)? {
        let rel = {
            let (root, here) = (dir.path_text(), repo.path_text());
            let rel = here.strip_prefix(root.trim_end_matches('/')).unwrap_or("").trim_matches('/').to_string();
            if rel.is_empty() { ".".to_string() } else { rel }
        };
        if !has_origin(&repo)? {
            bail!("{rel} has no origin remote, so its commits cannot be saved anywhere");
        }
        let count_of = |repo: &Workdir| -> Result<u64> {
            let counted = repo.git(&[&["rev-list", "--count"], refs, &["--not", "--remotes"]].concat())?;
            counted.trim().parse().with_context(|| format!("git rev-list --count in {rel} printed `{counted}`"))
        };
        let mut count = count_of(&repo)?;
        if count > 0 && scope == UnpushedScope::Checkout {
            // The remote-tracking refs may be stale (a merge of a newer
            // `origin/main` reads as unpushed until it is fetched): look again
            // against the remote as it is now.
            repo.git(&["fetch", "-q", "origin"]).with_context(|| format!("fetch origin in {rel} to check what it has"))?;
            count = count_of(&repo)?;
        }
        if count == 0 {
            continue;
        }
        let newest = repo
            .git(&[&["log", "-n", "3", "--format=%h %s"], refs, &["--not", "--remotes"]].concat())?
            .lines()
            .map(str::to_string)
            .collect();
        out.push(Unpushed { repo: rel, count, newest });
    }
    Ok(out)
}

/// Makes sure no commit in `dir` (the checkout and its submodules) is held by
/// this checkout alone: the branches are pushed (the node's own, as at a step
/// boundary), and what a remote still does not have afterwards is an error
/// naming it. Called before a sandbox is deleted: what was only ever here is
/// gone with it, and nothing may do that silently.
pub fn ensure_work_pushed_in(dir: &Workdir) -> Result<()> {
    let before = unpushed_commits(dir)?;
    if before.is_empty() {
        return Ok(());
    }
    let pushed = push_branches(dir);
    let left = unpushed_commits(dir)?;
    if left.is_empty() {
        return Ok(());
    }
    let why = match pushed {
        Ok(()) => "the push left them unpushed".to_string(),
        Err(err) => format!("pushing failed: {err:#}"),
    };
    bail!(
        "{} holds commits of the node's own that no remote has: {}. {why}. Push them, then try again",
        dir,
        left.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
    )
}

/// What the one delete guard does with **uncommitted** files (and untracked
/// ones) in the sandbox's checkouts, which no push of commits can save: a
/// replacement that left them behind lost a whole implementation (shepherd gap
/// 63, ENG-3311: five replacements, files written with `cat >` and never
/// committed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Uncommitted<'a> {
    /// Checkpoint them to the remote as this node's (`node_checkpoint`), which
    /// the next sandbox restores; a checkpoint that fails refuses the delete.
    Checkpoint(&'a str),
    /// The sandbox belongs to no node known here (an orphan), so a checkpoint
    /// has no owner: any uncommitted file refuses the delete, naming it.
    Refuse,
    /// The user chose to lose them (and was told); nothing is kept.
    Discard,
}

/// [`Uncommitted`] applied to one checkout of the sandbox `dir` (and its
/// submodules).
fn keep_uncommitted_in(dir: &Workdir, how: Uncommitted) -> Result<()> {
    match how {
        Uncommitted::Discard => Ok(()),
        Uncommitted::Checkpoint(node_id) => {
            crate::fleet::node_checkpoint::checkpoint_dir(dir, node_id, &crate::fleet::checkpoint::Limits::default())
                .map(|_| ())
                .with_context(|| format!("the uncommitted work in {dir} could not be checkpointed, so it would be lost"))
        }
        Uncommitted::Refuse => {
            let mut lines: Vec<String> = dir
                .git(&["status", "--porcelain", "--ignore-submodules=all"])?
                .lines()
                .map(str::to_string)
                .filter(|l| !l.trim().is_empty())
                .collect();
            lines.extend(submodule_dirty_lines(dir)?);
            if lines.is_empty() {
                return Ok(());
            }
            let shown = lines.iter().take(5).cloned().collect::<Vec<_>>().join("; ");
            bail!("{dir} holds {} uncommitted file(s) and no node to keep them for ({shown})", lines.len())
        }
    }
}

/// **The one guard in front of every delete of a node's sandbox** (the menu's
/// Delete, the retire at `done`, Files location removal, recreating for new
/// credentials, replacing an old-style sandbox, an orphan sweep): commits no
/// remote has are pushed, uncommitted files are checkpointed (or refused, per
/// [`Uncommitted`]), and what cannot be kept refuses the delete with an
/// error naming the repository, the count and the newest subjects. Nothing in
/// this crate may delete a node's sandbox without calling it first.
///
/// `info` is Blaxel's record of the sandbox (`None`: Blaxel has none, so
/// there is nothing to delete). A sandbox whose record says it is certainly
/// past running ([`sandbox::is_past_inspection`]: failed, terminated, deleting,
/// deleted, expired; **not** expiring, which still runs and is inspected) cannot
/// run git or anything else, so there is nothing to inspect: its work went
/// when it died, and the delete only removes what is already gone. That is the
/// one case that passes without looking; every other failure to look (the
/// relay does not answer, no `origin`, git fails) is an error and nothing is
/// deleted. `location` is the node's Files location when the sandbox is its
/// recorded one (its directory is used), else the checkout is found in the
/// sandbox ([`find_sandbox_checkouts`], every checkout it has). Returns the
/// [`sandbox::Cleared`] proof that [`sandbox::Sandboxes::delete`] requires, so
/// a delete cannot skip this. Does not take the node lock, so a
/// caller that holds it may call it. Runs git and the network and wakes the
/// sandbox: never on the UI thread.
pub fn secure_sandbox_commits(
    info: Option<&tod_sandbox::blaxel::SandboxInfo>,
    name: &str,
    location: Option<&FilesLocation>,
    uncommitted: Uncommitted,
) -> Result<sandbox::Cleared> {
    secure_sandbox_commits_with(info, name, uncommitted, || match location {
        Some(l) if l.sandbox() == Some(name) => Ok(vec![location_dir(l)?]),
        // No record of where the checkout is: every checkout the sandbox
        // has is inspected, never just one of them.
        _ => Ok(find_sandbox_checkouts(name)?.into_iter().map(|repo| Workdir::sandbox(name, repo)).collect()),
    })
}

/// [`secure_sandbox_commits`] with the checkout supplied, so it can be tested
/// against a local repository.
fn secure_sandbox_commits_with(
    info: Option<&tod_sandbox::blaxel::SandboxInfo>,
    name: &str,
    uncommitted: Uncommitted,
    checkouts: impl FnOnce() -> Result<Vec<Workdir>>,
) -> Result<sandbox::Cleared> {
    let Some(info) = info else { return Ok(sandbox::Cleared::new(name)) };
    // Only a sandbox certainly past running passes uninspected: one that is
    // expiring still runs, and holds its work, until its TTL ends.
    if sandbox::is_past_inspection(info) {
        return Ok(sandbox::Cleared::new(name));
    }
    let dirs = checkouts().with_context(|| format!("sandbox {name} was not deleted"))?;
    for dir in dirs {
        match ensure_work_pushed_in(&dir).and_then(|()| keep_uncommitted_in(&dir, uncommitted)) {
            // Gone while being looked at: named, so another sandbox's state
            // quoted in an error cannot pass this one.
            Err(err) if says_sandbox_gone(&format!("{err:#}"), name) => return Ok(sandbox::Cleared::new(name)),
            other => other.with_context(|| format!("sandbox {name} was not deleted"))?,
        }
    }
    Ok(sandbox::Cleared::new(name))
}

/// [`secure_sandbox_commits`] for a node's own sandbox `name`, under the
/// node's lock (for a caller that does not hold it). Looks the location up.
pub fn ensure_work_pushed(
    fleet: &FleetStore,
    node_id: &str,
    name: &str,
    info: Option<&tod_sandbox::blaxel::SandboxInfo>,
    uncommitted: Uncommitted,
) -> Result<sandbox::Cleared> {
    let location = node_location(fleet, node_id)?;
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    secure_sandbox_commits(info, name, location.as_ref(), uncommitted)
}

/// Remove `node_id`'s location: refused while something runs in it or it
/// has uncommitted changes; otherwise its branch is pushed (a failed push
/// keeps it) and the worktree or sandbox is deleted and forgotten. Slow:
/// never on the UI thread.
pub fn remove_location(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<()> {
    let lock = node_lock(node_id);
    let _held = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(location) = node_location(fleet, node_id)? else {
        return Ok(());
    };
    match location_state(fleet, paths, node_id)? {
        LocationState::Busy(reason) => bail!("{reason}"),
        LocationState::Dirty(lines) => bail!(
            "{} has {} uncommitted change(s): commit or discard them first",
            location.describe(),
            lines.len()
        ),
        LocationState::Gone => {
            if location.sandbox().is_none()
                && let Some(repo) = location.repo_dir()
            {
                worktree::prune_git_worktrees(&repo).with_context(|| {
                    format!("forget the missing {} in {repo}", location.describe())
                })?;
            }
        }
        LocationState::Clean => {
            let dir = location_dir(&location)?;
            let mut cleared = None;
            progress(&format!("pushing the branch in {}…", location.describe()));
            if let Some(name) = location.sandbox() {
                // Every commit, in every repository and branch, or nothing goes.
                let sandboxes = Sandboxes::load(fleet.paths().root())?;
                let info = sandboxes.blaxel()?.get_waiting_not_ready(name, tod_sandbox::blaxel::NOT_READY_WAIT)?;
                cleared = Some(
                    secure_sandbox_commits(info.as_ref(), name, Some(&location), Uncommitted::Checkpoint(node_id))
                        .with_context(|| format!("{} was kept", location.describe()))?,
                );
            } else {
                push_branches(&dir).with_context(|| format!("{} was kept", location.describe()))?;
            }
            if let Some(name) = location.sandbox() {
                progress(&format!("saving {name}'s agent sessions…"));
                super::session_log::keep_node_sessions(fleet, node_id, name)
                    .with_context(|| format!("{} was kept", location.describe()))?;
            }
            if location.sandbox().is_some() {
                // Clean and pushed: nothing a checkpoint holds is wanted.
                crate::fleet::node_checkpoint::delete_in(&dir, node_id)
                    .with_context(|| format!("{} was kept", location.describe()))?;
            }
            progress(&format!("removing {}…", location.describe()));
            if let Some(name) = location.sandbox() {
                let mut sandboxes = Sandboxes::load(fleet.paths().root())?;
                let bx = sandboxes.blaxel()?;
                let cleared = cleared.as_ref().context("the commit guard did not run; nothing was deleted")?;
                sandboxes.delete(&bx, cleared).with_context(|| format!("delete sandbox {name}"))?;
            } else if let Some(lease_id) = location.lease_id() {
                let treehouse = configured_treehouse(fleet, &location)?;
                worktree::treehouse_return(&dir, treehouse.as_deref(), lease_id, settings, paths)?;
            } else {
                let shared = fleet.read(|conn| {
                    FilesLocationRepo::new(conn).others_using_worktree(node_id, &dir.storage())
                })?;
                if shared.is_empty()
                    && let Some(repo) = location.repo_dir()
                {
                    worktree::remove_git_worktree(&repo, &dir)?;
                }
            }
        }
    }
    forget_removed_location(fleet, node_id, &location)
}

/// Forgets a location whose files were removed. The `cloud_nodes` row is a
/// copy of the location's sandbox for the orchestrator, so it goes in the same
/// flush when the location named one: the node no longer has a sandbox (the
/// caller syncs to tell the orchestrator).
pub(crate) fn forget_removed_location(fleet: &FleetStore, node_id: &str, location: &FilesLocation) -> Result<()> {
    fleet.enqueue(FleetMutation::DeleteFilesLocation { node_id: node_id.to_string() })?;
    if location.sandbox().is_some() {
        let uuid = uuid::Uuid::parse_str(node_id).with_context(|| format!("node id {node_id}"))?;
        fleet.enqueue(FleetMutation::CloudNodeRemove { node: uuid })?;
    }
    fleet.writer().flush()?;
    fleet.reload_if_stale()?;
    Ok(())
}

/// A location a change would remove, for the confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffectedLocation {
    pub node_id: String,
    pub node_title: String,
    pub location: FilesLocation,
}

/// The locations a change to the Files settings on `node_id` would leave
/// made from settings that no longer apply: every one made from its
/// settings, plus any at or below it made from an ancestor's (which turning
/// Files on here overrides). One made from Files set further down is not
/// affected. Includes ones already stale.
pub fn locations_affected_by(fleet: &FleetStore, node_id: &str) -> Result<Vec<AffectedLocation>> {
    let node = uuid::Uuid::parse_str(node_id)?;
    locations_where(fleet, |location, chain| {
        location.source_node_id == node_id
            // The node's own location whose source is no longer anywhere
            // above it (the source node was deleted, moved, or lost Files):
            // no ancestor will match it again, so it is stale for good, and
            // every path that leaves the node's settings (Migrate) must
            // remove it or it stays behind (shepherd gap 46).
            || (chain.last() == Some(&node)
                && uuid::Uuid::parse_str(&location.source_node_id).map_or(true, |s| !chain.contains(&s)))
            || {
            let at = chain.iter().position(|id| *id == node);
            let source = uuid::Uuid::parse_str(&location.source_node_id).ok();
            let from = source.and_then(|s| chain.iter().position(|id| *id == s));
            matches!((at, from), (Some(at), Some(from)) if from < at)
        }
    })
}

/// Every location at or below `node_id`, which deleting it would leave
/// behind.
pub fn locations_in_subtree(fleet: &FleetStore, node_id: &str) -> Result<Vec<AffectedLocation>> {
    let node = uuid::Uuid::parse_str(node_id)?;
    locations_where(fleet, |_, chain| chain.contains(&node))
}

/// The locations `keep` accepts, given each one's node's ancestor chain
/// (root → leaf, both ends included).
fn locations_where(
    fleet: &FleetStore,
    keep: impl Fn(&FilesLocation, &[uuid::Uuid]) -> bool,
) -> Result<Vec<AffectedLocation>> {
    fleet.reload_if_stale().ok();
    fleet.read(|conn| {
        let all = FilesLocationRepo::new(conn).list_all()?;
        let mut out = Vec::new();
        for location in all {
            let target = uuid::Uuid::parse_str(&location.node_id)?;
            let chain = crate::outline::ancestor_chain(conn, target)?;
            if !keep(&location, &chain) {
                continue;
            }
            let node_title = crate::outline::repos::NodeRepo::new(conn)
                .get(target)?
                .map(|n| n.display_title())
                .unwrap_or_default();
            out.push(AffectedLocation { node_id: location.node_id.clone(), node_title, location });
        }
        Ok(out)
    })
}

/// What [`remove_stale_location`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleRemoved {
    /// What was removed ("worktree /x", "sandbox y").
    pub described: String,
    /// Uncommitted changes (`git status` lines) committed on the branch first.
    pub committed: Vec<String>,
    /// The location was a cloud sandbox: the caller tells the orchestrator.
    pub was_sandbox: bool,
}

/// `node_id`'s location when it was made from Files settings that have since
/// changed (or that no longer resolve to it): never used, only removed.
pub fn stale_location_of(fleet: &FleetStore, node_id: &str) -> Result<Option<FilesLocation>> {
    fleet.reload_if_stale().ok();
    Ok(fleet.resolve_files_for_node(node_id)?.and_then(|f| f.stale_location))
}

/// Removes `node_id`'s stale location, for Reset environment
/// (`tod_core::environment_reset`), the operator's explicit confirmation of
/// what the Files-impact dialog asks for. Uncommitted changes are never
/// discarded: they are committed on the node's branch first (the dialog's
/// Commit, never its Discard), then [`remove_location`] pushes the branch and
/// removes the worktree or sandbox and the row, so the next launch makes a
/// fresh one. Something running in it refuses, naming what. `None` when the
/// node has no stale location. Slow: never on the UI thread.
pub fn remove_stale_location(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    node_id: &str,
    progress: &mut dyn FnMut(&str),
) -> Result<Option<StaleRemoved>> {
    let Some(stale) = stale_location_of(fleet, node_id)? else {
        return Ok(None);
    };
    let described = stale.describe();
    let mut committed = Vec::new();
    match location_state(fleet, paths, node_id)? {
        LocationState::Busy(reason) => bail!("{described} is in use: {reason}"),
        LocationState::Dirty(lines) => {
            progress(&format!(
                "{described} has {} uncommitted change(s); committing them on its branch first…",
                lines.len()
            ));
            commit_location_changes(fleet, node_id).with_context(|| {
                format!("commit the uncommitted changes in {described} ({}); it was kept", lines.join("; "))
            })?;
            committed = lines;
        }
        LocationState::Clean | LocationState::Gone => {}
    }
    remove_location(fleet, paths, settings, node_id, progress)
        .with_context(|| format!("remove the stale {described}"))?;
    Ok(Some(StaleRemoved { described, committed, was_sandbox: stale.sandbox().is_some() }))
}

/// Every node's location that is stale: made from settings that changed,
/// or no longer resolved to.
pub fn stale_locations(fleet: &FleetStore) -> Result<Vec<AffectedLocation>> {
    fleet.reload_if_stale().ok();
    let all = fleet.read(|conn| FilesLocationRepo::new(conn).list_all())?;
    let mut out = Vec::new();
    for location in all {
        let files = fleet.resolve_files_for_node(&location.node_id)?;
        if files.as_ref().is_some_and(|f| f.location.is_some()) {
            continue;
        }
        let node_title = fleet.get_node(&location.node_id)?.map(|n| n.display_title()).unwrap_or_default();
        out.push(AffectedLocation { node_id: location.node_id.clone(), node_title, location });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_relative_submodule_url_is_resolved_against_the_origin() {
        use super::resolve_submodule_url as r;
        assert_eq!(r("git@github.com:org/repo.git", "../kb.git"), "git@github.com:org/kb.git");
        assert_eq!(r("https://github.com/org/repo.git", "../../other/kb.git"), "https://github.com/other/kb.git");
        assert_eq!(r("git@host:repo.git", "../kb.git"), "git@host:kb.git");
        assert_eq!(r("/srv/o/repo.git", "./sub.git"), "/srv/o/repo.git/sub.git");
        assert_eq!(r("/srv/o/repo.git", "/abs/kb"), "/abs/kb");
    }

    #[test]
    fn heads_key_is_the_head_alone_without_submodules_and_sorted_with_them() {
        assert_eq!(super::heads_key("h", vec![]), "h");
        assert_eq!(super::heads_key("h", vec![("b".into(), "2".into()), ("a".into(), "1".into())]), "h+a=1;b=2");
    }

    /// The commit before a location is removed stages through the shared
    /// retrying `stage_all` (a file vanishing under `add -A` must not fail
    /// it), never its own bare `add -A`. Its behaviour is run for real by
    /// the location test below that calls `commit_location_changes`.
    #[test]
    fn commit_location_changes_stages_through_the_retrying_helper() {
        let src = include_str!("provision.rs");
        let body = src.split("pub fn commit_location_changes").nth(1).unwrap();
        let body = body.split("pub fn discard_location_changes").next().unwrap();
        assert!(body.contains("checkpoint::stage_all("), "{body}");
        assert!(!body.contains(r#"git(&["add", "-A"])"#), "{body}");
    }

    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tod_sandbox::fake::{blaxel as fake_blaxel, sandbox_json, NOT_FOUND_BODY, NOT_READY_BODY};

    /// A fake Blaxel answering the n-th GET of the sandbox with `script(n)`.
    fn scripted(script: impl Fn(usize) -> (u16, String) + Send + Sync + 'static) -> (Blaxel, Arc<Mutex<usize>>) {
        let n = Arc::new(Mutex::new(0usize));
        let count = n.clone();
        let bx = fake_blaxel(move |_, _| {
            let mut c = count.lock().unwrap();
            *c += 1;
            script(*c)
        });
        (bx, n)
    }

    #[test]
    fn wait_gone_waits_out_not_ready_while_a_sandbox_is_being_deleted() {
        let (bx, n) = scripted(|n| match n {
            1 | 2 => (404, NOT_READY_BODY.into()),
            3 => (200, sandbox_json("sbx", "DELETING")),
            _ => (404, NOT_FOUND_BODY.into()),
        });
        super::wait_gone_within(&bx, "sbx", Duration::from_secs(5)).unwrap();
        assert_eq!(*n.lock().unwrap(), 4);
    }

    #[test]
    fn wait_gone_that_only_ever_hears_not_ready_is_an_error_naming_it() {
        let (bx, _) = scripted(|_| (404, NOT_READY_BODY.into()));
        let err = super::wait_gone_within(&bx, "sbx", Duration::from_millis(60)).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("sbx") && text.contains("not ready"), "{text}");
    }

    #[test]
    fn choose_sandbox_waits_out_not_ready_then_makes_when_gone() {
        let node = "0123456789ab-node";
        let (bx, n) = scripted(|n| if n < 4 { (404, NOT_READY_BODY.into()) } else { (404, NOT_FOUND_BODY.into()) });
        let chosen =
            super::choose_sandbox_within(&bx, &[], "slug", node, &mut |_| {}, Duration::from_secs(5)).unwrap();
        assert!(matches!(chosen, super::Chosen::Make(_)));
        assert_eq!(*n.lock().unwrap(), 4);
    }

    #[test]
    fn choose_sandbox_never_takes_not_ready_for_gone() {
        let (bx, _) = scripted(|_| (404, NOT_READY_BODY.into()));
        let err = super::choose_sandbox_within(&bx, &[], "slug", "0123456789ab", &mut |_| {}, Duration::from_millis(60))
            .err()
            .expect("an error, not Make");
        assert!(format!("{err:#}").contains("kept answering"), "{err:#}");
    }

    #[test]
    fn choose_sandbox_keeps_waiting_for_a_deleting_sandbox_through_not_ready() {
        let (bx, _) = scripted(|n| match n {
            1 | 2 => (200, sandbox_json("x", "DELETING")),
            3 | 4 => (404, NOT_READY_BODY.into()),
            _ => (404, NOT_FOUND_BODY.into()),
        });
        let chosen =
            super::choose_sandbox_within(&bx, &[], "slug", "0123456789ab", &mut |_| {}, Duration::from_secs(5)).unwrap();
        assert!(matches!(chosen, super::Chosen::Make(_)));
    }
    #[test]
    fn a_temporary_failure_that_cleaned_up_is_retried_then_stops_with_the_error() {
        use std::cell::{Cell, RefCell};
        let fork_502 = || anyhow!("fork x: 502 Bad Gateway Error 502: context deadline exceeded (FORK_FAILED)");
        // Fails twice, then works: three attempts, two waits, nothing escapes.
        let calls = Cell::new(0);
        let waits = RefCell::new(Vec::new());
        let said = RefCell::new(Vec::new());
        let got = super::retry_transient(
            super::SANDBOX_RETRY_DELAYS,
            |d| waits.borrow_mut().push(d),
            &mut |m: &str| said.borrow_mut().push(m.to_string()),
            |_| {
                calls.set(calls.get() + 1);
                if calls.get() < 3 {
                    Err(super::Attempt { err: fork_502(), retryable: true })
                } else {
                    Ok(7)
                }
            },
        );
        assert_eq!(got.unwrap(), 7);
        assert_eq!(calls.get(), 3);
        assert_eq!(waits.borrow().len(), 2);
        assert!(said.borrow().iter().all(|m| m.contains("502 Bad Gateway")));
        // The failure is the transient kind the retry is meant for.
        assert!(tod_sandbox::blaxel::error_is_transient(&fork_502()));

        // Always failing: stops after the last delay, naming the attempts and the error.
        let calls = Cell::new(0);
        let err = super::retry_transient(
            super::SANDBOX_RETRY_DELAYS,
            |_| {},
            &mut |_: &str| {},
            |_| -> std::result::Result<(), super::Attempt> {
                calls.set(calls.get() + 1);
                Err(super::Attempt { err: fork_502(), retryable: true })
            },
        )
        .unwrap_err();
        assert_eq!(calls.get(), super::SANDBOX_RETRY_DELAYS.len() + 1);
        let text = format!("{err:#}");
        assert!(text.contains("tried 4 times") && text.contains("502 Bad Gateway"), "{text}");
    }

    #[test]
    fn a_temporary_failure_before_anything_is_made_is_retryable() {
        let t = super::before_anything_is_made(anyhow!("list sandboxes: 502 Bad Gateway"));
        assert!(t.retryable);
        let n = super::before_anything_is_made(anyhow!("tod lost track of a sandbox"));
        assert!(!n.retryable);
        // A golden step that could not remove its half-made sandbox: a retry
        // would make a second golden beside it.
        let left = super::before_anything_is_made(anyhow::Error::new(tod_sandbox::golden::LeftBehind::new("fork g: 502 Bad Gateway")));
        assert!(!left.retryable);
    }

    #[test]
    fn a_failure_that_is_not_retryable_is_never_retried() {
        // Kept sandbox, failed delete, or a cause tod does not know: one attempt.
        let calls = std::cell::Cell::new(0);
        let err = super::retry_transient(
            super::SANDBOX_RETRY_DELAYS,
            |_| panic!("must not wait"),
            &mut |_: &str| {},
            |_| -> std::result::Result<(), super::Attempt> {
                calls.set(calls.get() + 1);
                Err(anyhow!("tod lost track of a sandbox").into())
            },
        )
        .unwrap_err();
        assert_eq!(calls.get(), 1);
        assert!(format!("{err:#}").contains("lost track"));
    }

    #[test]
    fn a_missing_sandbox_is_told_apart_from_other_failures() {
        let gone = anyhow!("no sandbox named tod-x-2-3").context("list submodules");
        assert!(super::sandbox_is_gone(&gone));
        assert!(!super::sandbox_is_gone(&anyhow!("git: not a repository")));
    }

    use super::*;

    #[test]
    fn a_terminated_sandbox_counts_as_gone() {
        let err = anyhow::anyhow!("spawn git in /workspace (in sandbox n-1): sandbox n-1 is TERMINATED");
        assert!(sandbox_is_gone(&err));
        assert!(says_sandbox_gone(&format!("{err:#}"), "n-1"));
        assert!(!says_sandbox_gone(&format!("{err:#}"), "n-2"));
        assert!(!sandbox_is_gone(&anyhow::anyhow!("sandbox n-1 is FAILED")));
    }
    const ID: &str = "3f9a1c2e-0000-4000-8000-000000000000";

    fn info(name: &str, status: &str) -> tod_sandbox::blaxel::SandboxInfo {
        tod_sandbox::blaxel::SandboxInfo {
            name: name.into(),
            status: status.into(),
            state: None,
            url: None,
            image: String::new(),
            labels: Vec::new(),
            volumes: Vec::new(),
            node_env: Vec::new(),
        }
    }

    #[test]
    fn a_sandbox_is_named_tod_slug_and_six_hex_of_the_node_id() {
        assert_eq!(sandbox_name("export-totals", ID).unwrap(), "tod-export-totals-3f9a1c");
        // The slug goes through label_value: lower case, letters, digits and dashes.
        assert_eq!(sandbox_name("Fix_Login Now", ID).unwrap(), "tod-fix-login-now-3f9a1c");
        // The id is what makes names unique, so a different node gets a different name.
        assert_ne!(sandbox_name("a", ID).unwrap(), sandbox_name("a", "ab12cd34-0000-4000-8000-000000000000").unwrap());
        // Hex digits only, from the id as written (a UUID's dashes are skipped).
        assert_eq!(sandbox_name("a", "ABCDEF12-3456-4000-8000-000000000000").unwrap(), "tod-a-abcdef");
    }

    #[test]
    fn a_sandbox_name_is_at_most_48_characters_with_no_dash_left_at_the_cut() {
        let long = "x".repeat(100);
        let name = sandbox_name(&long, ID).unwrap();
        assert_eq!(name.len(), SANDBOX_NAME_MAX, "{name}");
        assert!(name.ends_with("-3f9a1c") && name.starts_with("tod-x"));
        // A cut that lands on a dash drops it: no `--` before the id.
        let slug = format!("{}-{}", "y".repeat(36), "z".repeat(20));
        let name = sandbox_name(&slug, ID).unwrap();
        assert!(name.len() <= SANDBOX_NAME_MAX && !name.contains("--"), "{name}");
        sandbox::validate_name(&name).unwrap();
        // Nothing usable in the slug: a stand-in, never an empty or dashed part.
        assert_eq!(sandbox_name("--", ID).unwrap(), "tod-node-3f9a1c");
        assert_eq!(sandbox_name("", ID).unwrap(), "tod-node-3f9a1c");
    }

    #[test]
    fn a_node_id_with_too_few_hex_digits_cannot_name_a_sandbox() {
        let err = sandbox_name("a", "zz-12").unwrap_err().to_string();
        assert!(err.contains("fewer than six hex digits"), "{err}");
    }

    #[test]
    fn a_name_has_no_numeric_suffix_whatever_is_taken() {
        // There is no counter in the scheme: asking twice gives the same name.
        assert_eq!(sandbox_name("a", ID).unwrap(), sandbox_name("a", ID).unwrap());
    }

    #[test]
    fn a_free_name_is_made() {
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &[], None), NameDecision::Make);
        // One already terminated lingers in Blaxel's list: not in the way.
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &[], Some(&info("tod-a-3f9a1c", "TERMINATED"))), NameDecision::Make);
    }

    #[test]
    fn a_recorded_sandbox_that_exists_is_reused_not_a_conflict() {
        let recorded = vec!["tod-a-3f9a1c".to_string()];
        let running = info("tod-a-3f9a1c", "DEPLOYED");
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &recorded, Some(&running)), NameDecision::Reuse);
        // One that can no longer run is replaced, not reused.
        let failed = info("tod-a-3f9a1c", "FAILED");
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &recorded, Some(&failed)), NameDecision::ReplaceDead);
        let mut expired = info("tod-a-3f9a1c", "DEPLOYED");
        expired.state = Some("EXPIRED".into());
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &recorded, Some(&expired)), NameDecision::ReplaceDead);
    }

    #[test]
    fn a_name_taken_by_a_sandbox_the_record_does_not_name_is_lost_track_and_nothing_is_made() {
        let running = info("tod-a-3f9a1c", "DEPLOYED");
        // No record at all, or a record naming a different sandbox.
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &[], Some(&running)), NameDecision::Lost);
        let other = vec!["node-a".to_string()];
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &other, Some(&running)), NameDecision::Lost);
        // A failed one the record does not name is no different: still not tod's to touch.
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &[], Some(&info("tod-a-3f9a1c", "FAILED"))), NameDecision::Lost);
        let msg = lost_track_error("tod-a-3f9a1c", "export-totals", ID, "DEPLOYED").to_string();
        assert!(msg.contains("tod lost track of it"), "{msg}");
        assert!(msg.contains("tod-a-3f9a1c") && msg.contains("export-totals") && msg.contains("3f9a1c"), "{msg}");
        assert!(msg.contains("Nothing was made"), "{msg}");
    }

    #[test]
    fn a_kept_failed_sandbox_of_this_node_is_replaced_not_lost() {
        let mut kept = info("tod-a-3f9a1c", "DEPLOYED");
        kept.labels = vec![("tod-kind".into(), "node".into()), ("tod-node".into(), ID.into())];
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &[], Some(&kept)), NameDecision::ReplaceFailed);
        // Another node's sandbox, or one that is not a node's, is still not tod's to touch.
        assert_eq!(decide_name("tod-a-3f9a1c", "ab12cd34-0000-4000-8000-000000000000", &[], Some(&kept)), NameDecision::Lost);
        kept.labels = vec![("tod-kind".into(), "golden".into()), ("tod-node".into(), ID.into())];
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &[], Some(&kept)), NameDecision::Lost);
    }

    #[test]
    fn a_sandbox_being_deleted_is_waited_for() {
        let recorded = vec!["tod-a-3f9a1c".to_string()];
        let deleting = info("tod-a-3f9a1c", "DELETING");
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &recorded, Some(&deleting)), NameDecision::WaitForDelete);
        assert_eq!(decide_name("tod-a-3f9a1c", ID, &[], Some(&deleting)), NameDecision::WaitForDelete);
    }

    #[test]
    fn a_program_that_never_registered_a_sandbox_host_cannot_make_a_sandbox() {
        let err = super::super::sandbox_host::host().err().expect("no host is registered in this test").to_string();
        assert!(err.contains("never registered a sandbox host"), "{err}");
    }

    use crate::fleet::test_util::{cleanup_fleet_root, temp_fleet_root};
    use crate::outline::types::Capability;
    use crate::outline::{CreatePosition, OutlineMutation};
    use crate::settings::WorktreeBackend;
    use std::path::Path;
    use std::process::Command;
    use uuid::Uuid;

    /// A commit that writes `name` with `content`: two of these with different
    /// content on the two sides are a real conflict.
    fn commit_file(dir: &Path, name: &str, content: &str, message: &str) {
        std::fs::write(dir.join(name), content).unwrap();
        git(dir, &["add", name]);
        git(dir, &["commit", "-q", "-m", message]);
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A clone of a bare remote, on `task/x`. (tempdir, remote, clone)
    fn unpushed_fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        tod_test_util::copy_of_repos("unpushed", tmp.path(), make_unpushed);
        let (remote, work) = (tmp.path().join("remote.git"), tmp.path().join("work"));
        (tmp, remote, work)
    }

    fn make_unpushed(root: &Path) {
        let (remote, seed, work) = (root.join("remote.git"), root.join("seed"), root.join("work"));
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::create_dir_all(&seed).unwrap();
        git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&seed, &["init", "-q", "-b", "main"]);
        git(&seed, &["config", "user.email", "t@example.com"]);
        git(&seed, &["config", "user.name", "t"]);
        git(&seed, &["commit", "-q", "--allow-empty", "-m", "base"]);
        git(&seed, &["remote", "add", "origin", &remote.to_string_lossy()]);
        git(&seed, &["push", "-q", "origin", "main"]);
        git(root, &["clone", "-q", &remote.to_string_lossy(), &work.to_string_lossy()]);
        git(&work, &["config", "user.email", "t@example.com"]);
        git(&work, &["config", "user.name", "t"]);
        git(&work, &["checkout", "-q", "-b", "task/x"]);
    }

    /// Seen live: the autopilot pushes the node's branch at every step, and a
    /// push costs seconds per repository even with nothing to send (the LFS
    /// pre-push hook, the network), which left "deciding the next step" on
    /// screen for a minute. A push now runs only when a repository's HEAD is
    /// not what its remote-tracking branch has.
    #[test]
    fn a_branch_already_on_the_remote_is_not_pushed_again() {
        let (_tmp, remote, work) = unpushed_fixture();
        let dir = Workdir::host(&work);
        // A branch the remote lacks.
        assert!(needs_push(&dir).unwrap());
        push_branches(&dir).unwrap();
        assert!(!needs_push(&dir).unwrap());
        // A commit it lacks.
        git(&work, &["commit", "-q", "--allow-empty", "-m", "the fix"]);
        assert!(needs_push(&dir).unwrap());
        push_branches(&dir).unwrap();
        assert!(!needs_push(&dir).unwrap());
        assert!(git(&remote, &["log", "--format=%s", "task/x"]).contains("the fix"));
    }

    /// Seen live: a submodule whose branch someone else had since added to was
    /// pushed every few seconds and refused ("fetch first") each time, though
    /// this side had nothing new for it. A repository whose commits the remote
    /// already has is left alone.
    #[test]
    fn a_branch_the_remote_has_moved_on_is_not_pushed_when_nothing_is_new() {
        let (tmp, remote, work) = unpushed_fixture();
        let dir = Workdir::host(&work);
        push_branches(&dir).unwrap();
        // Someone else adds to the branch on the remote.
        let other = tmp.path().join("other");
        git(tmp.path(), &["clone", "-q", "-b", "task/x", &remote.to_string_lossy(), &other.to_string_lossy()]);
        git(&other, &["config", "user.email", "o@example.com"]);
        git(&other, &["config", "user.name", "o"]);
        commit_file(&other, "f", "theirs", "theirs");
        git(&other, &["push", "-q", "origin", "task/x"]);
        assert!(!needs_push(&dir).unwrap());
        push_branches(&dir).expect("nothing of ours to send, so the refusal is not hit");
        // A commit of ours on top of theirs-unseen is a real divergence, and is refused loudly.
        commit_file(&work, "f", "ours", "ours");
        assert!(push_branches(&dir).is_err());
    }

    /// Gap 151 (ENG-3417): tod's own quick-fix commit was refused as diverged
    /// because origin's branch had since received a merge of main (made on
    /// GitHub), which the worktree never fetched, though merging was clean.
    /// The remote's merge commit is now brought in and the push goes through;
    /// a real conflict still stops with the error naming both sides, the
    /// checkout untouched, and nothing is forced.
    #[test]
    fn origin_having_moved_is_merged_in_when_clean_and_a_conflict_still_stops() {
        let (tmp, remote, work) = unpushed_fixture();
        let dir = Workdir::host(&work);
        commit_file(&work, "a", "1", "node work");
        push_branches(&dir).unwrap();
        // Origin's branch gets a merge commit from a side branch (as GitHub's
        // Update branch makes), with a file the node never touched.
        let other = tmp.path().join("other");
        git(tmp.path(), &["clone", "-q", "-b", "task/x", &remote.to_string_lossy(), &other.to_string_lossy()]);
        git(&other, &["config", "user.email", "o@example.com"]);
        git(&other, &["config", "user.name", "o"]);
        git(&other, &["checkout", "-q", "-b", "main-side", "origin/main"]);
        commit_file(&other, "base-change", "from main", "main moved");
        git(&other, &["checkout", "-q", "task/x"]);
        git(&other, &["merge", "-q", "--no-ff", "-m", "Merge main into task/x", "main-side"]);
        git(&other, &["push", "-q", "origin", "task/x"]);
        // The node's own commit (the quick fix), made without that merge.
        commit_file(&work, "b", "fix", "quick fix");
        let mut synced = Vec::new();
        push_branches_noting(&dir, &mut synced).expect("a clean merge is no reason to stop");
        assert_eq!(synced.len(), 1, "{synced:?}");
        assert!(synced[0].contains("had 2 commit(s) this checkout lacked") && synced[0].contains("merged"), "{synced:?}");
        let log = git(&remote, &["log", "--format=%s", "task/x"]);
        assert!(log.contains("quick fix") && log.contains("main moved") && log.contains("Merge main into task/x"), "{log}");
        assert!(work.join("base-change").exists());
        assert!(!needs_push(&dir).unwrap());
        // Nothing moved since: nothing to bring in.
        let mut synced = Vec::new();
        push_branches_noting(&dir, &mut synced).unwrap();
        assert!(synced.is_empty());

        // A real conflict: both sides change `a`.
        git(&other, &["pull", "-q", "--no-rebase", "--no-edit", "origin", "task/x"]);
        commit_file(&other, "a", "theirs", "their a");
        git(&other, &["push", "-q", "origin", "task/x"]);
        commit_file(&work, "a", "ours", "our a");
        let before = git(&work, &["rev-parse", "HEAD"]);
        let err = format!("{:#}", push_branches(&dir).unwrap_err());
        assert!(err.contains("has diverged from origin/task/x") && err.contains("tod never force-pushes"), "{err}");
        assert!(err.contains("was not possible"), "{err}");
        assert_eq!(git(&work, &["rev-parse", "HEAD"]), before, "the checkout is as it was");
        assert!(git(&work, &["status", "--porcelain"]).is_empty(), "the merge was aborted");
        assert!(!git(&remote, &["log", "--format=%s", "task/x"]).contains("our a"), "never force-pushed");
    }

    /// Origin has moved and a file it changed is edited, uncommitted, in the
    /// checkout: git refuses the merge. That is a typed error naming the file
    /// and the repository, never a stash or a discard, the same every time
    /// until the file is dealt with, and a clean push once it is (gap 176).
    #[test]
    fn an_uncommitted_edit_that_blocks_the_merge_is_named_and_never_touched() {
        let (tmp, remote, work) = unpushed_fixture();
        let dir = Workdir::host(&work);
        commit_file(&work, "a", "1", "node work");
        push_branches(&dir).unwrap();
        let other = tmp.path().join("other");
        git(tmp.path(), &["clone", "-q", "-b", "task/x", &remote.to_string_lossy(), &other.to_string_lossy()]);
        git(&other, &["config", "user.email", "o@example.com"]);
        git(&other, &["config", "user.name", "o"]);
        commit_file(&other, "a", "theirs", "their a");
        git(&other, &["push", "-q", "origin", "task/x"]);
        commit_file(&work, "b", "fix", "quick fix");
        // The agent's staged edit, left uncommitted.
        std::fs::write(work.join("a"), "stale staged edit").unwrap();
        git(&work, &["add", "a"]);

        for _ in 0..2 {
            let err = push_branches(&dir).unwrap_err();
            let blocker = uncommitted_blocker(&err).expect("typed, not a divergence");
            assert_eq!(blocker.files, vec!["a".to_string()]);
            let text = format!("{err:#}");
            assert!(text.contains("blocked by uncommitted changes") && text.contains("a"), "{text}");
            assert!(text.contains("commit them or discard them") && text.contains("repository"), "{text}");
            assert!(!is_transient_push_error(&text), "asking again changes nothing: {text}");
            assert_eq!(std::fs::read_to_string(work.join("a")).unwrap(), "stale staged edit", "work untouched");
            assert!(git(&work, &["status", "--porcelain"]).contains("M  a"), "still staged");
            assert!(git(&work, &["stash", "list"]).is_empty(), "never stashed");
        }
        let found = uncommitted_blockers(&dir).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].agent_note().contains("a") && found[0].agent_note().contains("commit it"), "{:?}", found[0]);

        // The agent judged it stale and discarded it: the merge and push go through.
        git(&work, &["restore", "--staged", "--worktree", "--", "a"]);
        assert!(uncommitted_blockers(&dir).unwrap().is_empty());
        push_branches(&dir).expect("clean once the file is dealt with");
        assert!(git(&remote, &["log", "--format=%s", "task/x"]).contains("their a"));
    }

    /// The same for a submodule (ENG-2927: the edit was staged in `flagship`):
    /// the error names the submodule's path, not the superproject.
    #[test]
    fn a_dirty_submodule_blocks_the_merge_and_is_named() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let git = |d: &Path, args: &[&str]| {
            let mut all = vec!["-c", "protocol.file.allow=always"];
            all.extend_from_slice(args);
            git(d, &all)
        };
        let ident = |d: &Path| {
            git(d, &["config", "user.email", "t@example.com"]);
            git(d, &["config", "user.name", "t"]);
            git(d, &["config", "protocol.file.allow", "always"]);
        };
        let sub_origin = root.join("sub.git");
        let sub_seed = root.join("sub-seed");
        let parent_origin = root.join("parent.git");
        let parent_seed = root.join("parent-seed");
        let work = root.join("work");
        for d in [&sub_origin, &sub_seed, &parent_origin, &parent_seed] {
            std::fs::create_dir_all(d).unwrap();
        }
        git(&sub_origin, &["init", "-q", "--bare", "-b", "main"]);
        git(&sub_seed, &["init", "-q", "-b", "main"]);
        ident(&sub_seed);
        git(&sub_seed, &["commit", "-q", "--allow-empty", "-m", "a"]);
        git(&sub_seed, &["remote", "add", "origin", &sub_origin.to_string_lossy()]);
        git(&sub_seed, &["push", "-q", "origin", "main"]);
        git(&parent_origin, &["init", "-q", "--bare", "-b", "main"]);
        git(&parent_seed, &["init", "-q", "-b", "main"]);
        ident(&parent_seed);
        git(&parent_seed, &["submodule", "add", "-q", &sub_origin.to_string_lossy(), "flagship"]);
        git(&parent_seed, &["commit", "-q", "-m", "add flagship"]);
        git(&parent_seed, &["remote", "add", "origin", &parent_origin.to_string_lossy()]);
        git(&parent_seed, &["push", "-q", "origin", "main"]);
        git(root, &["clone", "-q", "--recurse-submodules", &parent_origin.to_string_lossy(), &work.to_string_lossy()]);
        ident(&work);
        let sub = work.join("flagship");
        ident(&sub);
        git(&work, &["checkout", "-q", "-b", "task/x"]);
        git(&sub, &["checkout", "-q", "-b", "task/x"]);
        commit_file(&sub, "part_matching.py", "1", "agent work");
        git(&sub, &["push", "-q", "-u", "origin", "task/x"]);
        // Someone else changes the same file on the submodule's branch.
        let other = root.join("other");
        git(root, &["clone", "-q", "-b", "task/x", &sub_origin.to_string_lossy(), &other.to_string_lossy()]);
        ident(&other);
        commit_file(&other, "part_matching.py", "theirs", "their change");
        git(&other, &["push", "-q", "origin", "task/x"]);
        // The node has a commit of its own on top, and a staged edit left over.
        commit_file(&sub, "other.py", "x", "own commit");
        std::fs::write(sub.join("part_matching.py"), "stale staged").unwrap();
        git(&sub, &["add", "part_matching.py"]);

        let dir = Workdir::host(&work);
        let err = push_branches(&dir).unwrap_err();
        let blocker = uncommitted_blocker(&err).expect("typed");
        assert!(blocker.label.starts_with("submodule ") && blocker.label.contains("flagship"), "{blocker:?}");
        assert_eq!(blocker.files, vec!["part_matching.py".to_string()]);
        let text = format!("{err:#}");
        assert!(text.contains("flagship") && text.contains("part_matching.py") && text.contains("commit them or discard"), "{text}");
        let found = uncommitted_blockers(&dir).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].repo.contains("flagship"));
        assert_eq!(std::fs::read_to_string(sub.join("part_matching.py")).unwrap(), "stale staged");
    }

    /// Seen live (shepherd gap 69, ENG-2157): Reset environment refused with
    /// "worktree kept" because a branch whose local head was an ancestor of the
    /// remote's (behind by two, nothing of ours) was pushed and rejected
    /// non-fast-forward. Behind-or-equal counts as already pushed; ahead or
    /// diverged is still pushed (never forced) and refused when it cannot be.
    #[test]
    fn a_branch_behind_its_remote_counts_as_pushed_and_a_diverged_one_is_refused() {
        let (tmp, remote, work) = unpushed_fixture();
        let dir = Workdir::host(&work);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "ours"]);
        // The remote's branch is two commits ahead of ours, and this clone has
        // no remote-tracking ref for it (so the local refs cannot answer).
        let other = tmp.path().join("other");
        git(&work, &["push", "-q", "origin", "task/x"]);
        git(tmp.path(), &["clone", "-q", "-b", "task/x", &remote.to_string_lossy(), &other.to_string_lossy()]);
        git(&other, &["config", "user.email", "o@example.com"]);
        git(&other, &["config", "user.name", "o"]);
        git(&other, &["commit", "-q", "--allow-empty", "-m", "theirs 1"]);
        git(&other, &["commit", "-q", "--allow-empty", "-m", "theirs 2"]);
        git(&other, &["push", "-q", "origin", "task/x"]);
        git(&work, &["update-ref", "-d", "refs/remotes/origin/task/x"]);
        assert!(!needs_push(&dir).unwrap(), "behind the remote: nothing of ours to send");
        push_branches(&dir).expect("behind the remote counts as pushed");
        ensure_work_pushed_in(&dir).expect("and so does the delete guard");
        assert!(git(&remote, &["log", "--format=%s", "task/x"]).contains("theirs 2"), "never force-pushed");
        // Equal to the remote.
        git(&work, &["merge", "-q", "--ff-only", "origin/task/x"]);
        assert!(!needs_push(&dir).unwrap());
        // Diverged: a commit of ours, the remote has another since.
        commit_file(&work, "f", "ours 2", "ours 2");
        commit_file(&other, "f", "theirs 3", "theirs 3");
        git(&other, &["push", "-q", "origin", "task/x"]);
        git(&work, &["update-ref", "-d", "refs/remotes/origin/task/x"]);
        assert!(needs_push(&dir).unwrap());
        let err = format!("{:#}", push_branches(&dir).unwrap_err());
        assert!(err.contains("has diverged from origin/task/x") && err.contains("git rebase origin/task/x"), "{err}");
        assert!(err.contains("1 commit(s) that origin does not") && err.contains("force-with-lease"), "{err}");
        let err = format!("{:#}", ensure_work_pushed_in(&dir).unwrap_err());
        assert!(err.contains("ours 2") && err.contains("no remote has"), "{err}");
        assert!(!git(&remote, &["log", "--format=%s", "task/x"]).contains("ours 2"), "never force-pushed");
    }

    /// The same for a submodule's branch, the case seen live (the `ui`
    /// submodule): the checkout's own branch is pushed, the submodule's is
    /// behind its remote and counts as pushed; once it has a commit of its own
    /// on top of a moved remote the whole push is refused.
    #[test]
    fn a_submodule_branch_behind_its_remote_counts_as_pushed() {
        let (tmp, _remote, work) = unpushed_fixture();
        let sub_remote = tmp.path().join("sub.git");
        let sub_seed = tmp.path().join("subseed");
        std::fs::create_dir_all(&sub_remote).unwrap();
        std::fs::create_dir_all(&sub_seed).unwrap();
        git(&sub_remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&sub_seed, &["init", "-q", "-b", "main"]);
        git(&sub_seed, &["config", "user.email", "t@example.com"]);
        git(&sub_seed, &["config", "user.name", "t"]);
        git(&sub_seed, &["commit", "-q", "--allow-empty", "-m", "sub base"]);
        git(&sub_seed, &["remote", "add", "origin", &sub_remote.to_string_lossy()]);
        git(&sub_seed, &["push", "-q", "origin", "main"]);
        git(&work, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &sub_remote.to_string_lossy(), "ui"]);
        git(&work, &["commit", "-q", "-m", "add ui"]);
        let ui = work.join("ui");
        git(&ui, &["config", "user.email", "t@example.com"]);
        git(&ui, &["config", "user.name", "t"]);
        git(&ui, &["checkout", "-q", "-b", "task/x"]);
        let dir = Workdir::host(&work);
        push_branches(&dir).unwrap();
        // The submodule's remote branch moves two ahead; the clone never sees it.
        git(&sub_seed, &["fetch", "-q", "origin", "task/x"]);
        git(&sub_seed, &["checkout", "-q", "-B", "task/x", "FETCH_HEAD"]);
        git(&sub_seed, &["commit", "-q", "--allow-empty", "-m", "theirs 1"]);
        git(&sub_seed, &["commit", "-q", "--allow-empty", "-m", "theirs 2"]);
        git(&sub_seed, &["push", "-q", "origin", "task/x"]);
        git(&ui, &["update-ref", "-d", "refs/remotes/origin/task/x"]);
        assert!(!needs_push(&dir).unwrap());
        push_branches(&dir).expect("the submodule is behind its remote: nothing of ours to send");
        ensure_work_pushed_in(&dir).unwrap();
        // The submodule diverges.
        commit_file(&ui, "f", "ui ours", "ui ours");
        commit_file(&sub_seed, "f", "theirs 3", "theirs 3");
        git(&sub_seed, &["push", "-q", "origin", "task/x"]);
        git(&ui, &["update-ref", "-d", "refs/remotes/origin/task/x"]);
        let err = format!("{:#}", push_branches(&dir).unwrap_err());
        assert!(err.contains("submodule") && err.contains("task/x"), "{err}");
    }

    /// A checkout with submodule `ui` on `task/x` and both pushed, and a second
    /// clone in which origin's `task/x` gets a commit in `ui` and the
    /// superproject's gitlink bump for it, as a merge of main on GitHub does.
    /// Returns (tmp, remote, work, ui, the commit origin's gitlink records).
    fn bumped_submodule_fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf, std::path::PathBuf, String) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        tod_test_util::copy_of_repos("bumped-submodule", root, make_bumped_submodule);
        let (remote, work) = (root.join("remote.git"), root.join("work"));
        let (ui, bumped) = (work.join("ui"), git(&root.join("other/ui"), &["rev-parse", "HEAD"]));
        (tmp, remote, work, ui, bumped)
    }

    fn make_bumped_submodule(root: &Path) {
        make_unpushed(root);
        let (remote, work) = (root.join("remote.git"), root.join("work"));
        let (sub_remote, sub_seed) = (root.join("sub.git"), root.join("subseed"));
        std::fs::create_dir_all(&sub_remote).unwrap();
        std::fs::create_dir_all(&sub_seed).unwrap();
        git(&sub_remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&sub_seed, &["init", "-q", "-b", "main"]);
        git(&sub_seed, &["config", "user.email", "t@example.com"]);
        git(&sub_seed, &["config", "user.name", "t"]);
        commit_file(&sub_seed, "f", "1", "sub base");
        git(&sub_seed, &["remote", "add", "origin", &sub_remote.to_string_lossy()]);
        git(&sub_seed, &["push", "-q", "origin", "main"]);
        git(&work, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", "../sub.git", "ui"]);
        git(&work, &["commit", "-q", "-m", "add ui"]);
        let ui = work.join("ui");
        git(&ui, &["config", "user.email", "t@example.com"]);
        git(&ui, &["config", "user.name", "t"]);
        git(&ui, &["checkout", "-q", "-b", "task/x"]);
        push_branches(&Workdir::host(&work)).unwrap();
        let other = root.join("other");
        git(
            root,
            &[
                "-c",
                "protocol.file.allow=always",
                "clone",
                "-q",
                "--recurse-submodules",
                "-b",
                "task/x",
                &remote.to_string_lossy(),
                &other.to_string_lossy(),
            ],
        );
        for dir in [other.clone(), other.join("ui")] {
            git(&dir, &["config", "user.email", "o@example.com"]);
            git(&dir, &["config", "user.name", "o"]);
        }
        git(&other.join("ui"), &["checkout", "-q", "-B", "task/x"]);
        commit_file(&other.join("ui"), "f2", "2", "ui bump");
        git(&other.join("ui"), &["push", "-q", "origin", "task/x"]);
        git(&other, &["add", "ui"]);
        git(&other, &["commit", "-q", "-m", "bump ui"]);
        git(&other, &["push", "-q", "origin", "task/x"]);
    }

    /// Gap 151 follow-up: bringing origin's branch in moved the superproject's
    /// recorded commit for a submodule the node had not touched, but left the
    /// submodule's working tree on the old one, so the next `add -A` commit (the
    /// checkpoint, the fixer, an agent's `commit -a`) put the old pointer back,
    /// reverting origin's bump. The submodule is now put on the recorded commit,
    /// on its branch.
    #[test]
    fn a_submodule_bump_brought_in_from_origin_is_not_reverted_by_the_next_commit() {
        let (_tmp, _remote, work, ui, bumped) = bumped_submodule_fixture();
        let dir = Workdir::host(&work);
        commit_file(&work, "q", "fix", "quick fix");
        let mut synced = Vec::new();
        push_branches_noting(&dir, &mut synced).unwrap();
        assert_eq!(synced.len(), 1, "{synced:?}");
        assert_eq!(git(&ui, &["rev-parse", "HEAD"]), bumped, "the submodule is on the commit the merge records");
        assert_eq!(git(&ui, &["symbolic-ref", "--short", "HEAD"]), "task/x", "and still on the node's branch");
        assert!(git(&work, &["status", "--porcelain"]).is_empty(), "{}", git(&work, &["status", "--porcelain"]));
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "next"]);
        assert!(git(&work, &["ls-tree", "HEAD", "ui"]).contains(&bumped), "origin's bump survives the next commit");
    }

    /// Gap 155: the sync after the merge failed (an untracked file of the
    /// submodule's own is in the way of the move), so the push errored with the
    /// merge already made. The retry finds origin merged, and used to never sync
    /// again, leaving ` M ui` for the next `add -A` to revert. It now finishes the
    /// sync, on the push retry and before a tod stage-all commit.
    #[test]
    fn a_sync_that_failed_after_the_merge_is_finished_by_the_next_push() {
        let (_tmp, _remote, work, ui, bumped) = bumped_submodule_fixture();
        let dir = Workdir::host(&work);
        commit_file(&work, "q", "fix", "quick fix");
        let old = git(&ui, &["rev-parse", "HEAD"]);
        std::fs::write(ui.join("f2"), "in the way").unwrap();
        let first = push_branches(&dir).unwrap_err();
        assert!(format!("{first:#}").contains("could not be moved"), "{first:#}");
        assert_eq!(git(&ui, &["rev-parse", "HEAD"]), old, "the sub is still behind");
        std::fs::remove_file(ui.join("f2")).unwrap();
        push_branches(&dir).unwrap();
        assert_eq!(git(&ui, &["rev-parse", "HEAD"]), bumped);
        assert!(git(&work, &["status", "--porcelain"]).is_empty(), "{}", git(&work, &["status", "--porcelain"]));
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "next"]);
        assert!(git(&work, &["ls-tree", "HEAD", "ui"]).contains(&bumped), "origin's bump survives the next commit");
    }

    /// Gap 155: the stage-all commit itself finishes a sync that failed.
    #[test]
    fn stage_all_puts_a_stale_submodule_on_the_recorded_commit() {
        let (_tmp, _remote, work, ui, bumped) = bumped_submodule_fixture();
        let dir = Workdir::host(&work);
        commit_file(&work, "q", "fix", "quick fix");
        std::fs::write(ui.join("f2"), "in the way").unwrap();
        push_branches(&dir).unwrap_err();
        std::fs::remove_file(ui.join("f2")).unwrap();
        super::super::checkpoint::stage_all(&dir).unwrap();
        git(&work, &["commit", "-q", "--allow-empty", "-m", "next"]);
        assert!(git(&work, &["ls-tree", "HEAD", "ui"]).contains(&bumped), "origin's bump survives the stage-all commit");
    }

    /// Gap 155: a submodule carrying the node's own newer commit, ahead of the
    /// recorded gitlink and not yet recorded, is left alone by the sync.
    #[test]
    fn a_submodule_ahead_of_the_recorded_commit_is_left_alone_by_the_sync() {
        let (_tmp, _remote, work, ui, _bumped) = bumped_submodule_fixture();
        commit_file(&ui, "mine", "m", "ui ours");
        let head = git(&ui, &["rev-parse", "HEAD"]);
        sync_submodules_to_recorded(&Workdir::host(&work)).unwrap();
        assert_eq!(git(&ui, &["rev-parse", "HEAD"]), head);
        assert!(ui.join("mine").exists());
    }

    /// The submodule has commits of its own while origin bumped it: its own
    /// merge of origin's branch brings the recorded commit in first, and the
    /// working tree is left on that merge.
    #[test]
    fn a_submodule_with_its_own_commits_and_an_origin_bump_keeps_both() {
        let (_tmp, _remote, work, ui, bumped) = bumped_submodule_fixture();
        let dir = Workdir::host(&work);
        commit_file(&ui, "mine", "m", "ui ours");
        commit_file(&work, "q", "fix", "quick fix");
        push_branches(&dir).unwrap();
        let head = git(&ui, &["rev-parse", "HEAD"]);
        let ok = Command::new("git").arg("-C").arg(&ui).args(["merge-base", "--is-ancestor", &bumped, &head]).status().unwrap();
        assert!(ok.success(), "the submodule holds origin's bump and its own commit");
        assert!(ui.join("mine").exists() && ui.join("f2").exists());
        git(&work, &["add", "-A"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "next"]);
        assert!(git(&work, &["ls-tree", "HEAD", "ui"]).contains(&head), "the superproject records the merged commit");
        assert!(git(&work, &["status", "--porcelain"]).is_empty());
    }

    /// ENG-3055: the node's submodule has a commit of its own and the merged
    /// superproject records another commit (origin's bump), neither containing
    /// the other. The sync merges the recorded commit into the node's submodule
    /// branch instead of stopping the run, and the push then goes through.
    #[test]
    fn a_diverged_submodule_gets_the_recorded_commit_merged_in() {
        let (_tmp, _remote, work, ui, bumped) = bumped_submodule_fixture();
        commit_file(&ui, "mine", "m", "ui ours");
        git(&work, &["fetch", "-q", "--no-recurse-submodules", "origin"]);
        git(&work, &["merge", "-q", "--no-edit", "origin/task/x"]);
        assert_eq!(git(&work, &["rev-parse", "HEAD:ui"]), bumped);
        let ours = git(&ui, &["rev-parse", "HEAD"]);
        let out = Command::new("git").arg("-C").arg(&ui).args(["merge-base", "--is-ancestor", &bumped, &ours]).status().unwrap();
        assert!(!out.success(), "precondition: neither contains the other");
        sync_submodules_to_recorded(&Workdir::host(&work)).unwrap();
        let head = git(&ui, &["rev-parse", "HEAD"]);
        for ancestor in [&bumped, &ours] {
            let ok = Command::new("git").arg("-C").arg(&ui).args(["merge-base", "--is-ancestor", ancestor, &head]).status().unwrap();
            assert!(ok.success(), "{ancestor} is in the merged submodule branch");
        }
        push_branches(&Workdir::host(&work)).unwrap();
        assert_eq!(git(&ui, &["rev-parse", "origin/task/x"]), head, "the merge was pushed");
    }

    /// The same divergence with a conflict: nothing is lost or left half-merged,
    /// and the error says the agent resolves it.
    #[test]
    fn a_diverged_submodule_that_conflicts_is_aborted_and_named_as_agent_work() {
        let (_tmp, _remote, work, ui, bumped) = bumped_submodule_fixture();
        commit_file(&ui, "f2", "different", "ui ours");
        git(&work, &["fetch", "-q", "--no-recurse-submodules", "origin"]);
        git(&work, &["merge", "-q", "--no-edit", "origin/task/x"]);
        assert_eq!(git(&work, &["rev-parse", "HEAD:ui"]), bumped);
        let ours = git(&ui, &["rev-parse", "HEAD"]);
        let err = format!("{:#}", sync_submodules_to_recorded(&Workdir::host(&work)).unwrap_err());
        assert!(err.contains("conflicts") && err.contains("The agent resolves it"), "{err}");
        assert_eq!(git(&ui, &["rev-parse", "HEAD"]), ours);
        assert!(git(&ui, &["status", "--porcelain"]).is_empty(), "the merge was aborted");
    }

    /// Gap 71: a submodule with no `origin` at all, at the commit the
    /// superproject's upstream records, has nothing of the node's to lose and
    /// does not stop the push; one with a commit beyond that does, naming it.
    #[test]
    fn a_submodule_with_no_origin_stops_the_push_only_when_it_holds_work() {
        let (tmp, _remote, work) = unpushed_fixture();
        let sub_remote = tmp.path().join("sub.git");
        let sub_seed = tmp.path().join("subseed");
        std::fs::create_dir_all(&sub_remote).unwrap();
        std::fs::create_dir_all(&sub_seed).unwrap();
        git(&sub_remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&sub_seed, &["init", "-q", "-b", "main"]);
        git(&sub_seed, &["config", "user.email", "t@example.com"]);
        git(&sub_seed, &["config", "user.name", "t"]);
        git(&sub_seed, &["commit", "-q", "--allow-empty", "-m", "sub base"]);
        git(&sub_seed, &["remote", "add", "origin", &sub_remote.to_string_lossy()]);
        git(&sub_seed, &["push", "-q", "origin", "main"]);
        git(&work, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &sub_remote.to_string_lossy(), "ui"]);
        git(&work, &["commit", "-q", "-m", "add ui"]);
        let ui = work.join("ui");
        git(&ui, &["config", "user.email", "t@example.com"]);
        git(&ui, &["config", "user.name", "t"]);
        git(&ui, &["checkout", "-q", "-b", "task/x"]);
        let dir = Workdir::host(&work);
        push_branches(&dir).unwrap();
        git(&ui, &["remote", "remove", "origin"]);
        // At the recorded commit: a local dependency, nothing to push or lose.
        assert!(submodule_has_no_work_to_push(&dir, &Workdir::host(&ui)).unwrap());
        push_branches(&dir).expect("a remote-less submodule with nothing of the node's is not an error");
        // A commit of its own that nothing can save.
        git(&ui, &["commit", "-q", "--allow-empty", "-m", "ui ours"]);
        assert!(!submodule_has_no_work_to_push(&dir, &Workdir::host(&ui)).unwrap());
        let err = format!("{:#}", push_branches(&dir).unwrap_err());
        assert!(err.contains("submodule") && err.contains("no origin remote"), "{err}");
        assert!(!is_transient_push_error(&err));
    }

    /// Gap 71: only what is known to be the same on every attempt is
    /// persistent; every other failure is retried.
    #[test]
    fn only_known_refusals_are_persistent_pushes() {
        for transient in [
            "fatal: unable to access 'https://github.com/o/r.git/': Could not resolve host: github.com",
            "error: RPC failed; HTTP 503 curl 22 The requested URL returned error: 503",
            "kex_exchange_identification: Connection closed by remote host\nfatal: Could not read from remote repository.",
            "Connection closed by 140.82.112.4 port 22",
            "error: unexpected disconnect while reading sideband packet",
            "fatal: the remote end hung up unexpectedly\nBroken pipe",
            "error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429",
            "error: RPC failed; curl 92 HTTP/2 stream 5 was not closed cleanly: INTERNAL_ERROR (err 2)",
            "fatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights",
            "The requested URL returned error: 403 secondary rate limit",
            // A refusal marker word does not outvote a network failure.
            "remote: Permission to o/r.git ... unable to access, timed out waiting for the access list",
            " ! [rejected] task/x -> task/x (fetch first)",
            "something git has never said",
        ] {
            assert!(is_transient_push_error(transient), "{transient}");
        }
        for persistent in [
            "fatal: Authentication failed for 'https://github.com/o/r.git/'",
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
            "remote: Permission to o/r.git denied to someone.",
            "remote: GH006: Protected branch update failed",
            " ! [remote rejected] task/x -> task/x (pre-receive hook declined)",
            "The requested URL returned error: 403",
            "repository x: it has no origin remote to push task/x to",
            "main is a default branch; a node pushes only its own",
            "submodule /w/ui: task/x has diverged from origin/task/x: it has 2 commit(s)",
        ] {
            assert!(!is_transient_push_error(persistent), "{persistent}");
        }
    }

    /// Seen live (ENG-2287): commits that only a sandbox had went with the
    /// sandbox. Deleting one must push them first.
    #[test]
    fn commits_only_the_checkout_has_are_pushed_before_a_delete() {
        let (_tmp, remote, work) = unpushed_fixture();
        let dir = Workdir::host(&work);
        assert!(unpushed_commits(&dir).unwrap().is_empty());
        ensure_work_pushed_in(&dir).unwrap();
        git(&work, &["commit", "-q", "--allow-empty", "-m", "the fix"]);
        let found = unpushed_commits(&dir).unwrap();
        assert_eq!((found[0].repo.as_str(), found[0].count), (".", 1), "{found:?}");
        assert!(found[0].newest[0].ends_with("the fix"));
        ensure_work_pushed_in(&dir).unwrap();
        assert!(unpushed_commits(&dir).unwrap().is_empty());
        assert!(git(&remote, &["log", "--format=%s", "task/x"]).contains("the fix"));
    }

    /// The guard every node-sandbox delete shares (Files location removal,
    /// recreating for credentials, the upgrade, the menu's delete through
    /// `ensure_work_pushed`, orphans), against a local repository standing in
    /// for the sandbox's checkout.
    #[test]
    fn the_shared_guard_pushes_commits_and_passes_only_what_has_nothing_to_inspect() {
        let (_tmp, remote, work) = unpushed_fixture();
        git(&work, &["commit", "-q", "--allow-empty", "-m", "the fix"]);
        let live = info("node-x", "DEPLOYED");
        secure_sandbox_commits_with(Some(&live), "node-x", Uncommitted::Refuse, || Ok(vec![Workdir::host(&work)])).unwrap();
        assert!(git(&remote, &["log", "--format=%s", "task/x"]).contains("the fix"));

        // Blaxel has none, or it is dead: nothing to inspect, the checkout is never asked for.
        for gone in [None, Some(info("node-x", "FAILED")), Some(info("node-x", "TERMINATED"))] {
            git(&work, &["commit", "-q", "--allow-empty", "-m", "unreachable"]);
            secure_sandbox_commits_with(gone.as_ref(), "node-x", Uncommitted::Refuse, || panic!("a dead sandbox was inspected")).unwrap();
        }
        // A live one whose checkout cannot be found is refused, not passed.
        let err = secure_sandbox_commits_with(Some(&live), "node-x", Uncommitted::Refuse, || bail!("relay does not answer")).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("was not deleted") && err.contains("relay does not answer"), "{err}");
    }

    fn info_in_state(name: &str, status: &str, state: &str) -> tod_sandbox::blaxel::SandboxInfo {
        let mut i = info(name, status);
        i.state = Some(state.into());
        i
    }

    /// An expiring sandbox still runs (and holds its work) until its TTL
    /// ends: the guard inspects it, pushing what it can and refusing when it
    /// cannot look. Only the states that are certainly past running pass.
    #[test]
    fn an_expiring_sandbox_is_inspected_not_passed() {
        let (_tmp, remote, work) = unpushed_fixture();
        git(&work, &["commit", "-q", "--allow-empty", "-m", "the fix"]);
        for expiring in [info("node-x", "EXPIRING"), info_in_state("node-x", "DEPLOYED", "EXPIRING")] {
            assert!(super::sandbox::dead_reason(&expiring).is_some());
            assert!(!super::sandbox::is_past_inspection(&expiring));
            let err = secure_sandbox_commits_with(Some(&expiring), "node-x", Uncommitted::Refuse, || bail!("relay does not answer")).unwrap_err();
            assert!(format!("{err:#}").contains("relay does not answer"), "{err:#}");
            secure_sandbox_commits_with(Some(&expiring), "node-x", Uncommitted::Refuse, || Ok(vec![Workdir::host(&work)])).unwrap();
        }
        assert!(git(&remote, &["log", "--format=%s", "task/x"]).contains("the fix"));
        for past in ["FAILED", "TERMINATED", "DELETING", "DELETED", "EXPIRED"] {
            assert!(super::sandbox::is_past_inspection(&info("node-x", past)), "{past}");
            assert!(super::sandbox::is_past_inspection(&info_in_state("node-x", "DEPLOYED", past)), "{past}");
        }
    }

    /// Without a location the checkout is unknown: every checkout the sandbox
    /// has is inspected, so work in the second one is not missed.
    #[test]
    fn every_checkout_of_a_sandbox_without_a_location_is_inspected() {
        let (_t1, _r1, clean) = unpushed_fixture();
        let (_t2, _r2, dirty) = unpushed_fixture();
        git(&dirty, &["checkout", "-q", "-b", "scratch"]);
        git(&dirty, &["commit", "-q", "--allow-empty", "-m", "work in the other checkout"]);
        git(&dirty, &["checkout", "-q", "task/x"]);
        let err = secure_sandbox_commits_with(Some(&info("node-x", "DEPLOYED")), "node-x", Uncommitted::Refuse, || {
            Ok(vec![Workdir::host(&clean), Workdir::host(&dirty)])
        })
        .unwrap_err();
        assert!(format!("{err:#}").contains("work in the other checkout"), "{err:#}");
    }

    /// A live sandbox labelled as the node's but not recorded in its location
    /// (the `ReplaceFailed` case of `choose_sandbox`) holding commits no
    /// remote has is refused by the guard `choose_sandbox` now runs, not
    /// replaced.
    #[test]
    fn a_live_unrecorded_sandbox_with_unpushed_commits_is_refused_not_replaced() {
        let mut live = info("tod-x-abc123", "DEPLOYED");
        live.labels = vec![("tod-kind".into(), "node".into()), ("tod-node".into(), "node-1".into())];
        assert_eq!(decide_name("tod-x-abc123", "node-1", &[], Some(&live)), NameDecision::ReplaceFailed);
        let (_tmp, remote, work) = unpushed_fixture();
        git(&work, &["remote", "set-url", "origin", "/nonexistent/remote.git"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "the implementation"]);
        let err = secure_sandbox_commits_with(Some(&live), "tod-x-abc123", Uncommitted::Refuse, || Ok(vec![Workdir::host(&work)])).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("the implementation") && err.contains("was not deleted"), "{err}");
        assert!(!git(&remote, &["log", "--format=%s", "--all"]).contains("the implementation"));
    }

    /// A location with no repository recorded has no directory to check:
    /// `refresh_sandbox_proxy` asks the erroring lookup, so it is refused, not
    /// skipped on the way to the delete; the guard refuses it the same way.
    #[test]
    fn a_sandbox_location_with_an_empty_repo_is_refused() {
        let location = FilesLocation {
            node_id: "node-1".into(),
            source_node_id: "node-1".into(),
            recipe: String::new(),
            repo: Some(String::new()),
            container: None,
            worktree_path: None,
            worktree_lease_id: None,
            worktree_lease_holder: None,
            sandbox: Some("node-x".into()),
            created_at: 0,
        };
        assert!(location.directory().is_none());
        assert!(format!("{:#}", location_dir(&location).unwrap_err()).contains("no directory recorded"));
        let err = secure_sandbox_commits(Some(&info("node-x", "DEPLOYED")), "node-x", Some(&location), Uncommitted::Refuse).unwrap_err();
        assert!(format!("{err:#}").contains("was not deleted"), "{err:#}");
    }

    /// A git error that merely quotes another sandbox's TERMINATED state
    /// is not this sandbox being gone.
    #[test]
    fn only_this_sandbox_being_gone_passes_the_guard() {
        let (_tmp, _remote, work) = unpushed_fixture();
        let live = info("node-x", "DEPLOYED");
        let other = secure_sandbox_commits_with(Some(&live), "node-x", Uncommitted::Refuse, || {
            let _ = &work;
            bail!("spawn git: sandbox node-y is TERMINATED")
        });
        assert!(other.is_err());
        // The sandbox itself being terminated while it is looked at is a pass.
        // (The error is raised inside `ensure_work_pushed_in`, so use a checkout
        // whose git fails with it: a sandbox directory whose exec reports it.)
        assert!(says_sandbox_gone("git: sandbox node-x is TERMINATED", "node-x"));
        assert!(!says_sandbox_gone("git: sandbox node-y is TERMINATED", "node-x"));
    }

    /// The rule, as a structure: this layer deletes a node sandbox only with
    /// the guard's proof ([`sandbox::Cleared`]); the one exception is a
    /// sandbox this call just made. A new `bx.delete(` or `bx.delete_waiting_not_ready(` here fails this test.
    #[test]
    fn no_node_sandbox_is_deleted_without_the_guard() {
        for (file, source) in [("provision.rs", include_str!("provision.rs")), ("sandbox.rs", include_str!("sandbox.rs"))] {
            let production = source.split("#[cfg(test)]").next().unwrap();
            // A delete is guarded by construction when the function holding it takes the
            // guard's `Cleared` proof (which only `secure_sandbox_commits` can make), so
            // those are not counted. Every other delete must be one of the named, documented
            // unguarded ones (`allowed`); a new one fails this test.
            let mut signature = "";
            let mut calls: Vec<&str> = Vec::new();
            for l in production.lines() {
                let t = l.trim_start();
                if t.starts_with("fn ") || t.starts_with("pub fn ") || t.starts_with("pub(super) fn ") || t.starts_with("pub(crate) fn ") {
                    signature = t;
                }
                let is_delete = !t.starts_with("//")
                    && (l.contains("bx.delete(") || l.contains("bx.delete_waiting_not_ready(") || l.contains("self.delete("));
                if is_delete && !signature.contains("&Cleared") {
                    calls.push(l);
                }
            }
            let allowed = if file == "sandbox.rs" { 2 } else { 0 };
            assert_eq!(calls.len(), allowed, "{file}: {calls:?}");
        }
    }

    /// Shepherd gap 63 (ENG-3311): an implementation written with `cat >` and
    /// never committed was lost by five sandbox replacements, because the one
    /// guard in front of every delete looked at commits only. Uncommitted and
    /// untracked files are now checkpointed to the remote by the guard itself,
    /// refused for a sandbox with no node to keep them for, and left only when
    /// the user chose to lose them.
    #[test]
    fn the_shared_guard_keeps_or_refuses_uncommitted_files() {
        let (_tmp, remote, work) = unpushed_fixture();
        git(&work, &["push", "-q", "origin", "task/x"]);
        std::fs::write(work.join("backfill.py"), "work\n").unwrap();
        let live = info("node-x", "DEPLOYED");
        let node = "8904e1c9-ec55-49d8-ba5c-5c7d1e3b2a10";

        // No node to keep them for (an orphan): refused, naming the file.
        let err = secure_sandbox_commits_with(Some(&live), "node-x", Uncommitted::Refuse, || Ok(vec![Workdir::host(&work)])).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("backfill.py") && err.contains("uncommitted") && err.contains("node-x was not deleted"), "{err}");

        // A node's: checkpointed to the remote before the guard clears the delete.
        secure_sandbox_commits_with(Some(&live), "node-x", Uncommitted::Checkpoint(node), || Ok(vec![Workdir::host(&work)])).unwrap();
        let refs = git(&remote, &["for-each-ref", "refs/tod/checkpoints"]);
        assert!(refs.contains(node), "the uncommitted file was not saved: {refs}");

        // A checkpoint that cannot be pushed refuses the delete.
        std::fs::write(work.join("more.py"), "more\n").unwrap();
        git(&work, &["remote", "set-url", "origin", "/nonexistent/remote.git"]);
        let err = secure_sandbox_commits_with(Some(&live), "node-x", Uncommitted::Checkpoint(node), || Ok(vec![Workdir::host(&work)])).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("could not be checkpointed") && err.contains("node-x was not deleted"), "{err}");

        // The user's choice to lose them is the only way past.
        secure_sandbox_commits_with(Some(&live), "node-x", Uncommitted::Discard, || Ok(vec![Workdir::host(&work)])).unwrap();
        // A dead sandbox has nothing to inspect, whatever the policy.
        secure_sandbox_commits_with(Some(&info("node-x", "TERMINATED")), "node-x", Uncommitted::Refuse, || panic!("inspected")).unwrap();
    }

    #[test]
    fn the_shared_guard_refuses_a_commit_on_a_branch_that_is_not_checked_out() {
        let (_tmp, _remote, work) = unpushed_fixture();
        git(&work, &["checkout", "-q", "-b", "scratch"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "side work"]);
        git(&work, &["checkout", "-q", "task/x"]);
        let err = secure_sandbox_commits_with(Some(&info("node-x", "DEPLOYED")), "node-x", Uncommitted::Refuse, || Ok(vec![Workdir::host(&work)]))
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("side work") && err.contains("1 commit(s) in .") && err.contains("node-x was not deleted"), "{err}");
    }

    #[test]
    fn the_shared_guard_refuses_a_commit_in_a_submodule_left_on_a_detached_head() {
        let (tmp, _remote, work) = unpushed_fixture();
        let (sub_remote, sub_seed) = (tmp.path().join("sub.git"), tmp.path().join("subseed"));
        std::fs::create_dir_all(&sub_remote).unwrap();
        std::fs::create_dir_all(&sub_seed).unwrap();
        git(&sub_remote, &["init", "-q", "--bare", "-b", "main"]);
        git(&sub_seed, &["init", "-q", "-b", "main"]);
        git(&sub_seed, &["config", "user.email", "t@example.com"]);
        git(&sub_seed, &["config", "user.name", "t"]);
        git(&sub_seed, &["commit", "-q", "--allow-empty", "-m", "sub base"]);
        git(&sub_seed, &["remote", "add", "origin", &sub_remote.to_string_lossy()]);
        git(&sub_seed, &["push", "-q", "origin", "main"]);
        git(&work, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &sub_remote.to_string_lossy(), "kb"]);
        git(&work, &["commit", "-q", "-m", "add kb"]);
        let kb = work.join("kb");
        git(&kb, &["config", "user.email", "t@example.com"]);
        git(&kb, &["config", "user.name", "t"]);
        git(&kb, &["checkout", "-q", "--detach"]);
        git(&kb, &["commit", "-q", "--allow-empty", "-m", "detached work"]);
        let err = secure_sandbox_commits_with(Some(&info("node-x", "DEPLOYED")), "node-x", Uncommitted::Refuse, || Ok(vec![Workdir::host(&work)]))
            .unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("kb") && err.contains("detached work") && err.contains("no remote has"), "{err}");
    }

    #[test]
    fn commits_that_cannot_be_pushed_refuse_the_delete_naming_them() {
        let (_tmp, _remote, work) = unpushed_fixture();
        git(&work, &["commit", "-q", "--allow-empty", "-m", "the fix"]);
        git(&work, &["remote", "set-url", "origin", "/nonexistent/remote.git"]);
        let err = format!("{:#}", ensure_work_pushed_in(&Workdir::host(&work)).unwrap_err());
        assert!(err.contains("the fix") && err.contains("no remote has") && err.contains("pushing failed"), "{err}");
    }

    /// A merge of the base brings in a submodule commit that was never
    /// fetched (tod fetches without recursing); the push must fetch it, not
    /// die with "bad object", and must refuse a commit that exists nowhere.
    #[test]
    fn push_fetches_a_submodule_commit_the_merge_brought_in() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // Local submodule clones are refused unless a call allows them.
        let git = |d: &Path, args: &[&str]| {
            let mut all = vec!["-c", "protocol.file.allow=always"];
            all.extend_from_slice(args);
            git(d, &all)
        };
        let sub_origin = root.join("sub.git");
        let sub_seed = root.join("sub-seed");
        let parent_origin = root.join("parent.git");
        let parent_seed = root.join("parent-seed");
        let work = root.join("work");
        for d in [&sub_origin, &sub_seed, &parent_origin, &parent_seed] {
            std::fs::create_dir_all(d).unwrap();
        }
        let ident = |d: &Path| {
            git(d, &["config", "user.email", "t@example.com"]);
            git(d, &["config", "user.name", "t"]);
            git(d, &["config", "protocol.file.allow", "always"]);
        };
        git(&sub_origin, &["init", "-q", "--bare", "-b", "main"]);
        git(&sub_seed, &["init", "-q", "-b", "main"]);
        ident(&sub_seed);
        git(&sub_seed, &["commit", "-q", "--allow-empty", "-m", "a"]);
        git(&sub_seed, &["remote", "add", "origin", &sub_origin.to_string_lossy()]);
        git(&sub_seed, &["push", "-q", "origin", "main"]);
        git(&parent_origin, &["init", "-q", "--bare", "-b", "main"]);
        git(&parent_seed, &["init", "-q", "-b", "main"]);
        ident(&parent_seed);
        git(&parent_seed, &["submodule", "add", "-q", &sub_origin.to_string_lossy(), "infra"]);
        git(&parent_seed, &["commit", "-q", "-m", "add infra"]);
        git(&parent_seed, &["remote", "add", "origin", &parent_origin.to_string_lossy()]);
        git(&parent_seed, &["push", "-q", "origin", "main"]);
        git(root, &["clone", "-q", "--recurse-submodules",
            &parent_origin.to_string_lossy(), &work.to_string_lossy()]);
        ident(&work);
        git(&work.join("infra"), &["config", "protocol.file.allow", "always"]);
        git(&work, &["checkout", "-q", "-b", "task/x"]);
        // Someone else bumps infra on main.
        git(&sub_seed, &["commit", "-q", "--allow-empty", "-m", "b"]);
        git(&sub_seed, &["push", "-q", "origin", "main"]);
        git(&parent_seed.join("infra"), &["fetch", "-q", "origin"]);
        git(&parent_seed.join("infra"), &["checkout", "-q", "origin/main"]);
        git(&parent_seed, &["commit", "-q", "-am", "bump infra"]);
        git(&parent_seed, &["push", "-q", "origin", "main"]);
        // The node merges the base without fetching submodules.
        git(&work, &["fetch", "-q", "--no-recurse-submodules", "origin"]);
        git(&work, &["merge", "-q", "--no-edit", "origin/main"]);
        git(&work, &["config", "push.recurseSubmodules", "check"]);
        let bumped = git(&work, &["rev-parse", "HEAD:infra"]);
        assert!(
            Command::new("git").arg("-C").arg(work.join("infra")).args(["cat-file", "-e", &bumped])
                .output().unwrap().status.code() != Some(0),
            "precondition: the bumped commit is not fetched"
        );
        push_named_branch(&Workdir::host(&work), "task/x").unwrap();
        git(&parent_origin, &["rev-parse", "refs/heads/task/x"]);

        // A commit that exists nowhere is an error naming the submodule.
        git(&work, &["update-index", "--add", "--cacheinfo",
            "160000,1111111111111111111111111111111111111111,infra"]);
        git(&work, &["commit", "-q", "-m", "bogus pointer"]);
        let err = push_named_branch(&Workdir::host(&work), "task/x").unwrap_err();
        assert!(format!("{err:#}").contains("infra"), "{err:#}");
    }

    /// A repository with a bare `origin`, one commit on main.
    fn repo_with_origin(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        tod_test_util::copy_of_repos("repo-with-origin", root, |root| {
            let (origin, repo) = (root.join("origin.git"), root.join("repo"));
            std::fs::create_dir_all(&origin).unwrap();
            std::fs::create_dir_all(&repo).unwrap();
            git(&origin, &["init", "-q", "--bare", "-b", "main"]);
            git(&repo, &["init", "-q", "-b", "main"]);
            git(&repo, &["config", "user.email", "t@example.com"]);
            git(&repo, &["config", "user.name", "t"]);
            git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
            git(&repo, &["remote", "add", "origin", &origin.to_string_lossy()]);
            git(&repo, &["push", "-q", "-u", "origin", "main"]);
        });
        (root.join("repo"), root.join("origin.git"))
    }

    /// A parent with Files (a worktree per node) and a child that inherits it.
    fn tree(store: &FleetStore, repo: &Path) -> (String, String) {
        store
            .enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() })
            .unwrap();
        store.writer().flush().unwrap();
        let list_id = store.list_outline_lists().unwrap()[0].id;
        let (parent, child) = (Uuid::new_v4(), Uuid::new_v4());
        for (id, under, title) in [(parent, None, "Tasks"), (child, Some(parent), "Fix login")] {
            store
                .enqueue_outline(OutlineMutation::CreateNode {
                    node_id: Some(id),
                    list_id,
                    parent_id: under,
                    anchor_id: under,
                    position: if under.is_some() { CreatePosition::Child } else { CreatePosition::Below },
                    title: title.into(),
                })
                .unwrap();
            store.writer().flush().unwrap();
        }
        store
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: parent,
                capabilities: vec![Capability::Files],
            })
            .unwrap();
        let parent = parent.to_string();
        crate::fleet::places::pick_matching(
            &store,
            &parent,
            &crate::fleet::FilesPlace {
                repo: Some(repo.to_string_lossy().into_owned()),
                use_worktree: true,
                ..Default::default()
            },
        )
        .unwrap();
        store.writer().flush().unwrap();
        store.reload_if_stale().unwrap();
        (parent, child.to_string())
    }

    /// The template reads the node's own title and Linear ticket from the
    /// store; a node with no ticket is refused when the template needs one.
    #[test]
    fn the_branch_template_takes_the_nodes_ticket_and_title() {
        let root = temp_fleet_root();
        let (repo, _origin) = repo_with_origin(&root);
        let store = FleetStore::open(root.join("fleet")).unwrap();
        let (_parent, child) = tree(&store, &repo);
        let template = "feat/{ticket_lower}-{title}";
        let err = branch_from_template(&store, &child, template).unwrap_err().to_string();
        assert!(err.contains("no ticket"), "{err}");
        store
            .enqueue(FleetMutation::UpdateTaskTicket { id: child.clone(), ticket: Some("TOD-142".into()) })
            .unwrap();
        store.writer().flush().unwrap();
        store.reload_if_stale().unwrap();
        assert_eq!(branch_from_template(&store, &child, template).unwrap(), "feat/tod-142-fix-login");
        assert_eq!(
            branch_from_template(&store, &child, crate::branch_name::DEFAULT_BRANCH_TEMPLATE).unwrap(),
            format!("task/{}", store.get_node(&child).unwrap().unwrap().slug)
        );
    }

    /// An inheriting node gets a worktree of its own on its own branch the
    /// first time it needs one; removing it refuses uncommitted work until
    /// it is committed, then pushes the branch and deletes the worktree.
    #[test]
    #[cfg(unix)]
    fn resume_activity_groups_a_failed_treehouse_lease_with_its_worktree_setup() {
        use crate::node_timeline::{KIND_RESUME, TimelineRepo};
        use std::os::unix::fs::PermissionsExt;

        let root = temp_fleet_root();
        let (repo, _origin) = repo_with_origin(&root);
        let program = root.join("treehouse");
        std::fs::write(&program, format!("#!/bin/sh\nprintf '%s\\n' '{POOL_FULL}' >&2\nexit 1\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::paths::set_data_root(root.join("data"));
        let paths = TodPaths::discover().unwrap();
        crate::paths::clear_data_root_override();
        let settings = TodSettings {
            treehouse_executable: Some(program),
            worktree_backend: WorktreeBackend::TreehouseRequired,
            fleet_storage_root: Some(root.join("data")),
            ..TodSettings::default()
        };
        let store = Arc::new(FleetStore::open(root.join("fleet")).unwrap());
        let (_parent, child) = tree(&store, &repo);
        let node = Uuid::parse_str(&child).unwrap();
        let clicked_at = crate::outline::uuid_blob::now_ms() - 7_000;
        let scope = crate::resume_activity::start(store.clone(), node, clicked_at);
        let load = || {
            store.writer().flush().unwrap();
            let rows = store.read(|conn| TimelineRepo::new(conn).list(node)).unwrap();
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0].kind, KIND_RESUME);
            rows.into_iter().next().unwrap()
        };
        let first = load();
        let err = make_location(&store, &paths, &settings, &child, &mut |_| {}).unwrap_err();
        assert!(format!("{err:#}").contains(POOL_FULL));
        crate::resume_activity::complete("Waiting", false);
        drop(scope);

        let entry = load();
        assert_eq!((entry.id, entry.at), (first.id, clicked_at));
        let detail = entry.resume_detail().unwrap();
        assert_eq!(detail.outcome.as_deref(), Some("Waiting"));
        assert!(detail.steps[0].elapsed_ms.unwrap() >= 7_000);
        let queue = detail.steps.iter().position(|s| s.label.contains("worktree lock")).unwrap();
        let lease = detail.steps.iter().position(|s| s.label.starts_with("treehouse get --lease")).unwrap();
        let reclaim = detail.steps.iter().position(|s| s.label.contains("pool full")).unwrap();
        assert!(queue < lease && lease < reclaim);
        assert!(!detail.steps[queue].failed);
        assert!(detail.steps[lease].failed && detail.steps[reclaim].failed);
        assert!(detail.steps.iter().all(|s| s.elapsed_ms.is_some()));

        // Work done later on the same worker cannot append to the old click.
        crate::resume_activity::begin("automatic retry").finish(false);
        assert_eq!(load(), entry);
    }

    #[test]
    fn a_node_gets_its_own_worktree_and_removing_it_pushes_first() {
        let root = temp_fleet_root();
        let (repo, origin) = repo_with_origin(&root);
        crate::paths::set_data_root(root.join("data"));
        let paths = TodPaths::discover().unwrap();
        let settings = TodSettings {
            worktree_backend: WorktreeBackend::GitOnly,
            fleet_storage_root: Some(root.join("data")),
            ..TodSettings::default()
        };
        let store = FleetStore::open(root.join("fleet")).unwrap();
        let (parent, child) = tree(&store, &repo);
        // Someone else pushes to main; this checkout has not fetched it.
        let other = root.join("other");
        git(&root, &["clone", "-q", &origin.to_string_lossy(), &other.to_string_lossy()]);
        git(&other, &["-c", "user.email=o@example.com", "-c", "user.name=o", "commit", "-q", "--allow-empty", "-m", "newer"]);
        git(&other, &["push", "-q", "origin", "main"]);
        let latest = git(&origin, &["rev-parse", "main"]);
        assert_ne!(git(&repo, &["rev-parse", "main"]), latest);

        let (dir, _) = make_location(&store, &paths, &settings, &child, &mut |_| {}).unwrap();
        assert!(dir.is_dir());
        let slug = store.get_node(&child).unwrap().unwrap().slug;
        let branch = format!("task/{slug}");
        assert_eq!(worktree::current_branch(&dir).as_deref(), Some(branch.as_str()));
        // The new branch starts from the latest of origin, not the stale main.
        assert_eq!(dir.git(&["rev-parse", "HEAD"]).unwrap(), latest);
        // Making it recorded where the branch was born, for the lost-work rule.
        let starts = store.read(|conn| crate::branch_starts::get(conn, &child, &branch)).unwrap();
        assert_eq!(starts.born.get(".").map(String::as_str), Some(latest.as_str()), "{starts:?}");
        let files = store.resolve_files_for_node(&child).unwrap().unwrap();
        assert_eq!(files.branch(), Some(branch.as_str()));
        assert_eq!(files.ready_directory(), Some(dir.clone()));
        // Making it again is the same one; the parent has none of its own.
        assert_eq!(make_location(&store, &paths, &settings, &child, &mut |_| {}).unwrap().0, dir);
        assert_eq!(store.resolve_files_for_node(&parent).unwrap().unwrap().directory(), FilesDirectory::NotMade);

        let affected = locations_affected_by(&store, &parent).unwrap();
        assert_eq!(affected.iter().map(|a| a.node_title.as_str()).collect::<Vec<_>>(), ["Fix login"]);
        // Deleting either node would leave the child's worktree behind.
        for node in [&parent, &child] {
            let below = locations_in_subtree(&store, node).unwrap();
            assert_eq!(below.iter().map(|a| a.node_title.as_str()).collect::<Vec<_>>(), ["Fix login"]);
        }

        std::fs::write(dir.host_path().unwrap().join("work.txt"), "done").unwrap();
        assert!(matches!(location_state(&store, &paths, &child).unwrap(), LocationState::Dirty(lines) if lines.len() == 1));
        assert!(remove_location(&store, &paths, &settings, &child, &mut |_| {}).is_err());
        let dir_path = dir.host_path().unwrap().to_path_buf();
        git(&dir_path, &["config", "user.email", "t@example.com"]);
        git(&dir_path, &["config", "user.name", "t"]);
        commit_location_changes(&store, &child).unwrap();
        assert_eq!(location_state(&store, &paths, &child).unwrap(), LocationState::Clean);

        remove_location(&store, &paths, &settings, &child, &mut |_| {}).unwrap();
        assert!(!dir_path.exists());
        assert!(node_location(&store, &child).unwrap().is_none());
        let pushed = git(&origin, &["log", "--format=%s", &branch]);
        assert!(pushed.starts_with("tod: save work"), "{pushed}");

        drop(store);
        crate::paths::clear_data_root_override();
        cleanup_fleet_root(&root);
    }

    /// Shepherd gap 68: a parked node's clean, pushed worktree gives its
    /// Treehouse lease back (and is "not made yet", not stale); a dirty or
    /// unpushed one keeps it; and a full pool names who holds it.
    #[test]
    fn a_parked_clean_pushed_worktree_gives_up_its_lease_and_a_full_pool_names_holders() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_fleet_root();
        let (repo, _origin) = repo_with_origin(&root);
        crate::paths::set_data_root(root.join("data"));
        let paths = TodPaths::discover().unwrap();
        // A fake Treehouse: every call is logged.
        let log = root.join("treehouse.log");
        let fake = root.join("treehouse");
        std::fs::write(&fake, format!("#!/bin/sh\necho \"$@\" >> {}\nexit 0\n", log.display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let settings = TodSettings {
            worktree_backend: WorktreeBackend::GitOnly,
            fleet_storage_root: Some(root.join("data")),
            treehouse_executable: Some(fake.clone()),
            ..TodSettings::default()
        };
        let store = FleetStore::open(root.join("fleet")).unwrap();
        let (_parent, child) = tree(&store, &repo);
        let (dir, _) = make_location(&store, &paths, &settings, &child, &mut |_| {}).unwrap();
        let dir_path = dir.host_path().unwrap().to_path_buf();
        git(&dir_path, &["config", "user.email", "t@example.com"]);
        git(&dir_path, &["config", "user.name", "t"]);
        // Say the worktree came from the pool.
        let mut location = node_location(&store, &child).unwrap().unwrap();
        location.worktree_lease_id = Some("lease-1".into());
        location.worktree_lease_holder = Some("tod-x".into());
        record(&store, &location).unwrap();

        // Just made: in use, so kept whatever its state.
        let kept = release_parked_worktree(&store, &paths, &settings, &child).unwrap();
        assert!(matches!(&kept, Release::Kept(why) if why.contains("minute(s) ago")), "{kept:?}");
        age_location(&store, &child);

        // Dirty: kept.
        std::fs::write(dir_path.join("work.txt"), "wip").unwrap();
        let kept = release_parked_worktree(&store, &paths, &settings, &child).unwrap();
        assert!(matches!(&kept, Release::Kept(why) if why.contains("uncommitted")), "{kept:?}");
        // Committed but not pushed: kept.
        git(&dir_path, &["add", "-A"]);
        git(&dir_path, &["commit", "-q", "-m", "work"]);
        let kept = release_parked_worktree(&store, &paths, &settings, &child).unwrap();
        assert!(matches!(&kept, Release::Kept(why) if why.contains("no remote has")), "{kept:?}");
        assert!(node_location(&store, &child).unwrap().is_some());
        assert!(!log.exists(), "nothing was returned");

        // The pool is full: the error names the holder.
        let err = name_pool_holders(
            &store,
            "someone-else",
            anyhow!("treehouse get --lease failed: all 2 worktrees are in use or dirty (max_trees = 2)"),
            &[],
        );
        let slug = store.get_node(&child).unwrap().unwrap().slug;
        let err = format!("{err:#}");
        assert!(err.contains(&slug) && err.contains("proposed") && err.contains("in use or dirty"), "{err}");

        // Pushed and clean: released, and not made yet (not stale, not an error).
        git(&dir_path, &["push", "-q", "origin", &format!("task/{slug}")]);
        assert_eq!(release_parked_worktree(&store, &paths, &settings, &child).unwrap(), Release::Released);
        assert!(std::fs::read_to_string(&log).unwrap().contains("return"));
        assert!(node_location(&store, &child).unwrap().is_none());
        assert_eq!(launch_cwd_if_made(&store, &child).unwrap(), None);
        assert!(stale_location_of(&store, &child).unwrap().is_none());

        drop(store);
        crate::paths::clear_data_root_override();
        cleanup_fleet_root(&root);
    }

    /// Pretends nothing has used `node`'s location for a day.
    fn age_location(store: &FleetStore, node: &str) {
        let conn = rusqlite::Connection::open(store.paths().db()).unwrap();
        conn.execute(
            "UPDATE node_files_locations SET used_at = ?1 WHERE node_id = ?2",
            rusqlite::params![crate::outline::uuid_blob::now_ms() - 24 * 3600 * 1000, crate::fleet::repos::node_id_blob(node).unwrap()],
        )
        .unwrap();
        drop(conn);
        store.reload_if_stale().unwrap();
    }

    /// A made, leased, idle, clean and pushed worktree for the node, with a
    /// fake Treehouse that logs what it is asked.
    struct Parked {
        root: std::path::PathBuf,
        repo: std::path::PathBuf,
        parent: String,
        store: FleetStore,
        paths: TodPaths,
        settings: TodSettings,
        node: String,
        log: std::path::PathBuf,
    }

    fn parked_worktree() -> Parked {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_fleet_root();
        let (repo, _origin) = repo_with_origin(&root);
        crate::paths::set_data_root(root.join("data"));
        let paths = TodPaths::discover().unwrap();
        let log = root.join("treehouse.log");
        let fake = root.join("treehouse");
        std::fs::write(&fake, format!("#!/bin/sh\necho \"$@\" >> {}\nexit 0\n", log.display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let settings = TodSettings {
            worktree_backend: WorktreeBackend::GitOnly,
            fleet_storage_root: Some(root.join("data")),
            treehouse_executable: Some(fake),
            ..TodSettings::default()
        };
        settings.save(&paths).unwrap();
        let store = FleetStore::open(root.join("fleet")).unwrap();
        let (parent, node) = tree(&store, &repo);
        let (dir, _) = make_location(&store, &paths, &settings, &node, &mut |_| {}).unwrap();
        let dir_path = dir.host_path().unwrap().to_path_buf();
        git(&dir_path, &["config", "user.email", "t@example.com"]);
        git(&dir_path, &["config", "user.name", "t"]);
        let mut location = node_location(&store, &node).unwrap().unwrap();
        location.worktree_lease_id = Some("lease-1".into());
        location.worktree_lease_holder = Some("tod-x".into());
        record(&store, &location).unwrap();
        let slug = store.get_node(&node).unwrap().unwrap().slug;
        git(&dir_path, &["push", "-q", "origin", &format!("task/{slug}")]);
        age_location(&store, &node);
        Parked { root, repo, parent, store, paths, settings, node, log }
    }

    fn set_state(store: &FleetStore, node: &str, state: &str) {
        let id = Uuid::parse_str(node).unwrap();
        store
            .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: id, capabilities: vec![Capability::Lifecycle] })
            .unwrap();
        store.enqueue_outline(OutlineMutation::SetLifecycle { node_id: id, state: state.into() }).unwrap();
        store.writer().flush().unwrap();
        store.reload_if_stale().unwrap();
    }

    /// A second node under the parked one's parent, which inherits its Files.
    fn another_node(p: &Parked) -> String {
        let list_id = p.store.list_outline_lists().unwrap()[0].id;
        let id = Uuid::new_v4();
        let parent = Uuid::parse_str(&p.parent).unwrap();
        p.store
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(id),
                list_id,
                parent_id: Some(parent),
                anchor_id: Some(parent),
                position: CreatePosition::Child,
                title: "Newcomer".into(),
            })
            .unwrap();
        p.store.writer().flush().unwrap();
        p.store.reload_if_stale().unwrap();
        id.to_string()
    }

    /// Makes Treehouse a pool of one: `get` fails with Treehouse's own "pool is
    /// full" message until a `return` has been logged, then adds a git worktree
    /// as the lease.
    fn full_pool_treehouse(p: &mut Parked) {
        use std::os::unix::fs::PermissionsExt;
        let freed = p.root.join("pool-freed");
        let fake = p.root.join("treehouse");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> {log}\ncase \"$1\" in\n  return) touch {freed};;\n  get)\n    if [ -f {freed} ]; then\n      d={root}/pool-wt-$$\n      git worktree add -q --detach \"$d\" >/dev/null 2>&1 || exit 1\n      printf '{{\"path\":\"%s\",\"lease_id\":\"lease-2\",\"lease_holder\":\"h\"}}' \"$d\"\n    else\n      echo 'all 1 worktrees are in use or dirty (max_trees = 1)' >&2\n      exit 1\n    fi;;\nesac\nexit 0\n",
            log = p.log.display(),
            freed = freed.display(),
            root = p.root.display()
        );
        std::fs::write(&fake, script).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.settings.worktree_backend = WorktreeBackend::TreehouseRequired;
        p.settings.save(&p.paths).unwrap();
    }

    /// Gap 169: a full pool never fails a node for the user. It gives back the
    /// longest-unused parked lease that is clean and pushed, on demand, and
    /// leases again.
    #[test]
    fn a_full_pool_releases_the_oldest_parked_clean_lease_on_demand() {
        let mut p = parked_worktree();
        set_state(&p.store, &p.node, "pr_draft");
        full_pool_treehouse(&mut p);
        let newcomer = another_node(&p);
        let (dir, _) = make_location(&p.store, &p.paths, &p.settings, &newcomer, &mut |_| {}).unwrap();
        assert!(dir.is_dir());
        assert!(node_location(&p.store, &p.node).unwrap().is_none(), "the parked node's lease went back");
        let location = node_location(&p.store, &newcomer).unwrap().unwrap();
        assert_eq!(location.lease_id(), Some("lease-2"));
        assert!(std::fs::read_to_string(&p.log).unwrap().contains("return"));
        done_with(p);
    }

    /// Gap 169: a full pool with nothing that can be given back waits (the
    /// error is a wait the autopilot retries, never the user's), and names
    /// who holds it and why each was kept. Dirty work and a node that is not
    /// parked keep their leases.
    #[test]
    fn a_full_pool_with_nothing_releasable_waits_instead_of_failing() {
        let mut p = parked_worktree();
        full_pool_treehouse(&mut p);
        let dir = node_location(&p.store, &p.node).unwrap().unwrap().directory().unwrap();
        let dir = dir.host_path().unwrap().to_path_buf();
        let newcomer = another_node(&p);

        // Not parked (still being worked on): kept.
        set_state(&p.store, &p.node, "active");
        let err = make_location(&p.store, &p.paths, &p.settings, &newcomer, &mut |_| {}).unwrap_err();
        assert!(worktree::is_lock_busy(&err), "{err:#}");
        assert!(node_location(&p.store, &p.node).unwrap().is_some());

        // Parked but dirty: kept, and the reason is named.
        set_state(&p.store, &p.node, "pr_draft");
        std::fs::write(dir.join("wip.txt"), "wip").unwrap();
        let err = make_location(&p.store, &p.paths, &p.settings, &newcomer, &mut |_| {}).unwrap_err();
        assert!(worktree::is_lock_busy(&err), "{err:#}");
        let text = format!("{err:#}");
        assert!(text.contains("uncommitted") && text.contains("in use or dirty"), "{text}");
        assert!(node_location(&p.store, &p.node).unwrap().is_some());
        assert!(!std::fs::read_to_string(&p.log).unwrap().contains("return"), "nothing was returned");
        assert!(node_location(&p.store, &newcomer).unwrap().is_none(), "nothing half-made");
        done_with(p);
    }

    /// Gap 169: a worktree shares its repository's local branches with every
    /// other checkout, so one branch holding a commit no remote has (another
    /// node's, or a stale one) must not keep every node's lease.
    #[test]
    fn another_branchs_unpushed_commit_does_not_keep_a_worktrees_lease() {
        let p = parked_worktree();
        // The shared repository's own main gets a commit nobody pushed.
        git(&p.repo, &["commit", "-q", "--allow-empty", "-m", "unpushed on another branch"]);
        let dir = node_location(&p.store, &p.node).unwrap().unwrap().directory().unwrap();
        assert!(!unpushed_commits(&dir).unwrap().is_empty(), "the every-branch view still sees it");
        assert_eq!(release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap(), Release::Released);
        done_with(p);
    }

    #[test]
    fn reading_and_releasing_a_parked_worktree_repair_submodule_status() {
        let p = parked_worktree();
        let (_, path, branch) = parked_dir(&p);
        let (_origin_fixture, child_origin, _) = unpushed_fixture();
        let url = child_origin.to_str().unwrap();
        git(&p.repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", url, "child"]);
        let main_child = p.repo.join("child");
        let pooled_child = path.join("child");
        git(&main_child, &["worktree", "add", "--detach", pooled_child.to_str().unwrap()]);
        git(&path, &["config", "-f", ".gitmodules", "submodule.child.path", "child"]);
        git(&path, &["config", "-f", ".gitmodules", "submodule.child.url", url]);
        git(&path, &["add", ".gitmodules"]);
        let head = git(&pooled_child, &["rev-parse", "HEAD"]);
        git(&path, &["update-index", "--add", "--cacheinfo", &format!("160000,{head},child")]);
        git(&path, &["commit", "-q", "-m", "add child"]);
        git(&path, &["push", "-q", "origin", &branch]);
        git(&main_child, &["config", "extensions.worktreeConfig", "true"]);

        let listed = read_made_files(&p.store, &p.node, |dir| {
            dir.join("child").git(&["ls-files", "--others", "--exclude-standard"])
        }).unwrap();
        assert_eq!(listed.as_deref(), Some(""));
        // Reproduce an as-yet unrepaired checkout for release's own check.
        git(&pooled_child, &["config", "--worktree", "--unset", "core.worktree"]);
        let edit = pooled_child.join("local.txt");
        std::fs::write(&edit, "work to keep").unwrap();
        assert_eq!(
            release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap(),
            Release::Kept("1 uncommitted change(s)".into()),
        );
        assert_eq!(std::fs::read_to_string(&edit).unwrap(), "work to keep");
        std::fs::remove_file(&edit).unwrap();
        assert_eq!(
            release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap(),
            Release::Released,
        );
        done_with(p);
    }

    fn parked_dir(p: &Parked) -> (Workdir, std::path::PathBuf, String) {
        let dir = node_location(&p.store, &p.node).unwrap().unwrap().directory().unwrap();
        let path = dir.host_path().unwrap().to_path_buf();
        let slug = p.store.get_node(&p.node).unwrap().unwrap().slug;
        (dir, path, format!("task/{slug}"))
    }

    fn rev(path: &Path, what: &str) -> String {
        let out = std::process::Command::new("git").arg("-C").arg(path).args(["rev-parse", what]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Gap 170: a tree Treehouse hands out detached (a re-lease) ends up on the
    /// node's own branch.
    #[test]
    fn a_re_leased_tree_ends_up_on_the_nodes_branch() {
        let mut p = parked_worktree();
        set_state(&p.store, &p.node, "pr_draft");
        full_pool_treehouse(&mut p);
        let newcomer = another_node(&p);
        let (dir, _) = make_location(&p.store, &p.paths, &p.settings, &newcomer, &mut |_| {}).unwrap();
        let slug = p.store.get_node(&newcomer).unwrap().unwrap().slug;
        assert_eq!(worktree::current_branch(&dir), Some(format!("task/{slug}")));
        done_with(p);
    }

    /// Gap 170: a push from a detached HEAD that is the branch's tip puts the
    /// checkout back on the branch and pushes it.
    #[test]
    fn a_push_from_a_detached_head_at_the_branch_tip_re_attaches_and_pushes() {
        let p = parked_worktree();
        let (dir, path, branch) = parked_dir(&p);
        git(&path, &["commit", "-q", "--allow-empty", "-m", "the work"]);
        git(&path, &["checkout", "-q", "--detach"]);
        assert_eq!(worktree::current_branch(&dir), None);
        assert_eq!(push_node_branch(&p.store, &p.node).unwrap(), Some(branch.clone()));
        assert_eq!(worktree::current_branch(&dir), Some(branch.clone()));
        assert_eq!(rev(&path, "HEAD"), rev(&path, &format!("origin/{branch}")), "the work reached the remote");
        done_with(p);
    }

    /// Gap 170: commits made while detached on top of the branch are kept: the
    /// branch moves forward to them.
    #[test]
    fn a_detached_head_ahead_of_the_branch_moves_it_forward() {
        let p = parked_worktree();
        let (dir, path, branch) = parked_dir(&p);
        git(&path, &["checkout", "-q", "--detach"]);
        git(&path, &["commit", "-q", "--allow-empty", "-m", "made while detached"]);
        let head = rev(&path, "HEAD");
        push_node_branch(&p.store, &p.node).unwrap();
        assert_eq!(worktree::current_branch(&dir), Some(branch.clone()));
        assert_eq!(rev(&path, &format!("origin/{branch}")), head);
        done_with(p);
    }

    /// Gap 170: a detached HEAD that is not the node's work (the tree went back
    /// to the pool: HEAD is on origin/main, ahead of the old tip) is a clear
    /// error, never a silent move of the branch.
    #[test]
    fn a_detached_head_on_another_branch_is_an_error_naming_why() {
        let p = parked_worktree();
        let (dir, path, branch) = parked_dir(&p);
        let tip = rev(&path, "HEAD");
        git(&path, &["checkout", "-q", "--detach"]);
        git(&path, &["commit", "-q", "--allow-empty", "-m", "main moved on"]);
        git(&path, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
        git(&path, &["fetch", "-q", "origin"]);
        git(&path, &["branch", "-f", &branch, &tip]);
        let err = push_node_branch(&p.store, &p.node).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("detached HEAD") && text.contains("origin/main") && text.contains("given back"), "{text}");
        assert_eq!(worktree::current_branch(&dir), None, "nothing was switched");
        assert_eq!(rev(&path, &branch), tip, "the branch did not move");
        done_with(p);
    }

    /// Gap 170: a tree Treehouse leases to a node is never also another node's:
    /// the stale record of the earlier lease is forgotten.
    #[test]
    fn a_leased_tree_another_node_still_records_is_taken_from_the_stale_record() {
        let p = parked_worktree();
        let newcomer = another_node(&p);
        let mut fresh = node_location(&p.store, &p.node).unwrap().unwrap();
        fresh.node_id = newcomer.clone();
        fresh.worktree_lease_id = Some("lease-2".into());
        forget_stale_rows_for_path(&p.store, &newcomer, &fresh).unwrap();
        assert!(node_location(&p.store, &p.node).unwrap().is_none(), "the stale record is gone");
        done_with(p);
    }

    /// Treehouse's own state file for the parked node's tree, saying `lease`.
    fn write_treehouse_state(path: &Path, lease: Option<&str>) {
        let pool = path.parent().unwrap().parent().unwrap();
        let entry = match lease {
            Some(id) => format!(r#"{{"name":"1","path":"{}","kind":"root","leased":true,"lease_id":"{id}","lease_holder":"h"}}"#, path.display()),
            None => format!(r#"{{"name":"1","path":"{}","kind":"root"}}"#, path.display()),
        };
        std::fs::write(pool.join("treehouse-state.json"), format!(r#"{{"worktrees":[{entry}]}}"#)).unwrap();
    }

    /// Gap 170: a launch on a recorded tree whose lease Treehouse no longer
    /// holds for the node forgets the row and leases again, never reusing it.
    #[test]
    fn a_launch_on_a_tree_whose_lease_went_back_to_the_pool_leases_again() {
        let p = parked_worktree();
        let (_, path, _) = parked_dir(&p);
        write_treehouse_state(&path, None);
        resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap();
        let location = node_location(&p.store, &p.node).unwrap().unwrap();
        assert_eq!(location.lease_id(), None, "the old lease-1 record is gone: the files were made again");
        done_with(p);
    }

    /// Gap 170: the same for a tree leased under another id; a lease still
    /// held is kept.
    #[test]
    fn a_launch_keeps_a_tree_whose_lease_is_still_held() {
        let p = parked_worktree();
        let (_, path, _) = parked_dir(&p);
        write_treehouse_state(&path, Some("lease-1"));
        resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap();
        assert_eq!(node_location(&p.store, &p.node).unwrap().unwrap().lease_id(), Some("lease-1"));
        write_treehouse_state(&path, Some("someone-else"));
        resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap();
        assert_eq!(node_location(&p.store, &p.node).unwrap().unwrap().lease_id(), None);
        done_with(p);
    }

    /// Treehouse's state for the tree, leased under `holder`.
    fn write_treehouse_state_for(path: &Path, lease: &str, holder: &str) {
        let pool = path.parent().unwrap().parent().unwrap();
        let entry = format!(
            r#"{{"name":"1","path":"{}","kind":"root","leased":true,"lease_id":"{lease}","lease_holder":"{holder}"}}"#,
            path.display()
        );
        std::fs::write(pool.join("treehouse-state.json"), format!(r#"{{"worktrees":[{entry}]}}"#)).unwrap();
    }

    /// Gap 180: a lease Treehouse still holds for the node, on its branch, with
    /// no row naming it (an earlier make failed after leasing), is used again.
    /// A second lease would come back detached (git lets one tree hold a
    /// branch) and every launch and push after it would fail.
    #[test]
    fn a_node_whose_row_was_lost_uses_the_tree_it_still_holds_instead_of_leasing_a_second() {
        let mut p = parked_worktree();
        full_pool_treehouse(&mut p);
        let (_, path, branch) = parked_dir(&p);
        let slug = p.store.get_node(&p.node).unwrap().unwrap().slug;
        write_treehouse_state_for(&path, "lease-1", &format!("tod-{slug}"));
        p.store.enqueue(FleetMutation::DeleteFilesLocation { node_id: p.node.clone() }).unwrap();
        p.store.writer().flush().unwrap();
        p.store.reload_if_stale().unwrap();
        assert!(node_location(&p.store, &p.node).unwrap().is_none());
        // `get` would answer "pool full": nothing may ask it.
        let (dir, _) = make_location(&p.store, &p.paths, &p.settings, &p.node, &mut |_| {}).unwrap();
        assert_eq!(dir.host_path().unwrap(), path.as_path(), "the held tree, not a second one");
        let location = node_location(&p.store, &p.node).unwrap().unwrap();
        assert_eq!(location.lease_id(), Some("lease-1"));
        assert_eq!(worktree::current_branch(&dir).as_deref(), Some(branch.as_str()));
        // The fake logs every call; no log at all means it was never run.
        assert!(!std::fs::read_to_string(&p.log).unwrap_or_default().contains("get"), "no second lease was asked for");
        done_with(p);
    }

    /// Gap 180: a node already recorded on a detached second lease, while
    /// another tree leased under the same holder has the branch, is healed by
    /// its next launch: the clean detached lease goes back, the other tree is
    /// used, and one lease is left. Dirty work in the detached one is never
    /// discarded: the launch fails naming both trees.
    #[test]
    fn a_launch_heals_a_node_recorded_on_a_detached_duplicate_lease() {
        let mut p = parked_worktree();
        full_pool_treehouse(&mut p);
        let (_, first, branch) = parked_dir(&p);
        let slug = p.store.get_node(&p.node).unwrap().unwrap().slug;
        let holder = format!("tod-{slug}");
        let pool = first.parent().unwrap().parent().unwrap().to_path_buf();
        let second = pool.join("2").join("wt");
        std::fs::create_dir_all(second.parent().unwrap()).unwrap();
        git(&p.repo, &["worktree", "add", "-q", "--detach", second.to_str().unwrap()]);
        let entry = |path: &Path, lease: &str| {
            format!(r#"{{"name":"x","path":"{}","kind":"root","leased":true,"lease_id":"{lease}","lease_holder":"{holder}"}}"#, path.display())
        };
        std::fs::write(
            pool.join("treehouse-state.json"),
            format!(r#"{{"worktrees":[{},{}]}}"#, entry(&first, "lease-1"), entry(&second, "lease-2")),
        )
        .unwrap();
        let mut location = node_location(&p.store, &p.node).unwrap().unwrap();
        location.worktree_path = Some(second.to_string_lossy().into_owned());
        location.worktree_lease_id = Some("lease-2".into());
        location.worktree_lease_holder = Some(holder.clone());
        record(&p.store, &location).unwrap();

        // Dirty work in the detached tree: refused, nothing discarded.
        std::fs::write(second.join("wip.txt"), "wip").unwrap();
        let err = resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap_err();
        assert!(format!("{err:#}").contains("holds two worktrees"), "{err:#}");
        assert!(second.join("wip.txt").exists());
        assert!(!std::fs::read_to_string(&p.log).unwrap_or_default().contains("return"));

        std::fs::remove_file(second.join("wip.txt")).unwrap();
        let (dir, _) = resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap();
        assert_eq!(dir.host_path().unwrap(), first.as_path());
        assert_eq!(worktree::current_branch(&dir).as_deref(), Some(branch.as_str()));
        let location = node_location(&p.store, &p.node).unwrap().unwrap();
        assert_eq!(location.lease_id(), Some("lease-1"), "one lease: the one on the branch");
        let log = std::fs::read_to_string(&p.log).unwrap();
        assert!(log.contains("return") && !log.contains("get"), "{log}");
        done_with(p);
    }

    /// Gap 180: when the branch is held by a tree that is not this node's, a
    /// fresh lease (detached) is given back and the make fails saying so,
    /// before anything reviews or pushes from it: never a second detached
    /// checkout recorded as the node's.
    #[test]
    fn a_lease_that_cannot_take_the_branch_is_given_back_and_the_make_fails() {
        let mut p = parked_worktree();
        full_pool_treehouse(&mut p);
        let (_, path, branch) = parked_dir(&p);
        write_treehouse_state_for(&path, "lease-x", "tod-someone-else");
        p.store.enqueue(FleetMutation::DeleteFilesLocation { node_id: p.node.clone() }).unwrap();
        p.store.writer().flush().unwrap();
        p.store.reload_if_stale().unwrap();
        // The pool has a free tree to hand out.
        std::fs::write(p.root.join("pool-freed"), "").unwrap();
        let err = make_location(&p.store, &p.paths, &p.settings, &p.node, &mut |_| {}).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("already has it checked out") && text.contains(&branch), "{text}");
        assert!(text.contains("given back to the pool"), "{text}");
        assert!(std::fs::read_to_string(&p.log).unwrap().contains("return"), "the lease went back");
        assert!(node_location(&p.store, &p.node).unwrap().is_none(), "no detached tree is recorded");
        done_with(p);
    }

    /// Gap 170: a push from a tree whose lease is lost pushes nothing and
    /// forgets the row, instead of touching a tree another node may hold.
    #[test]
    fn a_push_from_a_tree_whose_lease_is_lost_forgets_it() {
        let p = parked_worktree();
        let (_, path, _) = parked_dir(&p);
        write_treehouse_state(&path, None);
        assert_eq!(push_node_branch(&p.store, &p.node).unwrap(), None);
        assert!(node_location(&p.store, &p.node).unwrap().is_none());
        done_with(p);
    }

    /// Gap 171: the read paths never return a tree whose lease is lost: the row
    /// is forgotten under the lock, and nothing is read from the tree.
    #[test]
    fn the_read_paths_do_not_return_a_tree_whose_lease_is_lost() {
        let p = parked_worktree();
        let (_, path, _) = parked_dir(&p);
        write_treehouse_state(&path, Some("lease-1"));
        let read = read_made_files(&p.store, &p.node, |_| Ok(())).unwrap();
        assert!(read.is_some(), "a held lease is read");
        assert!(launch_cwd_if_made_checked(&p.store, &p.node).unwrap().is_some());
        write_treehouse_state(&path, Some("someone-else"));
        let mut ran = false;
        let read = read_made_files(&p.store, &p.node, |_| {
            ran = true;
            Ok(())
        })
        .unwrap();
        assert!(read.is_none() && !ran, "the closure never saw the other node's tree");
        assert!(node_location(&p.store, &p.node).unwrap().is_none(), "the row is forgotten");
        done_with(p);
        let p = parked_worktree();
        let (_, path, _) = parked_dir(&p);
        write_treehouse_state(&path, None);
        assert!(launch_cwd_if_made_checked(&p.store, &p.node).unwrap().is_none());
        done_with(p);
    }

    /// Gap 170: releasing a tree also forgets another row that names it.
    #[test]
    fn a_release_forgets_another_row_naming_the_same_tree() {
        let p = parked_worktree();
        let newcomer = another_node(&p);
        let mut other = node_location(&p.store, &p.node).unwrap().unwrap();
        other.node_id = newcomer.clone();
        other.worktree_lease_id = None;
        record(&p.store, &other).unwrap();
        assert_eq!(release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap(), Release::Released);
        assert!(node_location(&p.store, &newcomer).unwrap().is_none());
        done_with(p);
    }

    /// A short ref name must not stand for the branch: local `dev` is not
    /// `task/dev`.
    #[test]
    fn a_branch_named_dev_is_not_mistaken_for_the_nodes_task_dev() {
        let p = parked_worktree();
        let (_, path, _) = parked_dir(&p);
        git(&path, &["checkout", "-q", "-b", "task/dev"]);
        git(&path, &["checkout", "-q", "--detach"]);
        git(&path, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
        git(&path, &["branch", "dev", "HEAD"]);
        let dir = Workdir::Host(path.clone());
        let err = worktree::reattach_detached_head(&dir, "task/dev").unwrap_err();
        assert!(format!("{err:#}").contains("also on dev"), "{err:#}");
        done_with(p);
    }

    /// The pool-full text is matched as a string: pin Treehouse's exact message.
    #[test]
    fn the_treehouse_pool_full_message_is_recognised() {
        let err = anyhow!("treehouse get --lease failed: all 32 worktrees are in use or dirty (max_trees = 32)");
        assert!(format!("{err:#}").contains(POOL_FULL));
        assert!(!format!("{:#}", anyhow!("treehouse get --lease failed: not a git repository")).contains(POOL_FULL));
    }

    /// Gap 169: a lease whose node was deleted is given back on a full pool.
    #[test]
    fn a_full_pool_releases_an_orphan_lease() {
        let mut p = parked_worktree();
        full_pool_treehouse(&mut p);
        let newcomer = another_node(&p);
        let conn = rusqlite::Connection::open(p.store.paths().db()).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute("DELETE FROM nodes WHERE id = ?1", [crate::fleet::repos::node_id_blob(&p.node).unwrap()]).unwrap();
        drop(conn);
        p.store.reload_if_stale().unwrap();
        assert!(p.store.get_node(&p.node).unwrap().is_none());
        assert!(node_location(&p.store, &p.node).unwrap().is_some(), "the orphan row is still there");
        make_location(&p.store, &p.paths, &p.settings, &newcomer, &mut |_| {}).unwrap();
        assert!(node_location(&p.store, &p.node).unwrap().is_none(), "the orphan's lease went back");
        done_with(p);
    }

    /// Gap 169: a done node's lease is given back at once, clean and pushed
    /// being the only conditions; any other state waits out the idle period.
    #[test]
    fn a_done_nodes_lease_is_released_without_the_idle_wait() {
        let p = parked_worktree();
        set_state(&p.store, &p.node, "done");
        resolve_launch_cwd(&p.store, &p.node).unwrap();
        let kept = release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap();
        assert!(matches!(&kept, Release::Kept(why) if why.contains("minute(s) ago")), "{kept:?}");
        assert_eq!(release_done_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap(), Release::Released);
        done_with(p);
    }

    fn done_with(p: Parked) {
        let Parked { root, store, .. } = p;
        drop(store);
        crate::paths::clear_data_root_override();
        cleanup_fleet_root(&root);
    }

    /// Runs `f` on another thread and says whether it finished within `wait`.
    fn finishes_within<T: Send + 'static>(
        wait: Duration,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> (bool, std::thread::JoinHandle<T>) {
        let (done, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let out = f();
            done.send(()).ok();
            out
        });
        (rx.recv_timeout(wait).is_ok(), handle)
    }

    /// Shepherd gap 68 review, point 2: a release and a launch cannot
    /// interleave. A launch on a made worktree and a release both hold the
    /// node's lock; and a release re-reads the location's use under it, so a
    /// launch that came in while the release waited keeps the lease.
    #[test]
    fn a_launch_and_a_release_of_the_same_worktree_do_not_interleave() {
        let p = parked_worktree();
        let (store, paths, settings, node) = (Arc::new(p.store), p.paths.clone(), p.settings.clone(), p.node.clone());
        // A release that waited for the lock sees the use made meanwhile.
        let lock = node_lock(&node);
        let held = lock.lock().unwrap();
        let (rel_store, rel_node, rel_paths, rel_settings) = (store.clone(), node.clone(), paths.clone(), settings.clone());
        let (done, release) = finishes_within(Duration::from_millis(400), move || {
            release_parked_worktree(&rel_store, &rel_paths, &rel_settings, &rel_node)
        });
        assert!(!done, "a release did not wait for the node's lock");
        // And a launch waits for a release in progress.
        let (launch_store, launch_node) = (store.clone(), node.clone());
        let (done, launch) =
            finishes_within(Duration::from_millis(400), move || resolve_launch_cwd(&launch_store, &launch_node));
        assert!(!done, "the launch of a made worktree did not wait for the node's lock");
        drop(held);
        launch.join().unwrap().unwrap();
        let kept = release.join().unwrap().unwrap();
        // Whichever got the lock first, the lease is not returned from under the launch.
        match &kept {
            Release::Kept(why) => assert!(why.contains("minute(s) ago"), "{kept:?}"),
            Release::Released => {
                // The release won the lock: the launch then found the location not made and made it again.
                assert!(launch_cwd_if_made(&store, &node).unwrap().is_some(), "the launch's directory is gone");
            }
        }
        drop(store);
        crate::paths::clear_data_root_override();
        cleanup_fleet_root(&p.root);
    }

    /// Point 3: whatever resolves the directory (an editor, a terminal, a
    /// handoff, a shell all do, through `resolve_launch_cwd`) keeps a release
    /// off it for [`RELEASE_IDLE_MS`]; unused for longer, it is given back.
    #[test]
    fn a_worktree_opened_lately_is_kept_and_an_idle_one_is_released() {
        let p = parked_worktree();
        // Idle and clean and pushed: would be released. Open it first.
        resolve_launch_cwd(&p.store, &p.node).unwrap();
        let kept = release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap();
        assert!(matches!(&kept, Release::Kept(why) if why.contains("minute(s) ago")), "{kept:?}");
        // Idle again: given back.
        age_location(&p.store, &p.node);
        assert_eq!(release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap(), Release::Released);
        assert!(std::fs::read_to_string(&p.log).unwrap().contains("return"));
        // A launch makes it again, and that counts as a use.
        resolve_launch_cwd(&p.store, &p.node).unwrap();
        let kept = release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap();
        assert!(matches!(&kept, Release::Kept(_)), "{kept:?}");
        done_with(p);
    }

    /// Deletes the worktree's registration folder under the repository, as a
    /// prune from a side that cannot see the folder does (gap 188).
    fn lose_registration(p: &Parked) -> (std::path::PathBuf, std::path::PathBuf) {
        let (_, path, _) = parked_dir(p);
        let gitfile = std::fs::read_to_string(path.join(".git")).unwrap();
        let admin = std::path::PathBuf::from(gitfile.trim().trim_start_matches("gitdir: "));
        assert!(admin.is_dir());
        std::fs::remove_dir_all(&admin).unwrap();
        assert!(!git_ok(&path, &["status"]), "git still reads the tree");
        (path, admin)
    }

    fn git_ok(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success()
    }

    /// Gap 188: a worktree whose administrative folder is gone is detected and
    /// registered again with its files (uncommitted ones too) untouched, by a
    /// launch, which is what Check now and Reset environment go through.
    #[test]
    fn a_launch_mends_a_worktree_whose_registration_was_deleted() {
        let p = parked_worktree();
        let (path, admin) = lose_registration(&p);
        std::fs::write(path.join("uncommitted.txt"), "mine").unwrap();
        let before = worktree::worktree_health(&Workdir::host(path.clone())).unwrap();
        assert!(matches!(before, worktree::WorktreeHealth::Dangling { .. }), "{before:?}");

        let (dir, _) = resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap();
        assert_eq!(dir.host_path().unwrap(), path);
        assert!(admin.join("gitdir").is_file(), "the registration was not made again");
        assert_eq!(std::fs::read_to_string(path.join("uncommitted.txt")).unwrap(), "mine");
        let (_, _, branch) = parked_dir(&p);
        assert_eq!(worktree::current_branch(&dir), Some(branch));
        assert!(git_ok(&path, &["status"]));
        let status = dir.git(&["status", "--porcelain"]).unwrap();
        assert_eq!(status.trim(), "?? uncommitted.txt", "the index was not rebuilt from the branch: {status}");
        // The node keeps its lease and its row.
        assert!(node_location(&p.store, &p.node).unwrap().unwrap().lease_id().is_some());
        done_with(p);
    }

    /// Gap 188: the other paths that touch a made worktree meet the same
    /// broken tree: the state read for a release or a removal, a push, the
    /// check's read.
    #[test]
    fn every_path_that_touches_a_made_worktree_mends_a_lost_registration() {
        let p = parked_worktree();
        lose_registration(&p);
        assert_eq!(location_state(&p.store, &p.paths, &p.node).unwrap(), LocationState::Clean);
        let (path, _) = lose_registration(&p);
        assert!(read_made_files(&p.store, &p.node, |dir| dir.git(&["rev-parse", "HEAD"])).unwrap().is_some());
        assert!(git_ok(&path, &["status"]));
        lose_registration(&p);
        assert!(push_node_branch(&p.store, &p.node).unwrap().is_some());
        lose_registration(&p);
        assert_eq!(release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap(), Release::Released);
        done_with(p);
    }

    /// Gap 188: what cannot be mended is an error naming why, with the files
    /// left where they are, and asking again is not worth it.
    #[test]
    fn a_lost_registration_whose_branch_is_gone_is_an_error_and_deletes_nothing() {
        let p = parked_worktree();
        let (path, _) = lose_registration(&p);
        let (_, _, branch) = parked_dir(&p);
        git(&p.repo, &["branch", "-D", &branch]);
        let err = format!("{:#}", resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap_err());
        assert!(err.contains("could not be mended") && err.contains(&branch), "{err}");
        assert!(path.join(".git").is_file());
        assert!(!is_transient_push_error(&err), "{err}");
        done_with(p);
    }

    /// Gap 188: a HEAD on a branch that is gone is made again from origin's.
    #[test]
    fn a_head_on_a_deleted_branch_is_revived_from_origin() {
        let p = parked_worktree();
        let (dir, path, branch) = parked_dir(&p);
        std::fs::write(path.join("keep.txt"), "x").unwrap();
        // Git refuses to delete a checked-out branch: move HEAD to an unborn one.
        git(&path, &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")]);
        git(&p.repo, &["update-ref", "-d", &format!("refs/heads/{branch}")]);
        assert!(!git_ok(&path, &["rev-parse", "--verify", "-q", "HEAD"]));
        let health = worktree::worktree_health(&dir).unwrap();
        assert!(matches!(health, worktree::WorktreeHealth::HeadUnresolvable { .. }), "{health:?}");
        resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap();
        assert!(git_ok(&path, &["rev-parse", "--verify", "-q", "HEAD"]));
        assert!(path.join("keep.txt").is_file());
        done_with(p);
    }

    /// Gap 188: a slot Treehouse leased to someone else, whose registration is
    /// gone, is never mended onto this node's branch: the row is forgotten.
    #[test]
    fn a_dangling_slot_leased_to_another_holder_is_not_mended_onto_this_nodes_branch() {
        let p = parked_worktree();
        let (path, admin) = lose_registration(&p);
        write_treehouse_state_for(&path, "other-lease", "someone-else");
        // Making the files again may fail in this fixture (a git-only worktree
        // is made at the same folder); what matters is what became of the slot.
        let _ = resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {});
        assert!(!admin.exists(), "the registration was made again on a tree another node holds");
        let location = node_location(&p.store, &p.node).unwrap();
        assert!(location.is_none_or(|l| l.lease_id() != Some("lease-1")), "the lost lease's row was kept");
        // The state read for a release or removal leaves it alone too.
        let p2 = parked_worktree();
        let (path2, admin2) = lose_registration(&p2);
        write_treehouse_state_for(&path2, "other-lease", "someone-else");
        let _ = location_state(&p2.store, &p2.paths, &p2.node);
        assert!(!admin2.exists());
        done_with(p2);
        done_with(p);
    }

    /// What the pool repair leaves a held slot in (gap 199): the node's branch
    /// has a commit of its own, and the tree is detached at its parent (origin's
    /// head) with the index rebuilt there and every file as it was.
    fn detach_at_parent_keeping_files(path: &Path) -> String {
        git(path, &["config", "user.email", "t@example.com"]);
        git(path, &["config", "user.name", "t"]);
        std::fs::write(path.join("work.txt"), "committed on the branch").unwrap();
        std::fs::write(path.join("work2.txt"), "also committed").unwrap();
        git(path, &["add", "work.txt", "work2.txt"]);
        git(path, &["commit", "-q", "-m", "the node's work"]);
        let parent = git(path, &["rev-parse", "HEAD~1"]);
        git(path, &["update-ref", "--no-deref", "HEAD", &parent]);
        git(path, &["reset", "-q"]);
        parent
    }

    /// Gap 199 (ENG-3707, ENG-2924): a held worktree left on a detached HEAD at
    /// origin's head, its files the branch's plus uncommitted work, is put back
    /// on its branch by the launch (so by Check now and Reset environment too)
    /// with every file as it was, and a copy of the work is kept.
    #[test]
    fn a_launch_puts_a_detached_worktree_with_uncommitted_work_back_on_its_branch() {
        let p = parked_worktree();
        let (_, path, branch) = parked_dir(&p);
        let parent = detach_at_parent_keeping_files(&path);
        std::fs::write(path.join("uncommitted.txt"), "mine").unwrap();
        std::fs::write(path.join("work2.txt"), "edited by the node").unwrap();
        assert_eq!(worktree::current_branch(&Workdir::host(path.clone())), None);

        let (dir, _) = resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap();
        assert_eq!(worktree::current_branch(&dir), Some(branch.clone()));
        assert_eq!(std::fs::read_to_string(path.join("uncommitted.txt")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(path.join("work2.txt")).unwrap(), "edited by the node");
        let status = dir.git(&["status", "--porcelain"]).unwrap();
        let mut lines: Vec<&str> = status.lines().map(str::trim).collect();
        lines.sort();
        assert_eq!(lines, vec!["?? uncommitted.txt", "M work2.txt"], "only the true changes remain: {status}");
        let refs = git(&path, &["for-each-ref", "--format=%(refname)", "refs/tod/rescue"]);
        assert!(refs.contains(&branch), "no copy of the work was kept: {refs:?}");
        let rescue = refs.lines().next().unwrap();
        assert_eq!(git(&path, &["show", &format!("{rescue}:uncommitted.txt")]), "mine");
        assert_eq!(git(&path, &["rev-parse", &format!("{rescue}^")]), parent);
        // The mend is on the node's Activity.
        let notes = p.store.read(|c| crate::node_timeline::TimelineRepo::new(c).list(p.node.parse().unwrap())).unwrap();
        assert!(
            notes.iter().any(|n| n.detail.contains("uncommitted file(s)") && n.detail.contains("refs/tod/rescue")),
            "{:?}",
            notes.iter().map(|n| &n.detail).collect::<Vec<_>>()
        );
        done_with(p);
    }

    /// Gap 199: work made on the detached commit itself that does not apply on
    /// the branch is never carried by force: nothing changes, the error names
    /// the files and the choices, and a copy is kept.
    #[test]
    fn a_detached_worktree_whose_work_does_not_apply_on_the_branch_is_an_error_naming_its_files() {
        let p = parked_worktree();
        let (_, path, branch) = parked_dir(&p);
        std::fs::write(path.join("shared.txt"), "base").unwrap();
        git(&path, &["config", "user.email", "t@example.com"]);
        git(&path, &["config", "user.name", "t"]);
        git(&path, &["add", "shared.txt"]);
        git(&path, &["commit", "-q", "-m", "base"]);
        let base = git(&path, &["rev-parse", "HEAD"]);
        std::fs::write(path.join("shared.txt"), "branch version").unwrap();
        git(&path, &["commit", "-q", "-am", "the branch's"]);
        git(&path, &["update-ref", "--no-deref", "HEAD", &base]);
        git(&path, &["reset", "-q", "--hard"]);
        std::fs::write(path.join("shared.txt"), "edited on the detached commit").unwrap();

        let err = format!("{:#}", resolve_launch_cwd_with(&p.store, &p.node, &mut |_| {}).unwrap_err());
        assert!(err.contains("shared.txt") && err.contains("refs/tod/rescue") && err.contains("Commit") && err.contains("Discard") && err.contains("Shell"), "{err}");
        assert!(err.contains(&branch), "{err}");
        assert_eq!(std::fs::read_to_string(path.join("shared.txt")).unwrap(), "edited on the detached commit");
        assert_eq!(worktree::current_branch(&Workdir::host(path.clone())), None);
        done_with(p);
    }

    /// Gap 199: a worktree with uncommitted work is never released to the pool,
    /// on a branch or detached.
    #[test]
    fn a_detached_worktree_with_uncommitted_work_is_never_released() {
        let p = parked_worktree();
        let (_, path, _) = parked_dir(&p);
        detach_at_parent_keeping_files(&path);
        std::fs::write(path.join("uncommitted.txt"), "mine").unwrap();
        age_location(&p.store, &p.node);
        let kept = release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap();
        assert!(matches!(&kept, Release::Kept(why) if why.contains("uncommitted")), "{kept:?}");
        assert_eq!(std::fs::read_to_string(path.join("uncommitted.txt")).unwrap(), "mine");
        assert!(node_location(&p.store, &p.node).unwrap().is_some());
        done_with(p);
    }

    #[test]
    fn a_slot_folder_that_exists_is_named_from_gits_refusal() {
        assert_eq!(
            worktree::existing_slot_path_for_test("fatal: '/home/vscode/worktrees/p/43/workspace' already exists"),
            Some("/home/vscode/worktrees/p/43/workspace".to_string())
        );
    }

    /// The pushed head of a node whose worktree is not made is read from the
    /// remote, with nothing made; a made one says nothing.
    #[test]
    fn the_pushed_head_of_an_unmade_worktree_is_read_without_making_it() {
        let p = parked_worktree();
        assert_eq!(unmade_branch_head(&p.store, &p.node).unwrap(), None, "made: not asked");
        assert_eq!(release_parked_worktree(&p.store, &p.paths, &p.settings, &p.node).unwrap(), Release::Released);
        let head = unmade_branch_head(&p.store, &p.node).unwrap().expect("the branch is on origin");
        assert_eq!(head.len(), 40, "{head}");
        assert_eq!(launch_cwd_if_made(&p.store, &p.node).unwrap(), None, "reading the head made nothing");
        done_with(p);
    }
}
