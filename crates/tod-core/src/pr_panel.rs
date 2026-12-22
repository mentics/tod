//! A task's pull requests as its inspector shows them: every one linked to the
//! task (and, when asked, every one in the repositories of its work,
//! submodules included), where each stands (state, checks, review threads, the
//! bots' reviews, tod's own review of the head), and the choices to send to
//! GitHub (labels, open or draft, a reviewer).
//!
//! It puts together `pull_requests` (which there are), `pr_actions` (how each
//! stands, and the update) and `pr_choices` (what was chosen and not sent).
//! What an update would do to a pull request other people see is said first
//! ([`plan`]). Everything but [`links`] and the pure functions calls GitHub:
//! off the UI thread.

use std::path::Path;

use rusqlite::Connection;
use tod_store::fleet::FleetStore;
use tod_store::github::{NodePr, NodePrRepo, PullState, PullSummary, RepoLabel, Reviewer};
use tod_store::outline::repos::NodeRepo;
use uuid::Uuid;

use crate::pr_actions::{self, PrFacts};
use crate::pr_choices::{self, Choice};
use crate::pr_readiness::{Assessment, BotStanding, HumanReview, pr_label};
use crate::pull_requests::{self, NodePulls, PullScope, PullSource, RepoPulls};

/// The lifecycle states whose pull requests the controls act on.
pub fn is_pr_phase(lifecycle: &str) -> bool {
    matches!(lifecycle, "pr" | "pr_draft" | "pr_review")
}

/// What the data root says of a task's pull requests, without GitHub.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Links {
    pub linked: Vec<NodePr>,
    /// The task's links that name no pull request, as written.
    pub invalid: Vec<String>,
    pub phase: String,
    /// The task has a repository to look in.
    pub has_files: bool,
}

impl Links {
    /// The controls are offered, and GitHub is read without being asked.
    pub fn active(&self) -> bool {
        is_pr_phase(&self.phase)
    }

    /// There is something to show or to look for.
    pub fn any(&self) -> bool {
        self.has_files || !self.linked.is_empty() || !self.invalid.is_empty()
    }
}

pub fn links(conn: &Connection, node: Uuid) -> anyhow::Result<Links> {
    let read = NodePrRepo::new(conn).read(node)?;
    Ok(Links {
        linked: read.prs,
        invalid: read.unrecognized,
        phase: NodeRepo::new(conn).get_lifecycle(node)?.unwrap_or_default(),
        has_files: tod_store::fleet::node_actions::resolve_files_for_node(conn, &node.to_string())?.is_some(),
    })
}

/// Which pull requests to read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Which {
    /// The ones linked to the task. Asks GitHub only: no git, so it never
    /// wakes a sandbox.
    #[default]
    Linked,
    /// Also every one from the task's branch, in each repository of its work.
    Branch,
    /// Every open one in those repositories, whichever branch it is from.
    AllOpen,
}

/// How a line of a pull request's standing reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// Nothing left to do about it.
    Clear,
    /// Someone or something has to act on it.
    Attention,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub name: &'static str,
    pub text: String,
    pub tone: Tone,
}

/// A linked, unfinished pull request, read in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub facts: PrFacts,
    pub lines: Vec<Line>,
    /// What was chosen and GitHub does not have yet.
    pub choice: Choice,
    /// What the controls offer: remembered, read from GitHub the first time.
    pub labels: Vec<RepoLabel>,
    pub reviewers: Vec<Reviewer>,
}

impl Standing {
    /// Whether it can go to a person, in a few words.
    pub fn ready_line(&self) -> Line {
        let (text, tone) = match &self.facts {
            f if f.dependency_hold.is_some() => ("Waiting on releases".to_string(), Tone::Attention),
            f if !f.review_clean => (f.waiting_on.clone(), Tone::Attention),
            f if !f.outstanding.is_empty() => ("Not cleared by tod yet".to_string(), Tone::Attention),
            f if f.draft => ("Ready to open and assign".to_string(), Tone::Clear),
            _ => ("Clear".to_string(), Tone::Clear),
        };
        Line { name: "Readiness", text, tone }
    }

    /// Why it is not ready, in full.
    pub fn not_ready_because(&self) -> Option<String> {
        let mut why: Vec<String> = self.facts.dependency_hold.iter().cloned().collect();
        if !self.facts.review_clean && !self.facts.not_clean_because.trim().is_empty() {
            why.push(self.facts.not_clean_because.trim().to_string());
        }
        // An open one says this in its warning.
        if self.facts.draft {
            // Both are said already.
            let itself = crate::pr_actions::itself(&self.facts);
            let said = |o: &&String| Some(*o) == self.facts.dependency_hold.as_ref() || **o == itself;
            why.extend(self.facts.outstanding.iter().filter(|o| !said(o)).map(|o| format!("- {o}")));
        }
        (!why.is_empty()).then(|| why.join("\n"))
    }
}

/// One pull request of the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pull {
    pub pr: NodePr,
    pub summary: PullSummary,
    /// For one linked to the task and neither merged nor closed: how it
    /// stands, or why that could not be read.
    pub standing: Option<Result<Standing, String>>,
}

/// One repository of the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    /// `path · owner/repo`; the path only for a submodule.
    pub heading: String,
    pub pulls: Vec<Pull>,
    /// Why there are none.
    pub note: Option<String>,
    /// GitHub could not list them.
    pub failed: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Board {
    pub which: Which,
    pub branch: Option<String>,
    pub repos: Vec<Repo>,
    pub warnings: Vec<String>,
}

impl Board {
    pub fn pull_mut(&mut self, pr: &NodePr) -> Option<&mut Pull> {
        self.repos.iter_mut().flat_map(|r| &mut r.pulls).find(|p| p.pr.same_as(pr))
    }
}

/// Read a task's pull requests from GitHub. One that cannot be read says so on
/// its own row. `again` asks GitHub anew about the ones already looked at.
pub fn load(root: &Path, fleet: &FleetStore, node: Uuid, which: Which, again: bool) -> Result<Board, String> {
    if again {
        let linked = fleet.read(|conn| links(conn, node)).map_err(|error| format!("{error:#}"))?.linked;
        linked.iter().for_each(crate::pr_readiness::forget_snapshot);
    }
    let source = pull_requests::GithubPulls::from_data_root(root).ok_or_else(|| pull_requests::NO_TOKEN.to_string())?;
    load_with(fleet, node, which, &source, &|pr| standing(root, fleet, node, pr))
}

fn load_with(
    fleet: &FleetStore,
    node: Uuid,
    which: Which,
    source: &dyn PullSource,
    standing: &dyn Fn(&NodePr) -> Result<Standing, String>,
) -> Result<Board, String> {
    let mut target = fleet
        .read(|conn| pull_requests::read_target(conn, node))
        .map_err(|error| format!("Could not read the task's pull requests: {error:#}"))?;
    let linked = target.linked.clone();
    let scope = match which {
        Which::Linked | Which::Branch => PullScope::Branch,
        Which::AllOpen => PullScope::AllOpen,
    };
    if which == Which::Linked {
        target.files = None;
        if linked.is_empty() {
            return Ok(Board::default());
        }
    }
    let pulls = pull_requests::load_with(target, scope, source)?;
    Ok(board(which, pulls, &linked, standing))
}

fn board(which: Which, pulls: NodePulls, linked: &[NodePr], standing: &dyn Fn(&NodePr) -> Result<Standing, String>) -> Board {
    let branch = pulls.branch;
    let repos = pulls
        .sections
        .into_iter()
        .map(|section| {
            let heading = match (&section.github, section.path.is_empty()) {
                (Some(github), true) => github.to_string(),
                (Some(github), false) => format!("{} · {github}", section.path),
                (None, true) => "This repository".to_string(),
                (None, false) => section.path.clone(),
            };
            let mut repo = Repo { heading, pulls: Vec::new(), note: None, failed: None };
            match section.pulls {
                RepoPulls::Listed(list) => {
                    if list.is_empty() {
                        repo.note = Some(match (which, &branch) {
                            (Which::AllOpen, _) => "No open pull request".to_string(),
                            (_, Some(branch)) => format!("No pull request from {branch}"),
                            (_, None) => "No pull request".to_string(),
                        });
                    }
                    let github = section.github;
                    repo.pulls = list
                        .into_iter()
                        .filter_map(|summary| {
                            let github = github.as_ref()?;
                            let mut pr = NodePr::new(&github.owner, &github.repo, summary.number);
                            let own = linked.iter().find(|l| l.same_as(&pr));
                            if let Some(own) = own {
                                pr = own.clone();
                            }
                            let standing = (own.is_some() && !summary.state.is_terminal()).then(|| standing(&pr));
                            Some(Pull { pr, summary, standing })
                        })
                        .collect();
                }
                RepoPulls::NotGithub { remote: Some(remote) } => repo.note = Some(format!("Not on GitHub: {remote}")),
                RepoPulls::NotGithub { remote: None } => repo.note = Some("No remote to open pull requests on".into()),
                RepoPulls::NoBranch => repo.note = Some("Not on a branch".into()),
                RepoPulls::Failed(error) => repo.failed = Some(error),
            }
            repo
        })
        .collect();
    Board { which, branch, repos, warnings: pulls.warnings }
}

/// How `pr` stands, with what its controls offer. What GitHub already has is
/// dropped from the kept choice.
fn standing(root: &Path, fleet: &FleetStore, node: Uuid, pr: &NodePr) -> Result<Standing, String> {
    let reading = pr_actions::read(root, fleet, node, pr)?;
    let mut facts = reading.facts;
    facts.labels = pr_actions::labels(root, pr)?;
    let lines = lines(&facts, &reading.assessment, &reading.own_review);
    let labels = match pr_choices::labels(root, pr)? {
        Some(labels) => labels,
        None => pr_actions::refresh_labels(root, pr)?,
    };
    let reviewers = match pr_choices::reviewers(root, pr)? {
        Some(people) => people,
        None => pr_actions::refresh_reviewers(root, pr)?,
    };
    Ok(Standing { choice: unsent(&pr_choices::choice(root, pr)?, &facts), facts, lines, labels, reviewers })
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Where each thing that has to clear stands.
fn lines(facts: &PrFacts, a: &Assessment, own: &tod_store::OwnReviewState) -> Vec<Line> {
    let mut out = Vec::new();
    let mut say = |name, text: String, tone| out.push(Line { name, text, tone });

    let passed = a.check_results.iter().filter(|(_, r)| matches!(r.as_str(), "success" | "neutral" | "skipped")).count();
    if !a.failing_checks.is_empty() {
        let running = if a.checks_running { "; others still running" } else { "" };
        say("Checks", format!("Failing: {}{running}", a.failing_checks.join(", ")), Tone::Attention);
    } else if a.checks_running || a.checks.as_deref() == Some("pending") {
        say("Checks", format!("Running; {passed} of {} passed", a.check_results.len()), Tone::Plain);
    } else if a.checks.is_none() {
        say("Checks", "None on this commit".into(), Tone::Plain);
    } else {
        say("Checks", if a.check_results.is_empty() { "Passed".into() } else { format!("{passed} passed") }, Tone::Clear);
    }
    for failure in &a.base_failures {
        say("Checks", format!("{} fails the same way on {}", failure.check, failure.base_branch), Tone::Plain);
    }
    for (check, why) in &a.base_notes {
        say("Checks", format!("{check} could not be compared with the base branch: {why}"), Tone::Plain);
    }

    if a.open_threads.is_empty() {
        say("Threads", "No open review thread".into(), Tone::Clear);
    } else {
        let named: Vec<String> = a
            .open_threads
            .iter()
            .map(|t| {
                let at = match (&t.path, t.line) {
                    (Some(path), Some(line)) => format!("{path}:{line}"),
                    (Some(path), None) => path.clone(),
                    _ => "the pull request".to_string(),
                };
                let by = t.reviewer.as_deref().map(|r| format!(" by {r}")).unwrap_or_default();
                format!("- {at}{by}")
            })
            .collect();
        say(
            "Threads",
            format!("{}\n{}", plural(a.open_threads.len(), "open review thread", "open review threads"), named.join("\n")),
            Tone::Attention,
        );
    }

    for bot in &a.bots {
        let (name, min) = (&bot.settings.name, bot.settings.min_score);
        let (text, tone) = match &bot.standing {
            BotStanding::Current { score } if *score >= min => (format!("{name}: {score}, needs {min}"), Tone::Clear),
            BotStanding::Current { score } => (format!("{name}: {score}, needs {min}"), Tone::Attention),
            BotStanding::Stale { last_score: Some(score) } => {
                (format!("{name} has not reviewed this commit (an earlier one scored {score}, needs {min})"), Tone::Plain)
            }
            BotStanding::Stale { last_score: None } => (format!("{name} has not reviewed this commit"), Tone::Plain),
            BotStanding::Missing => (format!("{name} has not reviewed it"), Tone::Plain),
        };
        say("Review bot", text, tone);
    }
    for fallback in &a.fallbacks {
        say("Review bot", fallback.note(), Tone::Plain);
    }
    for skipped in &a.draft_skipped {
        say("Review bot", skipped.note(), Tone::Plain);
    }

    if own.enabled {
        let head = facts.head.as_deref().map_or("the head (GitHub named none)".to_string(), |h| crate::pr_pushes::short(h).to_string());
        if own.cleared(facts.head.as_deref()) {
            say("tod's review", format!("Clean at {head}"), Tone::Clear);
        } else {
            say("tod's review", format!("Has not cleared {head}"), Tone::Attention);
        }
    } else {
        say("tod's review", "Off for draft pull requests on this task".into(), Tone::Plain);
    }

    if a.conflicted() {
        say("Base", "Conflicts with its base branch".into(), Tone::Attention);
    } else if a.behind() {
        say("Base", "Behind its base branch".into(), Tone::Plain);
    }

    match a.human_review {
        HumanReview::Approved => say("People", "Approved".into(), Tone::Clear),
        HumanReview::ChangesRequested { .. } => say("People", "Changes requested".into(), Tone::Attention),
        HumanReview::Pending if !a.requested_reviewers.is_empty() => {}
        HumanReview::Pending => say("People", "Nobody asked to review".into(), Tone::Plain),
    }
    if !a.requested_reviewers.is_empty() {
        say("People", format!("Review requested from {}", a.requested_reviewers.join(", ")), Tone::Plain);
    }
    let comments = a.unanswered_review_comments().len();
    if comments > 0 {
        say("People", format!("{} to answer", plural(comments, "comment", "comments")), Tone::Attention);
    }
    out
}

fn same_labels(a: &[String], b: &[String]) -> bool {
    let sorted = |l: &[String]| {
        let mut l = l.to_vec();
        l.sort();
        l
    };
    sorted(a) == sorted(b)
}

/// `choice` without the parts GitHub already has.
pub fn unsent(choice: &Choice, facts: &PrFacts) -> Choice {
    Choice {
        labels: choice.labels.clone().filter(|l| !same_labels(l, &facts.labels)),
        open: choice.open.filter(|open| *open != facts.is_open()),
        reviewer: choice
            .reviewer
            .clone()
            .filter(|r| !facts.requested_reviewers.iter().any(|q| q.eq_ignore_ascii_case(r))),
    }
}

/// What sending a choice does, said before it is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub question: String,
    /// What happens on GitHub, in order.
    pub steps: Vec<String>,
    /// What is not clear, when the change puts it before people anyway.
    pub warning: Option<String>,
}

/// Every state a pull request can be in, in the order they are offered.
pub const STATES: [PullState; 4] = [PullState::Open, PullState::Draft, PullState::Merged, PullState::Closed];

/// What [`send`] would do to a pull request that stands as `facts`.
pub fn plan(facts: &PrFacts, choice: &Choice) -> Plan {
    let choice = unsent(choice, facts);
    let mut steps = Vec::new();
    if facts.only_behind {
        steps.push("Merge its base branch into it first: it is behind.".to_string());
    }
    if let Some(labels) = &choice.labels {
        let list = |l: Vec<&String>| l.into_iter().map(String::as_str).collect::<Vec<_>>().join(", ");
        let added = list(labels.iter().filter(|l| !facts.labels.contains(l)).collect());
        let removed = list(facts.labels.iter().filter(|l| !labels.contains(l)).collect());
        if !added.is_empty() {
            steps.push(format!("Add the labels: {added}."));
        }
        if !removed.is_empty() {
            steps.push(format!("Remove the labels: {removed}."));
        }
    }
    match choice.open {
        Some(true) => steps.push("Mark it ready for review. Everyone watching the repository is told.".into()),
        Some(false) => steps.push("Turn it back into a draft.".into()),
        None => {}
    }
    if let Some(login) = &choice.reviewer {
        steps.push(format!("Ask {login} to review it. GitHub notifies them, which can't be undone."));
    }
    let opening = choice.open == Some(true);
    let to_people = opening || choice.reviewer.is_some();
    let mut left = facts.outstanding.clone();
    if !facts.review_clean && left.is_empty() {
        left.push(facts.waiting_on.clone());
    }
    let refused = to_people && ((!facts.review_clean && facts.draft) || (opening && !left.is_empty()));
    let warning = (to_people && !left.is_empty()).then(|| {
        let list = left.join("\n- ");
        if facts.dependency_hold.is_some() {
            format!("tod will refuse this, and send none of it, until this is clear. Outstanding when last read:\n- {list}")
        } else if refused {
            let what = if opening { "mark it ready" } else { "ask for a review" };
            format!("tod will refuse to {what} until this is clear. Anything listed before it is still sent. Outstanding when last read:\n- {list}")
        } else {
            format!("Not everything is clear yet. Outstanding when last read:\n- {list}")
        }
    });
    Plan { question: format!("Update {} on GitHub?", pr_label(&facts.pr)), steps, warning }
}

/// Send `choice` to GitHub and note it on the task's Activity as the user's.
/// What was sent before a failure stays sent.
pub fn send(root: &Path, fleet: &FleetStore, node: Uuid, facts: &PrFacts, choice: &Choice) -> Result<(), String> {
    let pr = &facts.pr;
    let sent = pr_actions::update(root, fleet, node, pr, choice);
    crate::pr_readiness::forget_snapshot(pr);
    sent?;
    note(fleet, node, facts, choice).map_err(|error| format!("It was updated, but noting it on the task's Activity failed: {error:#}"))
}

fn note(fleet: &FleetStore, node: Uuid, facts: &PrFacts, choice: &Choice) -> anyhow::Result<()> {
    let choice = unsent(choice, facts);
    let mut did = Vec::new();
    match choice.open {
        Some(true) => did.push("marked ready for review".to_string()),
        Some(false) => did.push("turned back into a draft".to_string()),
        None => {}
    }
    did.extend(choice.reviewer.iter().map(|login| format!("asked {login} to review")));
    did.extend(choice.labels.iter().map(|l| if l.is_empty() { "removed the labels".to_string() } else { format!("set the labels to {}", l.join(", ")) }));
    let phase = fleet.read(|conn| NodeRepo::new(conn).get_lifecycle(node))?.unwrap_or_default();
    let mut entry = tod_store::node_timeline::TimelineEntry::new(
        node,
        tod_store::node_timeline::KIND_NOTE,
        &phase,
        format!("{}: {}", pr_label(&facts.pr), did.join(", ")),
        false,
        facts.pr.url.clone(),
    );
    entry.by_user = true;
    fleet.enqueue(tod_store::fleet::FleetMutation::RecordTimeline(Box::new(entry)))?;
    fleet.writer().flush()?;
    Ok(())
}

/// The state's word, as a person reads it.
pub fn state_word(state: PullState) -> &'static str {
    match state {
        PullState::Open => "Open",
        PullState::Draft => "Draft",
        PullState::Merged => "Merged",
        PullState::Closed => "Closed",
    }
}

/// `login (name) · suggested`.
pub fn reviewer_words(reviewer: &Reviewer) -> String {
    let name = reviewer.name.as_deref().filter(|n| !n.is_empty()).map(|n| format!(" ({n})")).unwrap_or_default();
    format!("{}{name}{}", reviewer.login, if reviewer.suggested { " · suggested" } else { "" })
}

#[cfg(test)]
mod tests;
