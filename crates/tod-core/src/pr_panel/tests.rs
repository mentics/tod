use std::sync::Arc;

use tod_store::github::{GithubRepo, PrSnapshot, PrStatus, ReviewThread};
use tod_store::outline::{OutlineMutation, types::Capability};
use tod_store::settings::PrReviewBotSettings;

use super::*;
use crate::pr_readiness::{PrFeed, set_feed_override};

fn facts(draft: bool, labels: &[&str], requested: &[&str]) -> PrFacts {
    PrFacts {
        pr: NodePr::new("a", "b", 1),
        draft,
        merged: false,
        review_clean: true,
        not_clean_because: String::new(),
        waiting_on: String::new(),
        labels: labels.iter().map(|s| s.to_string()).collect(),
        only_behind: false,
        requested_reviewers: requested.iter().map(|s| s.to_string()).collect(),
        outstanding: Vec::new(),
        dependency_hold: None,
        head: Some("abc1234".into()),
    }
}

fn open() -> Choice {
    Choice { open: Some(true), ..Choice::default() }
}

fn ask(login: &str) -> Choice {
    Choice { reviewer: Some(login.into()), ..Choice::default() }
}

#[test]
fn a_choice_is_unsent_only_where_it_differs_from_github() {
    let f = facts(true, &["bug", "docs"], &["ann"]);
    let labels = |l: &[&str]| Choice { labels: Some(l.iter().map(|s| s.to_string()).collect()), ..Choice::default() };
    assert!(unsent(&Choice::default(), &f).is_empty());
    assert!(unsent(&labels(&["docs", "bug"]), &f).is_empty());
    assert_eq!(unsent(&labels(&["bug"]), &f), labels(&["bug"]));
    assert_eq!(unsent(&open(), &f), open());
    assert!(unsent(&Choice { open: Some(false), ..Choice::default() }, &f).is_empty());
    assert!(unsent(&ask("Ann"), &f).is_empty());
    let all = Choice { labels: Some(vec!["bug".into(), "docs".into()]), open: Some(true), reviewer: Some("ann".into()) };
    assert_eq!(unsent(&all, &f), open());
}

#[test]
fn what_an_update_does_is_said_in_the_order_it_happens() {
    let mut f = facts(true, &["old"], &[]);
    f.only_behind = true;
    let choice = Choice { labels: Some(vec!["new".into()]), open: Some(true), reviewer: Some("ann".into()) };
    let plan = plan(&f, &choice);
    assert_eq!(plan.question, "Update a/b#1 on GitHub?");
    let starts = ["Merge its base branch", "Add the labels: new.", "Remove the labels: old.", "Mark it ready", "Ask ann to review"];
    assert_eq!(plan.steps.len(), starts.len(), "{:?}", plan.steps);
    assert!(plan.steps.iter().zip(starts).all(|(step, start)| step.starts_with(start)), "{:?}", plan.steps);
    assert_eq!(plan.warning, None);
}

#[test]
fn what_is_not_clear_is_warned_about_before_people_are_asked() {
    let mut f = facts(true, &[], &[]);
    f.outstanding = vec!["tod's own review has not cleared the head abc1234".into()];
    let warning = plan(&f, &open()).warning.expect("a draft that is not clear");
    assert!(warning.contains("refuse to mark it ready") && warning.contains("own review has not cleared"), "{warning}");
    // Labels and going back to a draft never wait.
    let labels = Choice { labels: Some(vec!["x".into()]), ..Choice::default() };
    assert_eq!(plan(&f, &labels).warning, None);
    // Open already: the update asks the reviewer all the same.
    f.draft = false;
    let warning = plan(&f, &ask("ann")).warning.expect("an open one that is not clear");
    assert!(warning.starts_with("Not everything is clear yet"), "{warning}");
    assert_eq!(plan(&f, &Choice { open: Some(false), ..Choice::default() }).warning, None);
    f.dependency_hold = Some("Waiting for release of X-1".into());
    assert!(plan(&f, &ask("ann")).warning.expect("held").contains("send none of it"));
}

struct Source;

fn summary(number: i64, state: PullState) -> PullSummary {
    PullSummary {
        number,
        title: format!("Change {number}"),
        url: format!("https://github.com/acme/app/pull/{number}"),
        state,
        author: None,
        head: "task/x".into(),
        base: "main".into(),
        updated_at: String::new(),
    }
}

impl PullSource for Source {
    fn branch_pulls(&self, _: &GithubRepo, _: &str) -> Result<Vec<PullSummary>, String> {
        panic!("reading the linked pull requests looks in no repository")
    }
    fn open_pulls(&self, _: &GithubRepo) -> Result<Vec<PullSummary>, String> {
        panic!("reading the linked pull requests looks in no repository")
    }
    fn pull(&self, repo: &GithubRepo, number: i64) -> Result<PullSummary, String> {
        match (repo.repo.as_str(), number) {
            ("app", 1) => Ok(summary(1, PullState::Open)),
            ("lib", 2) => Ok(summary(2, PullState::Closed)),
            _ => Err("GitHub: not found".into()),
        }
    }
}

struct Feed;

impl PrFeed for Feed {
    fn snapshot(&self, _: &NodePr) -> Result<PrSnapshot, String> {
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some("blocked".into()),
                behind_by: Some(0),
                checks: Some("failure".into()),
                failing_checks: vec!["lint".into()],
                check_results: vec![("lint".into(), "failure".into()), ("test".into(), "success".into())],
                head_sha: Some("abcdef1".into()),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                open: true,
                draft: false,
                base_ref: Some("main".into()),
                ..Default::default()
            },
            threads: vec![ReviewThread { id: "t1".into(), path: Some("src/a.rs".into()), line: Some(7), resolved: false, outdated: false, comments: Vec::new() }],
            comments: Vec::new(),
            reviews: Vec::new(),
        })
    }
}

fn link(fx: &crate::interview::test_support::Fixture, prs: &[&str]) {
    for mutation in [
        OutlineMutation::EnableCapabilities { node_id: fx.node, capabilities: vec![Capability::Ticket] },
        OutlineMutation::SetNodeTicket { node_id: fx.node, ticket: None, linked_prs: prs.iter().map(|s| s.to_string()).collect() },
    ] {
        fx.fleet.enqueue_outline(mutation).unwrap();
        fx.fleet.writer().flush().unwrap();
    }
}

#[test]
fn every_linked_pull_request_shows_with_what_has_to_clear_and_one_failure_hides_no_other() {
    let fx = crate::interview::test_support::fixture();
    link(&fx, &["https://github.com/acme/app/pull/1", "acme/lib#2", "acme/gone#3", "not a link"]);
    let links = fx.fleet.read(|conn| links(conn, fx.node)).unwrap();
    assert_eq!((links.linked.len(), links.invalid.as_slice()), (3, &["not a link".to_string()][..]));

    let mut settings = tod_store::TodSettings::load(&tod_store::TodPaths::at(&fx.root)).unwrap();
    settings.pr_readiness.bots = vec![PrReviewBotSettings::new("greptile", 4, 10)];
    settings.save(&tod_store::TodPaths::at(&fx.root)).unwrap();
    set_feed_override(Some(Arc::new(Feed)));
    let stand = |pr: &NodePr| {
        let r = pr_actions::read(&fx.root, &fx.fleet, fx.node, pr)?;
        let lines = lines(&r.facts, &r.assessment, &r.own_review);
        Ok(Standing { facts: r.facts, lines, choice: Choice::default(), labels: vec![], reviewers: vec![] })
    };
    let board = load_with(&fx.fleet, fx.node, Which::Linked, &Source, &stand).unwrap();
    set_feed_override(None);

    assert_eq!(board.repos.iter().map(|r| r.heading.as_str()).collect::<Vec<_>>(), ["acme/app", "acme/lib"]);
    assert!(board.warnings.iter().any(|w| w.contains("acme/gone")), "{:?}", board.warnings);
    assert!(board.repos[1].pulls[0].standing.is_none(), "a closed one has nothing to clear");
    let standing = board.repos[0].pulls[0].standing.as_ref().unwrap().as_ref().unwrap();
    let said = |name: &str| standing.lines.iter().find(|l| l.name == name).unwrap_or_else(|| panic!("no {name}: {:?}", standing.lines));
    assert_eq!(said("Checks").text, "Failing: lint");
    assert!(said("Threads").text.contains("src/a.rs:7"));
    assert_eq!(said("Review bot").text, "greptile has not reviewed it");
    assert!(said("tod's review").text.starts_with("Off for"));
    // Why, for a person: no commands and nothing twice.
    let why = standing.not_ready_because().unwrap();
    assert!(why.contains("- 1 review thread is open") && why.contains("- failing: lint"), "{why}");
    assert!(!why.contains("tod-cli") && !why.contains("the pull request itself"), "{why}");
    // It is open while its feedback is not answered: said, with why.
    assert!(standing.facts.ready_warning().is_some_and(|w| w.contains("Review feedback")));
}

#[test]
fn a_pull_request_that_cannot_be_read_says_so_on_its_own_row() {
    let fx = crate::interview::test_support::fixture();
    link(&fx, &["acme/app#1"]);
    let board = load_with(&fx.fleet, fx.node, Which::Linked, &Source, &|_| Err("GitHub: 502".into())).unwrap();
    assert_eq!(board.repos[0].pulls[0].standing, Some(Err("GitHub: 502".into())));
}

#[test]
fn repositories_with_nothing_to_show_say_why() {
    let section = |path: &str, github: Option<&str>, pulls| pull_requests::RepoSection {
        path: path.into(),
        github: github.map(|repo| GithubRepo { owner: "acme".into(), repo: repo.into() }),
        pulls,
    };
    let pulls = NodePulls {
        branch: Some("task/x".into()),
        sections: vec![
            section("", Some("app"), RepoPulls::Listed(vec![])),
            section("vendor/lib", Some("lib"), RepoPulls::Failed("GitHub: 502".into())),
            section("vendor/old", None, RepoPulls::NotGithub { remote: None }),
        ],
        ..Default::default()
    };
    let board = board(Which::Branch, pulls, &[], &|_| panic!("nothing is linked"));
    assert_eq!(board.repos[0].note.as_deref(), Some("No pull request from task/x"));
    assert_eq!(board.repos[1].heading, "vendor/lib · acme/lib");
    assert_eq!(board.repos[1].failed.as_deref(), Some("GitHub: 502"));
    assert_eq!(board.repos[2].note.as_deref(), Some("No remote to open pull requests on"));
}

#[test]
fn a_sent_update_is_noted_as_the_users() {
    let fx = crate::interview::test_support::fixture();
    note(&fx.fleet, fx.node, &facts(true, &["bug"], &[]), &Choice { reviewer: Some("ann".into()), ..open() }).unwrap();
    let entries = fx.fleet.read(|conn| tod_store::node_timeline::TimelineRepo::new(conn).list(fx.node)).unwrap();
    let entry = entries.last().expect("a note");
    assert!(entry.by_user);
    assert_eq!(entry.title, "a/b#1: marked ready for review, asked ann to review");
}
