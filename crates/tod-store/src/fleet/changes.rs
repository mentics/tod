//! The base a branch is compared against. Runs git, so keep it off the UI
//! thread.

use crate::fleet::Workdir;
use anyhow::{Result, bail};

/// The base a branch is compared against: `origin/HEAD`'s target, else the
/// first of `origin/main`, `main`, `origin/master`, `master` that exists.
pub fn base_ref(dir: &Workdir) -> Result<String> {
    if let Ok(head) = dir.git(&["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"])
        && !head.is_empty()
    {
        return Ok(head);
    }
    for candidate in ["origin/main", "main", "origin/master", "master"] {
        let ok = dir
            .git_output(&["rev-parse", "--verify", "--quiet", &format!("{candidate}^{{commit}}")])
            .is_ok_and(|o| o.status.success());
        if ok {
            return Ok(candidate.to_string());
        }
    }
    bail!("no base branch found in {dir}")
}
