//! End to end: the real `tod-cli` binary, run as a review conversation's
//! agent, records findings with their root cause and the review's coverage,
//! and `review done` is refused, naming what is missing, until the coverage
//! is complete.

use std::path::{Path, PathBuf};
use std::process::Command;
use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
use tod_store::fleet::{FleetPaths, FleetStore, schema};
use tod_store::outline::{CreatePosition, OutlineMutation};
use tod_store::review::LENSES;
use uuid::Uuid;

/// A data root with one node and a review conversation on it. The store is
/// closed again so `tod-cli` opens it itself, as with no app running.
fn setup() -> (PathBuf, Uuid, Uuid) {
    let root = tod_test_util::scratch_dir("tod-cli-review");
    let node = Uuid::new_v4();
    {
        let fleet = FleetStore::open(&root).unwrap();
        fleet
            .enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() })
            .unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Import".into(),
            })
            .unwrap();
    }
    let conn = schema::open_writer_connection(FleetPaths::new(&root).unwrap().db()).unwrap();
    let review = ConversationRepo::new(&conn)
        .create(Focus::Node(node), ProtocolKind::Review, None, None, None)
        .unwrap()
        .id;
    (root, node, review)
}

/// Run `tod-cli` as review conversation `conversation`'s agent on `node`.
fn cli(root: &Path, node: Uuid, conversation: Option<Uuid>, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tod-cli"));
    cmd.arg("--data-root")
        .arg(root)
        .args(args)
        .env("TOD_NO_DAEMON", "1")
        .env_remove("TOD_DATA_ROOT")
        .env("TOD_IMPLEMENT_NODE", node.to_string());
    match conversation {
        Some(id) => cmd.env("TOD_IMPLEMENT_CONVERSATION", id.to_string()),
        None => cmd.env_remove("TOD_IMPLEMENT_CONVERSATION"),
    };
    let out = cmd.output().expect("run tod-cli");
    let stdout = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim_end().to_string();
    if out.status.success() { Ok(stdout) } else { Err(stderr) }
}

fn short(ack: &str) -> String {
    ack.strip_prefix("ok ").expect("one-line ack").to_string()
}

#[test]
fn a_finding_carries_its_root_cause() {
    let (root, node, review) = setup();
    let id = short(
        &cli(
            &root,
            node,
            Some(review),
            &[
                "review", "add", "--importance", "blocker", "--impact", "high", "--complexity", "involved", "--summary", "Picks an arbitrary org id",
                "--root-cause", "The org's supplier id is treated as unique",
            ],
        )
        .unwrap(),
    );
    let shown = cli(&root, node, Some(review), &["review", "show", &id]).unwrap();
    assert!(shown.contains("root cause: The org's supplier id is treated as unique"), "{shown}");
    let listed = cli(&root, node, Some(review), &["review", "list"]).unwrap();
    assert!(listed.contains("root cause: The org's supplier id is treated as unique"), "{listed}");
    let json = cli(&root, node, Some(review), &["--json", "review", "show", &id]).unwrap();
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["root_cause"], "The org's supplier id is treated as unique");
}

#[test]
fn a_cause_found_again_is_filed_in_its_first_wording_and_the_reply_says_so() {
    let (root, node, review) = setup();
    let add = |conversation: Uuid, summary: &str, cause: &[&str]| {
        let mut args = vec![
            "review", "add", "--importance", "major", "--impact", "high", "--complexity", "simple", "--summary", summary,
        ];
        args.extend_from_slice(cause);
        cli(&root, node, Some(conversation), &args).unwrap()
    };
    let first = add(review, "lot", &["--root-cause", "The command's redirect is committed independently of the merge of the group it creates"]);
    let first_id = first.strip_prefix("ok ").unwrap().to_string();
    assert!(!first.contains('\n'), "no other finding has the cause yet: {first}");
    // Same round, other reviewer: the cause is shared, nothing was answered yet.
    let second = add(review, "lot 2", &["--root-cause", "The command's deprecated-part redirect is committed independently of the merge it is meant to feed"]);
    assert!(second.contains("root cause: \"The command's redirect is committed independently of the merge of the group it creates\""), "{second}");
    assert!(second.contains("1 other finding(s) already have this cause (0 answered in an earlier round)"), "{second}");
    assert!(!second.contains("earlier round and answered"), "{second}");
    // An earlier round answered the first: a new session finding it again is told to sweep.
    cli(&root, node, Some(review), &["review", "respond", &first_id, "--status", "fixed", "--response", "done"]).unwrap();
    let conn = schema::open_writer_connection(FleetPaths::new(&root).unwrap().db()).unwrap();
    let next = ConversationRepo::new(&conn).create(Focus::Node(node), ProtocolKind::Review, None, None, None).unwrap().id;
    let third = add(next, "lot 3", &["--same-cause-as", &first_id]);
    assert!(third.contains("(1 answered in an earlier round)"), "{third}");
    assert!(third.contains("search every caller, path and data shape"), "{third}");
    let err = cli(&root, node, Some(next), &["review", "add", "--importance", "major", "--impact", "high", "--complexity", "simple", "--summary", "x", "--root-cause", "a", "--same-cause-as", &first_id]).unwrap_err();
    assert!(err.contains("not both"), "{err}");
}

#[test]
fn done_is_refused_until_the_coverage_is_complete_and_well_formed() {
    let (root, node, review) = setup();
    let run = |args: &[&str]| cli(&root, node, Some(review), args);

    // Step "malformed": each bad entry is refused. None counts: `done` below
    // still finds all eleven lenses and the pass missing.
    let err = run(&["review", "coverage", "--lens", "style", "--checked", "x", "--result", "none"]).unwrap_err();
    assert!(err.contains("unknown lens `style`"), "malformed: {err}");
    let err = run(&["review", "coverage", "--checked", "x", "--result", "none"]).unwrap_err();
    assert!(err.contains("--lens <LENS> or --pass saturation is required"), "malformed: {err}");
    let err = run(&["review", "coverage", "--lens", "reach", "--result", "n/a"]).unwrap_err();
    assert!(err.contains("needs --reason"), "malformed: {err}");
    let err = run(&["review", "coverage", "--lens", "reach", "--checked", "x", "--result", "none", "--reason", "y"])
        .unwrap_err();
    assert!(err.contains("--reason goes with --result n/a only"), "malformed: {err}");
    let err = run(&["review", "coverage", "--lens", "reach", "--checked", "x"]).unwrap_err();
    assert!(err.contains("--result is required"), "malformed: {err}");
    let err = run(&["review", "coverage", "--pass", "saturation", "--result", "n/a", "--reason", "y"]).unwrap_err();
    assert!(err.contains("always applies"), "malformed: {err}");

    // Step "outside": outside a review conversation there is no review to cover.
    let err = cli(&root, node, None, &["review", "done"]).unwrap_err();
    assert!(err.contains("only works inside a review conversation"), "outside: {err}");

    // Step "done": refused until the coverage is complete.
    let err = run(&["review", "done"]).unwrap_err();
    assert!(err.contains("an entry for 11 of the 11 lenses"), "done: {err}");
    assert!(err.contains("a saturation pass"), "done: {err}");

    let finding = short(&run(&["review", "add", "--importance", "major", "--impact", "medium", "--complexity", "simple", "--summary", "No ORDER BY"]).unwrap());
    let ack = run(&[
        "review", "coverage", "--lens", "data-assumptions", "--file", "digikey.py", "--checked",
        "org id lookup: queried prod, 113 orgs with more than one id", "--result",
        &format!("finding:{finding}"), "--read", "REVIEW.md",
    ])
    .unwrap();
    assert_eq!(ack, "ok coverage lens data-assumptions", "done");
    run(&["review", "coverage", "--lens", "external-systems", "--result", "n/a", "--reason", "No API is called"])
        .unwrap();
    for lens in LENSES.iter().filter(|l| !matches!(l.slug, "data-assumptions" | "external-systems" | "reach")) {
        run(&["review", "coverage", "--lens", lens.slug, "--checked", "read every path", "--result", "none"]).unwrap();
    }
    let err = run(&["review", "done"]).unwrap_err();
    assert!(err.contains("an entry for 1 of the 11 lenses: reach."), "done: {err}");

    run(&["review", "coverage", "--lens", "reach", "--checked", "every caller", "--result", "none"]).unwrap();
    run(&["review", "coverage", "--pass", "saturation", "--checked", "where findings cluster", "--result", "none"])
        .unwrap();
    assert_eq!(run(&["review", "done"]).unwrap(), "ok review done", "done");
}

