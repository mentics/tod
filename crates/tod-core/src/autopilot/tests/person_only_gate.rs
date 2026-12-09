//! Gap 168: a `pr_draft` gate that fails only on what a person does (mark the
//! draft ready, put a reviewer on it) is a wait for that step, never a stopped
//! run; and work the agent owes on the pull request (a conflict with its base)
//! is done before the gate is read, never reported as that person's failure.

use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(super) fn restore_draft_gate(fx: &Fixture) {
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    let changed = conn.execute("UPDATE gate_criteria SET active = 1 WHERE from_state = 'pr_draft'", []).unwrap();
    assert!(changed > 0, "the pr_draft gate has criteria");
    drop(conn);
    fx.fleet.reload_if_stale().unwrap();
}

/// A draft pull request with no reviewer; in conflict with its base while
/// `conflicting` is set and the agent has taken only its entry turn.
pub(super) struct Draft {
    pub(super) conflicting: Arc<AtomicBool>,
    pub(super) turns: Arc<AtomicUsize>,
}

impl crate::pr_readiness::PrFeed for Draft {
    fn viewer_login(&self) -> Result<String, String> {
        Ok("tod-test-user".to_string())
    }
    fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
        use tod_store::github::{PrSnapshot, PrStatus};
        let conflict = self.conflicting.load(Ordering::SeqCst) && self.turns.load(Ordering::SeqCst) < 2;
        Ok(PrSnapshot {
            status: PrStatus {
                mergeable: Some(!conflict),
                mergeable_state: Some(if conflict { "dirty" } else { "blocked" }.into()),
                behind_by: Some(0),
                checks: Some("success".into()),
                head_sha: Some(format!("{:07}", self.turns.load(Ordering::SeqCst) + 1)),
                head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                draft: true,
                open: true,
                ..Default::default()
            },
            threads: vec![],
            comments: vec![],
            reviews: vec![],
        })
    }
}

/// Flips the pull request into a conflict the first time the babysitter says
/// it is clear: the base moved while its own work ran.
pub(super) struct BaseMoves(pub(super) Arc<AtomicBool>, pub(super) Arc<AtomicUsize>);

impl StepHook for BaseMoves {
    fn at(&mut self, _: &FleetStore, _: Boundary) -> Result<Option<String>> {
        Ok(None)
    }
    fn waiting(&mut self, on: Option<&str>, _: Option<i64>) {
        if on.is_none() && self.1.load(Ordering::SeqCst) >= 1 {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}

fn node_on_a_draft(conflicting: Arc<AtomicBool>) -> (Fixture, FakeAgent, Arc<AtomicUsize>) {
    let fx = bare();
    retire_outside_criteria(&fx);
    restore_draft_gate(&fx);
    let turns = Arc::new(AtomicUsize::new(0));
    crate::pr_readiness::set_feed_override(Some(Arc::new(Draft { conflicting, turns: turns.clone() })));
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.shared_turns = Some(turns.clone());
    (fx, agent, turns)
}

#[test]
fn a_draft_waiting_for_a_person_parks_and_never_stops_on_the_gate() {
    let (fx, mut agent, _) = node_on_a_draft(Arc::new(AtomicBool::new(false)));
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "pr_draft");
}

#[test]
fn a_conflict_that_appears_while_the_babysitter_works_goes_to_the_agent_not_to_a_stop() {
    let conflicting = Arc::new(AtomicBool::new(false));
    let (fx, mut agent, turns) = node_on_a_draft(conflicting.clone());
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run_with(&fx.fleet, &mut agent, &mut BaseMoves(conflicting.clone(), turns))
        .unwrap();
    assert!(conflicting.load(Ordering::SeqCst), "the base moved while the babysitter said clear");
    assert!(
        !matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::FailingCriteria { .. } }),
        "a conflict is agent work, and what only a person can do is a wait: {outcome:?}"
    );
    assert!(matches!(outcome, Outcome::Waiting { .. }), "{outcome:?}");
    assert!(agent.turns >= 2, "the entry turn, then one to merge the base: {}", agent.turns);
}

#[test]
fn only_the_ready_and_reviewer_criteria_are_a_persons() {
    use tod_store::outline::repos::gate::*;
    let criterion = |slug: &str| GateCriterion {
        id: uuid::Uuid::nil(),
        from_state: "pr_draft".into(),
        to_state: "pr_review".into(),
        slug: slug.into(),
        label: String::new(),
        sort_order: 0,
        active: true,
    };
    assert!(super::super::github_wait::is_person_step(&criterion(PR_PR_REVIEW_READY_SLUG)));
    assert!(super::super::github_wait::is_person_step(&criterion(PR_PR_REVIEW_REVIEWER_SLUG)));
    // A missing link, an unreviewed head and a bad link are faults, not a wait.
    assert!(!super::super::github_wait::is_person_step(&criterion(PR_PR_DRAFT_PR_OPEN_SLUG)));
    assert!(!super::super::github_wait::is_person_step(&criterion(PR_PR_REVIEW_OWN_REVIEW_SLUG)));
    assert!(!super::super::github_wait::is_person_step(&criterion(APPROVED_MERGED_PR_MERGED_SLUG)));
}

/// Work GitHub still shows after the `pr_review` babysitter said clear (a
/// conflict that does not go away) is agent work again, a bounded number of
/// rounds, then a stop that says so (`PrStuck`): never the gate's criteria.
#[test]
fn pr_review_work_the_babysitter_does_not_clear_ends_pr_stuck_not_in_a_gate_failure() {
    struct Approved(Arc<AtomicBool>);
    impl crate::pr_readiness::PrFeed for Approved {
        fn viewer_login(&self) -> Result<String, String> {
            Ok("tod-test-user".to_string())
        }
        fn snapshot(&self, _: &tod_store::github::NodePr) -> Result<tod_store::github::PrSnapshot, String> {
            use tod_store::github::{PrReview, PrSnapshot, PrStatus};
            let conflict = self.0.load(Ordering::SeqCst);
            Ok(PrSnapshot {
                status: PrStatus {
                    mergeable: Some(!conflict),
                    mergeable_state: Some(if conflict { "dirty" } else { "blocked" }.into()),
                    behind_by: Some(0),
                    checks: Some("success".into()),
                    head_sha: Some("abcdef1".into()),
                    head_committed_at: Some("2020-01-01T00:00:00Z".into()),
                    open: true,
                    reviewers: vec!["maria".into()],
                    ..Default::default()
                },
                threads: vec![],
                comments: vec![],
                reviews: vec![PrReview {
                    id: None,
                    author_kind: None,
                    author: Some("maria".into()),
                    submitted_at: "2021-01-01T00:00:00Z".into(),
                    state: "APPROVED".into(),
                    body: String::new(),
                }],
            })
        }
    }
    struct Flip(Arc<AtomicBool>);
    impl StepHook for Flip {
        fn at(&mut self, _: &FleetStore, _: Boundary) -> Result<Option<String>> {
            Ok(None)
        }
        fn waiting(&mut self, on: Option<&str>, _: Option<i64>) {
            if on.is_none() {
                self.0.store(true, Ordering::SeqCst);
            }
        }
    }
    let fx = bare();
    retire_outside_criteria(&fx);
    let conflicting = Arc::new(AtomicBool::new(false));
    crate::pr_readiness::set_feed_override(Some(Arc::new(Approved(conflicting.clone()))));
    linked_to_prs(&fx, "pr_review", &["https://github.com/acme/app/pull/42"]);
    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = autopilot(&fx, Budget::default())
        .with_pr_poll_interval(Duration::ZERO)
        .run_with(&fx.fleet, &mut agent, &mut Flip(conflicting.clone()))
        .unwrap();
    crate::pr_readiness::set_feed_override(None);
    assert!(conflicting.load(Ordering::SeqCst));
    assert!(matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::PrStuck { .. } }), "{outcome:?}");
}
