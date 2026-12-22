//! The process review inside the autopilot: a node a review run was made for
//! holds its session once, ahead of any phase agent.

use super::*;

fn turns(agent: &FakeAgent) -> usize {
    agent.log.lock().unwrap().iter().filter(|(kind, _)| *kind == ProtocolKind::ProcessReview).count()
}

#[test]
fn a_node_with_grouped_lessons_runs_the_review_session_once_with_the_lessons_in_its_opening() {
    let fx = setup();
    let added = fx
        .fleet
        .interview(
            ACTOR_USER,
            InterviewCommand::Lessons(tod_store::lessons::Op::Add {
                node: fx.node,
                text: "the brief was far too long".into(),
                category: Some(tod_store::lessons::CATEGORY_BRIEF_UNCLEAR.into()),
                target: String::new(),
            }),
        )
        .unwrap();
    let id: Uuid = serde_json::from_value(added["id"].clone()).unwrap();
    fx.fleet
        .interview("process-review", InterviewCommand::Lessons(tod_store::lessons::Op::Group { ids: vec![id], run_node: fx.node }))
        .unwrap();
    let mut agent = FakeAgent::new(&fx.fleet);
    autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(turns(&agent), 1);
    let sent = agent.log.lock().unwrap().iter().find(|(k, _)| *k == ProtocolKind::ProcessReview).unwrap().1.clone();
    assert!(sent.contains("far too long") || sent.contains("process review"), "{sent}");
    let mut again = FakeAgent::new(&fx.fleet);
    autopilot(&fx, Budget::default()).run(&fx.fleet, &mut again).unwrap();
    assert_eq!(turns(&again), 0, "the session ran; it is not started again");
}

#[test]
fn a_node_without_grouped_lessons_never_runs_the_review() {
    let fx = setup();
    let mut agent = FakeAgent::new(&fx.fleet);
    autopilot(&fx, Budget::default()).run(&fx.fleet, &mut agent).unwrap();
    assert_eq!(turns(&agent), 0);
}

#[test]
fn a_ranked_process_review_cannot_enter_pr_with_excess_growth_or_missing_evidence() {
    use tod_store::improvement_changes::{self, Mechanism, NewChange};
    use tod_store::lessons::{self, Attribution, NewLesson};
    use tod_store::patterns::{self, Selection};

    let fx = setup();
    retire_outside_criteria(&fx);
    let workspace = fx.root.join("workspace");
    let target = "crates/tod/media/context/workspace/codebase.md";
    let path = workspace.join(target);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "a".repeat(400)).unwrap();
    git_in(&workspace, &["add", target]);
    git_in(&workspace, &["commit", "-qm", "Base guidance"]);
    git_in(&workspace, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git_in(&workspace, &["switch", "-qc", "review-budget"]);
    let commit = |chars, message| {
        std::fs::write(&path, "a".repeat(chars)).unwrap();
        git_in(&workspace, &["add", target]);
        git_in(&workspace, &["commit", "-qm", message]);
        git_in(&workspace, &["rev-parse", "HEAD"]).trim().to_string()
    };
    lifecycle::set_lifecycle(&fx.fleet, fx.node, "review").unwrap();
    {
        let conn = tod_store::fleet::schema::open_writer_connection(fx.fleet.paths().db()).unwrap();
        let repo = tod_store::conversation::ConversationRepo::new(&conn);
        let review = repo.create(tod_store::conversation::Focus::Node(fx.node),
                                 ProtocolKind::Review, None, None, None).unwrap();
        repo.record_report(review.id, &tod_store::review::coverage::done_report()).unwrap();
    }
    let case = {
        let conn = tod_store::fleet::schema::open_writer_connection(fx.fleet.paths().db()).unwrap();
        lessons::record(&conn, &NewLesson {
            node_id: fx.node, source: lessons::SOURCE_REVIEW.into(), target: target.into(),
            category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(), summary: "Review the guidance".into(),
            attribution: Attribution { cause: Some("missing_rule".into()), cost_tokens: Some(10_000), ..Default::default() },
            ..Default::default()
        }).unwrap()
    };
    fx.fleet.interview(ACTOR_USER, InterviewCommand::MatchPatterns { lessons: vec![case.id] }).unwrap();
    let now = tod_store::outline::now_ms();
    let ranked = fx.fleet.read(|conn| patterns::eligible(conn, now, &Default::default())).unwrap();
    let pattern = ranked[0].id;
    fx.fleet.interview(ACTOR_USER, InterviewCommand::RecordPatternReview { node: fx.node, at: now,
        selection: Selection { ranked, lessons: vec![case.id], unsorted: vec![] } }).unwrap();
    let record = |commit| {
        let conn = tod_store::fleet::schema::open_writer_connection(fx.fleet.paths().db()).unwrap();
        improvement_changes::record(&conn, &NewChange {
            run: fx.node, pattern, target: target.into(), evidence: vec![case.id],
            mechanism: Mechanism::Rule, stronger_ruled_out: "The text governs this behavior".into(),
            expects: "Fewer returned reviews".into(), contradicts: None, reconciled: None, commit,
        }).unwrap()
    };
    let mut agent = FakeAgent::new(&fx.fleet);
    let mut pilot = autopilot(&fx, Budget::default());
    let failed = |pilot: &mut Autopilot, agent: &mut FakeAgent| {
        let outcome = pilot.gate(&fx.fleet, agent, &mut (), "review", false).unwrap();
        assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "review");
        format!("{outcome:?}")
    };

    let too_much = record(commit(424, "Grow guidance six percent"));
    assert!(failed(&mut pilot, &mut agent).contains("grew by 6 tokens"));
    assert_eq!(fx.fleet.read(|conn| improvement_changes::get(conn, too_much)).unwrap().unwrap().tokens_delta, Some(6));

    git_in(&workspace, &["reset", "--hard", "origin/main"]);
    let small = commit(416, "Grow guidance four percent");
    assert!(failed(&mut pilot, &mut agent).contains("no ledger row"));
    let row = record(small);
    let gate = crate::phase::settle_gate(&fx.fleet, fx.node, "task/{slug}").unwrap();
    assert!(gate.clear(), "{gate:?}");
    assert!(pilot.gate(&fx.fleet, &mut agent, &mut (), "review", false).unwrap().is_none());
    assert_eq!(lifecycle::current_state(&fx.fleet, fx.node).unwrap(), "pr");
    assert_eq!(fx.fleet.read(|conn| improvement_changes::get(conn, row)).unwrap().unwrap().tokens_delta, Some(4));
}
