use super::*;
use crate::fleet::schema;
use crate::outline::repos::NodeRepo;

fn setup() -> (Connection, Uuid) {
    let dir = tod_test_util::scratch_dir(format!("tod-lessons-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
    let node = Uuid::new_v4();
    NodeRepo::new(&conn).create_with_id(node, "n", "N").unwrap();
    (conn, node)
}

#[test]
fn a_source_event_writes_one_lesson_however_often_it_is_seen() {
    let (conn, node) = setup();
    for _ in 0..3 {
        record_fixer_failure(&conn, node, "lint", "lint-key", "exit 1").unwrap();
    }
    let all = list(&conn, None, Some(SOURCE_LADDER)).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].category, CATEGORY_APP_SHOULD_HANDLE);
    record_fixer_failure(&conn, node, "types", "types-key", "exit 2").unwrap();
    assert_eq!(list(&conn, None, Some(SOURCE_LADDER)).unwrap().len(), 2, "another check is another event");
}

#[test]
fn a_tool_incident_writes_a_lesson_on_opening_and_one_on_resolving() {
    let (conn, node) = setup();
    let incident = Uuid::new_v4();
    let (conversation, version) = stamped_conversation(&conn, node, crate::conversation::ProtocolKind::Review);
    let decision = crate::decisions::DecisionRepo::new(&conn).create(
        node, Some(conversation), Some("review"), &crate::decisions::NewDecision {
            question: "The tool failed".into(), reason: "broken".into(), ..Default::default()
        },
    ).unwrap();
    crate::node_timeline::TimelineRepo::new(&conn).record_phase_change(node, "active", "review", false, None).unwrap();
    let at = now_ms();
    crate::node_timeline::TimelineRepo::new(&conn).record_phase_change(node, "review", "design", false, None).unwrap();
    // Ensure the next phase is outside this observation even in the same millisecond.
    conn.execute("UPDATE node_timeline SET at = ?1 WHERE phase = 'design'", [at + 1]).unwrap();

    for _ in 0..2 {
        record_tool_incident(&conn, incident, node, "tod-cli died", "sig", "opened", 3).unwrap();
        stamp_tool_incident_opening(&conn, incident, node, at, Some(decision.id)).unwrap();
        record_tool_incident(&conn, incident, node, "tod-cli died", "sig", "resolved", 3).unwrap();
    }
    let all = list(&conn, None, Some(SOURCE_INCIDENT)).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|l| l.incident_id == Some(incident)
        && l.conversation_id == Some(conversation)
        && l.attribution.origin_phase.as_deref() == Some("review")
        && l.attribution.platform.as_deref() == Some(crate::platform_storage(tod_agent::AgentPlatform::Claude))
        && l.attribution.context_version.as_deref() == Some(&version)));

}

#[test]
fn a_request_feedback_row_becomes_one_user_lesson_and_the_table_stays() {
    let (conn, node) = setup();
    conn.execute(
        "INSERT INTO request_feedback (id, node_id, request_kind, request_id, reason, verdict, note, created_at)
         VALUES (?1, ?2, 'decision', ?3, 'broken', 'should_not_ask', 'obvious', 42)",
        params![uuid_to_blob(Uuid::new_v4()), uuid_to_blob(node), uuid_to_blob(Uuid::new_v4())],
    )
    .unwrap();
    // The schema's own migration may already have run on an empty table; this row is new.
    assert_eq!(migrate_request_feedback(&conn).unwrap(), 1);
    assert_eq!(migrate_request_feedback(&conn).unwrap(), 0, "safe to run again");
    let all = list(&conn, None, Some(SOURCE_USER)).unwrap();
    let found = all.iter().find(|l| l.user_quote == "obvious").expect("the migrated lesson");
    assert_eq!(found.category, CATEGORY_ASKER_COULD_DECIDE);
    assert_eq!(found.created_at, 42);
    let rows: i64 = conn.query_row("SELECT COUNT(*) FROM request_feedback", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1);
}

#[test]
fn the_user_adds_declines_and_applies_lessons() {
    let (conn, node) = setup();
    assert!(run_op(&conn, "user", &Op::Add { node, text: " ".into(), category: None, target: String::new() }).is_err());
    let added = run_op(
        &conn,
        "user",
        &Op::Add { node, text: "ask less".into(), category: Some(CATEGORY_NECESSARY.into()), target: "x".into() },
    )
    .unwrap();
    let id: Uuid = serde_json::from_value(added["id"].clone()).unwrap();
    assert!(run_op(&conn, "user", &Op::Apply { ids: vec![id], applied_ref: " ".into() }).is_err());
    run_op(&conn, "user", &Op::Apply { ids: vec![id], applied_ref: "abc123".into() }).unwrap();
    let applied = get(&conn, id).unwrap().unwrap();
    assert_eq!((applied.status.as_str(), applied.applied_ref.as_str()), (STATUS_APPLIED, "abc123"));
    assert!(run_op(&conn, "user", &Op::Decline { id }).is_err(), "an applied lesson cannot be declined");
    let second =
        run_op(&conn, "user", &Op::Add { node, text: "again".into(), category: None, target: String::new() }).unwrap();
    let second: Uuid = serde_json::from_value(second["id"].clone()).unwrap();
    run_op(&conn, "user", &Op::Decline { id: second }).unwrap();
    assert_eq!(get(&conn, second).unwrap().unwrap().status, STATUS_DECLINED);
    assert!(run_op(&conn, "user", &Op::Apply { ids: vec![second], applied_ref: "r".into() }).is_err());
}

#[test]
fn grouping_marks_the_lessons_of_a_run() {
    let (conn, node) = setup();
    record_fixer_failure(&conn, node, "a", "a", "x").unwrap();
    let ids: Vec<Uuid> = list(&conn, Some(STATUS_NEW), None).unwrap().iter().map(|l| l.id).collect();
    let run = Uuid::new_v4();
    assert_eq!(group_into(&conn, &ids, run, 1000).unwrap(), 1);
    assert!(list(&conn, Some(STATUS_NEW), None).unwrap().is_empty());
    assert_eq!(for_run(&conn, run).unwrap().len(), 1);
    assert_eq!(last_grouped_at(&conn).unwrap(), Some(1000));
}

#[test]
fn stats_count_what_the_data_holds_and_say_what_it_cannot() {
    let (conn, node) = setup();
    record_fixer_failure(&conn, node, "a", "a", "x").unwrap();
    let stats = crate::lesson_stats::compute(&conn, None).unwrap();
    assert_eq!(stats.lessons.total, 1);
    assert_eq!(stats.lessons.by_source.get("ladder"), Some(&1));
    assert_eq!(stats.requests.total, 0);
    assert!(!stats.unavailable.is_empty());
    assert!(stats.render().contains("Lessons: 1"));
}

#[test]
fn an_escalated_quick_fix_writes_one_ladder_lesson() {
    use crate::quick_fixes::{OUTCOME_ESCALATED, QuickFix, SOURCE_CHECK, upsert};
    let (conn, node) = setup();
    let mut fix = QuickFix::open(node, SOURCE_CHECK, "review", "lint", "k", "lint", "boom", "fp");
    upsert(&conn, &fix).unwrap();
    assert!(list(&conn, None, Some(SOURCE_LADDER)).unwrap().is_empty(), "an open attempt is not a lesson");
    let (conversation, version) = stamped_conversation(&conn, node, crate::conversation::ProtocolKind::QuickFix);
    fix.conversation_id = Some(conversation);
    fix.outcome = OUTCOME_ESCALATED.into();
    fix.finished_at = Some(now_ms());
    upsert(&conn, &fix).unwrap();
    upsert(&conn, &fix).unwrap();
    let all = list(&conn, None, Some(SOURCE_LADDER)).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].attribution.origin_phase.as_deref(), Some("quick_fix"));
    assert_eq!(all[0].attribution.context_version.as_deref(), Some(version.as_str()));

}

#[test]
fn a_declined_lesson_reopens_to_new_even_after_a_legacy_group() {
    let (conn, node) = setup();
    let run = Uuid::new_v4();
    NodeRepo::new(&conn).create_with_id(run, "run", "Run").unwrap();
    record_fixer_failure(&conn, node, "a", "ka", "x").unwrap();
    let fresh = list(&conn, None, None).unwrap()[0].id;
    assert!(run_op(&conn, "user", &Op::Reopen { id: fresh }).is_err(), "a lesson that is not declined has nothing to reopen");
    run_op(&conn, "user", &Op::Decline { id: fresh }).unwrap();
    run_op(&conn, "user", &Op::Reopen { id: fresh }).unwrap();
    assert_eq!(get(&conn, fresh).unwrap().unwrap().status, STATUS_NEW);

    group_into(&conn, &[fresh], run, 10).unwrap();
    run_op(&conn, "user", &Op::Decline { id: fresh }).unwrap();
    run_op(&conn, "user", &Op::Reopen { id: fresh }).unwrap();
    assert_eq!(get(&conn, fresh).unwrap().unwrap().status, STATUS_NEW);

    run_op(&conn, "user", &Op::Apply { ids: vec![fresh], applied_ref: "abc1234".into() }).unwrap();
    assert!(run_op(&conn, "user", &Op::Reopen { id: fresh }).is_err());
}

#[test]
fn a_flagged_request_is_a_user_lesson_linked_to_the_decision_and_its_asker() {
    let (conn, node) = setup();
    let asking = crate::conversation::ConversationRepo::new(&conn)
        .create(crate::conversation::Focus::Node(node), crate::conversation::ProtocolKind::Implementation, None, None, None)
        .unwrap()
        .id;
    let decision = crate::decisions::DecisionRepo::new(&conn)
        .create(
            node,
            Some(asking),
            Some("implementation"),
            &crate::decisions::NewDecision {
                question: "Should lock_timeout be raised for v2?".into(),
                options: vec!["Yes".into(), "No".into()],
                reason: "access".into(),
                ..Default::default()
            },
        )
        .unwrap();
    let out = run_op(&conn, "user", &Op::FlagRequest { decision: decision.id, remark: " what is v2? ".into() }).unwrap();
    let id: Uuid = serde_json::from_value(out["id"].clone()).unwrap();
    let lesson = get(&conn, id).unwrap().unwrap();
    assert_eq!(lesson.source, SOURCE_USER);
    assert_eq!(lesson.category, CATEGORY_BRIEF_UNCLEAR);
    assert_eq!(lesson.decision_id, Some(decision.id));
    assert_eq!(lesson.conversation_id, Some(asking));
    assert_eq!(lesson.node_id, node);
    assert_eq!(lesson.user_quote, "what is v2?");
    assert!(lesson.summary.contains("lock_timeout") && lesson.summary.contains("what is v2?"), "{}", lesson.summary);
    assert_eq!(lesson.status, STATUS_NEW);
    // No remark is fine; a second flag is a second lesson; a session may not flag.
    run_op(&conn, "user", &Op::FlagRequest { decision: decision.id, remark: String::new() }).unwrap();
    assert_eq!(for_decision(&conn, decision.id).unwrap().len(), 2);
    let session = crate::conversation::actor_for(asking);
    assert!(run_op(&conn, &session, &Op::FlagRequest { decision: decision.id, remark: String::new() }).is_err());
    assert!(run_op(&conn, "user", &Op::FlagRequest { decision: Uuid::new_v4(), remark: String::new() }).is_err());
}

#[test]
fn attribution_schema_migrates_and_keeps_old_lessons() {
    let (conn, node) = setup();
    conn.execute_batch(
        "DROP TABLE lesson_misses;
         DROP TABLE efficiency_cases;
         DROP TABLE improvement_patterns;
         DROP TABLE improvement_lessons;
         CREATE TABLE improvement_lessons (
             id BLOB PRIMARY KEY, node_id BLOB NOT NULL REFERENCES nodes(id),
             source TEXT NOT NULL CHECK (source IN ('triage','send_back','incident','ladder','user')),
             decision_id BLOB, conversation_id BLOB, send_back_id BLOB, incident_id BLOB,
             category TEXT NOT NULL CHECK (category = 'necessary'),
             target TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL, user_quote TEXT NOT NULL DEFAULT '',
             status TEXT NOT NULL DEFAULT 'new', applied_ref TEXT NOT NULL DEFAULT '',
             created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, event_key TEXT NOT NULL DEFAULT '',
             run_node_id BLOB, grouped_at INTEGER
         );",
    ).unwrap();
    let id = Uuid::new_v4();
    conn.execute(
        "INSERT INTO improvement_lessons
             (id, node_id, source, category, summary, status, applied_ref, created_at, updated_at, event_key)
         VALUES (?1, ?2, 'user', 'necessary', 'Keep this lesson', 'applied', 'old-commit', 11, 12, 'old-event')",
        params![uuid_to_blob(id), uuid_to_blob(node)],
    ).unwrap();
    for _ in 0..2 {
        let tx = conn.unchecked_transaction().unwrap();
        ensure_attribution_schema(&tx).unwrap();
        crate::patterns::ensure_schema(&tx).unwrap();
        tx.commit().unwrap();
    }
    let old = by_event(&conn, "old-event").unwrap().unwrap();
    assert_eq!(old.id, id);
    assert_eq!(old.created_at, 11);
    assert_eq!(old.applied_ref, "old-commit");
    assert_eq!(old.attribution, Attribution::default());

    let new = NewLesson {
        node_id: node,
        source: SOURCE_REVIEW.into(),
        category: CATEGORY_UPSTREAM_WRONG.into(),
        summary: "The first round missed this.".into(),
        attribution: Attribution { origin_phase: Some("active".into()), ..Default::default() },
        ..Default::default()
    };
    let lesson = record(&conn, &new).unwrap();
    assert_eq!(lesson.attribution, new.attribution);
    let miss = misses::Miss { phase: "review".into(), round: Some(1), reviewer: None, lens: None, cause: "shallow_review".into() };
    assert!(misses::record(&conn, lesson.id, &miss).unwrap());
    assert!(!misses::record(&conn, lesson.id, &miss).unwrap());
    assert_eq!(misses::list(&conn, lesson.id).unwrap(), [miss]);
    assert!(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM journey_changes WHERE node_id = ?1 AND tbl = 'lesson_misses')",
        [uuid_to_blob(node)],
        |row| row.get::<_, bool>(0),
    ).unwrap());
}

#[test]
fn needs_attribution_includes_both_reviewers_and_excludes_noise_and_decided_lessons() {
    use crate::conversation::{ConversationRepo, Focus, ProtocolKind};
    use crate::review::Reviewer;
    let (conn, node) = setup();
    let repo = ConversationRepo::new(&conn);
    let review = || repo.create(Focus::Node(node), ProtocolKind::Review, None, None, None).unwrap().id;
    let lead = review();
    let risk = review();
    let later = review();
    repo.set_reviewer(lead, Reviewer::Main, None).unwrap();
    repo.set_reviewer(risk, Reviewer::Risk, Some(lead)).unwrap();
    let add = |conversation, path: &str, origin: Option<&str>, cause: Option<&str>| {
        record(&conn, &NewLesson {
            node_id: node,
            source: SOURCE_REVIEW.into(),
            conversation_id: Some(conversation),
            category: CATEGORY_APP_SHOULD_HANDLE.into(),
            target: path.into(),
            summary: path.into(),
            attribution: Attribution {
                origin_phase: origin.map(str::to_owned),
                cause: cause.map(str::to_owned),
                ..Default::default()
            },
            ..Default::default()
        }).unwrap().id
    };
    let main_finding = add(lead, "z.rs", None, None);
    let risk_finding = add(risk, "a.rs", None, None);
    let later_finding = add(later, "b.rs", None, None);
    add(lead, "c.rs", None, Some("noise"));
    add(risk, "d.rs", Some("fix"), Some("fixer_regression"));
    let declined = add(risk, "e.rs", None, None);
    conn.execute("UPDATE improvement_lessons SET status = 'declined' WHERE id = ?1",
                 [uuid_to_blob(declined)]).unwrap();
    let ids = |round| needs_attribution(&conn, node, round).unwrap().into_iter().map(|lesson| lesson.id).collect::<Vec<_>>();
    assert_eq!(ids(lead), [risk_finding, main_finding]);
    assert_eq!(ids(later), [later_finding]);
    assert!(needs_attribution(&conn, Uuid::new_v4(), lead).unwrap().is_empty());
}

fn stamped_conversation(conn: &Connection, node: Uuid, kind: crate::conversation::ProtocolKind) -> (Uuid, String) {
    use crate::conversation::{ConversationRepo, Focus, TurnRole};
    let repo = ConversationRepo::new(conn);
    let id = repo.create(Focus::Node(node), kind, None, None, None).unwrap().id;
    let seq = repo.append_turn(id, TurnRole::User, "Begin.").unwrap().seq;
    let version = crate::context_versions::record(conn, id, seq, &crate::context_versions::Stamp {
        phase: kind.as_str().into(),
        launch: tod_agent::AgentLaunchOptions::for_platform(tod_agent::AgentPlatform::Claude),
        overlay_commit: None,
        tokens: 0,
        parts: Vec::new(),
    }).unwrap();
    (id, version)
}

#[test]
fn shepherd_gap_report_reuses_the_original_event() -> anyhow::Result<()> {
    let root = tod_test_util::scratch_dir("shepherd-gap-case");
    let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
    let node = uuid::Uuid::new_v4();
    crate::outline::repos::NodeRepo::new(&conn).create_with_id(node, "fixture-gap", "Fixture gap")?;
    let operation = crate::lessons::Op::AddShepherdGap {
        node, text: "The phase stopped without reporting its blocker".into(), target: "src/phase.rs".into(),
        key: "12:bug:gate:blocker".into(),
    };
    let first = crate::lessons::run_op(&conn, crate::interview::ACTOR_USER, &operation)?;
    assert_eq!(first, crate::lessons::run_op(&conn, crate::interview::ACTOR_USER, &operation)?);
    let id = serde_json::from_value(first["id"].clone())?;
    let saved = crate::lessons::get(&conn, id)?.unwrap();
    assert_eq!(saved.source, crate::lessons::SOURCE_SHEPHERD);
    assert_eq!(saved.target, "src/phase.rs");
    Ok(())
}
