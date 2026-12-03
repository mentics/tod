//! Shepherd gap 163 (ENG-3559): a local commit no record covers, with origin's
//! branch ahead (tod's Update branch), was brought together with origin's head
//! and pushed by tod's own "bring origin in before pushing" step, nobody having
//! reviewed it. Nothing of tod's own pushes such a commit until a review has
//! cleared it.

use super::lost_work::workspace_is_a_clone;
use super::push_failure::node_works_in;
use super::*;

fn parents_of(dir: &std::path::Path, rev: &str) -> usize {
    git_in(dir, &["rev-list", "--parents", "-n1", rev]).split_whitespace().count() - 1
}

#[test]
fn local_commits_no_record_covers_are_reviewed_before_tod_pushes_them_with_origin_ahead() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let ws = workspace_is_a_clone(&fx);
    node_works_in(&fx, &ws);
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let origin = fx.root.join("origin.git");

    // The pull request's baseline: the branch as it stood when the stay began.
    git_in(&ws, &["push", "-q", "origin", "task/x"]);
    let feed = BranchFeed::new(&ws, Vec::new(), false);
    let feed_dyn: Arc<dyn crate::pr_readiness::PrFeed> = feed.clone();
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    let check = |expected: &[String]| crate::pr_pushes::check(&fx.fleet, feed_dyn.as_ref(), fx.node, None, expected).unwrap().unwrap();
    assert!(check(&[]).is_empty(), "the first head is the baseline");

    // tod's Update branch on GitHub moves origin ahead, by a clone that is not the checkout.
    let other = fx.root.join("other");
    git_in(&fx.root, &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
    git_in(&other, &["checkout", "-q", "task/x"]);
    std::fs::write(other.join("from_main.txt"), "main moved\n").unwrap();
    git_in(&other, &["add", "-A"]);
    git_in(&other, &["commit", "-q", "-m", "Merge branch 'main' into task/x"]);
    git_in(&other, &["push", "-q", "origin", "task/x"]);
    let origin_tip = git_in(&other, &["rev-parse", "HEAD"]);
    *feed.pushed.lock().unwrap() = origin_tip.clone();
    assert!(check(&[origin_tip.clone()]).is_empty(), "tod's own Update branch is not flagged");

    // A commit lands in the checkout that no conversation, review or push of tod's recorded.
    std::fs::write(ws.join("u.txt"), "tests nobody reviewed\n").unwrap();
    git_in(&ws, &["add", "-A"]);
    git_in(&ws, &["commit", "-q", "-m", "Test get_part SQL"]);
    let local = git_in(&ws, &["rev-parse", "HEAD"]);

    // Every push of tod's own leaves it alone: the runner's step and run-end pushes,
    // and the merge of origin's branch that would come before them.
    assert!(crate::autopilot::holds_change(&fx.fleet, fx.node).unwrap(), "the unreviewed commit is held");
    assert!(crate::autopilot::local::push_branch(&fx.fleet, fx.node).unwrap().is_none());
    let data_root = fx.fleet.paths().root().to_path_buf();
    let ended = crate::autopilot::local::push_at_run_end(&fx.fleet, &data_root, fx.node, Outcome::Done, false).unwrap();
    assert_eq!(ended, Outcome::Done);
    assert_eq!(git_in(&origin, &["rev-parse", "task/x"]), origin_tip, "nothing reached origin");
    assert_eq!(git_in(&ws, &["rev-parse", "HEAD"]), local, "origin's branch was not merged in either");

    // The babysitter adopts it as a held change and reviews it, then the agent pushes.
    let mut agent = branch_agent(&fx, &ws, &feed, |_| {});
    let outcome = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO).run(&fx.fleet, &mut agent).unwrap();
    let steps = steps_of(&turn_labels(&agent));
    assert!(steps.iter().any(|s| s == "review"), "{steps:?} {outcome:?}");
    assert!(steps.iter().any(|s| s == "pr:push"), "{steps:?} {outcome:?}");
    assert!(
        !crate::autopilot::holds_change(&fx.fleet, fx.node).unwrap(),
        "cleared by the review: {:?}",
        pr_pushes(&fx)
    );

    // Now tod's own push goes: it brings origin in (a merge of two covered heads) and pushes.
    assert!(crate::autopilot::local::push_branch(&fx.fleet, fx.node).unwrap().is_none());
    let merged = git_in(&ws, &["rev-parse", "HEAD"]);
    assert_ne!(merged, local, "origin's branch was brought in");
    assert_eq!(parents_of(&ws, "HEAD"), 2);
    assert_eq!(git_in(&origin, &["rev-parse", "task/x"]), merged, "pushed");
    *feed.pushed.lock().unwrap() = merged;
    let flagged = check(&[]);
    assert!(flagged.is_empty(), "tod's push after a clean review is not flagged: {flagged:?} {:?}", pr_pushes(&fx));
    assert!(pr_pushes(&fx).iter().all(|(verdict, _)| verdict != "unreviewed"), "{:?}", pr_pushes(&fx));
    assert!(failed_notes(&fx).is_empty(), "{:?}", failed_notes(&fx));
    crate::pr_readiness::set_feed_override(None);
}

/// A merge tod made itself (both parents covered, a clean merge) is not a
/// held change before GitHub has shown it, and one with a change inside it is.
#[test]
fn a_clean_merge_of_covered_heads_is_not_held_and_a_merge_with_a_change_inside_is() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let ws = workspace_is_a_clone(&fx);
    node_works_in(&fx, &ws);
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    git_in(&ws, &["push", "-q", "origin", "task/x"]);
    let feed = BranchFeed::new(&ws, Vec::new(), false);
    let feed_dyn: Arc<dyn crate::pr_readiness::PrFeed> = feed.clone();
    assert!(crate::pr_pushes::check(&fx.fleet, feed_dyn.as_ref(), fx.node, None, &[]).unwrap().unwrap().is_empty());
    let base = git_in(&ws, &["rev-parse", "HEAD"]);

    // Two heads tod pushed, on different branches of the history.
    git_in(&ws, &["checkout", "-q", "-b", "side"]);
    std::fs::write(ws.join("side.txt"), "s\n").unwrap();
    git_in(&ws, &["add", "-A"]);
    git_in(&ws, &["commit", "-q", "-m", "side"]);
    let side = git_in(&ws, &["rev-parse", "HEAD"]);
    git_in(&ws, &["checkout", "-q", "task/x"]);
    std::fs::write(ws.join("own.txt"), "o\n").unwrap();
    git_in(&ws, &["add", "-A"]);
    git_in(&ws, &["commit", "-q", "-m", "own"]);
    let own = git_in(&ws, &["rev-parse", "HEAD"]);
    let told = vec![side.clone(), own.clone()];
    let held = |told: &[String]| {
        crate::pr_pushes::unrecorded_local(&fx.fleet, fx.node, None, told, &[]).unwrap().is_some()
    };
    assert!(held(&[]), "own commit, told to nobody, is held (base {base})");
    git_in(&ws, &["merge", "-q", "--no-edit", "side"]);
    assert!(!held(&told), "a clean merge of two covered heads holds nothing");
    git_in(&ws, &["reset", "-q", "--hard", &own]);
    git_in(&ws, &["merge", "-q", "--no-edit", "--no-commit", "side"]);
    std::fs::write(ws.join("smuggled.txt"), "x\n").unwrap();
    git_in(&ws, &["add", "-A"]);
    git_in(&ws, &["commit", "-q", "--no-edit"]);
    assert!(held(&told), "a merge with a change inside is held");
}

/// Gap 179: a round that began and never recorded a change is dropped, but a
/// commit its turn made and left unrecorded is still adopted and reviewed before
/// anything is pushed (a new round must not take it as its own starting point).
#[test]
fn a_stale_empty_round_does_not_hide_a_local_commit_from_review() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let ws = workspace_is_a_clone(&fx);
    node_works_in(&fx, &ws);
    with_pr_draft_review(&fx);
    linked_to_prs(&fx, "pr_draft", &["https://github.com/acme/app/pull/42"]);
    let origin = fx.root.join("origin.git");
    git_in(&ws, &["push", "-q", "origin", "task/x"]);
    let feed = BranchFeed::new(&ws, vec![review_thread("PRRT_1", "u.txt", 1, "Rename b.")], false);
    let feed_dyn: Arc<dyn crate::pr_readiness::PrFeed> = feed.clone();
    crate::pr_readiness::set_feed_override(Some(feed.clone()));
    assert!(crate::pr_pushes::check(&fx.fleet, feed_dyn.as_ref(), fx.node, None, &[]).unwrap().unwrap().is_empty());
    let tip = git_in(&ws, &["rev-parse", "HEAD"]);
    *feed.pushed.lock().unwrap() = tip.clone();

    std::fs::write(ws.join("u.txt"), "committed by a turn that never recorded its change\n").unwrap();
    git_in(&ws, &["add", "-A"]);
    git_in(&ws, &["commit", "-q", "-m", "Turn's commit"]);

    let mut agent = branch_agent(&fx, &ws, &feed, |_| {});
    let mut pilot = autopilot(&fx, Budget::default()).with_pr_poll_interval(Duration::ZERO);
    pilot.state.pr_change = Some(crate::autopilot::state::PrChange {
        started_ms: crate::autopilot::state::now_ms(),
        before: String::new(),
        made_at_ms: None,
        changed: false,
        conflict: false,
        held: false,
    });
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps = steps_of(&turn_labels(&agent));
    assert!(steps.iter().any(|s| s == "review"), "reviewed before any push: {steps:?} {outcome:?}");
    let r = steps.iter().position(|s| s == "review").unwrap();
    let pu = steps.iter().position(|s| s == "pr:push");
    assert!(pu.is_none_or(|pu| r < pu), "review before push: {steps:?} {outcome:?}");
    assert!(steps.iter().all(|s| s != "pr:change"), "no change turn: {steps:?}");
    let _ = (&origin, &tip);
}
