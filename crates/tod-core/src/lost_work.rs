//! Lost work: a node past implementation whose code is gone.
//!
//! The one place the app moves a node back to `active` by itself. Everywhere
//! else a state that no longer holds is the user's to move
//! ([`crate::lifecycle_validity`]); this rule applies only to a condition the
//! checkout proves, so nobody has anything to decide:
//!
//! * the node is in `verifying`, `review` or `pr`, so its implementation is
//!   claimed done;
//! * at least one of its implementation plan steps is `implemented` or
//!   `verified`;
//! * and its Files checkout holds none of that work: in the checkout and in
//!   every initialized submodule (recursively) the branch has no commit beyond
//!   its base (the repository's default branch; for a submodule, the commit
//!   its parent pinned there before the node's work), and nothing is
//!   uncommitted.
//!
//! This is what a sandbox replaced before its branch was pushed leaves
//! behind (the supervisor now pushes every repository at each step boundary,
//! but work lost before that fix, or to a deleted sandbox, is still lost).
//! A reviewer or verifier who finds the checkout missing the change used to
//! have only the user to ask, and the answer "send it back" moved nothing.
//!
//! Three places refuse to take "the steps are done" on trust, where the work
//! cannot yet have been merged ([`shows_no_work`], [`code_missing`]): the
//! implement protocol does not finish while the branch holds none of it, the
//! `active` and `verifying` gates carry a `work-on-branch` criterion
//! ([`gate_criterion`]) whose failure reopens the implementation, and the
//! pre-turn [`check`] in `verifying` calls a branch with no birth record and no
//! work lost (no pull request can have merged it). A plan step saying "no code
//! change" exempts the node.
//!
//! **A stub is a recorded fact, never a guess.** tod records the commit the
//! node's branch was born at when it makes the checkout
//! ([`tod_store::branch_starts`]); a branch still at that commit never held
//! work. Its tip is also the tip of a branch fast-forward merged into the
//! default branch, and of a branch squash-merged and deleted, which look the
//! same by ancestry, so a tip is called a stub only when it equals the record.
//! Without a record, with no branch to look at, or with a tip that is merely
//! behind the default branch, the checkout *proves nothing*:
//! [`Finding::Unproven`] says so and nothing is reopened. A merged node is
//! never called lost; when unsure, it is not.
//!
//! [`check`] reads the checkout; it says lost only when every repository is
//! proven untouched (a repository whose base cannot be told, such as one with
//! no `origin`, proves nothing). [`reopen`] then sets the node back to
//! `active`, makes its implemented and verified steps (and the verified
//! verdicts) open work again, withdraws the `broken` questions a reviewer or
//! verifier asked about it, and leaves a note on the node's activity saying
//! why. The autopilot runs both ([`crate::autopilot`]) before it spends a turn
//! in one of those states, and again when such an agent has asked a `broken`
//! question there, so an agent that finds the code missing needs only to ask
//! (`tod-cli decisions ask --reason broken`) and never to offer "send it
//! back" as an option.

use crate::lifecycle;
use anyhow::{Context, Result};
use tod_store::branch_starts::BranchStarts;
use tod_store::decisions::{DecisionRepo, REASON_BROKEN};
use tod_store::fleet::{FleetMutation, FleetStore, Workdir};
use tod_store::interview::InterviewCommand;
use tod_store::node_timeline::{KIND_NOTE, TimelineEntry};
use tod_store::outline::repos::PlanStepRepo;
use tod_store::outline::repos::plan_steps::{PHASE_ACTIVE, PHASE_VERIFYING, STATUS_IMPLEMENTED, STATUS_VERIFIED};
use uuid::Uuid;

/// The states in which a node's implementation is claimed done, so lost work
/// is looked for.
pub const STATES: [&str; 3] = ["verifying", "review", "pr"];

/// The protocols of the agents that work in [`STATES`]: a `broken` question
/// from one of them may be about lost work.
const PROTOCOLS: [&str; 3] = ["verification", "review", "pr"];

/// Who the app's own writes here are attributed to.
const ACTOR: &str = "autopilot";

/// The title of the note left on the node's activity.
pub const NOTE_TITLE: &str = "Lost work: implementation reopened";

/// What one repository's checkout holds of the node's work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoState {
    /// No commit beyond the base and nothing uncommitted.
    Untouched,
    /// At least one commit beyond the base.
    OwnCommits,
    /// Uncommitted changes or untracked files.
    Dirty,
    /// The node's branch (local or on `origin`) is at a commit other than the
    /// base, and has none beyond it (merged into the default branch, or behind
    /// it): its work is there.
    BranchBehindBase,
    /// It proves nothing either way: no `origin` to compare with, no branch to
    /// look at, or a branch tip that may be a stub or merged work with no
    /// record of where the branch started.
    Unknown(String),
}

/// What [`check`] found: lost work, with the evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    /// Each repository looked at (`.` is the checkout itself).
    pub repos: Vec<String>,
    /// How many implementation steps are marked done.
    pub done_steps: usize,
}

impl Proof {
    /// Why the node is being reopened, in a sentence for the node's activity
    /// and the plan steps' notes.
    pub fn why(&self, state: &str) -> String {
        format!(
            "The node was in {state} with {} implementation step(s) marked done, but its branch has no commits of its \
             own beyond its base in {} and nothing uncommitted: the code was lost (for example with a sandbox that was \
             replaced before its branch was pushed). The steps are open again; implement them once more.",
            self.done_steps,
            self.repos.join(", ")
        )
    }
}

/// `git args` in `repo`, its trimmed output; any failure is an error naming
/// the command.
fn git_text(repo: &Workdir, args: &[&str]) -> Result<String> {
    repo.git(args)
}

/// A git query that answers "there is no such thing" with exit status 1
/// (`rev-parse --verify -q`, `config --get`): `None` then, an error for any
/// other failure.
fn git_ref(repo: &Workdir, args: &[&str]) -> Result<Option<String>> {
    let out = repo.git_output(args).with_context(|| format!("run git {} in {repo}", args.join(" ")))?;
    if out.status.success() {
        return Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_string()));
    }
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    anyhow::bail!("git {} in {repo} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())
}

/// Refreshes `repo`'s remote-tracking refs from `origin` before anything is
/// compared with them: a stale `origin/main` makes an upstream commit (a
/// submodule left at what the base pinned) look like the node's own work. Does
/// not recurse into submodules ([`inspect`] refreshes each itself). A failed
/// fetch is an error naming the repository, never an answer from stale refs;
/// with no `origin` URL there is nothing to refresh.
fn refresh_origin(repo: &Workdir) -> Result<()> {
    if git_ref(repo, &["config", "--get", "remote.origin.url"])?.is_none_or(|u| u.is_empty()) {
        return Ok(());
    }
    repo.git(&["fetch", "--quiet", "--no-recurse-submodules", "origin"])
        .map(|_| ())
        .with_context(|| format!("refresh the remote refs of {repo} (git fetch origin) before telling whether its work is lost; without a fresh fetch an upstream commit can look like the node's own work"))
}

/// The repository's default branch as a ref, from `origin`. `None` only when
/// it has no `origin` at all; an `origin` with no default branch ref is an
/// error (the checkout never fetched it).
fn default_ref(repo: &Workdir) -> Result<Option<String>> {
    if git_ref(repo, &["config", "--get", "remote.origin.url"])?.is_none() {
        return Ok(None);
    }
    for candidate in ["refs/remotes/origin/HEAD", "refs/remotes/origin/main", "refs/remotes/origin/master"] {
        if git_ref(repo, &["rev-parse", "--verify", "-q", &format!("{candidate}^{{commit}}")])?.is_some() {
            return Ok(Some(candidate.to_string()));
        }
    }
    anyhow::bail!("{repo} has an origin but none of refs/remotes/origin/HEAD, main or master, so the node's base cannot be told; fetch origin")
}

/// [`default_ref`] for a repository the caller does not require one of: `None`
/// when there is no `origin` or no default branch ref (a submodule is then
/// compared with its pinned commit alone).
pub(crate) fn default_ref_opt(repo: &Workdir) -> Result<Option<String>> {
    if git_ref(repo, &["config", "--get", "remote.origin.url"])?.is_none() {
        return Ok(None);
    }
    for candidate in ["refs/remotes/origin/HEAD", "refs/remotes/origin/main", "refs/remotes/origin/master"] {
        if git_ref(repo, &["rev-parse", "--verify", "-q", &format!("{candidate}^{{commit}}")])?.is_some() {
            return Ok(Some(candidate.to_string()));
        }
    }
    Ok(None)
}

/// Parents of the commits a shallow repository stops at that are themselves
/// in `repo` and reachable from one of `bases`. A shallow checkout hides the
/// history below its boundary, so a commit that really is in a base's past can
/// look like it is not (the pinned commit of a submodule, one commit behind a
/// shallow `origin/main`); counting past these parents too keeps it from being
/// taken for the node's own work.
fn hidden_parents(repo: &Workdir, bases: &[String]) -> Result<Vec<String>> {
    if git_text(repo, &["rev-parse", "--is-shallow-repository"])? != "true" {
        return Ok(Vec::new());
    }
    let git_dir = git_text(repo, &["rev-parse", "--absolute-git-dir"])?;
    let shallow_file = format!("{}/shallow", git_dir.trim_end_matches('/'));
    let listing = repo.output("cat", &[&shallow_file]).with_context(|| format!("read {shallow_file} in {repo}"))?;
    if !listing.status.success() {
        anyhow::bail!("read {shallow_file} in {repo} failed: {}", String::from_utf8_lossy(&listing.stderr).trim());
    }
    let mut out = Vec::new();
    for boundary in String::from_utf8_lossy(&listing.stdout).lines().map(str::trim).filter(|l| !l.is_empty()) {
        // A boundary whose object this repository does not hold (a shallow
        // file may name one, as a fork's does) cannot hide anything below it.
        // Absent is the answer here, so an exit status is read, not an error;
        // a commit that is present is probed below and any failure there is one.
        let present = repo
            .git_output(&["cat-file", "-e", &format!("{boundary}^{{commit}}")])
            .with_context(|| format!("run git cat-file -e in {repo}"))?;
        if !present.status.success() {
            continue;
        }
        let mut under_base = false;
        for base in bases {
            let probe = repo
                .git_output(&["merge-base", "--is-ancestor", boundary, base])
                .with_context(|| format!("run git merge-base --is-ancestor in {repo}"))?;
            match probe.status.code() {
                Some(0) => under_base = true,
                Some(1) => {}
                _ => anyhow::bail!(
                    "git merge-base --is-ancestor {boundary} {base} in {repo} failed: {}",
                    String::from_utf8_lossy(&probe.stderr).trim()
                ),
            }
        }
        if !under_base {
            continue;
        }
        for line in git_text(repo, &["cat-file", "-p", boundary])?.lines() {
            let Some(parent) = line.strip_prefix("parent ") else { continue };
            let parent = parent.trim();
            // Present or not is the answer, so an exit status is read, not an error.
            let present = repo
                .git_output(&["cat-file", "-e", &format!("{parent}^{{commit}}")])
                .with_context(|| format!("run git cat-file -e in {repo}"))?;
            if present.status.success() {
                out.push(parent.to_string());
            }
        }
    }
    Ok(out)
}

/// The commit a submodule at `rel` in `parent` was pinned to before the
/// node's work: its gitlink at the merge base of the parent's HEAD and its
/// default branch. `None` when the parent has no origin or did not have it.
fn pinned(parent: &Workdir, rel: &str) -> Result<Option<String>> {
    let Some(base) = default_ref(parent)? else {
        return Ok(None);
    };
    let merge_base = git_text(parent, &["merge-base", "HEAD", &base])?;
    Ok(git_ref(parent, &["rev-parse", "--verify", "-q", &format!("{merge_base}:{rel}")])?.filter(|s| !s.is_empty()))
}

/// What `repo` holds, against `bases` (refs or commits: the work is what none
/// of them has; empty when there is no origin). Commits on the node's branch
/// (`branch`: local or on `origin`) count wherever the checkout sits.
///
/// A changed recorded commit of a submodule does not make the repository
/// dirty: each submodule is looked at on its own, and a checkout whose
/// submodules sit on newer commits than the ones it records (a sandbox forked
/// from a golden that moved on) has done no work by that.
fn state_of(repo: &Workdir, bases: &[String], what: &str, branch: Option<&str>, start: Option<&str>, replaced: Option<&str>) -> Result<RepoState> {
    if !git_text(repo, &["status", "--porcelain", "--ignore-submodules=all"])?.is_empty() {
        return Ok(RepoState::Dirty);
    }
    if bases.is_empty() {
        return Ok(RepoState::Unknown(format!("{what} has no origin to compare with")));
    }
    let mut args = vec!["rev-list".to_string(), "--count".to_string(), "HEAD".to_string()];
    let mut tips = Vec::new();
    if let Some(branch) = branch {
        for r in [format!("refs/heads/{branch}"), format!("refs/remotes/origin/{branch}")] {
            if let Some(sha) = git_ref(repo, &["rev-parse", "--verify", "-q", &format!("{r}^{{commit}}")])? {
                tips.push(sha);
                args.push(r);
            }
        }
    }
    args.push("--not".to_string());
    args.extend(bases.iter().cloned());
    args.extend(hidden_parents(repo, bases)?);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let counted = git_text(repo, &args)?;
    let count: u64 = counted
        .parse()
        .with_context(|| format!("git {} in {repo} printed `{counted}`, not a count", args.join(" ")))?;
    if count > 0 {
        return Ok(RepoState::OwnCommits);
    }
    // Nothing beyond the base is reachable from HEAD or the node's branch. That
    // is either a branch that never held work (a stub) or one whose work is in
    // the base (merged, then perhaps deleted): ancestry cannot tell them apart.
    let Some(branch) = branch else {
        return Ok(RepoState::Unknown(format!("{what}: the node has no branch recorded, so lost work cannot be told from merged work")));
    };
    if tips.is_empty() {
        return Ok(RepoState::Unknown(format!(
            "{what} has no branch {branch}, here or on origin (a branch merged and deleted looks the same)"
        )));
    }
    let mut on_the_line: Option<Vec<String>> = None;
    for tip in &tips {
        if start == Some(tip.as_str()) {
            // Still at the commit it was born at: it never held work.
            continue;
        }
        if replaced == Some(tip.as_str()) {
            // Made fresh again at a newer base: the branch's earlier work may
            // have been merged and the branch deleted, or never pushed.
            return Ok(RepoState::Unknown(format!(
                "{what}: branch {branch} was recreated at a newer base ({}) when the checkout was replaced, and its earlier work \
                 cannot be confirmed (it may have been merged and the branch deleted, or never pushed); check that the work is in \
                 the default branch",
                &tip[..tip.len().min(12)]
            )));
        }
        if on_the_line.is_none() {
            let mut line = Vec::new();
            for base in bases {
                line.extend(git_text(repo, &["rev-list", "--first-parent", base])?.lines().map(|l| l.trim().to_string()));
            }
            on_the_line = Some(line);
        }
        if !on_the_line.as_ref().is_some_and(|line| line.contains(tip)) {
            // Merged by a merge commit: its work is in the base.
            return Ok(RepoState::BranchBehindBase);
        }
        return Ok(match start {
            // Moved on from where it was born, yet nothing is beyond the base: merged.
            Some(_) => RepoState::BranchBehindBase,
            None => RepoState::Unknown(format!(
                "{what}: branch {branch} is at {} on the default branch's line, and nothing records where it started, so a stub \
                 cannot be told from work merged by fast-forward",
                &tip[..tip.len().min(12)]
            )),
        });
    }
    Ok(RepoState::Untouched)
}

/// Whether `cwd` is the top of a git work tree. `false` only for a directory
/// that is no repository at all (there is no branch to have lost). A directory
/// inside another repository, a bare repository, a git directory, or a
/// checkout git cannot read is an error: the node relies on it. Decided from
/// exit statuses and paths, never from git's wording.
fn is_checkout(cwd: &Workdir) -> Result<bool> {
    let top = cwd
        .git_output(&["rev-parse", "--show-toplevel"])
        .with_context(|| format!("run git rev-parse --show-toplevel in {cwd}"))?;
    if top.status.success() {
        let top = String::from_utf8_lossy(&top.stdout).trim().to_string();
        let same = match cwd.host_path() {
            Some(path) => {
                let (a, b) = (std::fs::canonicalize(&top), std::fs::canonicalize(path));
                match (a, b) {
                    (Ok(a), Ok(b)) => a == b,
                    (a, b) => anyhow::bail!("cannot compare {top} with {cwd}: {:?} {:?}", a.err(), b.err()),
                }
            }
            None => cwd.remote_path().is_some_and(|p| p.trim_end_matches('/') == top.trim_end_matches('/')),
        };
        if !same {
            anyhow::bail!("{cwd} is inside the repository at {top}, not a checkout of its own");
        }
        return Ok(true);
    }
    let stderr = String::from_utf8_lossy(&top.stderr).trim().to_string();
    for (flag, what) in [("--is-bare-repository", "a bare repository"), ("--is-inside-git-dir", "a git directory")] {
        let probe = cwd.git_output(&["rev-parse", flag]).with_context(|| format!("run git rev-parse {flag} in {cwd}"))?;
        if probe.status.success() && String::from_utf8_lossy(&probe.stdout).trim() == "true" {
            anyhow::bail!("{cwd} is {what}, not a checkout");
        }
    }
    let dot_git = match cwd.host_path() {
        Some(path) => path.join(".git").exists(),
        None => cwd.output("test", &["-e", ".git"]).with_context(|| format!("look for .git in {cwd}"))?.status.success(),
    };
    if dot_git {
        anyhow::bail!("{cwd} has a .git but git cannot read it: {stderr}");
    }
    Ok(false)
}

/// What the checkout at `cwd` and each initialized submodule hold; `branch` is
/// the node's branch, else the one checked out. Empty when `cwd` is not a git
/// work tree (there is no branch to have lost).
///
/// `starts` is where tod recorded the node's branch was born, by repository
/// path ([`tod_store::branch_starts`]); a branch tip is a stub only if it is
/// that commit, and proves nothing at a commit it was recreated at (see [`state_of`]).
pub fn inspect(cwd: &Workdir, branch: Option<&str>, starts: &BranchStarts) -> Result<Vec<(String, RepoState)>> {
    if !is_checkout(cwd)? {
        return Ok(Vec::new());
    }
    refresh_origin(cwd)?;
    // Only the node's own branch, as Files records it; with none known, HEAD
    // alone is compared (never a guess from the branch checked out).
    let mut out = vec![(".".to_string(), state_of(cwd, &default_ref(cwd)?.into_iter().collect::<Vec<_>>(), "the checkout", branch, starts.born.get(".").map(String::as_str), starts.replaced.get(".").map(String::as_str))?)];
    // No `.gitmodules` is the only way to have none; a listing that fails is an error.
    let subs: Vec<String> = if git_text(cwd, &["ls-files", "--", ".gitmodules"])?.is_empty() {
        Vec::new()
    } else {
        git_text(cwd, &["submodule", "foreach", "--recursive", "--quiet", "echo \"$displaypath\""])?
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    };
    for rel in &subs {
        // The nearest listed ancestor is the repository that records it.
        let parent_rel = subs.iter().filter(|p| rel.starts_with(&format!("{p}/"))).max_by_key(|p| p.len());
        let (parent, in_parent) = match parent_rel {
            Some(p) => (cwd.join(p), rel[p.len() + 1..].to_string()),
            None => (cwd.clone(), rel.clone()),
        };
        // The work is what neither the commit the parent pinned nor the
        // submodule's own default branch has: a golden's submodules sit on
        // their default branch, ahead of what the checkout records.
        let sub = cwd.join(rel);
        refresh_origin(&sub)?;
        let pin = pinned(&parent, &in_parent)?;
        // A pinned commit this submodule does not hold (a fresh checkout
        // fetched only its branches) cannot be compared with: say so, never
        // run git against an object that is not there.
        if let Some(pin) = &pin {
            let present = sub.git_output(&["cat-file", "-e", &format!("{pin}^{{commit}}")]).with_context(|| format!("run git cat-file -e in {sub}"))?;
            if !present.status.success() {
                out.push((rel.clone(), RepoState::Unknown(format!("submodule {rel} does not hold the commit {pin} the checkout pins it to, so its work cannot be compared with it"))));
                continue;
            }
        }
        let bases: Vec<String> = pin.into_iter().chain(default_ref_opt(&sub)?).collect();
        out.push((rel.clone(), state_of(&sub, &bases, &format!("submodule {rel}"), branch, starts.born.get(rel).map(String::as_str), starts.replaced.get(rel).map(String::as_str))?));
    }
    Ok(out)
}

/// Whether `repos` prove the work lost: there is at least one, and each is
/// untouched.
pub fn is_lost(repos: &[(String, RepoState)]) -> bool {
    !repos.is_empty() && repos.iter().all(|(_, s)| *s == RepoState::Untouched)
}

/// How many of the node's implementation (and verification) steps are marked
/// done: the ones [`reopen`] opens again.
pub fn done_steps(fleet: &FleetStore, node: Uuid) -> Result<usize> {
    fleet.read(|conn| {
        Ok(PlanStepRepo::new(conn)
            .list_for_node(node)?
            .iter()
            .filter(|s| matches!(s.phase.as_str(), PHASE_ACTIVE | PHASE_VERIFYING) && matches!(s.status.as_str(), STATUS_IMPLEMENTED | STATUS_VERIFIED))
            .count())
    })
}

/// The `broken` questions pending on the node from the agents that work in
/// [`STATES`].
pub fn broken_questions(fleet: &FleetStore, node: Uuid) -> Result<Vec<(Uuid, String)>> {
    fleet.read(|conn| {
        Ok(DecisionRepo::new(conn)
            .list_pending_for_node(node)?
            .into_iter()
            .filter(|d| d.reason == REASON_BROKEN && d.protocol.as_deref().is_some_and(|p| PROTOCOLS.contains(&p)))
            .map(|d| (d.id, d.question))
            .collect())
    })
}

/// Words that make a `broken` question about the code missing from the
/// checkout (case-insensitive, anywhere in its text). The rule for what
/// [`reopen`] withdraws: a `broken` question from a verification, review or
/// pull-request agent whose text mentions one of these. Any other (a tool that
/// failed, a credential refused) stays pending.
pub const LOST_WORK_WORDS: [&str; 5] = ["checkout", "branch", "commit", "pushed", "lost"];

/// Whether a `broken` question is about the missing work ([`LOST_WORK_WORDS`]).
pub fn is_about_lost_work(question: &str) -> bool {
    let q = question.to_lowercase();
    LOST_WORK_WORDS.iter().any(|w| q.contains(w))
}

/// What [`check`] concluded about a node's work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// Not looked at: the state is not one of [`STATES`], no implementation
    /// step is done, or there is no checkout (Files not set up or not made: a
    /// launch says so itself).
    NotLooked,
    /// The checkout holds the node's work, or it is merged.
    Kept,
    /// Nothing proves the work is there and nothing proves it is not (no
    /// record of where the branch started, no branch, no origin). Never a
    /// reason to reopen: the callers note it and do nothing. The reasons say why.
    Unproven(Vec<String>),
    /// Every repository is proven untouched.
    Lost(Proof),
}

impl Finding {
    /// The proof, when the work is lost.
    pub fn lost(self) -> Option<Proof> {
        match self {
            Finding::Lost(proof) => Some(proof),
            _ => None,
        }
    }
}

/// What `repos` come to: lost only if each is untouched; unproven if none
/// shows work yet one proves nothing; otherwise the work is kept.
pub fn conclude(repos: &[(String, RepoState)], done_steps: usize) -> Finding {
    if is_lost(repos) {
        return Finding::Lost(Proof { repos: repos.iter().map(|(name, _)| name.clone()).collect(), done_steps });
    }
    let shows_work = repos.iter().any(|(_, s)| matches!(s, RepoState::OwnCommits | RepoState::Dirty | RepoState::BranchBehindBase));
    let reasons: Vec<String> = repos
        .iter()
        .filter_map(|(name, s)| match s {
            RepoState::Unknown(why) => Some(format!("{name}: {why}")),
            _ => None,
        })
        .collect();
    if !shows_work && !reasons.is_empty() {
        return Finding::Unproven(reasons);
    }
    Finding::Kept
}

/// Whether the node, in `state`, has lost its work ([`Finding`]).
pub fn check(fleet: &FleetStore, node: Uuid, state: &str) -> Result<Finding> {
    if !STATES.contains(&state) {
        return Ok(Finding::NotLooked);
    }
    let done = done_steps(fleet, node)?;
    if done == 0 {
        return Ok(Finding::NotLooked);
    }
    match inspect_node(fleet, node)? {
        // In `verifying` no pull request exists yet, so a branch that merely
        // proves nothing cannot be work merged and deleted: with none of the
        // work in any repository it is lost ([`shows_no_work`]).
        Some(repos) => match conclude(&repos, done) {
            Finding::Unproven(_) if state == "verifying" && shows_no_work(&repos) && code_missing(fleet, node)?.is_some() => {
                Ok(Finding::Lost(Proof { repos: repos.iter().map(|(name, _)| name.clone()).collect(), done_steps: done }))
            }
            finding => Ok(finding),
        },
        None => Ok(Finding::NotLooked),
    }
}

/// Whether `repos` show none of the node's work in any repository: no commit
/// beyond the base, nothing uncommitted, and no sign the branch was merged.
/// Unlike [`is_lost`] this does not need every repository *proven* untouched:
/// a repository that proves nothing (no record of where its branch started)
/// counts as showing nothing. It is for the places where the node cannot
/// legitimately have its work merged yet (finishing implementation, the
/// `active` and `verifying` gates), so the ambiguity [`Finding::Unproven`]
/// guards against (a branch merged by fast-forward and deleted) does not
/// arise; a node whose work was merged by hand outside the process is reopened
/// once and then stops for the user ([`crate::autopilot`]). Empty `repos` (no
/// checkout to look at) say nothing and are not "no work".
pub fn shows_no_work(repos: &[(String, RepoState)]) -> bool {
    !repos.is_empty()
        && !repos.iter().any(|(_, s)| matches!(s, RepoState::OwnCommits | RepoState::Dirty | RepoState::BranchBehindBase))
}

/// The phrase a plan step uses to say the node changes no code, so a clean
/// branch is what it should have.
pub const NO_CODE_CHANGE_PHRASE: &str = "no code change";

/// Whether a plan step says outright that the work changes no code.
pub fn plan_declares_no_code(fleet: &FleetStore, node: Uuid) -> Result<bool> {
    fleet.read(|conn| {
        Ok(PlanStepRepo::new(conn)
            .list_for_node(node)?
            .iter()
            .any(|s| s.body.to_lowercase().contains(NO_CODE_CHANGE_PHRASE)))
    })
}

/// The node's implementation is claimed done (steps marked done, no step
/// saying the node changes no code) yet its checkout shows none of the work
/// ([`shows_no_work`]): what the implement protocol must not finish on and
/// the `active` and `verifying` gates must not pass. `None` when the work is
/// there, nothing is claimed done, the plan declares no code change, or there
/// is no checkout yet. Runs git: never on the UI thread.
pub fn code_missing(fleet: &FleetStore, node: Uuid) -> Result<Option<Proof>> {
    let done = done_steps(fleet, node)?;
    if done == 0 || plan_declares_no_code(fleet, node)? {
        return Ok(None);
    }
    // No Files at all: no checkout to hold work, and a launch says so itself.
    if fleet.resolve_files_for_node(&node.to_string())?.is_none() {
        return Ok(None);
    }
    let Some((cwd, repos)) = inspect_node_at(fleet, node)? else { return Ok(None) };
    // A checkout with no `origin` has no base to compare with: it proves nothing.
    if repos.is_empty() || default_ref(&cwd)?.is_none() {
        return Ok(None);
    }
    Ok(shows_no_work(&repos).then(|| Proof { repos: repos.iter().map(|(name, _)| name.clone()).collect(), done_steps: done }))
}

/// The slug of the gate criterion [`gate_criterion`] adds. It is not a row of
/// the catalog (like a check's), so `settle_gate` never saves it.
pub const WORK_CRITERION_SLUG: &str = "work-on-branch";

/// Whether `criterion` is the one [`gate_criterion`] adds.
pub fn is_work_criterion(criterion: &tod_store::outline::GateCriterion) -> bool {
    criterion.slug == WORK_CRITERION_SLUG
}

/// The gate criterion "the implementation is on the node's branch", for the
/// gates out of `active` and `verifying`; `None` elsewhere or when nothing is
/// claimed done.
pub fn gate_criterion(fleet: &FleetStore, node: Uuid, from: &str, to: &str) -> Result<Option<crate::phase::CriterionCheck>> {
    if !matches!(from, "active" | "verifying") || done_steps(fleet, node)? == 0 {
        return Ok(None);
    }
    let (outcome, detail) = match code_missing(fleet, node)? {
        None => (tod_store::outline::OUTCOME_PASS, String::new()),
        Some(proof) => (
            tod_store::outline::OUTCOME_FAIL,
            format!(
                "The branch has no commit beyond its base and nothing uncommitted in {}: the implementation is not there.",
                proof.repos.join(", ")
            ),
        ),
    };
    Ok(Some(crate::phase::CriterionCheck {
        criterion: tod_store::outline::GateCriterion {
            id: Uuid::from_u128(0x7f3a_90d1_5c2e_4b6a_8e11_0000_0000_0057),
            from_state: from.to_string(),
            to_state: to.to_string(),
            slug: WORK_CRITERION_SLUG.to_string(),
            label: "The implementation is on the node's branch".to_string(),
            sort_order: 900,
            active: true,
        },
        outcome,
        detail,
    }))
}

/// What each repository of the node's checkout (the checkout itself and every
/// submodule) holds of its work; `None` when the checkout is not made yet. Any
/// error (a stale location, Files missing, a git failure) is the caller's.
fn inspect_node(fleet: &FleetStore, node: Uuid) -> Result<Option<Vec<(String, RepoState)>>> {
    Ok(inspect_node_at(fleet, node)?.map(|(_, repos)| repos))
}

/// [`inspect_node`], with the directory it looked in.
fn inspect_node_at(fleet: &FleetStore, node: Uuid) -> Result<Option<(Workdir, Vec<(String, RepoState)>)>> {
    let Some(cwd) = tod_store::fleet::provision::launch_cwd_if_made_checked(fleet, &node.to_string())? else {
        return Ok(None);
    };
    let branch = fleet.resolve_files_for_node(&node.to_string())?.and_then(|files| files.branch().map(str::to_string));
    let starts = match &branch {
        Some(branch) => fleet.read(|conn| tod_store::branch_starts::get(conn, &node.to_string(), branch))?,
        None => BranchStarts::default(),
    };
    let repos = inspect(&cwd, branch.as_deref(), &starts)?;
    Ok(Some((cwd, repos)))
}

/// The title of the note [`record_replacement`] leaves on the node's activity:
/// one per replaced sandbox, so counting them (and the failed ones) is the
/// measure of lost submodule work.
pub const REPLACED_TITLE: &str = "Sandbox replaced: work check";

/// The submodules of `repos` that hold no commit of the node's own, which with
/// `done_steps` above 0 means the commits made there were on no remote branch
/// (never pushed, so gone with the sandbox). Empty when nothing was done.
pub fn lost_submodules(repos: &[(String, RepoState)], done_steps: usize) -> Vec<String> {
    if done_steps == 0 {
        return Vec::new();
    }
    repos.iter().filter(|(name, s)| name != "." && *s == RepoState::Untouched).map(|(name, _)| name.clone()).collect()
}

/// What the note [`record_replacement`] leaves says of `repos`: whether it is
/// `failed`, the per-repository list, the verdict, and the submodules found
/// lost. A repository that could not be inspected ([`RepoState::Unknown`]) is
/// never read as "nothing was lost": the verdict says so, names it, and the
/// note is `failed` so it is counted.
pub fn replacement_verdict(repos: &[(String, RepoState)], done: usize) -> (bool, String, String, Vec<String>) {
    let lost = lost_submodules(repos, done);
    let per_repo = repos.iter().map(|(name, s)| format!("{name}: {s:?}")).collect::<Vec<_>>().join("; ");
    let unknown: Vec<&str> = repos.iter().filter(|(_, s)| matches!(s, RepoState::Unknown(_))).map(|(n, _)| n.as_str()).collect();
    let mut verdict = if lost.is_empty() {
        "No submodule commit of the node's is known to be lost.".to_string()
    } else {
        format!("Submodule commits were on no remote branch when the sandbox was lost: {}.", lost.join(", "))
    };
    if !unknown.is_empty() {
        verdict.push_str(&format!(
            " Could not tell whether the node's work survived in {}: those repositories could not be inspected, so it may be lost (uncommitted work is only kept if a checkpoint was saved).",
            unknown.join(", ")
        ));
    }
    (!lost.is_empty() || !unknown.is_empty(), per_repo, verdict, lost)
}

/// Records, on the node's activity, what a freshly made replacement for the
/// lost sandbox `old` holds of the node's work, per repository: the commits
/// the old sandbox had that no remote branch had are not in the new checkout,
/// so a submodule with no commit of the node's own, for a node with done
/// steps, is lost work. The note is `failed` when any is. A checkout that
/// cannot be read is an error (the caller shows it); one not made yet is
/// recorded as such. Returns the submodules found lost.
pub fn record_replacement(fleet: &FleetStore, node: Uuid, old: &str, new: &str) -> Result<Vec<String>> {
    let done = done_steps(fleet, node)?;
    // Nothing was implemented, so nothing was at stake and nothing to record.
    if done == 0 {
        return Ok(Vec::new());
    }
    let state = lifecycle::current_state(fleet, node)?;
    let repos = inspect_node(fleet, node)?;
    let (failed, detail, lost) = match &repos {
        None => (false, format!("Sandbox {old} was replaced by {new}; the new checkout is not made yet, so nothing could be compared. {done} implementation step(s) were done."), Vec::new()),
        Some(repos) => {
            let (failed, per_repo, verdict, lost) = replacement_verdict(repos, done);
            (failed, format!("Sandbox {old} was replaced by {new}. {done} implementation step(s) were done. In the new checkout: {per_repo}. {verdict}"), lost)
        }
    };
    tracing::info!("cloud: node {node}: {detail}");
    // The same finding again straight after itself (a sandbox replaced three
    // times in a row, seen live) adds nothing: the Activity says it once.
    let latest = fleet.read(|conn| Ok(tod_store::node_timeline::TimelineRepo::new(conn).list(node)?.pop()))?;
    if latest.is_some_and(|e| e.title == REPLACED_TITLE && e.failed == failed && without_names(&e.detail) == without_names(&detail)) {
        tracing::info!("cloud: node {node}: the replacement note would repeat the last one; not recorded again");
        return Ok(lost);
    }
    let entry = TimelineEntry::new(node, KIND_NOTE, &state, REPLACED_TITLE, failed, detail);
    fleet.enqueue(FleetMutation::RecordTimeline(Box::new(entry)))?;
    fleet.writer().flush()?;
    Ok(lost)
}

/// A replacement note's detail without the two sandbox names, which differ
/// each time, so two notes that say the same thing compare equal.
fn without_names(detail: &str) -> String {
    let Some((_, rest)) = detail.split_once(" was replaced by ") else { return detail.to_string() };
    rest.split_once(char::is_whitespace).map_or(String::new(), |(_, after)| after.to_string())
}

/// Reopen the implementation of a node [`check`] found lost: back to `active`
/// first (so a restart in the middle finds it again from the steps), then the
/// steps and verdicts, the questions about it, and the note.
pub fn reopen(fleet: &FleetStore, node: Uuid, state: &str, proof: &Proof) -> Result<()> {
    let why = proof.why(state);
    let (about, left): (Vec<_>, Vec<_>) = broken_questions(fleet, node)?.into_iter().partition(|(_, q)| is_about_lost_work(q));
    lifecycle::set_lifecycle(fleet, node, "active")?;
    fleet.interview(ACTOR, InterviewCommand::ReopenLostWork { node_id: node, why: why.clone() })?;
    for (decision_id, _) in &about {
        fleet.interview(ACTOR, InterviewCommand::WithdrawDecision { decision_id: *decision_id })?;
    }
    // The node's activity reads the state as words; the plan steps' notes (an
    // agent reads those) keep the stored name.
    let shown = tod_store::settings::lifecycle_display_name(state);
    let mut detail = format!("From {shown}. {}", proof.why(&shown));
    if !about.is_empty() {
        detail.push_str(&format!(" Withdrawn, as about this: {}.", about.iter().map(|(_, q)| format!("\"{q}\"")).collect::<Vec<_>>().join("; ")));
    }
    if !left.is_empty() {
        detail.push_str(&format!(" Left pending, as about something else: {}.", left.iter().map(|(_, q)| format!("\"{q}\"")).collect::<Vec<_>>().join("; ")));
    }
    let entry = TimelineEntry::new(node, KIND_NOTE, "active", NOTE_TITLE, false, detail);
    fleet.enqueue(FleetMutation::RecordTimeline(Box::new(entry)))?;
    fleet.writer().flush()?;
    Ok(())
}

/// [`check`] and [`reopen`] for a node in whatever state it is in now, for the
/// moment a node's sandbox has just been made again, so a node waiting on
/// someone (a request, a review) is sent back at once and not only when its
/// next run starts. What it found; only [`Finding::Lost`] reopened the node.
pub fn reopen_if_lost(fleet: &FleetStore, node: Uuid) -> Result<Finding> {
    let state = lifecycle::current_state(fleet, node)?;
    let finding = check(fleet, node, &state)?;
    if let Finding::Lost(proof) = &finding {
        reopen(fleet, node, &state, proof)?;
    }
    Ok(finding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn run(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "protocol.file.allow=always"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A clone of a workspace with one submodule (`kb`), both from bare
    /// remotes, on the node's branch. Returns (tempdir, checkout).
    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        tod_test_util::copy_of_repos("workspace-with-kb", &root, |root| {
            let (sub_remote, ws_remote) = (root.join("kb.git"), root.join("ws.git"));
            run(&root, &["init", "-q", "--bare", "-b", "main", sub_remote.to_str().unwrap()]);
            run(&root, &["init", "-q", "--bare", "-b", "main", ws_remote.to_str().unwrap()]);
            let subseed = root.join("subseed");
            run(&root, &["clone", "-q", sub_remote.to_str().unwrap(), subseed.to_str().unwrap()]);
            std::fs::write(subseed.join("a"), "a").unwrap();
            run(&subseed, &["add", "."]);
            run(&subseed, &["commit", "-qm", "kb"]);
            run(&subseed, &["push", "-q", "origin", "HEAD:main"]);
            let seed = root.join("seed");
            run(&root, &["clone", "-q", ws_remote.to_str().unwrap(), seed.to_str().unwrap()]);
            run(&seed, &["submodule", "add", "-q", "../kb.git", "kb"]);
            run(&seed, &["commit", "-qm", "ws"]);
            run(&seed, &["push", "-q", "origin", "HEAD:main"]);
            let work = root.join("work");
            run(&root, &["clone", "-q", "--recurse-submodules", ws_remote.to_str().unwrap(), work.to_str().unwrap()]);
            run(&work, &["checkout", "-q", "-b", "task/x"]);
            run(&work.join("kb"), &["checkout", "-q", "-b", "task/x"]);
        });
        let work = root.join("work");
        (dir, work)
    }

    fn no_starts() -> BranchStarts {
        BranchStarts::default()
    }

    /// What making the checkout records, taken now (the fixture's branch is new).
    fn born(work: &Path) -> BranchStarts {
        BranchStarts { born: tod_store::fleet::checkout_start::capture(&Workdir::host(work), "task/x").unwrap(), replaced: BTreeMap::new() }
    }

    fn states(work: &Path) -> Vec<(String, RepoState)> {
        inspect(&Workdir::host(work), Some("task/x"), &born(work)).unwrap()
    }

    #[test]
    fn a_checkout_with_nothing_of_the_nodes_is_lost_work() {
        let (_dir, work) = fixture();
        let repos = states(&work);
        assert_eq!(repos.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), [".", "kb"]);
        assert!(is_lost(&repos), "{repos:?}");
    }

    #[test]
    fn a_commit_in_the_submodule_alone_is_not_lost() {
        let (_dir, work) = fixture();
        std::fs::write(work.join("kb/new"), "x").unwrap();
        run(&work.join("kb"), &["add", "."]);
        run(&work.join("kb"), &["commit", "-qm", "work"]);
        let repos = states(&work);
        // The checkout shows the submodule as modified, and the submodule has a commit of its own.
        assert_eq!(repos[1].1, RepoState::OwnCommits, "{repos:?}");
        assert!(!is_lost(&repos));
    }

    #[test]
    fn a_commit_in_the_checkout_is_not_lost_even_when_pushed() {
        let (_dir, work) = fixture();
        std::fs::write(work.join("f"), "x").unwrap();
        run(&work, &["add", "f"]);
        run(&work, &["commit", "-qm", "work"]);
        run(&work, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        let repos = states(&work);
        assert_eq!(repos[0].1, RepoState::OwnCommits);
        assert!(!is_lost(&repos));
    }

    #[test]
    fn uncommitted_work_is_not_lost() {
        let (_dir, work) = fixture();
        std::fs::write(work.join("untracked"), "x").unwrap();
        let repos = states(&work);
        assert_eq!(repos[0].1, RepoState::Dirty);
        assert!(!is_lost(&repos));
    }

    #[test]
    fn a_checkout_with_no_origin_proves_nothing() {
        let (_dir, work) = fixture();
        run(&work, &["remote", "remove", "origin"]);
        let repos = states(&work);
        assert!(matches!(repos[0].1, RepoState::Unknown(_)), "{repos:?}");
        assert!(!is_lost(&repos));
    }

    #[test]
    fn a_directory_that_is_not_a_repository_is_nothing_to_look_at() {
        let dir = tempfile::tempdir().unwrap();
        assert!(inspect(&Workdir::host(dir.path()), Some("task/x"), &no_starts()).unwrap().is_empty());
        assert!(!is_lost(&[]));
    }

    fn commit_in(dir: &Path, file: &str) {
        std::fs::write(dir.join(file), file).unwrap();
        run(dir, &["add", file]);
        run(dir, &["commit", "-qm", file]);
    }

    #[test]
    fn a_failed_submodule_listing_is_an_error_not_no_submodules() {
        let (_dir, work) = fixture();
        std::fs::write(work.join(".gitmodules"), "[submodule \"kb\"\n").unwrap();
        let err = format!("{:#}", inspect(&Workdir::host(&work), None, &no_starts()).unwrap_err());
        // Git refuses a work tree whose .gitmodules is unreadable, at whichever
        // call comes first; it is never read as "no submodules".
        assert!(err.contains("git "), "{err}");
    }

    #[test]
    fn work_on_the_nodes_branch_is_found_though_the_checkout_sits_on_main() {
        let (_dir, work) = fixture();
        commit_in(&work, "w");
        run(&work, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        run(&work, &["checkout", "-q", "main"]);
        // The local branch has it.
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &no_starts()).unwrap();
        assert_eq!(repos[0].1, RepoState::OwnCommits, "{repos:?}");
        // Only origin has it.
        run(&work, &["branch", "-q", "-D", "task/x"]);
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &no_starts()).unwrap();
        assert_eq!(repos[0].1, RepoState::OwnCommits, "{repos:?}");
        assert!(!is_lost(&repos));
    }

    #[test]
    fn a_branch_merged_into_main_and_left_behind_it_is_not_lost() {
        let (_dir, work) = fixture();
        let starts = born(&work);
        commit_in(&work, "w");
        run(&work, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        run(&work, &["checkout", "-q", "main"]);
        run(&work, &["merge", "-q", "--ff-only", "task/x"]);
        commit_in(&work, "later");
        run(&work, &["push", "-q", "origin", "main"]);
        run(&work, &["branch", "-q", "-D", "task/x"]);
        run(&work, &["fetch", "-q", "origin"]);
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &starts).unwrap();
        assert_eq!(repos[0].1, RepoState::BranchBehindBase, "{repos:?}");
        assert!(!is_lost(&repos));
    }

    #[test]
    fn an_origin_without_a_default_branch_ref_is_an_error() {
        let (_dir, work) = fixture();
        run(&work, &["update-ref", "-d", "refs/remotes/origin/main"]);
        run(&work, &["update-ref", "-d", "refs/remotes/origin/HEAD"]);
        // A fetch that finds nothing (origin has no branches at all) restores no ref.
        let empty = work.parent().unwrap().join("empty.git");
        run(work.parent().unwrap(), &["init", "-q", "--bare", empty.to_str().unwrap()]);
        run(&work, &["remote", "set-url", "origin", empty.to_str().unwrap()]);
        let err = format!("{:#}", inspect(&Workdir::host(&work), None, &no_starts()).unwrap_err());
        assert!(err.contains("fetch origin"), "{err}");
    }

    #[test]
    fn an_upstream_commit_the_remote_refs_do_not_show_yet_is_not_the_nodes_work() {
        let (dir, work) = fixture();
        // Upstream moves on after the clone: the submodule's origin/main in the
        // checkout is stale, and the submodule sits on the new commit (as a
        // golden's does).
        let root = dir.path();
        let upstream = root.join("subup");
        run(root, &["clone", "-q", root.join("kb.git").to_str().unwrap(), upstream.to_str().unwrap()]);
        commit_in(&upstream, "up");
        run(&upstream, &["push", "-q", "origin", "HEAD:main"]);
        let kb = work.join("kb");
        run(&kb, &["fetch", "-q", "origin"]);
        run(&kb, &["checkout", "-q", "--detach", "FETCH_HEAD"]);
        let old = run(&kb, &["rev-parse", "HEAD~1"]);
        run(&kb, &["update-ref", "refs/remotes/origin/main", &old]);
        let repos = states(&work);
        let kb_state = &repos.iter().find(|(p, _)| p == "kb").unwrap().1;
        assert_ne!(*kb_state, RepoState::OwnCommits, "{repos:?}");
    }

    #[test]
    fn a_failed_refresh_of_origin_is_an_error_naming_the_repository() {
        let (_dir, work) = fixture();
        run(&work, &["remote", "set-url", "origin", "/nonexistent/nowhere.git"]);
        let err = format!("{:#}", inspect(&Workdir::host(&work), Some("task/x"), &no_starts()).unwrap_err());
        assert!(err.contains("refresh the remote refs"), "{err}");
    }

    #[test]
    fn a_subdirectory_of_another_repository_is_an_error() {
        let (_dir, work) = fixture();
        std::fs::create_dir(work.join("sub_dir")).unwrap();
        let err = format!("{:#}", inspect(&Workdir::host(work.join("sub_dir")), None, &no_starts()).unwrap_err());
        assert!(err.contains("not a checkout of its own"), "{err}");
    }

    #[test]
    fn a_bare_repository_or_git_directory_is_an_error() {
        let (dir, work) = fixture();
        let err = format!("{:#}", inspect(&Workdir::host(dir.path().join("kb.git")), None, &no_starts()).unwrap_err());
        assert!(err.contains("bare repository"), "{err}");
        let err = format!("{:#}", inspect(&Workdir::host(work.join(".git")), None, &no_starts()).unwrap_err());
        assert!(err.contains("git directory") || err.contains("not a checkout"), "{err}");
    }

    #[test]
    fn with_no_branch_known_nothing_is_proven_unless_work_shows() {
        let (_dir, work) = fixture();
        // Work on a local branch the checkout is not on, and no branch named.
        commit_in(&work, "w");
        run(&work, &["checkout", "-q", "--detach", "origin/main"]);
        let repos = inspect(&Workdir::host(&work), None, &no_starts()).unwrap();
        assert!(matches!(repos[0].1, RepoState::Unknown(_)), "{repos:?}");
        assert!(!is_lost(&repos));
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &no_starts()).unwrap();
        assert_eq!(repos[0].1, RepoState::OwnCommits, "{repos:?}");
    }

    /// Seen live (ENG-2287): a sandbox forked from a golden whose submodules had
    /// moved on sat on their default branches, ahead of the commits the checkout
    /// records. The checkout then showed ` M kb`, which counted as uncommitted
    /// work, and the submodules counted as commits beyond their *pinned* commit,
    /// so a node whose code was gone was never reopened.
    #[test]
    fn submodules_ahead_of_the_pinned_commit_on_the_default_branch_are_not_work() {
        let (dir, work) = fixture();
        let root = dir.path();
        // The submodule's default branch moves on after the workspace pinned it.
        let subseed = root.join("subseed");
        commit_in(&subseed, "later");
        run(&subseed, &["push", "-q", "origin", "HEAD:main"]);
        let kb = work.join("kb");
        run(&kb, &["fetch", "-q", "origin"]);
        run(&kb, &["checkout", "-q", "-B", "task/x", "origin/main"]);
        // The parent now reports the submodule as modified.
        assert!(run(&work, &["status", "--porcelain"]).contains("kb"));
        let starts = born(&work);
        assert!(starts.born.contains_key("kb"), "{starts:?}");
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &starts).unwrap();
        assert!(repos.iter().all(|(_, s)| *s == RepoState::Untouched), "{repos:?}");
        assert!(is_lost(&repos));
    }

    #[test]
    fn a_submodule_commit_of_the_nodes_own_is_still_work_beside_a_moved_on_default_branch() {
        let (dir, work) = fixture();
        let subseed = dir.path().join("subseed");
        commit_in(&subseed, "later");
        run(&subseed, &["push", "-q", "origin", "HEAD:main"]);
        let kb = work.join("kb");
        run(&kb, &["fetch", "-q", "origin"]);
        run(&kb, &["checkout", "-q", "-B", "task/x", "origin/main"]);
        commit_in(&kb, "mine");
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &no_starts()).unwrap();
        assert_eq!(repos[1].1, RepoState::OwnCommits, "{repos:?}");
        assert!(!is_lost(&repos));
    }

    /// Seen live: a shallow submodule clone whose HEAD is the parent of the
    /// shallow `origin/main` looked one commit ahead of it.
    #[test]
    fn a_commit_hidden_below_a_shallow_boundary_is_not_work() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let upstream = root.join("up");
        std::fs::create_dir(&upstream).unwrap();
        run(&upstream, &["init", "-q", "-b", "main"]);
        for f in ["a", "b", "c"] {
            commit_in(&upstream, f);
        }
        let parent = run(&upstream, &["rev-parse", "HEAD~1"]);
        let url = format!("file://{}", upstream.display());
        let shallow = root.join("shallow");
        run(root, &["clone", "-q", "--depth", "1", &url, shallow.to_str().unwrap()]);
        run(&shallow, &["fetch", "-q", "--depth", "1", "origin", &parent]);
        run(&shallow, &["checkout", "-q", "-b", "t", &parent]);
        assert_eq!(run(&shallow, &["rev-parse", "--is-shallow-repository"]), "true");
        // Without the correction git reports the one commit as not on origin/main.
        assert_eq!(run(&shallow, &["rev-list", "--count", "HEAD", "--not", "origin/main"]), "1");
        let starts = BranchStarts { born: BTreeMap::from([(".".to_string(), parent.clone())]), replaced: BTreeMap::new() };
        let repos = inspect(&Workdir::host(&shallow), Some("t"), &starts).unwrap();
        assert_eq!(repos[0].1, RepoState::Untouched, "{repos:?}");
        // A commit of the node's own on top is still work.
        commit_in(&shallow, "mine");
        let repos = inspect(&Workdir::host(&shallow), Some("t"), &starts).unwrap();
        assert_eq!(repos[0].1, RepoState::OwnCommits, "{repos:?}");
    }

    #[test]
    fn a_merged_branch_deleted_on_origin_is_not_lost_while_it_is_still_here() {
        let (_dir, work) = fixture();
        let starts = born(&work);
        commit_in(&work, "w");
        run(&work, &["checkout", "-q", "main"]);
        run(&work, &["merge", "-q", "--ff-only", "task/x"]);
        commit_in(&work, "later");
        run(&work, &["push", "-q", "origin", "main"]);
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &starts).unwrap();
        assert_eq!(repos[0].1, RepoState::BranchBehindBase, "{repos:?}");
    }

    /// ENG-2287: tod makes the node's branch at the base tip when it makes the
    /// checkout and records that commit; the default branch moves on, and the
    /// branch is then behind it, still at its birth commit. It is no work, in
    /// the checkout or in a submodule.
    #[test]
    fn a_branch_still_at_its_recorded_birth_commit_is_a_stub() {
        let (_dir, work) = fixture();
        let starts = born(&work);
        assert_eq!(starts.born.keys().map(String::as_str).collect::<Vec<_>>(), [".", "kb"]);
        run(&work, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        run(&work.join("kb"), &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        // Others move both default branches on.
        run(&work, &["checkout", "-q", "main"]);
        commit_in(&work, "later");
        run(&work, &["push", "-q", "origin", "main"]);
        run(&work.join("kb"), &["checkout", "-q", "main"]);
        commit_in(&work.join("kb"), "kb-later");
        run(&work.join("kb"), &["push", "-q", "origin", "main"]);
        run(&work, &["checkout", "-q", "task/x"]);
        run(&work.join("kb"), &["checkout", "-q", "task/x"]);
        run(&work, &["fetch", "-q", "origin"]);
        run(&work.join("kb"), &["fetch", "-q", "origin"]);
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &starts).unwrap();
        assert!(repos.iter().all(|(_, s)| *s == RepoState::Untouched), "{repos:?}");
        assert!(is_lost(&repos));
        // With no record, the same checkout proves nothing: a branch behind
        // the default branch is not told from one merged into it.
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &no_starts()).unwrap();
        assert!(!is_lost(&repos), "{repos:?}");
        assert!(matches!(conclude(&repos, 2), Finding::Unproven(_)), "{repos:?}");
    }

    /// Probe 4: a replacement sandbox's checkout is made after the node's first
    /// implementation conversation, from a clone whose `origin` holds the stub
    /// the first checkout pushed, with the default branch moved on. The record
    /// made at the first checkout still says it is a stub.
    #[test]
    fn a_replacement_checkout_of_a_stub_branch_is_a_stub_by_the_first_record() {
        let (dir, work) = fixture();
        let starts = born(&work);
        run(&work, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        run(&work, &["checkout", "-q", "main"]);
        commit_in(&work, "later");
        run(&work, &["push", "-q", "origin", "main"]);
        // The replacement: a fresh clone, on the node's branch as origin has it.
        let fresh = dir.path().join("fresh");
        run(dir.path(), &["clone", "-q", "--recurse-submodules", dir.path().join("ws.git").to_str().unwrap(), fresh.to_str().unwrap()]);
        run(&fresh, &["switch", "-q", "--no-track", "-c", "task/x", "origin/task/x"]);
        // A checkout made over a branch that already exists on origin records nothing.
        assert!(tod_store::fleet::checkout_start::capture(&Workdir::host(&fresh), "task/x").unwrap().is_empty());
        let repos = inspect(&Workdir::host(&fresh), Some("task/x"), &starts).unwrap();
        assert_eq!(repos[0].1, RepoState::Untouched, "{repos:?}");
        // Without the first record it is not proven.
        let repos = inspect(&Workdir::host(&fresh), Some("task/x"), &no_starts()).unwrap();
        assert!(matches!(repos[0].1, RepoState::Unknown(_)), "{repos:?}");
    }

    /// Probe 1: merged by fast-forward, the branch deleted locally and on
    /// origin, HEAD on main: no branch to look at, so nothing is proven. Squash
    /// and rebase merges leave the same.
    #[test]
    fn a_merged_branch_deleted_everywhere_is_unproven_not_lost() {
        let (_dir, work) = fixture();
        let starts = born(&work);
        commit_in(&work, "w");
        run(&work, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        run(&work, &["checkout", "-q", "main"]);
        run(&work, &["merge", "-q", "--ff-only", "task/x"]);
        run(&work, &["push", "-q", "origin", "main"]);
        run(&work, &["branch", "-q", "-D", "task/x"]);
        run(&work, &["push", "-q", "origin", ":refs/heads/task/x"]);
        run(&work, &["fetch", "-q", "--prune", "origin"]);
        for starts in [&starts, &no_starts()] {
            let repos = inspect(&Workdir::host(&work), Some("task/x"), starts).unwrap();
            assert!(matches!(repos[0].1, RepoState::Unknown(_)), "{repos:?}");
            assert!(!is_lost(&repos));
            assert!(matches!(conclude(&repos, 2), Finding::Unproven(_)));
        }
        // A squash merge: main has a commit that is not the branch's.
        let (_dir, work) = fixture();
        let starts = born(&work);
        run(&work, &["checkout", "-q", "main"]);
        commit_in(&work, "squashed");
        run(&work, &["push", "-q", "origin", "main"]);
        run(&work, &["branch", "-q", "-D", "task/x"]);
        run(&work, &["fetch", "-q", "--prune", "origin"]);
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &starts).unwrap();
        assert!(!is_lost(&repos), "{repos:?}");
    }

    /// Probe 2: merged by fast-forward, the branch still here, main not moved
    /// since: the tip is the base's tip. With the record it moved past its
    /// birth, so merged; without, it cannot be told from a stub.
    #[test]
    fn a_fast_forward_merged_branch_at_the_base_tip_is_not_lost() {
        let (_dir, work) = fixture();
        let starts = born(&work);
        commit_in(&work, "w");
        run(&work, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        run(&work, &["checkout", "-q", "main"]);
        run(&work, &["merge", "-q", "--ff-only", "task/x"]);
        run(&work, &["push", "-q", "origin", "main"]);
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &starts).unwrap();
        assert_eq!(repos[0].1, RepoState::BranchBehindBase, "{repos:?}");
        assert!(!is_lost(&repos));
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &no_starts()).unwrap();
        assert!(matches!(repos[0].1, RepoState::Unknown(_)), "{repos:?}");
        assert!(!is_lost(&repos));
    }

    /// Probe 3: nothing depends on commit times, so a merged tip committed on a
    /// clock behind (or ahead of) the app's is no more lost than any other.
    #[test]
    fn a_merged_tip_committed_on_a_skewed_clock_is_not_lost() {
        let (_dir, work) = fixture();
        let starts = born(&work);
        for (when, file) in [("2000-01-01T00:00:00 +0000", "old"), ("2035-01-01T00:00:00 +0000", "future")] {
            std::fs::write(work.join(file), file).unwrap();
            run(&work, &["add", file]);
            let out = Command::new("git")
                .arg("-C")
                .arg(&work)
                .args(["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", file])
                .env("GIT_COMMITTER_DATE", when)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        run(&work, &["checkout", "-q", "main"]);
        run(&work, &["merge", "-q", "--ff-only", "task/x"]);
        run(&work, &["push", "-q", "origin", "main"]);
        run(&work, &["fetch", "-q", "origin"]);
        let repos = inspect(&Workdir::host(&work), Some("task/x"), &starts).unwrap();
        assert!(!is_lost(&repos), "{repos:?}");
    }

    #[test]
    fn a_branch_born_with_work_or_pushed_before_records_no_start() {
        let (_dir, work) = fixture();
        // Pushed before: origin already has it.
        run(&work, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        run(&work, &["fetch", "-q", "origin"]);
        assert!(!born(&work).born.contains_key("."));
        // With work on it, and not pushed.
        let (_dir, work) = fixture();
        commit_in(&work, "w");
        let starts = born(&work);
        assert!(!starts.born.contains_key("."), "{starts:?}");
    }

    #[test]
    fn conclude_says_what_is_proven() {
        let lost = vec![(".".to_string(), RepoState::Untouched)];
        assert!(matches!(conclude(&lost, 2), Finding::Lost(_)));
        let unknown = vec![(".".to_string(), RepoState::Untouched), ("kb".to_string(), RepoState::Unknown("x".into()))];
        assert!(matches!(conclude(&unknown, 2), Finding::Unproven(_)));
        let kept = vec![(".".to_string(), RepoState::OwnCommits), ("kb".to_string(), RepoState::Unknown("x".into()))];
        assert_eq!(conclude(&kept, 2), Finding::Kept);
        assert_eq!(conclude(&[], 2), Finding::Kept);
    }

    #[test]
    fn only_questions_about_the_missing_work_are_taken_for_it() {
        assert!(is_about_lost_work("Restore this task's kb code to the review checkout"));
        assert!(is_about_lost_work("The branch was never pushed"));
        assert!(!is_about_lost_work("The Linear token was rejected (401)"));
    }
}
