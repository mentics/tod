//! Whether a node's pull requests are already merged on GitHub, so nothing is
//! left to open, tend, review or check (`doc/lifecycle/pr-readiness.md`,
//! "Merged pull requests").
//!
//! The one answer the autopilot, the gates and the daemon's look at stopped
//! nodes share. A merged pull request is a fact about the node: from `pr` on it
//! moves the node forward with no agent, whatever the pull request's checks (or
//! tod's own configured ones) say about it.

use anyhow::Result;
use rusqlite::Connection;
use tod_store::github::NodePrRepo;
use tod_store::phase::PhaseRepo;
use uuid::Uuid;

/// The states whose work is a pull request that has not been merged yet.
pub const STATES: [&str; 4] = ["pr", "pr_draft", "pr_review", "approved"];

/// What [`look`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Merge {
    /// Something is left: no pull request, one that is not merged, a pushed
    /// branch without one, or (in `pr`) a merge from before this stay.
    Unsettled,
    /// Every linked pull request is merged; the line says which.
    Merged(String),
    /// GitHub could not say, and why. Never taken as "not merged".
    Unreadable(String),
}

/// Whether every pull request linked to `node`, which is in `state`, is merged.
///
/// One open pull request among several is [`Merge::Unsettled`], and so is a
/// branch the node pushed that has no pull request yet. In `pr` each merge must
/// also be from this stay: a node sent back after its pull request merged comes
/// to `pr` again with new work, which the old merge does not hold.
///
/// Reads GitHub: call it through `FleetStore::read_detached`.
pub fn look(conn: &Connection, node: Uuid, state: &str) -> Result<Merge> {
    if !STATES.contains(&state) {
        return Ok(Merge::Unsettled);
    }
    let links = NodePrRepo::new(conn).read(node)?;
    if links.prs.is_empty() || !links.unrecognized.is_empty() {
        return Ok(Merge::Unsettled);
    }
    let data_root = conn
        .path()
        .and_then(|path| std::path::Path::new(path).parent())
        .ok_or_else(|| anyhow::anyhow!("the store has no path, so its GitHub credentials cannot be found"))?;
    let Some(feed) = crate::pr_readiness::feed_for(data_root) else {
        return Ok(Merge::Unreadable(
            "GitHub credentials are not set up, so whether the pull requests are merged cannot be read".to_string(),
        ));
    };
    for pr in &links.prs {
        match feed.status(pr) {
            Ok(status) if status.merged => {}
            Ok(_) => return Ok(Merge::Unsettled),
            Err(err) => return Ok(Merge::Unreadable(format!("could not read {}: {err}", pr.url))),
        }
    }
    if state == "pr" {
        let since = PhaseRepo::new(conn).stay_started_at(node)?.unwrap_or(0);
        for pr in &links.prs {
            let merge = match feed.merge(pr) {
                Ok(merge) => merge,
                Err(err) => return Ok(Merge::Unreadable(format!("could not read when {} was merged: {err}", pr.url))),
            };
            let Some(at) = merge.merged_at.as_deref() else {
                return Ok(Merge::Unreadable(format!("GitHub does not say when {} was merged", pr.url)));
            };
            let at = match chrono::DateTime::parse_from_rfc3339(at) {
                Ok(at) => at.timestamp(),
                Err(err) => {
                    return Ok(Merge::Unreadable(format!("GitHub's merge time `{at}` for {} cannot be read: {err}", pr.url)));
                }
            };
            // GitHub's times are whole seconds.
            if at < since.div_euclid(1000) {
                return Ok(Merge::Unsettled);
            }
        }
    }
    if let Some(prefix) = crate::pr_readiness::node_branch_prefix(conn, node)? {
        let others = crate::pr_readiness::branches_of_other_nodes(conn, node)?;
        match crate::pr_readiness::unlinked_branches(feed.as_ref(), &links.prs, &prefix, &others) {
            Ok(found) if found.is_empty() => {}
            Ok(_) => return Ok(Merge::Unsettled),
            Err(err) => {
                return Ok(Merge::Unreadable(format!(
                    "could not look for pushed branches without a pull request: {err}"
                )));
            }
        }
    }
    let urls: Vec<&str> = links.prs.iter().map(|pr| pr.url.as_str()).collect();
    Ok(Merge::Merged(format!("{} already merged.", if urls.len() == 1 {
        format!("{} is", urls[0])
    } else {
        format!("{} are", urls.join(", "))
    })))
}

/// Whether the commands configured for `state` have nothing left to check,
/// because the work they would check is merged. GitHub is read only when there
/// are any. A look that fails leaves them standing: the gate's own pull request
/// criteria name the failure.
pub fn waives_checks(conn: &Connection, node: Uuid, state: &str) -> Result<bool> {
    if !STATES.contains(&state) || crate::checks::configured(conn, node, state)?.is_empty() {
        return Ok(false);
    }
    Ok(matches!(look(conn, node, state)?, Merge::Merged(_)))
}
