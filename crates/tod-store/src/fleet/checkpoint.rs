//! Checkpoints: a node's uncommitted work, kept on the remote under a hidden
//! ref so a sandbox that expires while the node waits loses nothing.
//!
//! A checkpoint is a commit built from a temporary index (the node's branch,
//! its index, and its working tree are never touched) whose parent is the
//! checkout's `HEAD`, so it also carries any commits not pushed yet. It is
//! pushed, forced, to `refs/tod/checkpoints/<node>/<repo>`: not a branch or a
//! tag, so it shows in no pull request, branch list, or default clone.
//! Anything `.gitignore` covers (the agent scratchpad, build output) is never
//! included.
//!
//! A checkpoint refuses what does not belong on a remote: a file over
//! [`Limits::file_bytes`], a binary (an archive, an image, a build artifact)
//! over [`Limits::binary_bytes`], or more than [`Limits::total_bytes`] in all.
//! It fails naming them, and nothing is pushed.
//!
//! [`restore_repo`] puts one back as uncommitted changes when the node's
//! checkout is made again; [`delete_ref`] and [`remote_refs`] are the cleanup.
//! The node-level entry points (which checkout, locking, submodules) are in
//! [`crate::fleet::provision`].

use crate::fleet::workdir::Workdir;
use anyhow::{Context, Result, bail};
use std::process::Output;

/// Where every checkpoint lives.
pub const REF_ROOT: &str = "refs/tod/checkpoints";

const MIB: u64 = 1024 * 1024;

/// What a checkpoint may carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Any one file.
    pub file_bytes: u64,
    /// Any one binary file (git's own test: a NUL byte in it).
    pub binary_bytes: u64,
    /// Every changed file together.
    pub total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { file_bytes: 5 * MIB, binary_bytes: MIB, total_bytes: 50 * MIB }
    }
}

/// What [`save_repo`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Saved {
    /// Nothing uncommitted: there is nothing to keep.
    Clean,
    /// Nothing uncommitted, and the checkpoint this checkout pushed or
    /// restored was deleted: its work has since been committed (or thrown
    /// away) here, so restoring it later would only bring back old edits.
    Retired,
    /// The same work as the checkpoint already pushed.
    Unchanged,
    /// Pushed.
    Pushed { commit: String, files: usize },
}

/// What [`restore_repo`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restored {
    /// No checkpoint on the remote, or it changes nothing here.
    Nothing,
    /// Its changes are in the working tree, uncommitted.
    Applied { files: usize },
}

/// The ref a node's checkpoint of the repository at `rel` (its path from the
/// node's checkout; empty for the checkout itself) is stored at. A ref cannot
/// also be a folder, so the checkout's own is `…/<node>/root` and a
/// submodule's `…/<node>/sub/<path>`.
pub fn ref_name(node_id: &str, rel: &str) -> String {
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        return format!("{REF_ROOT}/{node_id}/root");
    }
    let safe: String = rel
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/') { c } else { '_' })
        .collect();
    format!("{REF_ROOT}/{node_id}/sub/{safe}")
}

/// `refs/tod/checkpoints/<node>/`: every ref the node has.
pub fn node_prefix(node_id: &str) -> String {
    format!("{REF_ROOT}/{node_id}/")
}

/// The node a checkpoint ref belongs to.
pub fn node_of_ref(reference: &str) -> Option<&str> {
    reference.strip_prefix(REF_ROOT)?.strip_prefix('/')?.split('/').next().filter(|n| !n.is_empty())
}

const IDENTITY: [&str; 4] = ["-c", "user.name=tod", "-c", "user.email=tod@localhost"];

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// `git args…` with the temporary index `index` instead of the repository's.
fn git_with_index(repo: &Workdir, index: &str, args: &[&str]) -> Result<String> {
    let mut all = vec![
        "-c",
        r#"GIT_INDEX_FILE="$0" exec git -c safe.directory='*' "$@""#,
        index,
    ];
    all.extend_from_slice(args);
    let output = repo.output("sh", &all).with_context(|| format!("run git in {repo}"))?;
    if !output.status.success() {
        bail!(
            "git {} failed in {repo}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(text(&output))
}

/// Paths `git status` reports as changed (staged, unstaged, or untracked and
/// not ignored). Submodules are their own repositories and are left out.
fn changed_paths(repo: &Workdir) -> Result<Vec<String>> {
    let out = repo
        .git_output(&["status", "--porcelain=v1", "-z", "-uall", "--ignore-submodules=all"])
        .with_context(|| format!("run git status in {repo}"))?;
    if !out.status.success() {
        bail!("git status failed in {repo}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut paths = Vec::new();
    let mut fields = out.stdout.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let Some(entry) = fields.next() {
        let entry = String::from_utf8_lossy(entry);
        let Some((status, path)) = entry.split_at_checked(3) else { continue };
        paths.push(path.to_string());
        // A rename or copy is followed by the path it came from.
        if status.starts_with('R') || status.starts_with('C') || status[1..].starts_with('R') {
            fields.next();
        }
    }
    Ok(paths)
}

/// The size of each of `paths` that exists as a file (a deleted one has none).
fn file_sizes(repo: &Workdir, paths: &[String]) -> Result<Vec<(String, u64)>> {
    let mut sizes = Vec::new();
    for chunk in paths.chunks(200) {
        let mut args = vec!["-c", "--"];
        args.extend(chunk.iter().map(String::as_str));
        // A missing path or a folder makes `wc` exit non-zero but still
        // reports the rest, so its status is not the answer.
        let out = repo.output("wc", &args).with_context(|| format!("measure files in {repo}"))?;
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let line = line.trim_start();
            let Some((size, name)) = line.split_once(' ') else { continue };
            let Ok(size) = size.parse::<u64>() else { continue };
            let name = name.trim_start();
            if let Some(path) = chunk.iter().find(|p| p.as_str() == name) {
                sizes.push((path.clone(), size));
            }
        }
    }
    Ok(sizes)
}

/// Whether `path` is binary: a NUL byte in its first 8000 bytes, which is
/// git's own test. (`grep -I` is not used: busybox's, as on Alpine
/// sandboxes, treats such a file as text.)
fn is_binary(repo: &Workdir, path: &str) -> Result<bool> {
    const SCRIPT: &str = r#"f="./$0"; a=$(head -c 8000 "$f" | wc -c); b=$(head -c 8000 "$f" | tr -d '\000' | wc -c); [ "$a" != "$b" ]"#;
    let out = repo
        .output("sh", &["-c", SCRIPT, path])
        .with_context(|| format!("look at {path} in {repo}"))?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!(
            "could not tell whether {path} is binary in {repo}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / MIB as f64)
}

/// Refuse a change set that is too large or carries binaries, naming what
/// to remove. Called before anything is staged, so nothing big is hashed.
fn gate(repo: &Workdir, paths: &[String], limits: &Limits) -> Result<()> {
    let sizes = file_sizes(repo, paths)?;
    let total: u64 = sizes.iter().map(|(_, s)| s).sum();
    let mut refused: Vec<String> = Vec::new();
    for (path, size) in &sizes {
        if *size > limits.file_bytes {
            refused.push(format!("{path} ({}, over {} for any one file)", mib(*size), mib(limits.file_bytes)));
        } else if *size > limits.binary_bytes && is_binary(repo, path)? {
            refused.push(format!("{path} (binary, {}, over {} for a binary)", mib(*size), mib(limits.binary_bytes)));
        }
    }
    if !refused.is_empty() {
        bail!(
            "not checkpointed, {}: {}. Delete them, move them out of the checkout, or add them to .gitignore",
            repo,
            refused.join("; ")
        );
    }
    if total > limits.total_bytes {
        bail!(
            "not checkpointed, {repo}: the uncommitted files add up to {}, over {}. Commit, delete, or \
             ignore what is not needed",
            mib(total),
            mib(limits.total_bytes)
        );
    }
    Ok(())
}

fn has_origin(repo: &Workdir) -> Result<()> {
    if !repo.git(&["remote"])?.lines().any(|r| r.trim() == "origin") {
        bail!("{repo} has no origin remote to keep a checkpoint on");
    }
    Ok(())
}

/// Checkpoint the uncommitted work in `repo` to `reference` on `origin`.
pub fn save_repo(repo: &Workdir, reference: &str, limits: &Limits) -> Result<Saved> {
    let head = repo
        .git(&["rev-parse", "-q", "--verify", "HEAD"])
        .with_context(|| format!("{repo} has no commit yet to checkpoint on"))?;
    let paths = changed_paths(repo)?;
    if paths.is_empty() {
        return retire_own(repo, reference);
    }
    gate(repo, &paths, limits)?;
    has_origin(repo)?;

    let git_dir = repo.git(&["rev-parse", "--absolute-git-dir"])?;
    // Its own file: the app and the node's supervisor may checkpoint the
    // same checkout at once.
    let index = format!("{}/tod-checkpoint-{}.index", git_dir.trim_end_matches('/'), uuid::Uuid::new_v4().simple());
    let result = build_commit(repo, &index, &head, reference);
    // Never left behind, whatever happened.
    let _ = repo.output("rm", &["-f", &index]);
    let (commit, files) = match result? {
        Built::Nothing => return retire_own(repo, reference),
        Built::Same => return Ok(Saved::Unchanged),
        Built::Commit { commit, files } => (commit, files),
    };
    repo.git(&["push", "--quiet", "--force", "origin", &format!("{commit}:{reference}")])
        .with_context(|| format!("push the checkpoint {reference}"))?;
    // Only after it is on the remote, so "unchanged" never means unpushed.
    repo.git(&["update-ref", reference, &commit])?;
    Ok(Saved::Pushed { commit, files })
}

/// `repo` has nothing uncommitted. The local copy of `reference` exists only
/// where this checkout pushed the checkpoint or restored it, so the work it
/// holds was here and is not any more: the checkpoint is deleted, on origin
/// and locally. A checkpoint this checkout never had (a restore that did not
/// apply, in a sandbox made since) is left alone, and so is one origin holds
/// at another commit (pushed from elsewhere since).
fn retire_own(repo: &Workdir, reference: &str) -> Result<Saved> {
    let Ok(local) = repo.git(&["rev-parse", "-q", "--verify", reference]) else {
        return Ok(Saved::Clean);
    };
    match remote_ref(repo, reference)? {
        Some(remote) if remote == local => {
            delete_ref(repo, reference)?;
            Ok(Saved::Retired)
        }
        Some(_) => Ok(Saved::Clean),
        None => {
            repo.git(&["update-ref", "-d", reference])?;
            Ok(Saved::Clean)
        }
    }
}

/// How many times staging is tried when files keep vanishing under it.
const VANISH_ATTEMPTS: u32 = 3;
const VANISH_PAUSE: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether the staging failed because a file it had listed was gone (or
/// changed size) by the time it was read: an agent was creating and deleting
/// files while the checkpoint ran. `add -A` prints `unable to stat '<p>': No
/// such file or directory`, `open("<p>"): No such file or directory`, `short
/// read while indexing <p>`, or `pathspec '<p>' did not match any files`.
fn is_vanished(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}");
    msg.contains("No such file or directory")
        || msg.contains("short read while indexing")
        || msg.contains("did not match any files")
}

/// `add -A` in `repo`'s own index, retried while files vanish under it. The
/// one place a staging that is not the checkpoint's (a commit before a
/// location is removed) takes the same retry.
///
/// First puts any submodule left behind the commit HEAD records for it onto that
/// commit ([`super::provision::sync_submodules_to_recorded`]): `add -A` would
/// otherwise stage the stale pointer and silently revert a bump origin's merge
/// brought in (shepherd gap 155). A submodule ahead of the record is left alone.
pub(crate) fn stage_all(repo: &Workdir) -> Result<()> {
    super::provision::sync_submodules_to_recorded(repo)?;
    retry_vanished(VANISH_ATTEMPTS, VANISH_PAUSE, || repo.git(&["add", "-A"]).map(|_| ()))
}

/// Run `build`, again (after `pause`) while it fails because files vanished,
/// up to `attempts` times in all. Any other error is returned at once, and
/// a vanish that persists is returned saying so.
fn retry_vanished<T>(
    attempts: u32,
    pause: std::time::Duration,
    mut build: impl FnMut() -> Result<T>,
) -> Result<T> {
    let mut tried = 0;
    loop {
        tried += 1;
        match build() {
            Err(err) if is_vanished(&err) => {
                if tried >= attempts {
                    return Err(err.context(format!(
                        "files kept changing under the checkpoint ({tried} attempts); it is tried again next period"
                    )));
                }
                std::thread::sleep(pause);
            }
            other => return other,
        }
    }
}

enum Built {
    /// The tree is `HEAD`'s.
    Nothing,
    /// The tree is the last pushed checkpoint's.
    Same,
    Commit { commit: String, files: usize },
}

fn build_commit(repo: &Workdir, index: &str, head: &str, reference: &str) -> Result<Built> {
    let _ = repo.output("rm", &["-f", index]);
    git_with_index(repo, index, &["read-tree", head])?;
    retry_vanished(VANISH_ATTEMPTS, VANISH_PAUSE, || git_with_index(repo, index, &["add", "-A"]))?;
    // A submodule's recorded commit is not work worth keeping (it moves with
    // the submodule, which has a checkpoint of its own).
    let staged = git_with_index(repo, index, &["diff", "--cached", "--raw", "--no-renames", head])?;
    for line in staged.lines() {
        let Some((meta, path)) = line.split_once('\t') else { continue };
        let mut modes = meta.trim_start_matches(':').split(' ');
        if modes.next() == Some("160000") || modes.next() == Some("160000") {
            git_with_index(repo, index, &["reset", "-q", head, "--", path])?;
        }
    }
    let tree = git_with_index(repo, index, &["write-tree"])?;
    let head_tree = repo.git(&["rev-parse", &format!("{head}^{{tree}}")])?;
    if tree == head_tree {
        return Ok(Built::Nothing);
    }
    let last = repo.git(&["rev-parse", "-q", "--verify", &format!("{reference}^{{tree}}")]);
    if last.is_ok_and(|t| t == tree) {
        return Ok(Built::Same);
    }
    let files = git_with_index(repo, index, &["diff", "--cached", "--name-only", head])?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    let mut args: Vec<&str> = IDENTITY.to_vec();
    args.extend(["commit-tree", &tree, "-p", head, "-m", "tod checkpoint: uncommitted work"]);
    let commit = repo.git(&args)?;
    Ok(Built::Commit { commit, files })
}

/// The commit `reference` points at on `origin`, if it is there.
pub fn remote_ref(repo: &Workdir, reference: &str) -> Result<Option<String>> {
    Ok(remote_refs(repo, reference)?.into_iter().find(|(_, r)| r == reference).map(|(sha, _)| sha))
}

/// Every ref on `origin` matching `pattern` (`refs/tod/checkpoints/<node>/*`
/// or a full name), as `(commit, ref)`.
pub fn remote_refs(repo: &Workdir, pattern: &str) -> Result<Vec<(String, String)>> {
    has_origin(repo)?;
    let out = repo.git(&["ls-remote", "origin", pattern]).with_context(|| format!("list {pattern} on origin"))?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(sha, name)| (sha.trim().to_string(), name.trim().to_string()))
        .collect())
}

/// Delete `reference` on `origin` (and the local copy). `false` when there
/// was none.
pub fn delete_ref(repo: &Workdir, reference: &str) -> Result<bool> {
    let existed = remote_ref(repo, reference)?.is_some();
    if existed {
        repo.git(&["push", "--quiet", "origin", "--delete", reference])
            .with_context(|| format!("delete the checkpoint {reference}"))?;
    }
    repo.git(&["update-ref", "-d", reference])?;
    Ok(existed)
}

/// Put the checkpoint at `reference` back into `repo`, which must have no
/// uncommitted changes (a checkout made just now). The branch is moved to
/// the checkpoint's parent when that is ahead of it (commits that were never
/// pushed), then the checkpoint's changes are applied uncommitted.
///
/// A checkpoint that does not apply (the branch has moved on) leaves the
/// checkout as it was and says so; the checkpoint stays on the remote.
pub fn restore_repo(repo: &Workdir, reference: &str) -> Result<Restored> {
    if remote_ref(repo, reference)?.is_none() {
        return Ok(Restored::Nothing);
    }
    if !repo.git(&["status", "--porcelain", "--ignore-submodules=all"])?.is_empty() {
        bail!("{repo} has uncommitted changes, so the checkpoint {reference} was not applied");
    }
    repo.git(&["fetch", "--quiet", "origin", reference])
        .with_context(|| format!("fetch the checkpoint {reference}"))?;
    let commit = repo.git(&["rev-parse", "FETCH_HEAD"])?;
    let parent = repo.git(&["rev-parse", &format!("{commit}^")])?;
    let head = repo.git(&["rev-parse", "HEAD"])?;
    let is_ancestor = |a: &str, b: &str| -> Result<bool> {
        let out = repo.git_output(&["merge-base", "--is-ancestor", a, b])?;
        Ok(out.status.success())
    };
    if head != parent && !is_ancestor(&parent, &head)? && is_ancestor(&head, &parent)? {
        repo.git(&["merge", "--ff-only", "--quiet", &parent])
            .with_context(|| format!("bring the branch up to {parent}, where the checkpoint was made"))?;
    }
    let mut args: Vec<&str> = IDENTITY.to_vec();
    args.extend(["cherry-pick", "--no-commit", &commit]);
    let applied = repo.git_output(&args)?;
    if !applied.status.success() {
        // Put it back as it was: it was clean, so everything now is the
        // failed attempt's.
        repo.git(&["reset", "--hard", "--quiet", "HEAD"])?;
        repo.git(&["clean", "-fdq"])?;
        bail!(
            "the checkpoint {reference} does not apply to this branch ({}); it is still on origin",
            String::from_utf8_lossy(&applied.stderr).trim().lines().next().unwrap_or("conflict")
        );
    }
    // Uncommitted, as it was, not staged.
    repo.git(&["reset", "--quiet"])?;
    // This checkout has the checkpoint now: once its work is committed here,
    // the next checkpoint retires it (`retire_own`).
    repo.git(&["update-ref", reference, &commit])?;
    let files = repo.git(&["status", "--porcelain", "--ignore-submodules=all"])?.lines().count();
    Ok(if files == 0 { Restored::Nothing } else { Restored::Applied { files } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn run(dir: &Path, args: &[&str]) {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    struct Fixture {
        root: PathBuf,
        remote: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tod_test_util::scratch_dir(format!("tod-ckpt-{}", uuid::Uuid::new_v4()));
            tod_test_util::copy_of_repos("remote-and-seed", &root, |root| {
                let (remote, seed) = (root.join("remote.git"), root.join("seed"));
                std::fs::create_dir_all(&remote).unwrap();
                run(&remote, &["init", "--bare", "-q", "-b", "main"]);
                run(root, &["clone", "-q", remote.to_str().unwrap(), "seed"]);
                std::fs::write(seed.join("a.txt"), "one\n").unwrap();
                std::fs::write(seed.join(".gitignore"), "scratch/\n").unwrap();
                run(&seed, &["add", "."]);
                run(&seed, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "init"]);
                run(&seed, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
                run(root, &["clone", "-q", remote.to_str().unwrap(), "w"]);
            });
            let remote = root.join("remote.git");
            Self { root, remote }
        }

        /// The checkout the fixture comes with.
        fn work(&self) -> PathBuf {
            self.root.join("w")
        }

        /// Another clone of the remote as it is now.
        fn clone_named(&self, name: &str) -> PathBuf {
            let dir = self.root.join(name);
            let out = Command::new("git")
                .args(["clone", "-q"])
                .arg(&self.remote)
                .arg(&dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            dir
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const REF: &str = "refs/tod/checkpoints/n1/root";

    #[test]
    fn a_file_vanishing_during_staging_is_retried_but_other_errors_and_persistent_vanishing_are_not() {
        let gone = || anyhow::anyhow!("git add -A failed in /w: fatal: unable to stat 'a.py': No such file or directory");
        let none = std::time::Duration::ZERO;
        let mut calls = 0;
        let ok = retry_vanished(3, none, || {
            calls += 1;
            if calls < 3 { Err(gone()) } else { Ok(7) }
        });
        assert_eq!((ok.unwrap(), calls), (7, 3));

        calls = 0;
        let err = retry_vanished::<()>(3, none, || {
            calls += 1;
            Err(gone())
        })
        .unwrap_err()
        .to_string();
        assert_eq!(calls, 3);
        assert!(err.contains("kept changing"), "{err}");

        calls = 0;
        let err = retry_vanished::<()>(3, none, || {
            calls += 1;
            Err(anyhow::anyhow!("fatal: index.lock exists"))
        })
        .unwrap_err()
        .to_string();
        assert_eq!(calls, 1);
        assert!(err.contains("index.lock"), "{err}");
    }

    #[test]
    fn staging_is_the_only_step_retried_when_files_vanish_and_uses_the_real_index() {
        let fx = Fixture::new();
        let work = fx.work();
        let dir = Workdir::host(&work);

        // Step 1: git's real message for a vanished file is recognised.
        let out = Command::new("git").arg("-C").arg(&work).args(["add", "missing.txt"]).output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(!out.status.success(), "step 1: adding a missing file fails");
        assert!(is_vanished(&anyhow::anyhow!("add failed: {stderr}")), "step 1: {stderr}");

        // Step 2: only staging is retried, so other failures are never called files changing.
        // read-tree of a missing commit fails outside the staging step.
        let err = match build_commit(&dir, &work.join("idx").to_string_lossy(), "0000000000000000000000000000000000000001", REF) {
            Ok(_) => panic!("step 2: expected an error"),
            Err(e) => format!("{e:#}"),
        };
        assert!(!err.contains("kept changing"), "step 2: {err}");
        // Staging is: a vanish there is retried (attempts counted by the helper).
        let mut n = 0;
        let _ = retry_vanished::<()>(3, std::time::Duration::ZERO, || {
            n += 1;
            Err(anyhow::anyhow!("fatal: unable to stat 'x': No such file or directory"))
        });
        assert_eq!(n, 3, "step 2: attempts");

        // Step 3: stage_all stages new files in the real index.
        std::fs::write(work.join("new.txt"), "n").unwrap();
        stage_all(&dir).unwrap();
        let out = Command::new("git").arg("-C").arg(&work).args(["diff", "--cached", "--name-only"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "new.txt", "step 3");
    }

    #[test]
    fn ref_names_never_nest_and_name_their_node() {
        assert_eq!(ref_name("n1", ""), "refs/tod/checkpoints/n1/root");
        assert_eq!(ref_name("n1", "lib/a b"), "refs/tod/checkpoints/n1/sub/lib/a_b");
        assert_eq!(node_of_ref("refs/tod/checkpoints/n1/sub/x"), Some("n1"));
        assert_eq!(node_of_ref("refs/heads/main"), None);
    }

    /// Seen live: a checkpoint pushed on Oct 27 whose work the same sandbox
    /// committed later stayed on origin, and every sandbox made since tried
    /// it and warned that it did not apply.
    #[test]
    fn a_checkpoint_saves_uncommitted_work_leaves_the_checkout_alone_and_is_retired_once_committed() {
        let f = Fixture::new();
        let dir = f.work();
        let work = Workdir::host(&dir);

        // Step 1: a clean checkout has nothing to save.
        assert_eq!(save_repo(&work, REF, &Limits::default()).unwrap(), Saved::Clean, "step 1");
        assert!(remote_ref(&work, REF).unwrap().is_none(), "step 1: nothing pushed");

        // Step 2: edits and new files are saved, ignored ones are not.
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        std::fs::create_dir_all(dir.join("scratch")).unwrap();
        std::fs::write(dir.join("scratch/notes.md"), "temp\n").unwrap();
        let before = work.git(&["status", "--porcelain"]).unwrap();
        let head = work.git(&["rev-parse", "HEAD"]).unwrap();

        let saved = save_repo(&work, REF, &Limits::default()).unwrap();
        assert!(matches!(saved, Saved::Pushed { files: 2, .. }), "step 2: {saved:?}");

        // The checkout, its index, and its branch are exactly as they were.
        assert_eq!(work.git(&["status", "--porcelain"]).unwrap(), before, "step 2: the checkout");
        assert_eq!(work.git(&["rev-parse", "HEAD"]).unwrap(), head, "step 2: HEAD");
        assert!(!dir.join(".git/tod-checkpoint.index").exists(), "step 2: no index left");
        // The ignored scratchpad is not in the checkpoint.
        let on_remote = remote_ref(&work, REF).unwrap().expect("step 2: pushed");
        let files = Workdir::host(&f.remote).git(&["ls-tree", "-r", "--name-only", &on_remote]).unwrap();
        assert!(files.contains("new.txt") && !files.contains("scratch"), "step 2: {files}");
        // The branch on the remote is untouched.
        assert_eq!(
            Workdir::host(&f.remote).git(&["rev-parse", "refs/heads/main"]).unwrap(),
            head,
            "step 2: main on the remote"
        );
        // The same work again pushes nothing.
        assert_eq!(save_repo(&work, REF, &Limits::default()).unwrap(), Saved::Unchanged, "step 2: again");

        // Step 3: committed where it was made: retired.
        run(&dir, &["add", "-A"]);
        run(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "the work"]);
        assert_eq!(save_repo(&work, REF, &Limits::default()).unwrap(), Saved::Retired, "step 3");
        assert!(remote_ref(&work, REF).unwrap().is_none(), "step 3: gone from origin");
        assert!(work.git(&["rev-parse", "-q", "--verify", REF]).is_err(), "step 3: the local copy goes too");
        assert_eq!(save_repo(&work, REF, &Limits::default()).unwrap(), Saved::Clean, "step 3: then clean");
    }

    #[test]
    fn a_restored_checkpoint_stays_while_uncommitted_is_retired_once_committed_and_can_be_deleted() {
        let f = Fixture::new();
        let dir = f.work();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        // A commit that never reached the remote travels with it.
        run(&dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qam", "local only"]);
        std::fs::write(dir.join("later.txt"), "later\n").unwrap();
        let work = Workdir::host(&dir);
        save_repo(&work, REF, &Limits::default()).unwrap();

        // Step 1: restored into a fresh checkout as uncommitted changes.
        let fresh_dir = f.clone_named("fresh");
        let fresh = Workdir::host(&fresh_dir);
        let restored = restore_repo(&fresh, REF).unwrap();
        assert!(matches!(restored, Restored::Applied { files: 2 }), "step 1: {restored:?}");
        assert_eq!(std::fs::read_to_string(fresh_dir.join("a.txt")).unwrap(), "two\n", "step 1");
        assert_eq!(std::fs::read_to_string(fresh_dir.join("later.txt")).unwrap(), "later\n", "step 1");
        assert_eq!(fresh.git(&["status", "--porcelain"]).unwrap(), "?? later.txt\n?? new.txt", "step 1");

        // Step 2: still uncommitted: the checkpoint is the same work and stays.
        assert_eq!(save_repo(&fresh, REF, &Limits::default()).unwrap(), Saved::Unchanged, "step 2");
        assert!(remote_ref(&fresh, REF).unwrap().is_some(), "step 2: still on origin");

        // Step 3: committed where it was restored: retired.
        run(&fresh_dir, &["add", "-A"]);
        run(&fresh_dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "the work"]);
        assert_eq!(save_repo(&fresh, REF, &Limits::default()).unwrap(), Saved::Retired, "step 3");
        assert!(remote_ref(&fresh, REF).unwrap().is_none(), "step 3: gone from origin");

        // Step 4: deleting a checkpoint: true once, then false, and nothing to restore.
        std::fs::write(fresh_dir.join("a.txt"), "three\n").unwrap();
        assert!(matches!(save_repo(&fresh, REF, &Limits::default()).unwrap(), Saved::Pushed { .. }), "step 4 precondition");
        run(&fresh_dir, &["checkout", "-q", "--", "a.txt"]);
        assert!(delete_ref(&fresh, REF).unwrap(), "step 4: there was one");
        assert!(remote_ref(&fresh, REF).unwrap().is_none(), "step 4: gone");
        assert!(!delete_ref(&fresh, REF).unwrap(), "step 4: none left");
        assert_eq!(restore_repo(&fresh, REF).unwrap(), Restored::Nothing, "step 4");
    }

    #[test]
    fn a_checkpoint_that_conflicts_says_so_and_leaves_the_checkout_clean() {
        let f = Fixture::new();
        let dir = f.work();
        std::fs::write(dir.join("a.txt"), "mine\n").unwrap();
        let work = Workdir::host(&dir);
        save_repo(&work, REF, &Limits::default()).unwrap();

        // Someone else changed the same line on the branch.
        let other = f.clone_named("other");
        std::fs::write(other.join("a.txt"), "theirs\n").unwrap();
        run(&other, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qam", "theirs"]);
        run(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);

        let fresh = Workdir::host(f.clone_named("fresh"));
        let err = restore_repo(&fresh, REF).unwrap_err().to_string();
        assert!(err.contains("does not apply") && err.contains("still on origin"), "{err}");
        assert_eq!(fresh.git(&["status", "--porcelain"]).unwrap(), "");
        assert!(remote_ref(&fresh, REF).unwrap().is_some());
        // This checkout never had the work, so being clean says nothing about
        // it: the checkpoint stays for a person to look at.
        assert_eq!(save_repo(&fresh, REF, &Limits::default()).unwrap(), Saved::Clean);
        assert!(remote_ref(&fresh, REF).unwrap().is_some());
    }

    #[test]
    fn a_clean_checkout_leaves_a_checkpoint_pushed_from_elsewhere_since() {
        let f = Fixture::new();
        let dir = f.work();
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        let work = Workdir::host(&dir);
        save_repo(&work, REF, &Limits::default()).unwrap();
        // Another checkout of the node pushed newer work under the same ref.
        let other = f.clone_named("other");
        std::fs::write(other.join("a.txt"), "three\n").unwrap();
        save_repo(&Workdir::host(&other), REF, &Limits::default()).unwrap();
        let newer = remote_ref(&work, REF).unwrap();

        run(&dir, &["checkout", "-q", "--", "a.txt"]);
        assert_eq!(save_repo(&work, REF, &Limits::default()).unwrap(), Saved::Clean);
        assert_eq!(remote_ref(&work, REF).unwrap(), newer, "not this checkout's to retire");
    }

    #[test]
    fn a_large_file_or_a_binary_is_refused_by_name_and_nothing_is_pushed() {
        let f = Fixture::new();
        let dir = f.work();
        std::fs::write(dir.join("big.log"), "x".repeat(300)).unwrap();
        let mut zip = vec![0u8; 200];
        zip[0] = b'P';
        std::fs::write(dir.join("build.zip"), zip).unwrap();
        std::fs::write(dir.join("ok.txt"), "fine\n").unwrap();
        let work = Workdir::host(&dir);
        let limits = Limits { file_bytes: 250, binary_bytes: 100, total_bytes: 10_000 };

        let err = save_repo(&work, REF, &limits).unwrap_err().to_string();
        assert!(err.contains("big.log") && err.contains("build.zip") && !err.contains("ok.txt"), "{err}");
        assert!(remote_ref(&work, REF).unwrap().is_none());

        let tight = Limits { file_bytes: 250, binary_bytes: 1_000, total_bytes: 100 };
        std::fs::remove_file(dir.join("big.log")).unwrap();
        let err = save_repo(&work, REF, &tight).unwrap_err().to_string();
        assert!(err.contains("add up to"), "{err}");
    }

    /// Needs `TOD_TEST_SANDBOX` (a sandbox with git) and `TOD_TEST_SANDBOX_ROOT`
    /// (a data root with `sandboxes.toml`), as `fleet::sandbox`'s smoke test does.
    /// The remote is a bare repository inside the sandbox, so it checks the
    /// scripts and git there (busybox tools included), not GitHub.
    #[test]
    fn a_checkpoint_round_trips_through_a_real_cloud_sandbox() {
        let (Ok(name), Ok(root)) = (std::env::var("TOD_TEST_SANDBOX"), std::env::var("TOD_TEST_SANDBOX_ROOT")) else {
            eprintln!("skipped: set TOD_TEST_SANDBOX and TOD_TEST_SANDBOX_ROOT");
            return;
        };
        crate::fleet::sandbox::set_data_root(&std::fs::canonicalize(root).unwrap());
        let base = format!("/root/ckpt-live-{}", uuid::Uuid::new_v4().simple());
        let top = Workdir::sandbox(&name, "/root");
        let sh = |script: &str| {
            let out = top.output("sh", &["-c", script]).unwrap();
            assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let id = "-c user.name=t -c user.email=t@t";
        sh(&format!(
            "set -e; mkdir -p {base}; git init -q --bare -b main {base}/remote.git; \
             git clone -q {base}/remote.git {base}/seed; cd {base}/seed; \
             echo one > a.txt; echo 'scratch/' > .gitignore; git add .; git {id} commit -qm init; \
             git push -q origin HEAD:refs/heads/main; git clone -q {base}/remote.git {base}/w"
        ));
        let work = Workdir::sandbox(&name, format!("{base}/w"));
        sh(&format!(
            "cd {base}/w; echo two > a.txt; echo new > new.txt; mkdir scratch; echo temp > scratch/n.md; \
             head -c 2000000 /dev/urandom > blob.bin"
        ));
        let before = work.git(&["status", "--porcelain"]).unwrap();

        // A 2 MB binary is refused by name, and nothing is pushed.
        let err = save_repo(&work, REF, &Limits::default()).unwrap_err().to_string();
        assert!(err.contains("blob.bin") && err.contains("binary"), "{err}");
        assert!(remote_ref(&work, REF).unwrap().is_none());

        sh(&format!("rm {base}/w/blob.bin"));
        let saved = save_repo(&work, REF, &Limits::default()).unwrap();
        assert!(matches!(saved, Saved::Pushed { files: 2, .. }), "{saved:?}");
        assert_eq!(work.git(&["status", "--porcelain"]).unwrap(), before.replace("?? blob.bin\n", "").replace("\n?? blob.bin", ""));
        assert_eq!(save_repo(&work, REF, &Limits::default()).unwrap(), Saved::Unchanged);
        let tree = sh(&format!("cd {base}/remote.git; git ls-tree -r --name-only {REF}"));
        assert!(tree.contains("new.txt") && !tree.contains("scratch"), "{tree}");

        // A fresh checkout (the sandbox made again) gets the work back, uncommitted.
        sh(&format!("git clone -q {base}/remote.git {base}/fresh"));
        let fresh = Workdir::sandbox(&name, format!("{base}/fresh"));
        assert!(matches!(restore_repo(&fresh, REF).unwrap(), Restored::Applied { files: 2 }));
        assert_eq!(sh(&format!("cat {base}/fresh/a.txt")), "two");
        assert_eq!(sh(&format!("cat {base}/fresh/new.txt")), "new");

        assert!(delete_ref(&fresh, REF).unwrap());
        assert!(remote_ref(&fresh, REF).unwrap().is_none());
        sh(&format!("rm -rf {base}"));
    }
}
