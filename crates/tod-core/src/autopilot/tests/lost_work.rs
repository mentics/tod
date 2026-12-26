//! The lost-work rule in the autopilot (`crate::lost_work`).

use super::*;

pub(super) fn git_in(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

/// Makes the node's workspace a clone of a repository with one commit on
/// `main`, on the node's branch with nothing of its own.
pub(super) fn workspace_is_a_clone(fx: &Fixture) -> PathBuf {
    let origin = fx.root.join("origin.git");
    let workspace = fx.root.join("workspace");
    std::fs::remove_dir_all(&workspace).unwrap();
    if origin.exists() {
        std::fs::remove_dir_all(&origin).unwrap();
    }
    tod_test_util::copy_of_repos("workspace-clone", &fx.root, |root| {
        let (origin, seed, workspace) = (root.join("origin.git"), root.join("seed"), root.join("workspace"));
        std::fs::create_dir_all(&origin).unwrap();
        git_in(&origin, &["init", "-q", "--bare", "-b", "main"]);
        git_in(&root.to_path_buf(), &["clone", "-q", origin.to_str().unwrap(), seed.to_str().unwrap()]);
        std::fs::write(seed.join("a"), "a").unwrap();
        git_in(&seed, &["add", "."]);
        git_in(&seed, &["commit", "-qm", "base"]);
        git_in(&seed, &["push", "-q", "origin", "HEAD:main"]);
        git_in(&root.to_path_buf(), &["clone", "-q", origin.to_str().unwrap(), workspace.to_str().unwrap()]);
        git_in(&workspace, &["checkout", "-q", "-b", "task/x"]);
    });
    // What making the checkout records: the node's branch, and where it was born.
    fx.fleet
        .enqueue(tod_store::fleet::FleetMutation::UpdateTaskBranch { id: fx.node.to_string(), branch: Some("task/x".into()) })
        .unwrap();
    let starts = tod_store::fleet::checkout_start::capture(&tod_store::fleet::Workdir::host(&workspace), "task/x").unwrap();
    assert!(starts.contains_key("."), "{starts:?}");
    fx.fleet
        .enqueue(tod_store::fleet::FleetMutation::RecordBranchStarts { node_id: fx.node.to_string(), branch: "task/x".into(), starts })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().unwrap();
    workspace
}

/// The node in `review` with its plan steps recorded as done.
fn in_review_with_done_steps(fx: &Fixture) {
    fx.fleet
        .enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: "review".into() })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute("UPDATE node_plan_steps SET status = 'verified'", []).unwrap();
    drop(conn);
    fx.fleet.reload_if_stale().ok();
}

fn ask_broken(fx: &Fixture, protocol: &str) {
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AskDecision {
                node_id: fx.node,
                conversation_id: None,
                protocol: Some(protocol.into()),
                decision: tod_store::decisions::NewDecision {
                    question: "Restore this task's code to the review checkout".into(),
                    options: vec!["Fixed: try again".into()],
                    evidence: Vec::new(),
                    reason: tod_store::decisions::REASON_BROKEN.into(),
                    moves: Vec::new(),
                    ..Default::default()
                },
            },
        )
        .unwrap();
}

#[test]
fn a_node_whose_done_work_is_not_on_its_branch_is_reopened_not_asked_about() {
    let fx = setup();
    retire_outside_criteria(&fx);
    workspace_is_a_clone(&fx);
    in_review_with_done_steps(&fx);
    // What a reviewer asks when it finds the checkout holding only main.
    ask_broken(&fx, "review");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
    let steps = &pilot.state().steps;
    // Before any agent turn: back to active, no question to the user.
    assert_eq!(
        (steps[0].step.as_str(), steps[0].from.as_str(), steps[0].to.as_str()),
        ("lost_work", "review", "active"),
        "{steps:#?}"
    );
    assert_eq!(steps[1].step, "guidance", "{steps:#?}");
    assert_eq!(steps[2].step, "implementation", "{steps:#?}");
    let all = fx.fleet.read(|c| Ok(tod_store::decisions::DecisionRepo::new(c).list_for_node(fx.node)?)).unwrap();
    assert!(!all.is_empty() && all.iter().all(|d| d.status == "withdrawn"), "{all:?}");
    // It says why, on the node's activity.
    let timeline = fx.fleet.read(|c| tod_store::node_timeline::TimelineRepo::new(c).list(fx.node)).unwrap();
    let note = timeline.iter().find(|e| e.kind == tod_store::node_timeline::KIND_NOTE).expect("a note");
    assert_eq!(note.title, crate::lost_work::NOTE_TITLE);
    assert!(note.detail.contains("no commits of its own"), "{}", note.detail);
    // The agent here commits nothing, so the rebuilt work is lost again: the
    // run stops for the user rather than going round.
    assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::LostWork { .. } }), "{outcome:?} {steps:#?}");
    assert_eq!(steps.iter().filter(|s| s.step == "lost_work").count(), 1, "{steps:#?}");
}

/// One node through the lost-work rule's cases, in an order where no step
/// leaves behind what a later one asserts: no done steps, done steps in other
/// states, the replacement note, the reopen, and work of its own.
#[test]
fn lost_work_is_reopened_only_where_done_steps_have_no_work_on_the_branch() {
    let fx = setup();
    let workspace = workspace_is_a_clone(&fx);
    let lost = |state: &str| crate::lost_work::check(&fx.fleet, fx.node, state).unwrap().lost();

    // No done steps: nothing claimed, so nothing lost.
    assert!(lost("review").is_none(), "no done steps");

    // Done steps, in a state where implementation is not claimed done.
    in_review_with_done_steps(&fx);
    for state in ["design", "planning", "active", "merged", "pr_draft"] {
        assert!(lost(state).is_none(), "other states: {state}");
    }

    // A replaced sandbox leaves a note per repository on the node, so lost
    // submodule work is counted and not found only when an agent notices.
    let gone = crate::lost_work::record_replacement(&fx.fleet, fx.node, "old-box", "new-box").unwrap();
    assert!(gone.is_empty(), "replacement note: no submodules here: {gone:?}");
    let timeline = fx.fleet.read(|c| tod_store::node_timeline::TimelineRepo::new(c).list(fx.node)).unwrap();
    let note = timeline.iter().find(|e| e.title == crate::lost_work::REPLACED_TITLE).expect("replacement note: a note");
    assert!(
        note.detail.contains("old-box") && note.detail.contains("new-box") && note.detail.contains(".: Untouched"),
        "replacement note: {}",
        note.detail
    );
    assert!(!note.failed, "replacement note: not failed");

    // Seen live (2026-11-21): the Activity showed "Sandbox replaced: work
    // check" three times in a row. The same finding straight after itself is
    // noted once; a different one (or one after another event) is noted again.
    for (old, new) in [("box-1", "box-2"), ("box-2", "box-3"), ("box-3", "box-4")] {
        crate::lost_work::record_replacement(&fx.fleet, fx.node, old, new).unwrap();
    }
    let notes = fx
        .fleet
        .read(|c| tod_store::node_timeline::TimelineRepo::new(c).list(fx.node))
        .unwrap()
        .into_iter()
        .filter(|e| e.title == crate::lost_work::REPLACED_TITLE)
        .count();
    assert_eq!(notes, 1, "identical replacement notes are not repeated");

    // Reopen: only the broken questions of the checking agents are withdrawn,
    // and the steps and verdicts are open work again.
    ask_broken(&fx, "review");
    ask_broken(&fx, "implementation");
    // A tool failure from the same agent is not about the missing work.
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AskDecision {
                node_id: fx.node,
                conversation_id: None,
                protocol: Some("review".into()),
                decision: tod_store::decisions::NewDecision {
                    question: "The Linear token was rejected (401)".into(),
                    options: vec!["Fixed".into()],
                    evidence: Vec::new(),
                    reason: tod_store::decisions::REASON_BROKEN.into(),
                    moves: Vec::new(),
                    ..Default::default()
                },
            },
        )
        .unwrap();
    fx.fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::AskDecision {
                node_id: fx.node,
                conversation_id: None,
                protocol: Some("review".into()),
                decision: tod_store::decisions::NewDecision {
                    question: "Which API?".into(),
                    options: vec!["A".into(), "B".into()],
                    evidence: Vec::new(),
                    ..Default::default()
                },
            },
        )
        .unwrap();
    let cwd = tod_store::fleet::Workdir::host(fx.root.join("workspace"));
    let starts = fx.fleet.read(|c| tod_store::branch_starts::get(c, &fx.node.to_string(), "task/x")).unwrap();
    let repos = crate::lost_work::inspect(&cwd, Some("task/x"), &starts).unwrap();
    assert!(crate::lost_work::is_lost(&repos), "reopen: {repos:?}");
    let proof = lost("review").expect("reopen: lost");
    assert_eq!(proof.done_steps, 2, "reopen: done steps");
    crate::lost_work::reopen(&fx.fleet, fx.node, "review", &proof).unwrap();
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "active", "reopen: state");
    let statuses: Vec<String> = fx
        .fleet
        .read(|c| Ok(PlanStepRepo::new(c).list_for_node(fx.node)?.into_iter().map(|s| s.status).collect()))
        .unwrap();
    assert!(statuses.iter().all(|s| s == "ready" || s == "pending"), "reopen: {statuses:?}");
    let pending: Vec<String> = fx
        .fleet
        .read(|c| Ok(tod_store::decisions::DecisionRepo::new(c).list_pending_for_node(fx.node)?))
        .unwrap()
        .into_iter()
        .map(|d| d.question)
        .collect();
    assert_eq!(pending.len(), 3, "reopen: {pending:?}");
    assert!(pending.iter().any(|q| q.contains("401")), "reopen: {pending:?}");
    assert!(pending.iter().any(|q| q == "Which API?"), "reopen: {pending:?}");
    // Nothing more to find once the steps are open.
    assert!(lost("verifying").is_none(), "reopen: nothing more to find");

    // A branch with commits of its own is never reopened.
    in_review_with_done_steps(&fx);
    assert!(lost("review").is_some(), "own commits: lost before the commit");
    std::fs::write(workspace.join("work"), "w").unwrap();
    git_in(&workspace, &["add", "."]);
    git_in(&workspace, &["commit", "-qm", "the node's work"]);
    assert!(lost("review").is_none(), "own commits: not lost");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "review", "own commits: state");
}

#[test]
fn a_stale_files_location_is_an_error_not_silence() {
    let fx = setup();
    in_review_with_done_steps(&fx);
    // The fixture's workspace is not a repository; remove it so Files is missing.
    std::fs::remove_dir_all(fx.root.join("workspace")).unwrap();
    assert!(crate::lost_work::check(&fx.fleet, fx.node, "review").is_err());
}

/// A branch fast-forward merged into main and deleted, in a node whose branch
/// start was never recorded (a node made before tod recorded it): nothing is
/// proven, so nothing is reopened, and the node's activity says so once.
#[test]
fn a_merged_branch_with_no_recorded_start_is_not_proven_lost_and_not_reopened() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = workspace_is_a_clone(&fx);
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute("DELETE FROM node_branch_starts", []).unwrap();
    drop(conn);
    std::fs::write(workspace.join("work"), "w").unwrap();
    git_in(&workspace, &["add", "."]);
    git_in(&workspace, &["commit", "-qm", "the node's work"]);
    git_in(&workspace, &["checkout", "-q", "main"]);
    git_in(&workspace, &["merge", "-q", "--ff-only", "task/x"]);
    git_in(&workspace, &["push", "-q", "origin", "main"]);
    git_in(&workspace, &["branch", "-q", "-D", "task/x"]);
    git_in(&workspace, &["fetch", "-q", "--prune", "origin"]);
    in_review_with_done_steps(&fx);
    let finding = crate::lost_work::check(&fx.fleet, fx.node, "review").unwrap();
    assert!(matches!(finding, crate::lost_work::Finding::Unproven(_)), "{finding:?}");
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let _ = pilot.run(&fx.fleet, &mut agent).unwrap();
    assert!(pilot.state().steps.iter().all(|s| s.step != "lost_work"), "{:#?}", pilot.state().steps);
    assert_ne!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "active");
    let timeline = fx.fleet.read(|c| tod_store::node_timeline::TimelineRepo::new(c).list(fx.node)).unwrap();
    assert_eq!(timeline.iter().filter(|e| e.title == "Lost work: not proven either way" && e.phase == "review").count(), 1, "{timeline:#?}");
}

/// The sandbox is replaced: a new checkout makes the node's branch fresh at
/// origin's main, and `make_location` records that birth through the store.
fn replace_checkout(fx: &Fixture, workspace: &std::path::Path) {
    git_in(workspace, &["fetch", "-q", "--prune", "origin"]);
    git_in(workspace, &["checkout", "-q", "-B", "task/x", "origin/main"]);
    let starts = tod_store::fleet::checkout_start::capture(&tod_store::fleet::Workdir::host(workspace), "task/x").unwrap();
    assert!(starts.contains_key("."), "{starts:?}");
    fx.fleet
        .enqueue(tod_store::fleet::FleetMutation::RecordBranchStarts { node_id: fx.node.to_string(), branch: "task/x".into(), starts })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().unwrap();
}

fn assert_unproven_not_reopened(fx: &Fixture) {
    in_review_with_done_steps(fx);
    let finding = crate::lost_work::reopen_if_lost(&fx.fleet, fx.node).unwrap();
    let crate::lost_work::Finding::Unproven(reasons) = finding else { panic!("{finding:?}") };
    assert!(reasons[0].contains("recreated at a newer base") && reasons[0].contains("cannot be confirmed"), "{reasons:?}");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "review");
}

/// P1: a branch never pushed, replaced at a base that moved on, is neither
/// called merged nor lost: nothing proves where its work went. And the first
/// birth record is kept: a replacement that finds the branch fresh at a
/// different commit is kept apart (the same commit changes nothing).
#[test]
fn a_replaced_unpushed_stub_is_unproven_and_keeps_its_first_birth() {
    let fx = setup();
    let workspace = workspace_is_a_clone(&fx);
    let first = fx.fleet.read(|c| tod_store::branch_starts::get(c, &fx.node.to_string(), "task/x")).unwrap();
    assert!(first.replaced.is_empty(), "first birth: nothing replaced");
    git_in(&workspace, &["checkout", "-q", "main"]);
    std::fs::write(workspace.join("later"), "l").unwrap();
    git_in(&workspace, &["add", "."]);
    git_in(&workspace, &["commit", "-qm", "main moves"]);
    git_in(&workspace, &["push", "-q", "origin", "main"]);
    replace_checkout(&fx, &workspace);
    let after = fx.fleet.read(|c| tod_store::branch_starts::get(c, &fx.node.to_string(), "task/x")).unwrap();
    assert_eq!(after.born, first.born, "first birth kept");
    assert_ne!(after.replaced.get("."), first.born.get("."), "later birth kept apart");
    assert!(after.replaced.contains_key("."), "later birth kept apart");
    assert_unproven_not_reopened(&fx);
}

/// P2/P3: work pushed and merged (fast-forward, or squashed), the branch
/// deleted locally and on origin, then the sandbox replaced: not lost.
#[test]
fn merged_and_deleted_then_replaced_is_never_lost() {
    for squash in [false, true] {
        let fx = setup();
        let workspace = workspace_is_a_clone(&fx);
        std::fs::write(workspace.join("work"), "w").unwrap();
        git_in(&workspace, &["add", "."]);
        git_in(&workspace, &["commit", "-qm", "the node's work"]);
        git_in(&workspace, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        git_in(&workspace, &["checkout", "-q", "main"]);
        if squash {
            std::fs::write(workspace.join("work"), "w").unwrap();
            git_in(&workspace, &["add", "."]);
            git_in(&workspace, &["commit", "-qm", "squashed"]);
        } else {
            git_in(&workspace, &["merge", "-q", "--ff-only", "task/x"]);
        }
        git_in(&workspace, &["push", "-q", "origin", "main"]);
        git_in(&workspace, &["branch", "-q", "-D", "task/x"]);
        git_in(&workspace, &["push", "-q", "origin", ":refs/heads/task/x"]);
        replace_checkout(&fx, &workspace);
        assert_unproven_not_reopened(&fx);
    }
}

/// A node made before the record existed (no row), or whose first capture was
/// skipped because origin already had the branch (that a capture then records
/// nothing is asserted in `crate::lost_work`): its work done, merged and the
/// branch deleted everywhere, then its sandbox replaced at main's tip. The
/// birth seen now is not the node's first, so it is never a stub to trust, in
/// `review` or in `pr`.
#[test]
fn a_node_with_no_record_and_done_work_merged_and_replaced_is_never_lost() {
    for squash in [false, true] {
        let fx = setup();
        retire_outside_criteria(&fx);
        let workspace = workspace_is_a_clone(&fx);
        let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        conn.execute("DELETE FROM node_branch_starts", []).unwrap();
        drop(conn);
        std::fs::write(workspace.join("work"), "w").unwrap();
        git_in(&workspace, &["add", "."]);
        git_in(&workspace, &["commit", "-qm", "the node's work"]);
        git_in(&workspace, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
        git_in(&workspace, &["checkout", "-q", "main"]);
        if squash {
            std::fs::write(workspace.join("work"), "w").unwrap();
            git_in(&workspace, &["add", "."]);
            git_in(&workspace, &["commit", "-qm", "squashed"]);
        } else {
            git_in(&workspace, &["merge", "-q", "--ff-only", "task/x"]);
        }
        git_in(&workspace, &["push", "-q", "origin", "main"]);
        git_in(&workspace, &["branch", "-q", "-D", "task/x"]);
        git_in(&workspace, &["push", "-q", "origin", ":refs/heads/task/x"]);
        in_review_with_done_steps(&fx);
        replace_checkout(&fx, &workspace);
        let unproven = |state: &str| {
            let finding = crate::lost_work::reopen_if_lost(&fx.fleet, fx.node).unwrap();
            assert!(matches!(finding, crate::lost_work::Finding::Unproven(_)), "squash {squash}, {state}: {finding:?}");
            assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), state, "squash {squash}, {state}");
            let starts = fx.fleet.read(|c| tod_store::branch_starts::get(c, &fx.node.to_string(), "task/x")).unwrap();
            assert!(starts.born.is_empty(), "squash {squash}, {state}: {starts:?}");
        };
        unproven("review");
        if !squash {
            fx.fleet
                .enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: "pr".into() })
                .unwrap();
            fx.fleet.writer().flush().unwrap();
            fx.fleet.reload_if_stale().unwrap();
            unproven("pr");
        }
    }
}

fn set_every_step(fx: &Fixture, status: &str) {
    let steps: Vec<_> = fx
        .fleet
        .read(|c| Ok(tod_store::outline::repos::PlanStepRepo::new(c).list_for_node(fx.node)?))
        .unwrap();
    assert!(!steps.is_empty());
    for step in steps {
        fx.fleet
            .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: step.id,
                status: status.into(),
                note: None,
                reason: None,
            })
            .unwrap();
    }
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().unwrap();
}

/// S1 with nothing else to protect it: the node stays `proposed` (no activity,
/// no lifecycle state past `active`) until after the replacement, so only the
/// sticky mark says it worked. A node with no implementation conversation whose
/// steps were done through `update_status`, merged and deleted, the steps reset
/// to pending, then the sandbox replaced at main's tip, then the steps marked
/// verified again with no new commit. The reset must not make the birth look
/// like the node's first.
#[test]
fn steps_reset_to_pending_on_a_proposed_node_are_remembered_by_the_sticky_mark_alone() {
    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = workspace_is_a_clone(&fx);
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute("DELETE FROM node_branch_starts", []).unwrap();
    drop(conn);
    set_every_step(&fx, "implemented");
    std::fs::write(workspace.join("work"), "w").unwrap();
    git_in(&workspace, &["add", "."]);
    git_in(&workspace, &["commit", "-qm", "the node's work"]);
    git_in(&workspace, &["push", "-q", "origin", "HEAD:refs/heads/task/x"]);
    git_in(&workspace, &["checkout", "-q", "main"]);
    git_in(&workspace, &["merge", "-q", "--ff-only", "task/x"]);
    git_in(&workspace, &["push", "-q", "origin", "main"]);
    git_in(&workspace, &["branch", "-q", "-D", "task/x"]);
    git_in(&workspace, &["push", "-q", "origin", ":refs/heads/task/x"]);
    set_every_step(&fx, "pending");
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute("DELETE FROM node_timeline", []).unwrap();
    conn.execute("UPDATE node_lifecycle SET state = 'proposed'", []).unwrap();
    drop(conn);
    fx.fleet.reload_if_stale().unwrap();
    replace_checkout(&fx, &workspace);
    set_every_step(&fx, "verified");
    fx.fleet
        .enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: "review".into() })
        .unwrap();
    fx.fleet.writer().flush().unwrap();
    fx.fleet.reload_if_stale().unwrap();
    let starts = fx.fleet.read(|c| tod_store::branch_starts::get(c, &fx.node.to_string(), "task/x")).unwrap();
    assert!(starts.born.is_empty(), "{starts:?}");
    let finding = crate::lost_work::reopen_if_lost(&fx.fleet, fx.node).unwrap();
    assert!(matches!(finding, crate::lost_work::Finding::Unproven(_)), "{finding:?}");
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "review");
}

/// Shepherd gap 63: every repository "Unknown" must not read "No submodule
/// commits were lost" (ENG-3311's five notes said both).
#[test]
fn a_replacement_note_never_claims_nothing_was_lost_for_repositories_it_could_not_inspect() {
    use crate::lost_work::{RepoState, replacement_verdict};
    let repos = vec![
        (".".to_string(), RepoState::Unknown("stub or merged".into())),
        ("flagship".to_string(), RepoState::Unknown("recreated at a newer base".into())),
        ("infra".to_string(), RepoState::OwnCommits),
    ];
    let (failed, per_repo, verdict, lost) = replacement_verdict(&repos, 4);
    assert!(failed, "an uninspectable repository is a failed note, so it is counted");
    assert!(lost.is_empty());
    assert!(per_repo.contains("infra: OwnCommits"));
    assert!(verdict.contains("Could not tell") && verdict.contains(".") && verdict.contains("flagship"), "{verdict}");
    assert!(!verdict.contains("were lost: ") && !verdict.contains("No submodule commits of the node's were lost"), "{verdict}");
    // Nothing unknown, nothing lost: the note is clean.
    let (failed, _, verdict, _) = replacement_verdict(&[(".".to_string(), RepoState::OwnCommits)], 4);
    assert!(!failed && !verdict.contains("Could not tell"), "{verdict}");
}

#[test]
fn a_submodule_with_no_commit_of_the_nodes_own_is_lost_work_only_when_steps_were_done() {
    use crate::lost_work::{RepoState, lost_submodules};
    let repos = vec![
        (".".to_string(), RepoState::OwnCommits),
        ("kb".to_string(), RepoState::Untouched),
        ("ui".to_string(), RepoState::OwnCommits),
        ("infra".to_string(), RepoState::Unknown("no origin".into())),
    ];
    assert_eq!(lost_submodules(&repos, 2), vec!["kb".to_string()]);
    assert!(lost_submodules(&repos, 0).is_empty(), "nothing was done, nothing was lost");
    let only_root = vec![(".".to_string(), RepoState::Untouched)];
    assert!(lost_submodules(&only_root, 2).is_empty(), "the checkout itself is not a submodule");
}

fn in_state_with_done_steps(fx: &Fixture, state: &str) {
    fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.node, state: state.into() }).unwrap();
    fx.fleet.writer().flush().unwrap();
    let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
    conn.execute("UPDATE node_plan_steps SET status = 'verified'", []).unwrap();
    drop(conn);
    fx.fleet.reload_if_stale().ok();
}

/// What the branch holds drives the lost finding, the work gate criterion and
/// the implement protocol, on one checkout.
///
/// Gap 57 (ENG-3311): steps verified, the checkout holds none of the work, and
/// nothing records where the branch started (a node moved to a new checkout).
/// The branch proves nothing in general, but in `verifying` no pull request can
/// have merged it, so it is lost; in `review` it stays unproven. And the
/// implement protocol is done when the steps are closed and the tests green, but
/// not while the branch holds none of the work.
#[test]
fn work_missing_from_the_branch_is_lost_fails_the_gate_and_holds_implementation() {
    use crate::conversation::implement::{ImplementationProtocol, TestRun};
    use crate::conversation::protocol::{Next, Protocol, ProtocolEnv, Stop, TurnContext};
    let fx = setup();
    let workspace = workspace_is_a_clone(&fx);
    in_state_with_done_steps(&fx, "verifying");
    let missing = || crate::lost_work::code_missing(&fx.fleet, fx.node).unwrap();
    let sql = |statement: &str, param: &str| {
        let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        conn.execute(statement, [param]).unwrap();
        drop(conn);
        fx.fleet.reload_if_stale().ok();
    };

    // A plan that says "No code change" needs no work on the branch.
    assert!(missing().is_some(), "no code change: missing before the plan says so");
    let first_step = "rowid = (SELECT MIN(rowid) FROM node_plan_steps)";
    let body: String = rusqlite::Connection::open(fx.fleet.paths().db())
        .unwrap()
        .query_row(&format!("SELECT body FROM node_plan_steps WHERE {first_step}"), [], |r| r.get(0))
        .unwrap();
    let set_body = |body: &str| sql(&format!("UPDATE node_plan_steps SET body = ?1 WHERE {first_step}"), body);
    set_body("Confirm the setting. No code change.");
    assert!(missing().is_none(), "no code change");
    set_body(&body);
    assert!(missing().is_some(), "no code change: restored");

    // Implementation is not done while the branch holds none of the work.
    in_state_with_done_steps(&fx, "active");
    let media = crate::media::MediaPaths::discover().expect("media paths");
    let run = TestRun { command: "t".into(), passed: 3, failed: 0, errors: 0 };
    let report = serde_json::to_value(&run).unwrap();
    let decide = || {
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id: uuid::Uuid::new_v4(),
            focus: tod_store::conversation::Focus::Node(fx.node),
        };
        ImplementationProtocol
            .next(&TurnContext { env: &env, report: Some(&report), continuations: 0, progressed: true })
            .unwrap()
    };
    assert!(matches!(decide(), Next::Continue { .. }), "implement protocol without work");
    std::fs::write(workspace.join("work"), "w").unwrap();
    assert!(matches!(decide(), Next::Done(Stop::Complete)), "implement protocol with work");
    std::fs::remove_file(workspace.join("work")).unwrap();

    // With no birth record: lost in verifying, unproven in review.
    sql("DELETE FROM node_branch_starts WHERE branch = ?1", "task/x");
    in_state_with_done_steps(&fx, "verifying");
    let finding = crate::lost_work::check(&fx.fleet, fx.node, "verifying").unwrap();
    assert!(matches!(finding, crate::lost_work::Finding::Lost(_)), "no birth record, verifying: {finding:?}");
    let finding = crate::lost_work::check(&fx.fleet, fx.node, "review").unwrap();
    assert!(matches!(finding, crate::lost_work::Finding::Unproven(_)), "no birth record, review: {finding:?}");

    // The gate criterion fails without the work and passes with it.
    assert!(missing().is_some(), "gate: missing");
    let c = crate::lost_work::gate_criterion(&fx.fleet, fx.node, "verifying", "review").unwrap().expect("gate: a criterion");
    assert_eq!(c.outcome, tod_store::outline::OUTCOME_FAIL, "gate without work");
    assert!(crate::lost_work::is_work_criterion(&c.criterion), "gate: the work criterion");
    // Not looked at where the claim is not made.
    assert!(
        crate::lost_work::gate_criterion(&fx.fleet, fx.node, "review", "pr").unwrap().is_none(),
        "gate: not looked at out of review"
    );
    // Uncommitted work counts: it is in the branch's checkout.
    std::fs::write(workspace.join("work"), "w").unwrap();
    assert!(missing().is_none(), "gate: uncommitted work counts");
    let c = crate::lost_work::gate_criterion(&fx.fleet, fx.node, "verifying", "review").unwrap().expect("gate: a criterion");
    assert_eq!(c.outcome, tod_store::outline::OUTCOME_PASS, "gate with work");
}
