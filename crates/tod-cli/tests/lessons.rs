//! End to end: the real `tod-cli lessons`, as the user and as a process-review
//! session (`TOD_INTERVIEW_ACTOR=conversation:<id>`).

use std::path::{Path, PathBuf};
use std::process::Command;
use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind, actor_for};
use tod_store::fleet::{FleetPaths, FleetStore, schema};
use tod_store::interview::{ACTOR_ENV, InterviewCommand};
use tod_store::lessons::Op;
use tod_store::outline::{CreatePosition, OutlineMutation};
use uuid::Uuid;

struct Root(PathBuf);

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A data root with a task and a review-run node.
fn setup() -> (Root, Uuid, Uuid) {
    let root = tod_test_util::scratch_dir(format!("tod-cli-lessons-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let (task, run) = (Uuid::new_v4(), Uuid::new_v4());
    {
        let fleet = FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        for (id, title) in [(task, "Auth task"), (run, "Process review")] {
            fleet
                .enqueue_outline(OutlineMutation::CreateNode {
                    node_id: Some(id),
                    list_id,
                    parent_id: None,
                    anchor_id: None,
                    position: CreatePosition::Below,
                    title: title.into(),
                })
                .unwrap();
        }
        fleet.writer().flush().unwrap();
    }
    (Root(root), task, run)
}

fn cli(root: &Path, actor: Option<&str>, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tod-cli"));
    cmd.arg("--data-root").arg(root).args(args).env("TOD_NO_DAEMON", "1");
    match actor {
        Some(actor) => cmd.env(ACTOR_ENV, actor),
        None => cmd.env_remove(ACTOR_ENV),
    };
    let out = cmd.output().expect("run tod-cli");
    let stdout = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim_end().to_string();
    if out.status.success() { Ok(stdout) } else { Err(stderr) }
}

fn session(root: &Path, protocol: ProtocolKind, node: Uuid) -> String {
    let conn = schema::open_writer_connection(FleetPaths::new(root).unwrap().db()).unwrap();
    actor_for(ConversationRepo::new(&conn).create(Focus::Node(node), protocol, None, None, None).unwrap().id)
}

#[test]
fn the_user_adds_lists_shows_and_declines_a_lesson() {
    let (root, task, _run) = setup();
    let r = &root.0;
    assert_eq!(cli(r, None, &["lessons", "list"]).unwrap(), "no lessons");
    let ack = cli(
        r,
        None,
        &["lessons", "add", "--node", &task.to_string(), "--text", "Ask less about naming", "--category", "asker_could_decide"],
    )
    .unwrap();
    let id = ack.strip_prefix("ok lesson ").expect("an ack with the id").to_string();
    let listed = cli(r, None, &["lessons", "list", "--source", "user"]).unwrap();
    assert!(listed.contains(&id) && listed.contains("new") && listed.contains("Ask less about naming"), "{listed}");
    assert!(cli(r, None, &["lessons", "list", "--source", "triage"]).unwrap().contains("no lessons"));
    assert!(cli(r, None, &["lessons", "list", "--status", "bogus"]).is_err());
    let shown = cli(r, None, &["lessons", "show", &id]).unwrap();
    assert!(shown.contains("The user said: \"Ask less about naming\""), "{shown}");
    cli(r, None, &["lessons", "decline", &id]).unwrap();
    assert!(cli(r, None, &["lessons", "list", "--status", "declined"]).unwrap().contains(&id));
    assert!(cli(r, None, &["lessons", "add", "--node", &task.to_string(), "--text", "x", "--category", "bogus"]).is_err());
    assert!(cli(r, None, &["lessons", "add", "--node", &task.to_string(), "--text", " "]).is_err());
}

#[test]
fn stats_print_the_measures_and_what_they_cannot_give() {
    let (root, task, _run) = setup();
    let r = &root.0;
    cli(r, None, &["lessons", "add", "--node", &task.to_string(), "--text", "one"]).unwrap();
    let stats = cli(r, None, &["lessons", "stats"]).unwrap();
    assert!(stats.contains("Lessons: 1") && stats.contains("Requests: 0") && stats.contains("Not measured:"), "{stats}");
    assert!(cli(r, None, &["lessons", "stats", "--days", "7"]).is_ok());
    assert!(cli(r, None, &["lessons", "stats", "--days", "soon"]).is_err());
    let json = cli(r, None, &["--json", "lessons", "stats"]).unwrap_or_else(|e| e);
    assert!(json.contains("\"lessons\""), "{json}");
}

#[test]
fn only_the_review_session_of_a_run_marks_its_own_lessons_applied() {
    let (root, task, run) = setup();
    let r = &root.0;
    let taken = cli(r, None, &["lessons", "add", "--node", &task.to_string(), "--text", "in the run"]).unwrap();
    let left = cli(r, None, &["lessons", "add", "--node", &task.to_string(), "--text", "not in the run"]).unwrap();
    let taken = taken.strip_prefix("ok lesson ").unwrap().to_string();
    let left = left.strip_prefix("ok lesson ").unwrap().to_string();
    {
        let fleet = FleetStore::open(r).unwrap();
        let id = fleet.read(|conn| tod_store::lessons::resolve(conn, &taken)).unwrap();
        fleet.interview("process-review", InterviewCommand::Lessons(Op::Group { ids: vec![id], run_node: run })).unwrap();
    }
    let reviewer = session(r, ProtocolKind::ProcessReview, run);
    let outline = session(r, ProtocolKind::Outline, run);
    // Not a review session: refused.
    let err = cli(r, Some(&outline), &["lessons", "apply", &taken, "--ref", "abc123"]).unwrap_err();
    assert!(err.contains("process review"), "{err}");
    // A lesson the run did not take in: refused.
    let err = cli(r, Some(&reviewer), &["lessons", "apply", &left, "--ref", "abc123"]).unwrap_err();
    assert!(err.contains("not one this review's run took in"), "{err}");
    // No reference: refused.
    assert!(cli(r, Some(&reviewer), &["lessons", "apply", &taken]).is_err());
    // Its own: applied, with the reference.
    assert_eq!(cli(r, Some(&reviewer), &["lessons", "apply", &taken, "--ref", "abc123"]).unwrap(), "ok applied 1");
    let shown = cli(r, None, &["lessons", "show", &taken]).unwrap();
    assert!(shown.contains("applied (by abc123)"), "{shown}");
    // A session never declines.
    assert!(cli(r, Some(&reviewer), &["lessons", "decline", &left]).unwrap_err().contains("only the user"));
}

#[test]
fn list_review_shows_origin_and_missed_lens() {
    use tod_store::lessons::{self, Attribution, NewLesson, misses::Miss};
    let (root, node, _) = setup();
    {
        let conn = schema::open_writer_connection(&root.0.join("tod.db")).unwrap();
        let lesson = lessons::record(&conn, &NewLesson {
            node_id: node,
            source: lessons::SOURCE_REVIEW.into(),
            category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
            summary: "The original line was missed".into(),
            attribution: Attribution { origin_phase: Some("active".into()), ..Default::default() },
            ..Default::default()
        }).unwrap();
        lessons::misses::record(&conn, lesson.id, &Miss {
            phase: "review".into(), round: Some(1), reviewer: Some("main".into()),
            lens: Some("data-writes".into()), cause: "shallow_review".into(),
        }).unwrap();
    }
    let args = ["lessons", "list", "--source", "review"];
    let output = cli(&root.0, None, &args).unwrap();
    assert!(output.contains("[origin active]") && output.contains("[review shallow_review, round 1, main, data-writes]"), "{output}");
    let output = cli(&root.0, None, &["--json", args[0], args[1], args[2], args[3]]).unwrap();
    let rows: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(rows[0]["origin_phase"], "active");
    assert_eq!(rows[0]["missed_by"][0]["lens"], "data-writes");
}

#[test]
fn attribute_is_limited_to_the_assigned_findings_and_known_values() {
    use tod_store::attribution::Batch;
    use tod_store::interview::ACTOR_USER;
    use tod_store::lessons::{self, Attribution, NewLesson};
    let (root, node, _) = setup();
    let (round, assigned, other) = {
        let conn = schema::open_writer_connection(&root.0.join("tod.db")).unwrap();
        let round = ConversationRepo::new(&conn).create(Focus::Node(node), ProtocolKind::Review, None, None, None).unwrap().id;
        let make = |text: &str| lessons::record(&conn, &NewLesson {
            node_id: node, source: lessons::SOURCE_REVIEW.into(), conversation_id: Some(round),
            category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(), summary: text.into(),
            attribution: Attribution { attribution_reason: Some("needs a judgment".into()), ..Default::default() },
            ..Default::default()
        }).unwrap().id;
        (round, make("assigned"), make("out of batch"))
    };
    let conversation = Uuid::new_v4();
    {
        let fleet = FleetStore::open(&root.0).unwrap();
        fleet.interview(ACTOR_USER, InterviewCommand::CreateAttributionBatch {
            batch: Batch { conversation, node, round, lessons: vec![assigned] },
        }).unwrap();
    }
    let actor = actor_for(conversation);
    let attribute = |actor, id: Uuid, origin, cause, miss| cli(&root.0, actor, &[
        "lessons", "attribute", &id.to_string(), "--origin", origin, "--cause", cause, "--missed-by", miss,
    ]);
    assert!(attribute(None, assigned, "design", "wrong_design", "verifying:missing_rule").is_err());
    assert!(attribute(Some(&actor), other, "design", "wrong_design", "verifying:missing_rule").is_err());
    assert!(attribute(Some(&actor), assigned, "invalid", "wrong_design", "verifying:missing_rule").is_err());
    assert!(attribute(Some(&actor), assigned, "design", "invalid", "verifying:missing_rule").is_err());
    assert!(attribute(Some(&actor), assigned, "design", "wrong_design", "verifying:invalid").is_err());
    assert!(cli(&root.0, Some(&actor), &["lessons", "add", "--node", &node.to_string(), "--text", "not a judgment"]).is_err());
    for _ in 0..2 {
        assert!(attribute(Some(&actor), assigned, "design", "wrong_design", "verifying:missing_rule").unwrap().contains("ok attributed"));
    }
    let app = FleetStore::open(&root.0).unwrap();
    app.read(|conn| {
        let record = lessons::get(conn, assigned)?.unwrap();
        assert_eq!(record.attribution.origin_phase.as_deref(), Some("design"));
        assert!(record.attribution.attribution_reason.is_none());
        let misses = lessons::misses::list(conn, assigned)?;
        assert_eq!(misses.len(), 1);
        assert_eq!(misses[0].phase, "verifying");
        assert!(tod_store::attribution::remaining(conn, conversation)?.is_empty());
        assert_eq!(lessons::needs_attribution(conn, node, round)?.iter().map(|l| l.id).collect::<Vec<_>>(), [other]);
        Ok(())
    }).unwrap();
}

#[test]
fn learn_attributes_only_its_own_outside_findings_and_keeps_the_review_miss() {
    use tod_store::interview::ACTOR_USER;
    use tod_store::lessons;
    use tod_store::outline::repos::NodeRepo;
    use tod_store::outside_findings::{Finding, Scan};
    let (root, node, other) = setup();
    let session = {
        let conn = schema::open_writer_connection(&root.0.join("tod.db")).unwrap();
        NodeRepo::new(&conn).set_lifecycle(node, "learn").unwrap();
        let repo = ConversationRepo::new(&conn);
        let session = repo.create(Focus::Node(node), ProtocolKind::Phase, None, None, None).unwrap();
        repo.set_transition(session.id, "learn", "learn").unwrap();
        session.id
    };
    let (own, elsewhere) = {
        let fleet = FleetStore::open(&root.0).unwrap();
        let scan = |node| Scan {
            node, pr: "https://github.com/owner/repo/pull/1".into(), checked_at: 10, error: None,
            findings: vec![Finding {
                github_id: "thread:1".into(), kind: "review thread".into(), author: Some("reviewer".into()),
                author_kind: None, path: Some("sample.rs".into()), line: Some(1), body: "A check is missing".into(),
                created_at: Some(5), resolved: None, source_problem: None,
            }],
        };
        for node in [node, other] {
            fleet.interview(ACTOR_USER, InterviewCommand::RecordOutsideFindings { scan: scan(node) }).unwrap();
        }
        fleet.read(|conn| Ok((
            lessons::outside_needing_attribution(conn, node)?[0].id,
            lessons::outside_needing_attribution(conn, other)?[0].id,
        ))).unwrap()
    };
    let actor = actor_for(session);
    let attribute = |id: Uuid| cli(&root.0, Some(&actor), &[
        "lessons", "attribute", &id.to_string(), "--origin", "planning", "--cause", "plan_gap",
    ]);
    assert!(attribute(elsewhere).is_err());
    assert!(attribute(own).unwrap().contains("ok attributed"));
    let fleet = FleetStore::open(&root.0).unwrap();
    fleet.read(|conn| {
        assert!(lessons::outside_needing_attribution(conn, node)?.is_empty());
        assert_eq!(lessons::get(conn, own)?.unwrap().attribution.origin_phase.as_deref(), Some("planning"));
        let missed = lessons::misses::list(conn, own)?;
        assert_eq!(missed.len(), 1);
        assert_eq!(missed[0].phase, "review");
        assert_eq!(lessons::outside_needing_attribution(conn, other)?[0].id, elsewhere);
        Ok(())
    }).unwrap();
}

#[test]
fn waste_is_scoped_to_the_assigned_transcript_and_uses_its_turn_costs() {
    use tod_store::efficiency_reads::Assignment;
    use tod_store::interview::ACTOR_USER;
    let (root, node, _) = setup();
    let source_session = Uuid::new_v4().to_string();
    let source = {
        let conn = schema::open_writer_connection(&root.0.join("tod.db")).unwrap();
        let repo = ConversationRepo::new(&conn);
        let c = repo.create(Focus::Node(node), ProtocolKind::Review, Some("claude"), None, None).unwrap();
        repo.set_agent_session(c.id, Some(&source_session), None).unwrap();
        c.id
    };
    let reader = Uuid::new_v4();
    {
        let fleet = FleetStore::open(&root.0).unwrap();
        fleet.interview(ACTOR_USER, InterviewCommand::CreateEfficiencyRead {
            assignment: Assignment { reader, node, source, source_session, source_platform: "claude".into(),
                observed_at: 1_000, turn_tokens: vec![Some(80), Some(70), None] },
        }).unwrap();
    }
    let actor = actor_for(reader);
    let write = |actor, conversation: Uuid, turns, kind| cli(&root.0, actor, &[
        "lessons", "waste", "--conversation", &conversation.to_string(), "--kind", kind,
        "--turns", turns, "--prevented-by", "Provide the command", "--target", "usual actions",
    ]);
    assert!(write(None, source, "1-2", "stumble").is_err());
    assert!(write(Some(&actor), Uuid::new_v4(), "1-2", "stumble").is_err());
    assert!(write(Some(&actor), source, "1-4", "stumble").is_err());
    assert!(write(Some(&actor), source, "1-2", "wrong_kind").is_err());
    let output = write(Some(&actor), source, "1-2", "stumble").unwrap();
    assert_eq!(write(Some(&actor), source, "1-2", "stumble").unwrap(), output);
    write(Some(&actor), source, "3-3", "goose_chase").unwrap();
    let listed = cli(&root.0, None, &["lessons", "list", "--source", "efficiency"]).unwrap();
    assert!(listed.contains("[2 turn(s)]") && listed.contains("[150 recorded tokens]")
        && listed.contains("[token cost unavailable]"), "{listed}");
    let json = cli(&root.0, None, &["--json", "lessons", "list", "--source", "efficiency"]).unwrap();
    let rows: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["cases"][0]["first_turn"], 1);
}

#[test]
fn the_ranked_review_records_the_files_its_commit_actually_changes() {
    use tod_store::fleet::{FilesPlace, FleetMutation};
    use tod_store::lessons::{self, Attribution, NewLesson};
    use tod_store::outline::Capability;
    use tod_store::patterns::{self, Selection};

    let (root, task, run) = setup();
    let checkout = root.0.join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("git").args(args).current_dir(&checkout).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    git(&["init", "-q"]);
    std::fs::write(checkout.join("rules.md"), "Check input before opening the file.\n").unwrap();
    git(&["add", "rules.md"]);
    git(&["-c", "user.name=Tod Test", "-c", "user.email=tod@example.invalid", "-c",
           "commit.gpgsign=false", "commit", "-qm", "Check inputs"]);
    let commit = git(&["rev-parse", "HEAD"]);
    let case = {
        let conn = schema::open_writer_connection(&root.0.join("tod.db")).unwrap();
        lessons::record(&conn, &NewLesson {
            node_id: task, source: lessons::SOURCE_REVIEW.into(), target: "rules.md".into(),
            category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(), summary: "Check input first".into(),
            attribution: Attribution { cause: Some("missing_rule".into()), cost_tokens: Some(10_000), ..Default::default() },
            ..Default::default()
        }).unwrap()
    };
    let pattern = {
        let fleet = FleetStore::open(&root.0).unwrap();
        fleet.enqueue_outline(OutlineMutation::EnableCapabilities { node_id: run, capabilities: vec![Capability::Files] }).unwrap();
        let place = FilesPlace { id: Uuid::new_v4().to_string(), name: "Review checkout".into(),
            repo: Some(checkout.display().to_string()), ..Default::default() };
        let id = place.id.clone();
        fleet.enqueue(FleetMutation::SaveFilesPlace { place }).unwrap();
        fleet.enqueue(FleetMutation::SetNodeFilesPlace { node_id: run.to_string(), place_id: Some(id) }).unwrap();
        fleet.writer().flush().unwrap();
        fleet.interview("user", InterviewCommand::MatchPatterns { lessons: vec![case.id] }).unwrap();
        let now = tod_store::outline::now_ms();
        let ranked = fleet.read(|conn| patterns::eligible(conn, now, &Default::default())).unwrap();
        let pattern = ranked[0].id;
        fleet.interview("user", InterviewCommand::RecordPatternReview { node: run, at: now,
            selection: Selection { ranked, lessons: vec![case.id], unsorted: vec![] } }).unwrap();
        pattern.to_string()
    };
    let reviewer = session(&root.0, ProtocolKind::ProcessReview, run);
    let change = |target| cli(&root.0, Some(&reviewer), &[
        "improve", "change", "record", "--pattern", &pattern, "--target", target, "--mechanism", "rule",
        "--stronger-ruled-out", "This file governs writing guidance", "--expects", "Fewer rejected paths",
    ]);
    assert!(change("other.md").unwrap_err().contains("does not change other.md"));
    assert!(change("rules.md").unwrap().starts_with("improvement change "));
    let applied = cli(&root.0, Some(&reviewer), &["lessons", "apply", &case.id.to_string(), "--ref", &commit[..8]]).unwrap();
    assert_eq!(applied, "ok applied 1");
    let conn = schema::open_read_connection(&root.0.join("tod.db")).unwrap();
    let ledger = tod_store::improvement_changes::for_run(&conn, run).unwrap();
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].draft.commit, commit);
}
