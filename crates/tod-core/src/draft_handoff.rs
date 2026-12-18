//! The user's step on a ready draft (`doc/redesign/supervision.md`,
//! REQ-BLOCKERS-01): read the draft, then mark it ready with a reviewer and a
//! priority, or send it back with a note. Any view (Resolve blockers today)
//! calls these off its UI thread; none talks to GitHub itself.

use std::path::Path;

use tod_store::fleet::FleetStore;
use tod_store::github::{NodePr, NodePrRepo};
use tod_store::outline::repos::NodeRepo;
use uuid::Uuid;

use crate::pr_actions::PrFacts;

/// Someone who can be asked to review the draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reviewer {
    pub login: String,
    /// The name, then the login.
    pub label: String,
}

/// The brief's types, for frontends that reach the store only through here.
pub use tod_store::brief_diagram::{Diagram as BriefDiagram, Part as BriefPart};
pub use tod_store::draft_briefs::DraftBrief;

/// A task's open draft, as the user decides on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub url: String,
    /// GitHub's suggestions first.
    pub reviewers: Vec<Reviewer>,
    /// The repository's priority labels ([`is_priority`]).
    pub priorities: Vec<String>,
    /// The priority label the pull request has now.
    pub priority: Option<String>,
    /// Why it is ready: what tod cleared on its head.
    pub why_ready: String,
    /// Anything that still argues against marking it ready.
    pub warnings: Vec<String>,
    /// What changed, as the PR agent wrote it (`tod_store::draft_briefs`).
    pub brief: Option<tod_store::draft_briefs::DraftBrief>,
    /// The draft's head has moved past the brief.
    pub brief_stale: bool,
}

/// Why the draft is ready, and what still argues against it.
fn readiness(facts: &crate::pr_actions::PrFacts) -> (String, Vec<String>) {
    let mut warnings = Vec::new();
    if !facts.review_clean && !facts.not_clean_because.trim().is_empty() {
        warnings.push(facts.not_clean_because.trim().to_string());
    }
    warnings.extend(facts.outstanding.iter().map(|o| format!("Not cleared: {o}")));
    if let Some(hold) = &facts.dependency_hold {
        warnings.push(format!("Held for: {hold}"));
    }
    if facts.only_behind {
        warnings.push("It is behind its base; marking it ready merges the base in first.".into());
    }
    let why = if warnings.is_empty() {
        "tod's review of its head is clean, its checks pass, and nothing is left for an agent.".to_string()
    } else {
        "Nothing is left for an agent, but see the warnings.".to_string()
    };
    (why, warnings)
}

/// Whether a repository label sets a priority: it names "priority", or is
/// `P0`–`P4` (alone or followed by a separator, as in `P1 - high`).
pub fn is_priority(label: &str) -> bool {
    let lower = label.trim().to_ascii_lowercase();
    if lower.contains("priority") {
        return true;
    }
    let mut chars = lower.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some('p'), Some('0'..='4'), None | Some(' ' | '-' | ':' | '_' | '/'))
    )
}

/// The labels with the priority replaced by `priority` (`None` removes it).
pub fn with_priority(labels: &[String], priority: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = labels.iter().filter(|label| !is_priority(label)).cloned().collect();
    out.extend(priority.map(str::to_string));
    out
}

/// The task's open draft pull request and what tod knows of it.
fn open_draft(root: &Path, fleet: &FleetStore, node: Uuid) -> Result<(NodePr, PrFacts), String> {
    let links = fleet
        .read(|conn| NodePrRepo::new(conn).read(node))
        .map_err(|error| format!("reading the task's pull requests: {error}"))?;
    let mut failed = Vec::new();
    for pr in links.prs {
        match crate::pr_actions::load(root, fleet, node, &pr) {
            Ok(facts) if facts.draft && !facts.merged => return Ok((pr, facts)),
            Ok(_) => {}
            Err(error) => failed.push(format!("{}: {error}", pr.url)),
        }
    }
    if failed.is_empty() {
        Err("This task has no open draft pull request.".into())
    } else {
        Err(failed.join("; "))
    }
}

/// Read the task's open draft, with the reviewers and priorities to offer
/// (remembered lists, else read from GitHub).
pub fn read(root: &Path, fleet: &FleetStore, node: Uuid) -> Result<Draft, String> {
    let (pr, facts) = open_draft(root, fleet, node)?;
    let mut reviewers = match crate::pr_choices::reviewers(root, &pr)? {
        Some(list) => list,
        None => crate::pr_actions::refresh_reviewers(root, &pr)?,
    };
    let labels = match crate::pr_choices::labels(root, &pr)? {
        Some(list) => list,
        None => crate::pr_actions::refresh_labels(root, &pr)?,
    };
    reviewers.sort_by_key(|r| !r.suggested);
    let brief = fleet
        .read(|conn| tod_store::draft_briefs::latest(conn, node))
        .map_err(|error| format!("reading the draft's brief: {error}"))?;
    Ok(Draft {
        url: pr.url.clone(),
        reviewers: reviewers
            .into_iter()
            .map(|r| Reviewer {
                label: match &r.name {
                    Some(name) if !name.is_empty() => format!("{name} ({})", r.login),
                    _ => r.login.clone(),
                },
                login: r.login,
            })
            .collect(),
        priorities: labels.into_iter().map(|l| l.name).filter(|l| is_priority(l)).collect(),
        priority: facts.labels.iter().find(|l| is_priority(l)).cloned(),
        why_ready: readiness(&facts).0,
        warnings: readiness(&facts).1,
        brief_stale: match (&brief, &facts.head) {
            (Some(brief), Some(head)) => !tod_store::draft_briefs::covers(brief, head),
            _ => false,
        },
        brief,
    })
}

/// Mark the task's draft ready, ask `reviewer` (a login), and set the
/// priority label, as the task panel's Update PR does; then note it on the
/// task's Activity as the user's. Can't be undone: the reviewer is asked.
pub fn mark_ready(root: &Path, fleet: &FleetStore, node: Uuid, reviewer: &str, priority: Option<&str>) -> Result<(), String> {
    let (pr, facts) = open_draft(root, fleet, node)?;
    let choice = crate::pr_choices::Choice {
        labels: Some(with_priority(&facts.labels, priority)),
        open: Some(true),
        reviewer: Some(reviewer.to_string()),
    };
    crate::pr_actions::update(root, fleet, node, &pr, &choice)?;
    crate::pr_readiness::forget_snapshot(&pr);
    let note = || -> anyhow::Result<()> {
        let phase = fleet.read(|conn| NodeRepo::new(conn).get_lifecycle(node))?.unwrap_or_default();
        let mut entry = tod_store::node_timeline::TimelineEntry::new(
            node,
            tod_store::node_timeline::KIND_NOTE,
            &phase,
            format!("Marked ready for review and asked {reviewer}"),
            false,
            match priority {
                Some(label) => format!("{}, priority {label}", pr.url),
                None => pr.url.clone(),
            },
        );
        entry.by_user = true;
        fleet.enqueue(tod_store::fleet::FleetMutation::RecordTimeline(Box::new(entry)))?;
        fleet.writer().flush()?;
        Ok(())
    };
    note().map_err(|error| format!("It was marked ready, but noting it on the task's Activity failed: {error:#}"))
}

/// Send the task back to implementation with the user's note: the user's own
/// move, as the phase chip makes it.
pub fn send_back(fleet: &FleetStore, node: Uuid, note: &str) -> Result<(), String> {
    let note = note.trim();
    if note.is_empty() {
        return Err("Say what to change before sending it back.".into());
    }
    crate::lifecycle::operator::perform_user_move(
        node,
        "active",
        Some(note),
        |mutation| {
            fleet.enqueue_outline(mutation)?;
            fleet.writer().flush()?;
            Ok(())
        },
        || {
            fleet.reload_if_stale()?;
            Ok(fleet.read(|conn| NodeRepo::new(conn).get_lifecycle(node))?.unwrap_or_default())
        },
    )
    .map(|_| ())
    .map_err(|error| format!("{error:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_labels_are_recognised() {
        for label in ["priority: high", "Priority", "P1", "p0", "P2 - medium", "P3: low"] {
            assert!(is_priority(label), "{label}");
        }
        for label in ["bug", "P10", "perf", "Pr", "enhancement"] {
            assert!(!is_priority(label), "{label}");
        }
    }

    #[test]
    fn setting_a_priority_replaces_the_old_one() {
        let labels = vec!["bug".to_string(), "P2".to_string()];
        assert_eq!(with_priority(&labels, Some("P1")), ["bug", "P1"]);
        assert_eq!(with_priority(&labels, None), ["bug"]);
    }
}
