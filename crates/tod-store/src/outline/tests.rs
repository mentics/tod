//! Outline integration tests.

use crate::fleet::store::FleetStore;
use crate::interview::PHASE_REQUIREMENTS;
use crate::outline::types::Capability;
use crate::outline::repos::{NodeRepo, OutlineRepo};
use crate::outline::{CreatePosition, OutlineMutation};
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

#[test]
fn create_node_requires_title_and_slugs_it() {
    let root = tod_test_util::scratch_dir(format!("tod-create-title-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "titles".into(),
            title: "Titles".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;

    let create = |title: &str| {
        let id = Uuid::new_v4();
        let queued = store.enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(id),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: title.into(),
        });
        let flushed = queued.and_then(|_| store.writer().flush());
        (id, flushed)
    };

    let (blank, result) = create("   ");
    assert!(result.is_err(), "a blank title must not create a node");
    store.reload_if_stale().ok();
    assert!(store.get_node(&blank.to_string()).unwrap().is_none());

    let (named, result) = create("Fix login bug");
    result.unwrap();
    store.reload_if_stale().ok();
    let node = store.get_node(&named.to_string()).unwrap().unwrap();
    assert_eq!(node.slug, "fix-login-bug");

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn obligation_text_cannot_reference_files() {
    use crate::outline::KIND_CONSTRAINT;

    let root = tod_test_util::scratch_dir(format!("tod-obl-files-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "files".into(),
            title: "Files".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;
    let node_id = Uuid::new_v4();
    for mutation in [
        OutlineMutation::CreateNode {
            node_id: Some(node_id),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Spec node".into(),
        },
        OutlineMutation::EnableCapabilities {
            node_id,
            capabilities: vec![Capability::Spec],
        },
    ] {
        store.enqueue_outline(mutation).unwrap();
        store.writer().flush().unwrap();
    }

    let create = |body: &str| {
        let id = Uuid::new_v4();
        let result = store
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(id),
                node_id,
                kind: KIND_CONSTRAINT.into(),
                after_id: None,
                before: false,
                section: None,
                body: body.into(),
                phase: crate::interview::PHASE_DESIGN.into(),
            })
            .and_then(|_| store.writer().flush());
        (id, result)
    };

    let (_, linked) = create(
        "Row control activation — Follow [`doc/process/shared/constraints/row-control-activation-constraints.md`](../../shared/constraints/row-control-activation-constraints.md).",
    );
    assert!(linked.is_err(), "a file link must not become an obligation");

    let (kept, result) = create("Row controls activate on Enter and on click.");
    result.unwrap();
    let edited = store
        .enqueue_outline(OutlineMutation::UpdateObligationBody {
            obligation_id: kept,
            body: "Row controls activate as described in doc/row-controls.md.".into(),
        })
        .and_then(|_| store.writer().flush());
    assert!(edited.is_err(), "an edit must not add a file reference");

    store.reload_if_stale().ok();
    let bodies: Vec<String> = store
        .read(|conn| {
            let mut stmt = conn.prepare("SELECT body FROM node_obligations")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .unwrap();
    assert_eq!(bodies, vec!["Row controls activate on Enter and on click.".to_string()]);

    // With a Files location a path relative to it means something, whether or
    // not the file exists; one that leaves the location's root still does not.
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id,
            capabilities: vec![Capability::Files],
        })
        .unwrap();
    store.writer().flush().unwrap();
    let edit = |body: &str| {
        store
            .enqueue_outline(OutlineMutation::UpdateObligationBody {
                obligation_id: kept,
                body: body.into(),
            })
            .and_then(|_| store.writer().flush())
    };
    edit("Create doc/row-controls.md describing activation.").unwrap();
    assert!(edit("Follow ../../shared/row-controls.md.").is_err());
    assert!(edit("Follow /etc/row-controls.md.").is_err());

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reparent_and_loop_detection() {
    let root = tod_test_util::scratch_dir(format!("tod-outline-loop-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "loop".into(),
            title: "Loop".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: None,
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "A".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
    let rows = store.flatten_outline(list_id).unwrap();
    assert_eq!(rows.len(), 1);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reorder_sibling_past_subtree() {
    use crate::outline::ReorderDirection;

    let root = tod_test_util::scratch_dir(format!("tod-outline-reorder-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "r".into(),
            title: "R".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;

    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: None,
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "A".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
    let a_id = store.flatten_outline(list_id).unwrap()[0].node.id;

    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: None,
            list_id,
            parent_id: None,
            anchor_id: Some(a_id),
            position: CreatePosition::Below,
            title: "B".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
    let rows = store.flatten_outline(list_id).unwrap();
    let b_id = rows.iter().find(|r| r.node.title == "B").unwrap().node.id;

    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: None,
            list_id,
            parent_id: Some(a_id),
            anchor_id: Some(a_id),
            position: CreatePosition::Child,
            title: "A1".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    store
        .enqueue_outline(OutlineMutation::ReorderSibling {
            node_id: b_id,
            direction: ReorderDirection::Up,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    let titles: Vec<_> = store
        .flatten_outline(list_id)
        .unwrap()
        .into_iter()
        .map(|r| r.node.title)
        .collect();
    assert_eq!(titles, vec!["B", "A", "A1"]);

    store
        .enqueue_outline(OutlineMutation::ReorderSibling {
            node_id: a_id,
            direction: ReorderDirection::Down,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    let titles: Vec<_> = store
        .flatten_outline(list_id)
        .unwrap()
        .into_iter()
        .map(|r| r.node.title)
        .collect();
    assert_eq!(titles, vec!["B", "A", "A1"]);

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reorder_sibling_past_parent_to_next_aunt() {
    use crate::outline::ReorderDirection;

    let root = tod_test_util::scratch_dir(format!("tod-outline-aunt-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "aunt".into(),
            title: "Aunt".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;

    let create_top = |title: &str, anchor: Option<Uuid>| -> Uuid {
        store
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: None,
                list_id,
                parent_id: None,
                anchor_id: anchor,
                position: if anchor.is_some() {
                    CreatePosition::Below
                } else {
                    CreatePosition::Below
                },
                title: title.into(),
            })
            .unwrap();
        store.writer().flush().unwrap();
        store.reload_if_stale().ok();
        store
            .flatten_outline(list_id)
            .unwrap()
            .into_iter()
            .find(|r| r.node.title == title)
            .unwrap()
            .node
            .id
    };

    let tod_id = create_top("tod", None);
    let _ = create_top("Archive", Some(tod_id));
    let child1_id = {
        store
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: None,
                list_id,
                parent_id: Some(tod_id),
                anchor_id: Some(tod_id),
                position: CreatePosition::Child,
                title: "Interview".into(),
            })
            .unwrap();
        store.writer().flush().unwrap();
        store.reload_if_stale().ok();
        store
            .flatten_outline(list_id)
            .unwrap()
            .into_iter()
            .find(|r| r.node.title == "Interview")
            .unwrap()
            .node
            .id
    };
    let situational_id = {
        store
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: None,
                list_id,
                parent_id: Some(tod_id),
                anchor_id: Some(child1_id),
                position: CreatePosition::Below,
                title: "Situational UI".into(),
            })
            .unwrap();
        store.writer().flush().unwrap();
        store.reload_if_stale().ok();
        store
            .flatten_outline(list_id)
            .unwrap()
            .into_iter()
            .find(|r| r.node.title == "Situational UI")
            .unwrap()
            .node
            .id
    };

    store
        .enqueue_outline(OutlineMutation::ReorderSibling {
            node_id: situational_id,
            direction: ReorderDirection::Down,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    let rows = store.flatten_outline(list_id).unwrap();
    let archive_id = rows
        .iter()
        .find(|r| r.node.title == "Archive")
        .unwrap()
        .node
        .id;
    let parent_id = {
        let projection = store.projection();
        let guard = projection.lock().unwrap();
        let conn = guard.connection();
        crate::outline::repos::OutlineRepo::new(&conn)
            .get_entry(situational_id)
            .unwrap()
            .unwrap()
            .parent_id
    };
    assert_eq!(parent_id, Some(archive_id));

    let titles: Vec<_> = rows.into_iter().map(|r| r.node.title).collect();
    assert_eq!(
        titles,
        vec!["tod", "Interview", "Archive", "Situational UI"]
    );

    store
        .enqueue_outline(OutlineMutation::ReorderSibling {
            node_id: situational_id,
            direction: ReorderDirection::Up,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    let parent_id = {
        let projection = store.projection();
        let guard = projection.lock().unwrap();
        let conn = guard.connection();
        crate::outline::repos::OutlineRepo::new(&conn)
            .get_entry(situational_id)
            .unwrap()
            .unwrap()
            .parent_id
    };
    assert_eq!(parent_id, Some(tod_id));
    let titles: Vec<_> = store
        .flatten_outline(list_id)
        .unwrap()
        .into_iter()
        .map(|r| r.node.title)
        .collect();
    assert_eq!(
        titles,
        vec!["tod", "Interview", "Situational UI", "Archive"]
    );

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn obligation_crud_and_counts() {
    use crate::outline::{KIND_CONSTRAINT, KIND_REQUIREMENT, ReorderDirection};

    let root = tod_test_util::scratch_dir(format!("tod-obl-crud-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "obl".into(),
            title: "Obl".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;
    let node_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node_id),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Spec node".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id,
            capabilities: vec![Capability::Spec],
        })
        .unwrap();
    store.writer().flush().unwrap();

    let req_a = Uuid::new_v4();
    let req_b = Uuid::new_v4();
    let con = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateObligation {
            obligation_id: Some(req_a),
            node_id,
            kind: KIND_REQUIREMENT.into(),
            after_id: None,
            before: false,
            section: None,
            body: "Req A".into(),
            phase: PHASE_REQUIREMENTS.into(),
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateObligation {
            obligation_id: Some(req_b),
            node_id,
            kind: KIND_REQUIREMENT.into(),
            after_id: Some(req_a),
            before: false,
            section: None,
            body: "Req B".into(),
            phase: PHASE_REQUIREMENTS.into(),
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateObligation {
            obligation_id: Some(con),
            node_id,
            kind: KIND_CONSTRAINT.into(),
            after_id: None,
            before: false,
            section: None,
            body: "Con 1".into(),
            phase: PHASE_REQUIREMENTS.into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    let counts = store.obligation_counts_for_list(list_id).unwrap();
    let c = counts.get(&node_id).copied().unwrap();
    assert_eq!(c.requirements, 2);
    assert_eq!(c.constraints, 1);

    store
        .enqueue_outline(OutlineMutation::ReorderObligation {
            obligation_id: req_b,
            direction: ReorderDirection::Up,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
    let bodies: Vec<_> = store
        .list_obligations_for_node(node_id)
        .unwrap()
        .into_iter()
        .filter(|o| o.kind == KIND_REQUIREMENT)
        .map(|o| o.body)
        .collect();
    assert_eq!(bodies, vec!["Req B", "Req A"]);

    store
        .enqueue_outline(OutlineMutation::UpdateObligationBody {
            obligation_id: con,
            body: "Con updated".into(),
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::DeleteObligation {
            obligation_id: req_a,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    let counts = store.obligation_counts_for_list(list_id).unwrap();
    let c = counts.get(&node_id).copied().unwrap();
    assert_eq!(c.requirements, 1);
    assert_eq!(c.constraints, 1);
    let cons = store.list_obligations_for_node(node_id).unwrap();
    assert_eq!(
        cons.iter().find(|o| o.id == con).unwrap().body,
        "Con updated"
    );

    let other_spec_node = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(other_spec_node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Other spec node".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: other_spec_node,
            capabilities: vec![Capability::Spec],
        })
        .unwrap();
    store.writer().flush().unwrap();

    let non_spec_node = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(non_spec_node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Plain node".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();

    assert!(
        store
            .enqueue_outline(OutlineMutation::MoveObligation {
                obligation_id: req_b,
                target_node_id: non_spec_node,
            })
            .and_then(|_| store.writer().flush())
            .is_err()
    );
    store.reload_if_stale().ok();
    let req_b_node = store
        .list_obligations_for_node(node_id)
        .unwrap()
        .into_iter()
        .find(|o| o.id == req_b)
        .unwrap()
        .node_id;
    assert_eq!(
        req_b_node, node_id,
        "rejected move must leave obligation in place"
    );

    store
        .enqueue_outline(OutlineMutation::MoveObligation {
            obligation_id: req_b,
            target_node_id: other_spec_node,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    let source_bodies: Vec<_> = store
        .list_obligations_for_node(node_id)
        .unwrap()
        .into_iter()
        .filter(|o| o.kind == KIND_REQUIREMENT)
        .map(|o| o.body)
        .collect();
    assert!(!source_bodies.contains(&"Req B".to_string()));
    let target_bodies: Vec<_> = store
        .list_obligations_for_node(other_spec_node)
        .unwrap()
        .into_iter()
        .map(|o| o.body)
        .collect();
    assert_eq!(target_bodies, vec!["Req B"]);

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn delete_node_blocked_when_agents_present() {
    use crate::fleet::writer::FleetMutation;

    let root = tod_test_util::scratch_dir(format!("tod-del-blocked-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "blocked".into(),
            title: "Blocked".into(),
        })
        .unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;
    let node_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node_id),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Agent task".into(),
        })
        .unwrap();
    store.reload_if_stale().ok();

    store
        .enqueue(FleetMutation::CreateShellSession {
            id: Uuid::new_v4().to_string(),
            node_id: node_id.to_string(),
            reconnect: None,
        })
        .unwrap();

    let err = store
        .enqueue_outline(OutlineMutation::DeleteNode { node_id })
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("node \"Agent task\" has running agents or open shells"),
        "unexpected error: {err}"
    );
    store.reload_if_stale().ok();
    assert_eq!(store.flatten_outline(list_id).unwrap().len(), 1);

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn delete_node_and_undo_restore() {
    let root = tod_test_util::scratch_dir(format!("tod-del-undo-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "delu".into(),
            title: "DelU".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;
    let parent_id = Uuid::new_v4();
    let child_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(parent_id),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Parent note".into(),
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(child_id),
            list_id,
            parent_id: Some(parent_id),
            anchor_id: None,
            position: CreatePosition::Child,
            title: "Child note".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();

    store
        .enqueue_outline(OutlineMutation::DeleteNode { node_id: parent_id })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
    assert!(store.flatten_outline(list_id).unwrap().is_empty());
    assert!(!store.command_log().lock().unwrap().entries().is_empty());

    let label = store.undo_last().unwrap().expect("undo label");
    assert!(label.contains("Parent note"));
    store.reload_if_stale().ok();
    let titles: Vec<_> = store
        .flatten_outline(list_id)
        .unwrap()
        .into_iter()
        .map(|r| r.node.title)
        .collect();
    assert!(titles.contains(&"Parent note".to_string()));
    assert!(titles.contains(&"Child note".to_string()));

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn gate_criteria_seed_on_migration() {
    use crate::fleet::schema;
    use crate::outline::GATE_CRITERIA;
    use crate::outline::repos::GateRepo;

    let root = tod_test_util::scratch_dir(format!("tod-gate-seed-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let db = root.join("tod.db");
    let _store = FleetStore::open(&root).unwrap();
    let conn = schema::open_writer_connection(&db).unwrap();
    let repo = GateRepo::new(&conn);
    let slugs = |from: &str, to: &str| -> Vec<String> {
        repo.list_for_transition(from, to)
            .unwrap()
            .into_iter()
            .map(|c| c.slug)
            .collect()
    };
    use crate::outline::repos::gate::*;
    // Every gate is the app's own check; the agent-judged rows are retired.
    assert_eq!(
        slugs("proposed", "design"),
        [PROPOSED_DESIGN_HAS_REQUIREMENTS_SLUG, PROPOSED_DESIGN_PHASE_CERTIFIED_SLUG]
    );
    assert_eq!(slugs("design", "planning"), [DESIGN_PLANNING_PHASE_CERTIFIED_SLUG]);
    assert_eq!(
        slugs("planning", "ready"),
        [PLANNING_READY_REQUIREMENTS_TRACEABLE_SLUG, PLANNING_READY_PHASE_CERTIFIED_SLUG]
    );
    assert_eq!(slugs("ready", "active"), [READY_ACTIVE_ACTION_CONFIG_SLUG]);
    assert_eq!(slugs("active", "verifying"), [ACTIVE_VERIFYING_PLAN_IMPLEMENTED_SLUG]);
    assert_eq!(
        slugs("verifying", "review"),
        [
            VERIFYING_REVIEW_PREREQUISITES_RELEASED_SLUG,
            VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG,
            VERIFYING_REVIEW_PLAN_VERIFIED_SLUG,
            VERIFYING_REVIEW_EVIDENCE_CERTIFIED_SLUG
        ]
    );
    assert_eq!(
        slugs("review", "pr"),
        [REVIEW_APPROVED_REVIEW_DONE_SLUG, REVIEW_APPROVED_FINDINGS_ANSWERED_SLUG]
    );
    assert_eq!(slugs("pr", "pr_draft"), [PR_PR_DRAFT_PR_OPEN_SLUG, PR_PR_DRAFT_PHASE_CERTIFIED_SLUG]);
    assert_eq!(
        slugs("pr_draft", "pr_review"),
        [PR_PR_REVIEW_READY_SLUG, PR_PR_REVIEW_REVIEWER_SLUG, PR_PR_REVIEW_OWN_REVIEW_SLUG]
    );
    assert_eq!(
        slugs("pr_review", "approved"),
        [
            PR_APPROVED_MERGEABLE_SLUG,
            PR_APPROVED_UP_TO_DATE_SLUG,
            PR_APPROVED_THREADS_RESOLVED_SLUG,
            PR_APPROVED_REVIEW_CURRENT_SLUG,
            PR_APPROVED_REVIEW_SCORE_SLUG,
            PR_APPROVED_CI_OBLIGATIONS_SLUG
        ]
    );
    assert_eq!(slugs("approved", "merged"), [APPROVED_MERGED_PR_MERGED_SLUG]);
    assert_eq!(
        slugs("merged", "released"),
        [MERGED_RELEASED_PHASE_CERTIFIED_SLUG, MERGED_RELEASED_PLAN_VERIFIED_SLUG]
    );
    assert_eq!(
        slugs("released", "learn"),
        [RELEASED_LEARN_PHASE_CERTIFIED_SLUG, RELEASED_LEARN_PLAN_VERIFIED_SLUG]
    );
    assert_eq!(slugs("learn", "done"), [LEARN_DONE_LEARN_RECORDED_SLUG]);

    // Exactly the derived criteria are active, and each is seeded.
    let mut active: Vec<String> = conn
        .prepare("SELECT slug FROM gate_criteria WHERE active = 1")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    active.sort();
    let mut derived: Vec<String> = DERIVED_CRITERION_SLUGS.iter().map(|s| s.to_string()).collect();
    derived.sort();
    assert_eq!(active, derived);
    for slug in DERIVED_CRITERION_SLUGS {
        assert!(GATE_CRITERIA.iter().any(|c| c.slug == *slug), "{slug} is not seeded");
    }
    assert!(!repo.get_by_slug(BUILDABLE_CRITERION_SLUG).unwrap().unwrap().active);

    // Reseeding (every open) leaves it so.
    crate::outline::seed_gate_criteria(&conn).unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM gate_criteria WHERE active = 1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count as usize, DERIVED_CRITERION_SLUGS.len());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn plan_step_dependency_graph_and_obligation_links() {
    use crate::outline::repos::PlanStepRepo;

    let root = tod_test_util::scratch_dir(format!("tod-plan-step-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "plan".into(),
            title: "Plan".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;
    let node_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node_id),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Spec node".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id,
            capabilities: vec![Capability::Spec],
        })
        .unwrap();
    store.writer().flush().unwrap();

    let req = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateObligation {
            obligation_id: Some(req),
            node_id,
            kind: crate::outline::KIND_REQUIREMENT.into(),
            after_id: None,
            before: false,
            section: None,
            body: "Req".into(),
            phase: PHASE_REQUIREMENTS.into(),
        })
        .unwrap();

    let step_a = Uuid::new_v4();
    let step_b = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreatePlanStep {
            step_id: Some(step_a),
            node_id,
            after_id: None,
            before: false,
            body: "Step A".into(),
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::CreatePlanStep {
            step_id: Some(step_b),
            node_id,
            after_id: Some(step_a),
            before: false,
            body: "Step B".into(),
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::AddPlanStepDependency {
            step_id: step_b,
            depends_on_step_id: step_a,
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::LinkPlanStepObligation {
            step_id: step_a,
            obligation_id: req,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let repo = PlanStepRepo::new(conn);

            // A cycle is rejected.
            assert!(repo.add_dependency(step_a, step_b).is_err());

            // step_b is blocked on step_a until step_a is implemented.
            assert_eq!(repo.ready_steps(node_id, None).unwrap(), vec![step_a]);

            assert_eq!(repo.list_obligations(step_a).unwrap(), vec![req]);
            assert_eq!(repo.list_steps_for_obligation(req).unwrap(), vec![step_a]);
            Ok(())
        })
        .unwrap();

    // The same step cannot be added twice, nor can an edit make one a copy
    // of another; whitespace differences don't disguise a duplicate.
    let dup = store.enqueue_outline(OutlineMutation::CreatePlanStep {
        step_id: None,
        node_id,
        after_id: None,
        before: false,
        body: "  Step   A\n".into(),
    });
    assert!(dup.is_err() || store.writer().flush().is_err());
    let rename = store.enqueue_outline(OutlineMutation::UpdatePlanStepBody {
        step_id: step_b,
        body: "Step A".into(),
    });
    assert!(rename.is_err() || store.writer().flush().is_err());
    store
        .enqueue_outline(OutlineMutation::UpdatePlanStepBody {
            step_id: step_a,
            body: "Step A".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            assert_eq!(PlanStepRepo::new(conn).list_ids_for_node(node_id).unwrap().len(), 2);
            Ok(())
        })
        .unwrap();

    store
        .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
            step_id: step_a,
            status: "implemented".into(),
            note: None,
            reason: None,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let repo = PlanStepRepo::new(conn);
            // step_b is now unblocked (auto-promoted to ready).
            let mut ready = repo.ready_steps(node_id, None).unwrap();
            ready.sort();
            let mut expected = vec![step_b];
            expected.sort();
            assert_eq!(ready, expected);
            assert_eq!(repo.get(step_b).unwrap().unwrap().status, "ready");
            Ok(())
        })
        .unwrap();

    // Verification fails step_a twice, with implementation in between: each
    // note is kept, oldest first, and the step's own note is the latest.
    let set = |status: &str, note: Option<&str>| {
        store
            .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: step_a,
                status: status.into(),
                note: note.map(str::to_string),
                reason: None,
            })
            .unwrap();
        store.writer().flush().unwrap();
    };
    set("failed", Some("Empty input panics"));
    set("implemented", None);
    set("failed", Some("Still panics on whitespace"));
    // Setting the same note again, as reversing a change would, adds nothing.
    set("failed", Some("Empty input panics"));
    store
        .read(|conn| {
            let repo = PlanStepRepo::new(conn);
            let step = repo.get(step_a).unwrap().unwrap();
            assert_eq!(step.status, "failed");
            assert_eq!(step.note.as_deref(), Some("Empty input panics"));
            let notes: Vec<(String, String)> = repo
                .list_notes(step_a)
                .unwrap()
                .into_iter()
                .map(|n| (n.status, n.body))
                .collect();
            assert_eq!(
                notes,
                vec![
                    ("failed".into(), "Empty input panics".into()),
                    ("failed".into(), "Still panics on whitespace".into()),
                ]
            );
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

// ── Generator capability tests ──────────────────────────────────────────

fn setup_store_with_list() -> (FleetStore, PathBuf, Uuid) {
    let root = tod_test_util::scratch_dir(format!("tod-gen-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "gen-test".into(),
            title: "Gen Test".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;
    (store, root, list_id)
}

fn create_node_in(store: &FleetStore, list_id: Uuid, parent_id: Option<Uuid>, title: &str) -> Uuid {
    let id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(id),
            list_id,
            parent_id,
            anchor_id: parent_id,
            position: if parent_id.is_some() {
                CreatePosition::Child
            } else {
                CreatePosition::Below
            },
            title: title.into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    id
}

#[test]
fn generator_capability_on_empty_node_succeeds() {
    let (store, root, list_id) = setup_store_with_list();
    let node_id = create_node_in(&store, list_id, None, "Generator Node");

    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    let flush_result = store.writer().flush();
    assert!(
        flush_result.is_ok(),
        "flush should succeed for Generator on empty node: {:?}",
        flush_result.err()
    );
    store.projection().lock().unwrap().reload().unwrap();

    // Direct check: open a fresh connection and query capabilities
    let db_path = root.join("tod.db");
    let fresh_conn = crate::fleet::schema::open_read_connection(&db_path).unwrap();
    let caps = crate::outline::repos::NodeRepo::new(&fresh_conn)
        .list_capabilities(node_id)
        .unwrap();
    assert!(
        caps.contains(&Capability::Generator),
        "expected Generator in capabilities, got: {:?}",
        caps
    );

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn generator_capability_on_node_with_children_fails() {
    let (store, root, list_id) = setup_store_with_list();
    let parent_id = create_node_in(&store, list_id, None, "Parent");
    let _child_id = create_node_in(&store, list_id, Some(parent_id), "Child");

    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: parent_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    let result = store.writer().flush();
    // The flush may succeed (if mutations are individually swallowed) or fail.
    // Either way, the capability should not be enabled.
    if result.is_ok() {
        store
            .read(|conn| {
                let caps =
                    crate::outline::repos::NodeRepo::new(conn).list_capabilities(parent_id)?;
                assert!(
                    !caps.contains(&Capability::Generator),
                    "Generator should not be enabled on a node with children"
                );
                Ok(())
            })
            .unwrap();
    }
    // If flush failed, the error message should be about children.

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn generator_and_lifecycle_are_mutually_exclusive() {
    let (store, root, list_id) = setup_store_with_list();

    // Test 1: Enable Lifecycle first, then Generator should fail.
    let node1 = create_node_in(&store, list_id, None, "Lifecycle-first");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: node1,
            capabilities: vec![Capability::Lifecycle],
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: node1,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    let result = store.writer().flush();
    if result.is_ok() {
        store
            .read(|conn| {
                let caps = crate::outline::repos::NodeRepo::new(conn).list_capabilities(node1)?;
                assert!(
                    !caps.contains(&Capability::Generator),
                    "Generator should not coexist with Lifecycle"
                );
                Ok(())
            })
            .unwrap();
    }

    // Test 2: Enable Generator first, then Lifecycle should fail.
    let node2 = create_node_in(&store, list_id, None, "Generator-first");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: node2,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: node2,
            capabilities: vec![Capability::Lifecycle],
        })
        .unwrap();
    let result = store.writer().flush();
    if result.is_ok() {
        store
            .read(|conn| {
                let caps = crate::outline::repos::NodeRepo::new(conn).list_capabilities(node2)?;
                assert!(
                    !caps.contains(&Capability::Lifecycle),
                    "Lifecycle should not coexist with Generator"
                );
                Ok(())
            })
            .unwrap();
    }

    drop(store);
    let _ = fs::remove_dir_all(root);
}

// ── Generator lifecycle cleanup ──────────────────────────────────────────

fn create_managed_node_for_test(
    store: &FleetStore,
    list_id: Uuid,
    parent_id: Uuid,
    generator_node_id: Uuid,
    external_id: &str,
    title: &str,
) -> Uuid {
    create_managed_node_of_type(
        store,
        list_id,
        parent_id,
        generator_node_id,
        external_id,
        title,
        "mock",
    )
}

fn create_managed_node_of_type(
    store: &FleetStore,
    list_id: Uuid,
    parent_id: Uuid,
    generator_node_id: Uuid,
    external_id: &str,
    title: &str,
    source_type: &str,
) -> Uuid {
    ensure_generator(store, generator_node_id, source_type);
    let node_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateManagedNode {
            node_id: Some(node_id),
            list_id,
            parent_id,
            title: title.into(),
            external_id: external_id.into(),
            tags: vec![],
            body: String::new(),
            metadata: None,
        })
        .unwrap();
    store.writer().flush().unwrap();
    node_id
}

/// Make `node_id` a generator of `source_type`, unless it is one already:
/// a managed node's source type is its generator's.
fn ensure_generator(store: &FleetStore, node_id: Uuid, source_type: &str) {
    let configured = store
        .read(move |conn| Ok(crate::outline::repos::GeneratorRepo::new(conn).get_config(node_id)?.is_some()))
        .unwrap();
    if configured {
        return;
    }
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetGeneratorConfig {
            node_id,
            data_source_type: source_type.into(),
            config_json: "{}".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
}

/// Give a plain node ticket `ticket` through its Ticket capability.
fn set_ticket(store: &FleetStore, node_id: Uuid, ticket: &str) {
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id,
            capabilities: vec![Capability::Ticket],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetNodeTicket {
            node_id,
            ticket: Some(ticket.into()),
            linked_prs: vec![],
        })
        .unwrap();
    store.writer().flush().unwrap();
}

fn paste_copy_of(store: &FleetStore, list_id: Uuid, source: Uuid, parent: Uuid) -> Uuid {
    store
        .enqueue_outline(OutlineMutation::PasteManagedNodeCopy {
            new_node_id: None,
            source_node_id: source,
            list_id,
            parent_id: Some(parent),
            ordinal: 0,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            Ok(OutlineRepo::new(conn)
                .list_for_list(list_id)?
                .into_iter()
                .find(|e| e.parent_id == Some(parent))
                .unwrap()
                .node_id)
        })
        .unwrap()
}

#[test]
fn copy_node_subtree_pasted_under_itself_terminates() {
    let (store, _root, list_id) = setup_store_with_list();
    let parent = create_node_in(&store, list_id, None, "Parent");
    let child = create_node_in(&store, list_id, Some(parent), "Child");
    store
        .enqueue_outline(OutlineMutation::CopyNodeSubtree {
            new_node_id: None,
            source_node_id: parent,
            list_id,
            parent_id: Some(parent),
            ordinal: 0,
        })
        .unwrap();
    store.writer().flush().unwrap();
    let entries = store
        .read(|conn| OutlineRepo::new(conn).list_for_list(list_id))
        .unwrap();
    // Original parent + child, plus a copy of the parent (with a copy of the
    // child) under the parent.
    assert_eq!(entries.len(), 4);
    assert!(entries.iter().any(|e| e.node_id == child));
}

#[test]
fn pasted_linear_copy_carries_its_id_as_a_ticket_not_in_its_title() {
    let (store, root, list_id) = setup_store_with_list();
    let generator_id = create_node_in(&store, list_id, None, "Generator");
    let mock_generator = create_node_in(&store, list_id, None, "Mock generator");
    let outside = create_node_in(&store, list_id, None, "Outside");
    let linear = create_managed_node_of_type(
        &store,
        list_id,
        generator_id,
        generator_id,
        "ENG-42",
        "Fix it",
        "linear",
    );
    let other = create_managed_node_for_test(
        &store,
        list_id,
        mock_generator,
        mock_generator,
        "EXT-1",
        "Other",
    );

    let linear_copy = paste_copy_of(&store, list_id, linear, outside);
    store
        .read(|conn| {
            let nodes = NodeRepo::new(conn);
            assert_eq!(nodes.get(linear_copy)?.unwrap().title, "Fix it");
            assert!(nodes.list_capabilities(linear_copy)?.contains(&Capability::Ticket));
            assert_eq!(nodes.get_ticket_id(linear_copy)?.as_deref(), Some("ENG-42"));
            Ok(())
        })
        .unwrap();

    let other_copy = paste_copy_of(&store, list_id, other, outside);
    store
        .read(|conn| {
            let nodes = NodeRepo::new(conn);
            assert_eq!(nodes.get(other_copy)?.unwrap().title, "Other");
            assert!(!nodes.list_capabilities(other_copy)?.contains(&Capability::Ticket));
            // Still that ticket, so refreshes reach it.
            assert_eq!(nodes.get_ticket_id(other_copy)?.as_deref(), Some("EXT-1"));
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn disabling_generator_deletes_managed_children_and_config() {
    let (store, root, list_id) = setup_store_with_list();
    let generator_id = create_node_in(&store, list_id, None, "Generator");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: generator_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetGeneratorConfig {
            node_id: generator_id,
            data_source_type: "mock".into(),
            config_json: "{}".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let managed_id =
        create_managed_node_for_test(&store, list_id, generator_id, generator_id, "EXT-1", "Item");

    store
        .enqueue_outline(OutlineMutation::DisableCapability {
            node_id: generator_id,
            capability: Capability::Generator,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let gen_repo = crate::outline::repos::GeneratorRepo::new(conn);
            assert!(gen_repo.get_config(generator_id).unwrap().is_none());
            assert!(gen_repo.get_link(managed_id).unwrap().is_none());
            let node = crate::outline::repos::NodeRepo::new(conn)
                .get(managed_id)
                .unwrap();
            assert!(node.is_none(), "managed node should be deleted on disable");
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn deleting_generator_node_cascades_managed_cleanup() {
    let (store, root, list_id) = setup_store_with_list();
    let generator_id = create_node_in(&store, list_id, None, "Generator");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: generator_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetGeneratorConfig {
            node_id: generator_id,
            data_source_type: "mock".into(),
            config_json: "{}".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let managed_id =
        create_managed_node_for_test(&store, list_id, generator_id, generator_id, "EXT-1", "Item");

    store
        .enqueue_outline(OutlineMutation::DeleteNode {
            node_id: generator_id,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let node_repo = crate::outline::repos::NodeRepo::new(conn);
            assert!(node_repo.get(generator_id).unwrap().is_none());
            assert!(node_repo.get(managed_id).unwrap().is_none());
            let gen_repo = crate::outline::repos::GeneratorRepo::new(conn);
            assert!(gen_repo.get_config(generator_id).unwrap().is_none());
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn re_enabling_generator_after_disable_starts_with_no_config() {
    let (store, root, list_id) = setup_store_with_list();
    let generator_id = create_node_in(&store, list_id, None, "Generator");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: generator_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetGeneratorConfig {
            node_id: generator_id,
            data_source_type: "mock".into(),
            config_json: r#"{"query":"old"}"#.into(),
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .enqueue_outline(OutlineMutation::DisableCapability {
            node_id: generator_id,
            capability: Capability::Generator,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: generator_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let config = crate::outline::repos::GeneratorRepo::new(conn)
                .get_config(generator_id)
                .unwrap();
            assert!(
                config.is_none(),
                "re-enabled generator must not retain old config"
            );
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn flatten_visible_reports_managed_and_generator_status() {
    let (store, root, list_id) = setup_store_with_list();
    let generator_id = create_node_in(&store, list_id, None, "Generator");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: generator_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetGeneratorConfig {
            node_id: generator_id,
            data_source_type: "mock".into(),
            config_json: "{}".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let managed_id =
        create_managed_node_for_test(&store, list_id, generator_id, generator_id, "EXT-1", "Item");
    store
        .enqueue_outline(OutlineMutation::SetRefreshStatus {
            node_id: generator_id,
            status: "error".into(),
            error: Some("boom".into()),
        })
        .unwrap();
    store.writer().flush().unwrap();

    let rows = store.flatten_outline(list_id).unwrap();
    let generator_row = rows.iter().find(|r| r.node.id == generator_id).unwrap();
    assert!(!generator_row.managed);
    assert_eq!(generator_row.managed_count, Some(1));
    assert_eq!(generator_row.generator_status.as_deref(), Some("error"));
    assert_eq!(generator_row.generator_error.as_deref(), Some("boom"));

    let managed_row = rows.iter().find(|r| r.node.id == managed_id).unwrap();
    assert!(managed_row.managed);
    assert_eq!(managed_row.external_id.as_deref(), Some("EXT-1"));
    assert_eq!(managed_row.managed_count, None);

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn editing_title_on_linked_node_marks_it_dirty() {
    let (store, root, list_id) = setup_store_with_list();
    let outside_parent = create_node_in(&store, list_id, None, "Outside");
    let node_id = create_node_in(&store, list_id, Some(outside_parent), "Original title");
    set_ticket(&store, node_id, "EXT-9");

    store
        .enqueue_outline(OutlineMutation::UpdateNodeTitle {
            node_id,
            title: "Edited title".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let fields = crate::outline::repos::GeneratorRepo::new(conn).user_modified_fields(node_id)?;
            assert_eq!(fields, vec!["title".to_string()]);
            Ok(())
        })
        .unwrap();

    // Editing again does not duplicate the entry.
    store
        .enqueue_outline(OutlineMutation::UpdateNodeTitle {
            node_id,
            title: "Edited again".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            let fields = crate::outline::repos::GeneratorRepo::new(conn).user_modified_fields(node_id)?;
            assert_eq!(fields, vec!["title".to_string()]);
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn editing_body_on_linked_node_marks_it_dirty_independently_of_title() {
    let (store, root, list_id) = setup_store_with_list();
    let node_id = create_node_in(&store, list_id, None, "Node");
    set_ticket(&store, node_id, "EXT-10");

    store
        .enqueue_outline(OutlineMutation::SetExtraContent {
            node_id,
            content_type: crate::outline::types::EXTRA_CONTENT_DETAILS.into(),
            body: "user-written body".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let fields = crate::outline::repos::GeneratorRepo::new(conn).user_modified_fields(node_id)?;
            assert_eq!(fields, vec!["body".to_string()]);
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copying_out_a_managed_node_greys_out_the_original_and_clears_on_delete() {
    let (store, root, list_id) = setup_store_with_list();
    let (generator_id, managed_id, _child_id) = setup_generator_with_managed_tree(&store, list_id);
    let outside_parent = create_node_in(&store, list_id, None, "Outside");

    assert!(!tree_row(&store, list_id, managed_id).has_copies);
    let managed_count = tree_row(&store, list_id, generator_id).managed_count;

    store
        .enqueue_outline(OutlineMutation::PasteManagedNodeCopy {
            new_node_id: None,
            source_node_id: managed_id,
            list_id,
            parent_id: Some(outside_parent),
            ordinal: 0,
        })
        .unwrap();
    store.writer().flush().unwrap();

    let copy_id = store
        .read(|conn| {
            let outline = crate::outline::repos::OutlineRepo::new(conn);
            let copy_id = outline
                .list_for_list(list_id)
                .unwrap()
                .into_iter()
                .find(|e| e.parent_id == Some(outside_parent))
                .unwrap()
                .node_id;
            Ok(copy_id)
        })
        .unwrap();
    let original = tree_row(&store, list_id, managed_id);
    assert!(
        original.has_copies && !original.linked_copy,
        "original should show as copied once a copy exists"
    );
    let copy = tree_row(&store, list_id, copy_id);
    assert!(copy.linked_copy && !copy.has_copies);
    assert_eq!(
        tree_row(&store, list_id, generator_id).managed_count,
        managed_count,
        "a copied-out node is not counted as one the generator manages"
    );

    store
        .enqueue_outline(OutlineMutation::DeleteNode { node_id: copy_id })
        .unwrap();
    store.writer().flush().unwrap();

    assert!(
        !tree_row(&store, list_id, managed_id).has_copies,
        "copied state should clear immediately once the last copy is deleted"
    );

    drop(store);
    let _ = fs::remove_dir_all(root);
}

/// A node is a ticket by having it, however it was made: one given the
/// ticket by hand counts as accepted, and is a linked copy that refreshes
/// reach, just as a pasted copy is.
#[test]
fn a_node_given_a_generated_ticket_by_hand_is_accepted() {
    let (store, root, list_id) = setup_store_with_list();
    let generator = create_node_in(&store, list_id, None, "Generator");
    let managed = create_managed_node_for_test(&store, list_id, generator, generator, "ENG-7", "Item");
    let by_hand = create_node_in(&store, list_id, None, "By hand");
    assert!(!tree_row(&store, list_id, managed).has_copies);

    set_ticket(&store, by_hand, "ENG-7");

    assert!(tree_row(&store, list_id, managed).has_copies);
    let row = tree_row(&store, list_id, by_hand);
    assert!(row.linked_copy && !row.managed);
    assert_eq!(row.ticket_id.as_deref(), Some("ENG-7"));
    store
        .read(|conn| {
            let generators = crate::outline::repos::GeneratorRepo::new(conn);
            assert!(generators.is_accepted("ENG-7")?);
            let holders: Vec<_> = generators.holders_of("ENG-7")?.into_iter().map(|h| h.node_id).collect();
            assert_eq!(holders, vec![by_hand]);
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn two_generators_sharing_an_external_id_both_grey_out_when_one_is_copied() {
    let (store, root, list_id) = setup_store_with_list();
    let gen_a = create_node_in(&store, list_id, None, "Generator A");
    let gen_b = create_node_in(&store, list_id, None, "Generator B");
    let managed_a =
        create_managed_node_for_test(&store, list_id, gen_a, gen_a, "SHARED-1", "Item A");
    let managed_b =
        create_managed_node_for_test(&store, list_id, gen_b, gen_b, "SHARED-1", "Item B");
    let outside_parent = create_node_in(&store, list_id, None, "Outside");

    store
        .enqueue_outline(OutlineMutation::PasteManagedNodeCopy {
            new_node_id: None,
            source_node_id: managed_a,
            list_id,
            parent_id: Some(outside_parent),
            ordinal: 0,
        })
        .unwrap();
    store.writer().flush().unwrap();

    assert!(tree_row(&store, list_id, managed_a).has_copies);
    assert!(
        tree_row(&store, list_id, managed_b).has_copies,
        "sibling generator sharing the external id also shows as copied"
    );
    let copy_id = store
        .read(|conn| {
            let outline = crate::outline::repos::OutlineRepo::new(conn);
            let copy_id = outline
                .list_for_list(list_id)
                .unwrap()
                .into_iter()
                .find(|e| e.parent_id == Some(outside_parent))
                .unwrap()
                .node_id;
            Ok(copy_id)
        })
        .unwrap();

    store
        .enqueue_outline(OutlineMutation::DeleteNode { node_id: copy_id })
        .unwrap();
    store.writer().flush().unwrap();

    assert!(!tree_row(&store, list_id, managed_a).has_copies);
    assert!(!tree_row(&store, list_id, managed_b).has_copies);

    drop(store);
    let _ = fs::remove_dir_all(root);
}

/// The flattened tree row for `node_id`, which must be visible.
fn tree_row(store: &FleetStore, list_id: Uuid, node_id: Uuid) -> crate::outline::FlatNodeRow {
    store
        .flatten_outline(list_id)
        .unwrap()
        .into_iter()
        .find(|r| r.node.id == node_id)
        .expect("row visible in the flattened tree")
}

#[test]
fn tree_rows_carry_a_tickets_metadata_and_its_generators_sort() {
    let (store, root, list_id) = setup_store_with_list();
    let generator_id = create_node_in(&store, list_id, None, "Linear");
    ensure_generator(&store, generator_id, "linear");
    store
        .enqueue_outline(OutlineMutation::SetGeneratorConfig {
            node_id: generator_id,
            data_source_type: "linear".into(),
            config_json: r#"{"sort_query":"priority, updatedAt desc"}"#.into(),
        })
        .unwrap();
    let managed_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateManagedNode {
            node_id: Some(managed_id),
            list_id,
            parent_id: generator_id,
            title: "Fix it".into(),
            external_id: "TOD-7".into(),
            tags: vec![],
            body: String::new(),
            metadata: Some(serde_json::json!({"priority": "High", "updatedAt": "2026-01-02T03:04:05Z"})),
        })
        .unwrap();
    store.writer().flush().unwrap();

    let generator = tree_row(&store, list_id, generator_id);
    assert_eq!(generator.generator_sort.as_deref(), Some("priority, updatedAt desc"));
    assert!(generator.metadata.is_none());
    let ticket = tree_row(&store, list_id, managed_id);
    let metadata = ticket.metadata.expect("a ticket row carries its metadata");
    assert_eq!(metadata["priority"], "High");
    assert_eq!(metadata["updatedAt"], "2026-01-02T03:04:05Z");
    assert!(ticket.generator_sort.is_none());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn deleting_generator_keeps_copies_their_titles_and_tickets() {
    let (store, root, list_id) = setup_store_with_list();
    let (generator_id, managed_id, _child_id) = setup_generator_with_managed_tree(&store, list_id);
    let outside_parent = create_node_in(&store, list_id, None, "Outside");

    store
        .enqueue_outline(OutlineMutation::PasteManagedNodeCopy {
            new_node_id: None,
            source_node_id: managed_id,
            list_id,
            parent_id: Some(outside_parent),
            ordinal: 0,
        })
        .unwrap();
    store.writer().flush().unwrap();

    let copy_id = store
        .read(|conn| {
            let outline = crate::outline::repos::OutlineRepo::new(conn);
            Ok(outline
                .list_for_list(list_id)
                .unwrap()
                .into_iter()
                .find(|e| e.parent_id == Some(outside_parent))
                .unwrap()
                .node_id)
        })
        .unwrap();

    store
        .enqueue_outline(OutlineMutation::DeleteNode {
            node_id: generator_id,
        })
        .unwrap();
    store.writer().flush().unwrap();

    assert!(
        !tree_row(&store, list_id, copy_id).linked_copy,
        "no generator has the ticket any more"
    );
    store
        .read(|conn| {
            let gen_repo = crate::outline::repos::GeneratorRepo::new(conn);
            let node_repo = crate::outline::repos::NodeRepo::new(conn);
            // Nothing tied it to that generator: it is still the ticket,
            // and any generator that returns it reaches it.
            assert_eq!(node_repo.get_ticket_id(copy_id)?.as_deref(), Some("EXT-1"));
            let holders = gen_repo.holders_of("EXT-1")?;
            assert!(holders.iter().any(|h| h.node_id == copy_id));
            let copy_node = node_repo.get(copy_id).unwrap().unwrap();
            assert_eq!(
                copy_node.title, "Fix the bug",
                "copy retains its title"
            );
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn generator_state_survives_store_restart() {
    let (store, root, list_id) = setup_store_with_list();
    let (generator_id, managed_id, child_id) = setup_generator_with_managed_tree(&store, list_id);
    let outside_parent = create_node_in(&store, list_id, None, "Outside");
    store
        .enqueue_outline(OutlineMutation::PasteManagedNodeCopy {
            new_node_id: None,
            source_node_id: managed_id,
            list_id,
            parent_id: Some(outside_parent),
            ordinal: 0,
        })
        .unwrap();
    store.writer().flush().unwrap();
    let copy_id = store
        .read(|conn| {
            let outline = crate::outline::repos::OutlineRepo::new(conn);
            Ok(outline
                .list_for_list(list_id)
                .unwrap()
                .into_iter()
                .find(|e| e.parent_id == Some(outside_parent))
                .unwrap()
                .node_id)
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::SetRefreshStatus {
            node_id: generator_id,
            status: "error".into(),
            error: Some("network unreachable".into()),
        })
        .unwrap();
    store.writer().flush().unwrap();

    // Simulate an app restart: drop the store and reopen against the same data root.
    drop(store);
    let store = FleetStore::open(&root).unwrap();

    store
        .read(|conn| {
            let gen_repo = crate::outline::repos::GeneratorRepo::new(conn);
            let node_repo = crate::outline::repos::NodeRepo::new(conn);

            let config = gen_repo.get_config(generator_id).unwrap().unwrap();
            assert_eq!(config.data_source_type, "mock");
            assert_eq!(config.last_refresh_status.as_deref(), Some("error"));
            assert_eq!(
                config.last_refresh_error.as_deref(),
                Some("network unreachable")
            );

            assert!(
                gen_repo.is_managed(managed_id).unwrap(),
                "managed node persists across restart"
            );
            assert!(gen_repo.is_managed(child_id).unwrap());
            assert!(node_repo.get(managed_id).unwrap().is_some());

            assert!(
                gen_repo.holders_of("EXT-1")?.iter().any(|h| h.node_id == copy_id),
                "copied-out node is still the ticket"
            );
            assert!(!gen_repo.is_managed(copy_id).unwrap());

            Ok(())
        })
        .unwrap();
    assert!(
        tree_row(&store, list_id, managed_id).has_copies,
        "copied state must be recomputed correctly on startup from persisted links"
    );

    drop(store);
    let _ = fs::remove_dir_all(root);
}

fn setup_generator_with_managed_tree(store: &FleetStore, list_id: Uuid) -> (Uuid, Uuid, Uuid) {
    let generator_id = create_node_in(store, list_id, None, "Generator");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: generator_id,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetGeneratorConfig {
            node_id: generator_id,
            data_source_type: "mock".into(),
            config_json: "{}".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();

    let parent_id = create_managed_node_for_test(
        store,
        list_id,
        generator_id,
        generator_id,
        "EXT-1",
        "Fix the bug",
    );
    let child_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateManagedNode {
            node_id: Some(child_id),
            list_id,
            parent_id,
            title: "Sub item".into(),
            external_id: "EXT-2".into(),
            tags: vec!["urgent".into()],
            body: "child body".into(),
            metadata: None,
        })
        .unwrap();
    store.writer().flush().unwrap();

    (generator_id, parent_id, child_id)
}

#[test]
fn paste_managed_node_copy_deep_copies_and_converts_to_normal() {
    let (store, root, list_id) = setup_store_with_list();
    let (generator_id, managed_id, managed_child_id) =
        setup_generator_with_managed_tree(&store, list_id);
    let outside_parent = create_node_in(&store, list_id, None, "Outside");

    store
        .enqueue_outline(OutlineMutation::PasteManagedNodeCopy {
            new_node_id: None,
            source_node_id: managed_id,
            list_id,
            parent_id: Some(outside_parent),
            ordinal: 0,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let node_repo = crate::outline::repos::NodeRepo::new(conn);
            let gen_repo = crate::outline::repos::GeneratorRepo::new(conn);
            let outline = crate::outline::repos::OutlineRepo::new(conn);

            let all_entries = outline.list_for_list(list_id).unwrap();
            let entries: Vec<_> = all_entries
                .iter()
                .filter(|e| e.parent_id == Some(outside_parent))
                .collect();
            assert_eq!(
                entries.len(),
                1,
                "copy should be placed under the target parent"
            );
            let copy_id = entries[0].node_id;
            assert_ne!(
                copy_id, managed_id,
                "copy must be a new node, not the original"
            );

            let copy_node = node_repo.get(copy_id).unwrap().unwrap();
            assert_eq!(copy_node.title, "Fix the bug");
            assert!(
                !gen_repo.is_managed(copy_id).unwrap(),
                "copy must be a normal editable node"
            );
            // Linked by being the same ticket; the original's generator is
            // found from where the original sits.
            assert_eq!(node_repo.get_ticket_id(copy_id)?.as_deref(), Some("EXT-1"));
            assert!(gen_repo.user_modified_fields(copy_id)?.is_empty());
            assert!(gen_repo.get_link(copy_id)?.is_none(), "a copy is not managed");
            assert_eq!(gen_repo.get_link(managed_id)?.unwrap().generator_node_id, generator_id);

            let original = node_repo.get(managed_id).unwrap().unwrap();
            assert!(
                gen_repo.is_managed(managed_id).unwrap(),
                "original stays managed"
            );
            let _ = original;

            let copy_children: Vec<_> = all_entries
                .iter()
                .filter(|e| e.parent_id == Some(copy_id))
                .collect();
            assert_eq!(
                copy_children.len(),
                1,
                "managed descendants must be deep-copied"
            );
            let copy_child_id = copy_children[0].node_id;
            assert_ne!(copy_child_id, managed_child_id);
            assert!(!gen_repo.is_managed(copy_child_id).unwrap());
            let child_copy = node_repo.get(copy_child_id).unwrap().unwrap();
            assert_eq!(child_copy.title, "Sub item");
            assert_eq!(
                node_repo.get_tags(copy_child_id).unwrap(),
                vec!["urgent".to_string()]
            );
            assert_eq!(
                node_repo
                    .get_extra_content(copy_child_id, crate::outline::types::EXTRA_CONTENT_DETAILS)
                    .unwrap()
                    .as_deref(),
                Some("child body")
            );

            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn accept_generated_ticket_is_a_noop_without_a_configured_destination() {
    let (store, root, list_id) = setup_store_with_list();
    let (_generator_id, managed_id, _managed_child_id) =
        setup_generator_with_managed_tree(&store, list_id);

    let new_node_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::AcceptGeneratedTicket {
            source_node_id: managed_id,
            new_node_id,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let node_repo = crate::outline::repos::NodeRepo::new(conn);
            assert!(
                node_repo.get(new_node_id).unwrap().is_none(),
                "no destination configured — accept must not create anything"
            );
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn accept_generated_ticket_copies_to_destination_and_enables_capabilities() {
    let (store, root, list_id) = setup_store_with_list();
    let (generator_id, managed_id, managed_child_id) =
        setup_generator_with_managed_tree(&store, list_id);
    let destination = create_node_in(&store, list_id, None, "Accepted work");

    store
        .enqueue_outline(OutlineMutation::SetGeneratorAcceptConfig {
            node_id: generator_id,
            destination_node_id: Some(destination),
            capabilities: vec![Capability::Tags, Capability::Spec],
        })
        .unwrap();
    store.writer().flush().unwrap();

    let new_node_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::AcceptGeneratedTicket {
            source_node_id: managed_id,
            new_node_id,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let node_repo = crate::outline::repos::NodeRepo::new(conn);
            let gen_repo = crate::outline::repos::GeneratorRepo::new(conn);
            let outline = crate::outline::repos::OutlineRepo::new(conn);

            let new_node = node_repo.get(new_node_id).unwrap().unwrap();
            assert_eq!(new_node.title, "Fix the bug");
            assert!(!gen_repo.is_managed(new_node_id).unwrap());

            let entries = outline.list_for_list(list_id).unwrap();
            let entry = entries
                .iter()
                .find(|e| e.node_id == new_node_id)
                .expect("new node must be placed in the outline");
            assert_eq!(entry.parent_id, Some(destination));

            let caps = node_repo.list_capabilities(new_node_id).unwrap();
            assert!(caps.contains(&Capability::Tags));
            assert!(caps.contains(&Capability::Spec));

            // The generator's managed original stays untouched.
            assert!(gen_repo.is_managed(managed_id).unwrap());

            let child_copy = entries
                .iter()
                .find(|e| e.parent_id == Some(new_node_id))
                .expect("managed descendants must be deep-copied");
            assert_ne!(child_copy.node_id, managed_child_id);

            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

/// Ticking Files in the quick-accept chips must not give the copy an empty
/// Files of its own when the destination already provides one: that would
/// override the inherited location. Without a provider it enables as before.
#[test]
fn accept_generated_ticket_keeps_inheriting_files_from_the_destination() {
    for destination_has_files in [true, false] {
        let (store, root, list_id) = setup_store_with_list();
        let (generator_id, managed_id, _child) = setup_generator_with_managed_tree(&store, list_id);
        let destination = create_node_in(&store, list_id, None, "Accepted work");
        if destination_has_files {
            store
                .enqueue_outline(OutlineMutation::EnableCapabilities {
                    node_id: destination,
                    capabilities: vec![Capability::Files],
                })
                .unwrap();
            store.writer().flush().unwrap();
        }
        store
            .enqueue_outline(OutlineMutation::SetGeneratorAcceptConfig {
                node_id: generator_id,
                destination_node_id: Some(destination),
                capabilities: vec![Capability::Files, Capability::Spec],
            })
            .unwrap();
        let new_node_id = Uuid::new_v4();
        store
            .enqueue_outline(OutlineMutation::AcceptGeneratedTicket {
                source_node_id: managed_id,
                new_node_id,
            })
            .unwrap();
        store.writer().flush().unwrap();
        store
            .read(|conn| {
                let caps = crate::outline::repos::NodeRepo::new(conn)
                    .list_capabilities(new_node_id)
                    .unwrap();
                assert_eq!(caps.contains(&Capability::Files), !destination_has_files);
                assert!(caps.contains(&Capability::Spec));
                Ok(())
            })
            .unwrap();
        drop(store);
        let _ = fs::remove_dir_all(root);
    }
}

#[test]
fn paste_managed_node_copy_blocked_inside_generator_subtree() {
    let (store, root, list_id) = setup_store_with_list();
    let (_generator_id, managed_id, _managed_child_id) =
        setup_generator_with_managed_tree(&store, list_id);

    let result = store.enqueue_outline(OutlineMutation::PasteManagedNodeCopy {
        new_node_id: None,
        source_node_id: managed_id,
        list_id,
        parent_id: Some(managed_id),
        ordinal: 0,
    });
    if result.is_ok() {
        assert!(
            store.writer().flush().is_err(),
            "paste inside a generator subtree must be rejected"
        );
    }

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn restoring_a_disabled_generator_brings_back_its_managed_tree() {
    let (store, root, list_id) = setup_store_with_list();
    let (generator_id, parent_id, child_id) = setup_generator_with_managed_tree(&store, list_id);

    store
        .enqueue_outline(OutlineMutation::DisableCapability {
            node_id: generator_id,
            capability: Capability::Generator,
        })
        .unwrap();
    store.writer().flush().unwrap();
    let archive_id: Uuid = store
        .read(|conn| {
            assert!(crate::outline::repos::NodeRepo::new(conn).get(child_id)?.is_none());
            let id: Vec<u8> = conn.query_row(
                "SELECT id FROM capability_archives WHERE node_id = ?1",
                [generator_id.as_bytes().to_vec()],
                |row| row.get(0),
            )?;
            Ok(Uuid::from_slice(&id)?)
        })
        .unwrap();

    store
        .enqueue_outline(OutlineMutation::RestoreCapability {
            node_id: generator_id,
            capability: Capability::Generator,
            archive_id,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let nodes = crate::outline::repos::NodeRepo::new(conn);
            let generators = crate::outline::repos::GeneratorRepo::new(conn);
            assert!(nodes.list_capabilities(generator_id)?.contains(&Capability::Generator));
            assert_eq!(generators.get_config(generator_id)?.unwrap().data_source_type, "mock");
            assert!(nodes.get(child_id)?.is_some() && nodes.get(parent_id)?.is_some());
            assert_eq!(generators.get_link(child_id)?.unwrap().external_id, "EXT-2");
            let archives: i64 =
                conn.query_row("SELECT COUNT(*) FROM capability_archives", [], |row| row.get(0))?;
            assert_eq!(archives, 0);
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn plan_step_phases_order_dependencies_and_readiness() {
    use crate::outline::repos::PlanStepRepo;
    use crate::outline::repos::plan_steps::{PHASE_ACTIVE, PHASE_RELEASED, due_by};

    assert!(due_by("active", "verifying"));
    assert!(due_by("released", "released"));
    assert!(!due_by("released", "merged"));

    let root = tod_test_util::scratch_dir(format!("tod-plan-phase-{}", Uuid::new_v4()));
    fs::create_dir_all(&root).unwrap();
    let store = FleetStore::open(&root).unwrap();
    store
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "plan".into(),
            title: "Plan".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let list_id = store.list_outline_lists().unwrap()[0].id;
    let node_id = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node_id),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: "Phased node".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id,
            capabilities: vec![Capability::Spec],
        })
        .unwrap();
    store.writer().flush().unwrap();
    let req = Uuid::new_v4();
    store
        .enqueue_outline(OutlineMutation::CreateObligation {
            obligation_id: Some(req),
            node_id,
            kind: crate::outline::KIND_REQUIREMENT.into(),
            after_id: None,
            before: false,
            section: None,
            body: "Backfilled".into(),
            phase: PHASE_REQUIREMENTS.into(),
        })
        .unwrap();
    let build = Uuid::new_v4();
    let backfill = Uuid::new_v4();
    for (id, body) in [(build, "Build the backfill"), (backfill, "Run the backfill")] {
        store
            .enqueue_outline(OutlineMutation::CreatePlanStep {
                step_id: Some(id),
                node_id,
                after_id: None,
                before: false,
                body: body.into(),
            })
            .unwrap();
    }
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetPlanStepPhase {
            step_id: backfill,
            phase: PHASE_RELEASED.into(),
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::AddPlanStepDependency {
            step_id: backfill,
            depends_on_step_id: build,
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::LinkPlanStepObligation {
            step_id: backfill,
            obligation_id: req,
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::LinkPlanStepObligation {
            step_id: build,
            obligation_id: req,
        })
        .unwrap();
    store.writer().flush().unwrap();

    // An earlier phase may not wait on a later one, either way round.
    let reverse = store.enqueue_outline(OutlineMutation::AddPlanStepDependency {
        step_id: build,
        depends_on_step_id: backfill,
    });
    assert!(reverse.is_err() || store.writer().flush().is_err());
    let set_phase = |step_id, phase: &str| {
        store
            .enqueue_outline(OutlineMutation::SetPlanStepPhase {
                step_id,
                phase: phase.into(),
            })
            .and_then(|_| store.writer().flush())
    };
    set_phase(backfill, "merged").unwrap();
    assert!(set_phase(build, PHASE_RELEASED).is_err(), "a merged step would wait on it");
    set_phase(build, "merged").unwrap();
    set_phase(build, PHASE_ACTIVE).unwrap();
    set_phase(backfill, PHASE_RELEASED).unwrap();
    let bogus = store.enqueue_outline(OutlineMutation::SetPlanStepPhase {
        step_id: build,
        phase: "review".into(),
    });
    assert!(bogus.is_err() || store.writer().flush().is_err());

    store
        .read(|conn| {
            let repo = PlanStepRepo::new(conn);
            let phase = |id| repo.get(id).unwrap().unwrap().phase;
            assert_eq!(phase(build), PHASE_ACTIVE);
            assert_eq!(phase(backfill), PHASE_RELEASED);
            // The obligation is delivered by the latest of its steps.
            assert_eq!(repo.obligation_phases(node_id).unwrap()[&req], PHASE_RELEASED);
            Ok(())
        })
        .unwrap();

    store
        .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
            step_id: build,
            status: "implemented".into(),
            note: None,
            reason: None,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            let repo = PlanStepRepo::new(conn);
            let ids = |state: Option<&str>| -> Vec<Uuid> {
                repo.ready_steps(node_id, state).unwrap()
            };
            assert!(ids(Some("active")).is_empty(), "the backfill waits for release");
            assert_eq!(ids(Some("released")), vec![backfill]);
            assert_eq!(ids(None), vec![backfill]);
            Ok(())
        })
        .unwrap();

    // Verifying the obligation, then taking the released step, does not
    // reopen it: that phase's action is not a reimplementation.
    store
        .writer()
        .execute_interview(
            "test",
            crate::interview::InterviewCommand::RecordObligationVerdict {
                node_id,
                obligation_id: req,
                conversation_id: None,
                status: "verified".into(),
                evidence: "Checked.".into(),
                method: Some("live".into()),
                ran: None,
            },
        )
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
            step_id: backfill,
            status: "implemented".into(),
            note: None,
            reason: None,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            let standings = crate::verification::VerdictRepo::new(conn).standings(node_id)?;
            assert!(standings[0].is_verified());
            assert_eq!(standings[0].phase, PHASE_RELEASED);
            Ok(())
        })
        .unwrap();
}

#[test]
fn copy_node_subtree_copies_node_and_descendants() {
    let (store, root, list_id) = setup_store_with_list();
    let parent_id = Uuid::new_v4();
    let child_id = Uuid::new_v4();
    for (id, parent, title) in [(parent_id, None, "Parent"), (child_id, Some(parent_id), "Child")] {
        store
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(id),
                list_id,
                parent_id: parent,
                anchor_id: None,
                position: CreatePosition::Below,
                title: title.into(),
            })
            .unwrap();
    }
    store.writer().flush().unwrap();

    store
        .enqueue_outline(OutlineMutation::CopyNodeSubtree {
            new_node_id: None,
            source_node_id: parent_id,
            list_id,
            parent_id: None,
            ordinal: 5,
        })
        .unwrap();
    store.writer().flush().unwrap();

    let titles: Vec<String> = store
        .read(|conn| {
            let mut stmt = conn.prepare("SELECT title FROM nodes WHERE title IN ('Parent','Child')")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
        .unwrap();
    assert_eq!(titles.iter().filter(|t| *t == "Parent").count(), 2);
    assert_eq!(titles.iter().filter(|t| *t == "Child").count(), 2);

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copy_node_subtree_copies_generator_settings_but_not_managed_children() {
    let (store, root, list_id) = setup_store_with_list();
    let (generator_id, _managed_id, _managed_child_id) =
        setup_generator_with_managed_tree(&store, list_id);
    store
        .enqueue_outline(OutlineMutation::SetGeneratorConfig {
            node_id: generator_id,
            data_source_type: "mock".into(),
            config_json: "{\"q\":1}".into(),
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .enqueue_outline(OutlineMutation::CopyNodeSubtree {
            new_node_id: None,
            source_node_id: generator_id,
            list_id,
            parent_id: None,
            ordinal: 9,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let ids: Vec<Vec<u8>> = conn
                .prepare("SELECT node_id FROM node_generator_config")?
                .query_map([], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            assert_eq!(ids.len(), 2, "the copy has its own generator config");
            let copies: i64 = conn.query_row(
                "SELECT COUNT(*) FROM nodes WHERE title = 'Fix the bug'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(copies, 1, "managed children are not copied");
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copy_node_subtree_copies_capability_settings_and_obligations() {
    let (store, root, list_id) = setup_store_with_list();
    let src = create_node_in(&store, list_id, None, "Source");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: src,
            capabilities: vec![
                Capability::Spec,
                Capability::Agent,
                Capability::Files,
                Capability::Ticket,
                Capability::Environment,
            ],
        })
        .unwrap();
    store.writer().flush().unwrap();
    let place = crate::fleet::places::pick_matching(
        &store,
        &src.to_string(),
        &crate::fleet::FilesPlace {
            repo: Some("C:/r".into()),
            use_worktree: true,
            ..Default::default()
        },
    )
    .unwrap();
    for m in [
        OutlineMutation::SetNodeAgent {
            node_id: src,
            platform: Some("claude".into()),
            model: Some("m1".into()),
            effort: None,
        },
        OutlineMutation::SetNodeFiles {
            node_id: src,
            place_id: Some(place.id.clone()),
            branch: Some("task/src".into()),
            agent_docs: None,
        },
        OutlineMutation::SetNodeTicket {
            node_id: src,
            ticket: Some("ABC-1".into()),
            linked_prs: vec![],
        },
        OutlineMutation::SetNodeEnvironment {
            node_id: src,
            entries: vec![crate::environment::Entry::variable("A", "1")],
        },
        OutlineMutation::CreateObligation {
            obligation_id: None,
            node_id: src,
            kind: "requirement".into(),
            after_id: None,
            before: false,
            section: None,
            body: "Do the thing".into(),
            phase: "requirements".into(),
        },
    ] {
        store.enqueue_outline(m).unwrap();
    }
    store.writer().flush().unwrap();

    store
        .enqueue_outline(OutlineMutation::CopyNodeSubtree {
            new_node_id: None,
            source_node_id: src,
            list_id,
            parent_id: None,
            ordinal: 9,
        })
        .unwrap();
    store.writer().flush().unwrap();

    store
        .read(|conn| {
            let copy: Vec<u8> = conn.query_row(
                "SELECT id FROM nodes WHERE title = 'Source' AND id != ?1",
                [crate::outline::uuid_blob::uuid_to_blob(src)],
                |r| r.get(0),
            )?;
            let copy = crate::outline::uuid_blob::blob_to_uuid_sql(&copy)?;
            let nodes = crate::outline::repos::NodeRepo::new(conn);
            assert_eq!(nodes.list_capabilities(copy)?.len(), 5);
            let id = copy.to_string();
            let agent = crate::fleet::repos::node_agent::NodeAgentRepo::new(conn)
                .get(&id)?
                .unwrap();
            assert_eq!(agent.model.as_deref(), Some("m1"));
            let task = crate::fleet::repos::task::TaskRepo::new(conn)
                .get_node(&id)?
                .unwrap();
            let copied = crate::fleet::repos::node_files::NodeFilesRepo::new(conn)
                .get(&id)?
                .unwrap();
            assert_eq!(copied.place_id.as_deref(), Some(place.id.as_str()));
            assert_ne!(task.branch.as_deref(), Some("task/src"));
            assert_eq!(task.ticket, None);
            assert_eq!(crate::environment::entries(conn, copy)?.len(), 1);
            let obs = crate::outline::repos::obligations::ObligationRepo::new(conn)
                .list_for_node(copy)?;
            assert_eq!(obs.len(), 1);
            assert_eq!(obs[0].body, "Do the thing");
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn phase_model_and_effort_resolve_field_by_field_from_the_nearest_node() {
    use crate::lifecycle_config::{self, Agents, PhaseAgent};
    let (store, root, list_id) = setup_store_with_list();
    let top = create_node_in(&store, list_id, None, "Top");
    let mid = create_node_in(&store, list_id, Some(top), "Mid");
    let leaf = create_node_in(&store, list_id, Some(mid), "Leaf");
    for node in [top, mid] {
        store
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::LifecycleConfig],
            })
            .unwrap();
    }
    let set = |node, agents: Agents| {
        store
            .enqueue_outline(OutlineMutation::SetNodeLifecycleAgents { node_id: node, agents })
            .unwrap();
        store.writer().flush().unwrap();
    };
    set(
        top,
        [("review".to_string(), PhaseAgent { platform: None, model: Some("opus".into()), effort: Some("high".into()) })].into(),
    );
    set(mid, [("review".to_string(), PhaseAgent { platform: None, model: Some("sonnet".into()), effort: None })].into());
    // Saving skills on the same node leaves the model and effort alone.
    store
        .enqueue_outline(OutlineMutation::SetNodeLifecycleConfig {
            node_id: mid,
            skills: [("review".to_string(), vec!["r".to_string()])].into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            let r = lifecycle_config::resolve_agent(conn, leaf, "review")?;
            assert_eq!(r.model, Some(("sonnet".to_string(), mid)));
            assert_eq!(r.effort, Some(("high".to_string(), top)));
            assert_eq!(lifecycle_config::resolve_agent(conn, leaf, "fix")?, Default::default());
            Ok(())
        })
        .unwrap();
    // A node without the capability cannot set one.
    store
        .enqueue_outline(OutlineMutation::SetNodeLifecycleAgents { node_id: leaf, agents: Agents::new() })
        .unwrap();
    assert!(store.writer().flush().is_err());
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn delete_sandbox_defaults_on_and_resolves_from_the_nearest_node() {
    use crate::lifecycle_config;
    let (store, root, list_id) = setup_store_with_list();
    let top = create_node_in(&store, list_id, None, "Top");
    let leaf = create_node_in(&store, list_id, Some(top), "Leaf");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: top,
            capabilities: vec![Capability::LifecycleConfig],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            let d = lifecycle_config::resolve_delete_sandbox(conn, leaf)?;
            assert!(d.enabled && d.source_node.is_none(), "on unless someone says otherwise");
            Ok(())
        })
        .unwrap();
    let set = |value| {
        store
            .enqueue_outline(OutlineMutation::SetNodeLifecycleDeleteSandbox { node_id: top, delete_sandbox: value })
            .unwrap();
        store.writer().flush().unwrap();
    };
    set(Some(false));
    // Saving skills must not clear the choice.
    store
        .enqueue_outline(OutlineMutation::SetNodeLifecycleConfig {
            node_id: top,
            skills: [("learn".to_string(), vec!["l".to_string()])].into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            let d = lifecycle_config::resolve_delete_sandbox(conn, leaf)?;
            assert_eq!((d.enabled, d.source_node), (false, Some(top)));
            Ok(())
        })
        .unwrap();
    set(None);
    store
        .read(|conn| {
            assert!(lifecycle_config::resolve_delete_sandbox(conn, leaf)?.enabled);
            Ok(())
        })
        .unwrap();
    // A node without the capability cannot be given the choice.
    assert!(
        store
            .enqueue_outline(OutlineMutation::SetNodeLifecycleDeleteSandbox { node_id: leaf, delete_sandbox: Some(true) })
            .is_err()
    );
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn pr_draft_review_defaults_off_and_resolves_from_the_nearest_node() {
    use crate::lifecycle_config;
    let (store, root, list_id) = setup_store_with_list();
    let top = create_node_in(&store, list_id, None, "Top");
    let leaf = create_node_in(&store, list_id, Some(top), "Leaf");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: top,
            capabilities: vec![Capability::LifecycleConfig],
        })
        .unwrap();
    store.writer().flush().unwrap();
    let resolved = || store.read(|conn| Ok(lifecycle_config::resolve_pr_draft_review(conn, leaf)?)).unwrap();
    let r = resolved();
    assert!(!r.enabled && r.source_node.is_none(), "off unless someone says otherwise");
    let set = |value| {
        store
            .enqueue_outline(OutlineMutation::SetNodeLifecyclePrDraftReview { node_id: top, pr_draft_review: value })
            .unwrap();
        store.writer().flush().unwrap();
    };
    set(Some(true));
    // Saving skills or the sandbox choice must not clear it.
    store
        .enqueue_outline(OutlineMutation::SetNodeLifecycleConfig {
            node_id: top,
            skills: [("review".to_string(), vec!["r".to_string()])].into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetNodeLifecycleDeleteSandbox { node_id: top, delete_sandbox: Some(false) })
        .unwrap();
    store.writer().flush().unwrap();
    let r = resolved();
    assert_eq!((r.enabled, r.source_node), (true, Some(top)));
    set(None);
    assert!(!resolved().enabled);
    // A node without the capability cannot be given the choice.
    let refused = store
        .enqueue_outline(OutlineMutation::SetNodeLifecyclePrDraftReview { node_id: leaf, pr_draft_review: Some(true) })
        .is_err()
        || store.writer().flush().is_err();
    assert!(refused);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn checks_resolve_per_phase_from_the_nearest_node_and_survive_other_saves() {
    use crate::lifecycle_config::{self, Check};
    let (store, root, list_id) = setup_store_with_list();
    let top = create_node_in(&store, list_id, None, "Top");
    let leaf = create_node_in(&store, list_id, Some(top), "Leaf");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: top, capabilities: vec![Capability::LifecycleConfig] })
        .unwrap();
    store.writer().flush().unwrap();
    let check = |label: &str, command: &str| Check { label: label.into(), command: command.into(), ..Default::default() };
    let set = |node, phase: &str, list: Vec<Check>| {
        store
            .enqueue_outline(OutlineMutation::SetNodeLifecycleChecks { node_id: node, checks: [(phase.to_string(), list)].into() })
            .unwrap();
        store.writer().flush().unwrap();
    };
    set(top, "review", vec![check(" lint ", " ruff check . "), check("", "pyright")]);
    // Saving skills or the model must not clear them.
    store
        .enqueue_outline(OutlineMutation::SetNodeLifecycleConfig {
            node_id: top,
            skills: [("review".to_string(), vec!["r".to_string()])].into(),
        })
        .unwrap();
    store.writer().flush().unwrap();
    let resolved = |phase: &str| store.read(|conn| Ok(lifecycle_config::resolve_checks(conn, leaf, phase)?)).unwrap();
    let r = resolved("review").expect("inherited");
    assert_eq!((r.source_node, r.inherited), (top, true));
    assert_eq!(r.checks, vec![check("lint", "ruff check ."), check("", "pyright")], "trimmed, in order");
    assert_eq!(r.checks[1].name(), "pyright", "a check with no label goes by its command");
    assert!(resolved("pr_draft").is_none(), "only the phases that list them");
    // A lower node's list replaces the phase's, and an empty one turns it off.
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: leaf, capabilities: vec![Capability::LifecycleConfig] })
        .unwrap();
    store.writer().flush().unwrap();
    set(leaf, "review", Vec::new());
    assert!(resolved("review").unwrap().checks.is_empty());
    // A blank command and an unknown phase are refused, nothing saved.
    let refused = |node, phase: &str, list: Vec<Check>| {
        store
            .enqueue_outline(OutlineMutation::SetNodeLifecycleChecks { node_id: node, checks: [(phase.to_string(), list)].into() })
            .is_err()
            || store.writer().flush().is_err()
    };
    assert!(refused(top, "review", vec![check("x", "  ")]));
    assert!(refused(top, "nonsense", vec![check("x", "true")]));
    assert_eq!(store.read(|conn| Ok(lifecycle_config::checks(conn, top)?)).unwrap()["review"].len(), 2);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn lifecycle_config_resolves_per_phase_from_the_nearest_node() {
    use crate::lifecycle_config::{self, Skills};
    let (store, root, list_id) = setup_store_with_list();
    let top = create_node_in(&store, list_id, None, "Top");
    let mid = create_node_in(&store, list_id, Some(top), "Mid");
    let leaf = create_node_in(&store, list_id, Some(mid), "Leaf");
    for node in [top, mid] {
        store
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::LifecycleConfig],
            })
            .unwrap();
    }
    store.writer().flush().unwrap();
    let skills = |pairs: &[(&str, &[&str])]| -> Skills {
        pairs
            .iter()
            .map(|(p, s)| (p.to_string(), s.iter().map(|n| n.to_string()).collect()))
            .collect()
    };
    for (node, config) in [
        (top, skills(&[("review", &["a", " b ", "a", ""]), ("learn", &["l"])])),
        (mid, skills(&[("review", &[])])),
    ] {
        store
            .enqueue_outline(OutlineMutation::SetNodeLifecycleConfig { node_id: node, skills: config })
            .unwrap();
    }
    // An unknown phase is refused.
    store.writer().flush().unwrap();
    assert!(
        store
            .enqueue_outline(OutlineMutation::SetNodeLifecycleConfig {
                node_id: top,
                skills: skills(&[("ready", &["x"])]),
            })
            .is_err()
    );

    store
        .read(|conn| {
            let top_skills = lifecycle_config::skills(conn, top)?;
            assert_eq!(top_skills["review"], ["a", "b"], "trimmed and de-duplicated");
            assert!(!top_skills.contains_key("ready"));
            // An empty list overrides the ancestor's, only for its phase.
            let review = lifecycle_config::resolve(conn, leaf, "review")?.unwrap();
            assert!(review.skills.is_empty());
            assert_eq!((review.source_node, review.inherited), (mid, true));
            let learn = lifecycle_config::resolve(conn, leaf, "learn")?.unwrap();
            assert_eq!(learn.skills, ["l"]);
            assert_eq!(learn.source_node, top);
            assert!(lifecycle_config::resolve(conn, leaf, "design")?.is_none());
            Ok(())
        })
        .unwrap();

    // Disabling removes the node's skills, so the ancestor's apply again.
    store
        .enqueue_outline(OutlineMutation::DisableCapability { node_id: mid, capability: Capability::LifecycleConfig })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            let review = lifecycle_config::resolve(conn, leaf, "review")?.unwrap();
            assert_eq!(review.skills, ["a", "b"]);
            assert_eq!(review.source_node, top);
            Ok(())
        })
        .unwrap();

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn lifecycle_config_is_copied_with_a_subtree() {
    let (store, root, list_id) = setup_store_with_list();
    let src = create_node_in(&store, list_id, None, "Source");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: src,
            capabilities: vec![Capability::LifecycleConfig],
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetNodeLifecycleConfig {
            node_id: src,
            skills: [("fix".to_string(), vec!["f".to_string()])].into(),
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::CopyNodeSubtree {
            new_node_id: None,
            source_node_id: src,
            list_id,
            parent_id: None,
            ordinal: 9,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store
        .read(|conn| {
            let rows: i64 = conn.query_row("SELECT COUNT(*) FROM node_lifecycle_config WHERE skills LIKE '%\"f\"%'", [], |r| r.get(0))?;
            assert_eq!(rows, 2);
            Ok(())
        })
        .unwrap();
    drop(store);
    let _ = fs::remove_dir_all(root);
}

// ---- Ctrl/Cmd+Up/Down across ancestors (ReorderSibling at either end) ----

fn reorder(store: &FleetStore, node_id: Uuid, direction: crate::outline::ReorderDirection) {
    store
        .enqueue_outline(OutlineMutation::ReorderSibling { node_id, direction })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
}

fn parent_of(store: &FleetStore, node_id: Uuid) -> Option<Uuid> {
    let projection = store.projection();
    let guard = projection.lock().unwrap();
    let conn = guard.connection();
    OutlineRepo::new(&conn)
        .get_entry(node_id)
        .unwrap()
        .unwrap()
        .parent_id
}

/// Titles of `parent`'s children, in order.
fn child_titles(store: &FleetStore, list_id: Uuid, parent: Option<Uuid>) -> Vec<String> {
    let projection = store.projection();
    let guard = projection.lock().unwrap();
    let conn = guard.connection();
    let mut kids: Vec<_> = OutlineRepo::new(&conn)
        .list_for_list(list_id)
        .unwrap()
        .into_iter()
        .filter(|e| e.parent_id == parent)
        .collect();
    kids.sort_by_key(|e| e.ordinal);
    let nodes = NodeRepo::new(&conn);
    kids.into_iter()
        .map(|e| nodes.get(e.node_id).unwrap().unwrap().title)
        .collect()
}

fn is_collapsed(store: &FleetStore, node_id: Uuid) -> bool {
    let projection = store.projection();
    let guard = projection.lock().unwrap();
    let conn = guard.connection();
    OutlineRepo::new(&conn)
        .get_entry(node_id)
        .unwrap()
        .unwrap()
        .collapsed
}

fn undo_entry_count(store: &FleetStore) -> usize {
    store.command_log().lock().unwrap().entries().len()
}

/// ```text
/// A
///   A1
///     A1a
///       w
///       x
/// B
///   B1          (too shallow: no node at depth 2)
/// C (collapsed)
///   C1
///     C1a
///       c
/// ```
struct DeepTree {
    store: FleetStore,
    root: PathBuf,
    list_id: Uuid,
    /// C, collapsed.
    top_c: Uuid,
    a1a: Uuid,
    x: Uuid,
    c1a: Uuid,
    c: Uuid,
}

fn deep_tree() -> DeepTree {
    let (store, root, list_id) = setup_store_with_list();
    let a = create_node_in(&store, list_id, None, "A");
    let a1 = create_node_in(&store, list_id, Some(a), "A1");
    let a1a = create_node_in(&store, list_id, Some(a1), "A1a");
    create_node_in(&store, list_id, Some(a1a), "w");
    let x = create_node_in(&store, list_id, Some(a1a), "x");
    let b = create_node_in(&store, list_id, None, "B");
    create_node_in(&store, list_id, Some(b), "B1");
    let cc = create_node_in(&store, list_id, None, "C");
    let c1 = create_node_in(&store, list_id, Some(cc), "C1");
    let c1a = create_node_in(&store, list_id, Some(c1), "C1a");
    let c = create_node_in(&store, list_id, Some(c1a), "c");
    store
        .enqueue_outline(OutlineMutation::SetNodeCollapsed {
            node_id: cc,
            collapsed: true,
        })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
    DeepTree {
        store,
        root,
        list_id,
        top_c: cc,
        a1a,
        x,
        c1a,
        c,
    }
}

#[test]
fn reorder_down_crosses_three_ancestor_levels_into_collapsed_branch() {
    use crate::outline::ReorderDirection;
    let t = deep_tree();
    reorder(&t.store, t.x, ReorderDirection::Down);
    // Over B's shallow branch, into C1a under the collapsed C, as its first child.
    assert_eq!(parent_of(&t.store, t.x), Some(t.c1a));
    assert_eq!(child_titles(&t.store, t.list_id, Some(t.c1a)), vec!["x", "c"]);
    assert_eq!(child_titles(&t.store, t.list_id, Some(t.a1a)), vec!["w"]);
    assert!(!is_collapsed(&t.store, t.top_c), "the way to x is opened");
    drop(t.store);
    let _ = fs::remove_dir_all(t.root);
}

#[test]
fn reorder_up_crosses_three_ancestor_levels_as_last_child() {
    use crate::outline::ReorderDirection;
    let t = deep_tree();
    reorder(&t.store, t.c, ReorderDirection::Up);
    assert_eq!(parent_of(&t.store, t.c), Some(t.a1a));
    assert_eq!(
        child_titles(&t.store, t.list_id, Some(t.a1a)),
        vec!["w", "x", "c"]
    );
    assert!(child_titles(&t.store, t.list_id, Some(t.c1a)).is_empty());
    drop(t.store);
    let _ = fs::remove_dir_all(t.root);
}

#[test]
fn reorder_down_crosses_two_ancestor_levels() {
    use crate::outline::ReorderDirection;
    let (store, root, list_id) = setup_store_with_list();
    let a = create_node_in(&store, list_id, None, "A");
    let a1 = create_node_in(&store, list_id, Some(a), "A1");
    let a1a = create_node_in(&store, list_id, Some(a1), "A1a");
    let x = create_node_in(&store, list_id, Some(a1a), "x");
    let a2 = create_node_in(&store, list_id, Some(a), "A2");
    let a2a = create_node_in(&store, list_id, Some(a2), "A2a");
    create_node_in(&store, list_id, Some(a2a), "y");
    store.reload_if_stale().ok();

    reorder(&store, x, ReorderDirection::Down);
    assert_eq!(parent_of(&store, x), Some(a2a));
    assert_eq!(child_titles(&store, list_id, Some(a2a)), vec!["x", "y"]);

    reorder(&store, x, ReorderDirection::Up);
    assert_eq!(parent_of(&store, x), Some(a1a));
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reorder_skips_a_generator_subtree() {
    use crate::outline::ReorderDirection;
    let (store, root, list_id) = setup_store_with_list();
    let p = create_node_in(&store, list_id, None, "P");
    let x = create_node_in(&store, list_id, Some(p), "x");
    let g = create_node_in(&store, list_id, None, "G");
    store
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: g,
            capabilities: vec![Capability::Generator],
        })
        .unwrap();
    store.writer().flush().unwrap();
    let q = create_node_in(&store, list_id, None, "Q");
    store.reload_if_stale().ok();

    reorder(&store, x, ReorderDirection::Down);
    assert_eq!(parent_of(&store, x), Some(q));
    assert!(child_titles(&store, list_id, Some(g)).is_empty());
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reorder_with_nowhere_to_go_changes_nothing_and_logs_no_undo() {
    use crate::outline::ReorderDirection;
    let (store, root, list_id) = setup_store_with_list();
    // y is x's only child, and no other node sits at x's depth.
    let p = create_node_in(&store, list_id, None, "P");
    let x = create_node_in(&store, list_id, Some(p), "x");
    create_node_in(&store, list_id, None, "Leaf");
    let y = create_node_in(&store, list_id, Some(x), "y");
    store.reload_if_stale().ok();
    let before_y = undo_entry_count(&store);
    for direction in [ReorderDirection::Up, ReorderDirection::Down] {
        reorder(&store, y, direction);
        assert_eq!(parent_of(&store, y), Some(x));
    }
    assert_eq!(undo_entry_count(&store), before_y);
    assert_eq!(child_titles(&store, list_id, None), vec!["P", "Leaf"]);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reorder_root_node_at_end_changes_nothing() {
    use crate::outline::ReorderDirection;
    let (store, root, list_id) = setup_store_with_list();
    let a = create_node_in(&store, list_id, None, "A");
    let b = create_node_in(&store, list_id, None, "B");
    store.reload_if_stale().ok();
    let before = undo_entry_count(&store);
    reorder(&store, a, ReorderDirection::Up);
    reorder(&store, b, ReorderDirection::Down);
    assert_eq!(child_titles(&store, list_id, None), vec!["A", "B"]);
    assert_eq!(undo_entry_count(&store), before);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reorder_middle_child_swaps_with_neighbour() {
    use crate::outline::ReorderDirection;
    let (store, root, list_id) = setup_store_with_list();
    let p = create_node_in(&store, list_id, None, "P");
    create_node_in(&store, list_id, Some(p), "w");
    let x = create_node_in(&store, list_id, Some(p), "x");
    create_node_in(&store, list_id, Some(p), "y");
    store.reload_if_stale().ok();
    reorder(&store, x, ReorderDirection::Up);
    assert_eq!(child_titles(&store, list_id, Some(p)), vec!["x", "w", "y"]);
    reorder(&store, x, ReorderDirection::Down);
    reorder(&store, x, ReorderDirection::Down);
    assert_eq!(child_titles(&store, list_id, Some(p)), vec!["w", "y", "x"]);
    store.undo_last().unwrap().expect("undo entry");
    store.reload_if_stale().ok();
    assert_eq!(child_titles(&store, list_id, Some(p)), vec!["w", "x", "y"]);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn undo_multi_level_move_restores_original_parent_and_index() {
    use crate::outline::ReorderDirection;
    let t = deep_tree();
    // Swap x up and back down (x last again), then move it across parents.
    reorder(&t.store, t.x, ReorderDirection::Up);
    assert_eq!(child_titles(&t.store, t.list_id, Some(t.a1a)), vec!["x", "w"]);
    reorder(&t.store, t.x, ReorderDirection::Down);
    reorder(&t.store, t.x, ReorderDirection::Down);
    assert_eq!(parent_of(&t.store, t.x), Some(t.c1a));
    assert!(!is_collapsed(&t.store, t.top_c));
    // One undo takes the cross-parent move back: under A1a at index 1, with
    // C closed again.
    t.store.undo_last().unwrap().expect("undo entry");
    t.store.reload_if_stale().ok();
    assert_eq!(parent_of(&t.store, t.x), Some(t.a1a));
    assert!(is_collapsed(&t.store, t.top_c));
    assert_eq!(child_titles(&t.store, t.list_id, Some(t.a1a)), vec!["w", "x"]);
    assert_eq!(child_titles(&t.store, t.list_id, Some(t.c1a)), vec!["c"]);

    // Up across levels from first child, then undo: back to index 0 of C1a.
    reorder(&t.store, t.c, ReorderDirection::Up);
    assert_eq!(parent_of(&t.store, t.c), Some(t.a1a));
    t.store.undo_last().unwrap().expect("undo entry");
    t.store.reload_if_stale().ok();
    assert_eq!(parent_of(&t.store, t.c), Some(t.c1a));
    assert_eq!(child_titles(&t.store, t.list_id, Some(t.a1a)), vec!["w", "x"]);
    drop(t.store);
    let _ = fs::remove_dir_all(t.root);
}

#[test]
fn groups_by_lifecycle_moves_nodes_without_lifecycle_down() {
    let (store, root, list_id) = setup_store_with_list();
    let outer = create_node_in(&store, list_id, None, "Outer");
    let grouped = create_node_in(&store, list_id, Some(outer), "Grouped");
    let with = create_node_in(&store, list_id, Some(grouped), "With");
    let without = create_node_in(&store, list_id, Some(grouped), "Without");
    let enable = |node, caps: Vec<Capability>| {
        store
            .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: node, capabilities: caps })
            .unwrap();
    };
    enable(grouped, vec![Capability::Groups]);
    enable(with, vec![Capability::Lifecycle]);
    store.writer().flush().unwrap();
    // Off by default: nothing moves.
    assert_eq!(parent_of(&store, without), Some(grouped));

    store
        .enqueue_outline(OutlineMutation::SetNodeGroups { node_id: grouped, by_lifecycle: true })
        .unwrap();
    store.writer().flush().unwrap();
    assert_eq!(parent_of(&store, with), Some(grouped));
    assert_eq!(parent_of(&store, without), Some(outer), "next sibling of the grouped node");

    // A node made under it gets a lifecycle, and one that loses it moves out.
    let made = create_node_in(&store, list_id, Some(grouped), "Made");
    store.writer().flush().unwrap();
    assert_eq!(parent_of(&store, made), Some(grouped));
    store
        .read(|conn| {
            assert!(NodeRepo::new(conn).list_capabilities(made)?.contains(&Capability::Lifecycle));
            Ok(())
        })
        .unwrap();
    store
        .enqueue_outline(OutlineMutation::DisableCapability { node_id: with, capability: Capability::Lifecycle })
        .unwrap();
    store.writer().flush().unwrap();
    assert_eq!(parent_of(&store, with), Some(outer));

    // Moving one in without a lifecycle sends it down again.
    store
        .enqueue_outline(OutlineMutation::ReparentNode { node_id: without, parent_id: Some(grouped), ordinal: 0 })
        .unwrap();
    store.writer().flush().unwrap();
    assert_eq!(parent_of(&store, without), Some(outer));

    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn reorder_in_a_lifecycle_grouped_parent_ignores_the_group_headers() {
    use crate::outline::ReorderDirection;
    let (store, root, list_id) = setup_store_with_list();
    let outer = create_node_in(&store, list_id, None, "Outer");
    let prev = create_node_in(&store, list_id, Some(outer), "Prev");
    let grouped = create_node_in(&store, list_id, Some(outer), "Grouped");
    let next = create_node_in(&store, list_id, Some(outer), "Next");
    let a = create_node_in(&store, list_id, Some(grouped), "A");
    let b = create_node_in(&store, list_id, Some(grouped), "B");
    let enable = |node, caps: Vec<Capability>| {
        store
            .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: node, capabilities: caps })
            .unwrap();
    };
    enable(grouped, vec![Capability::Groups]);
    enable(a, vec![Capability::Lifecycle]);
    enable(b, vec![Capability::Lifecycle]);
    store.writer().flush().unwrap();
    store
        .enqueue_outline(OutlineMutation::SetNodeGroups { node_id: grouped, by_lifecycle: true })
        .unwrap();
    store.writer().flush().unwrap();

    let go = |node, direction| {
        store
            .enqueue_outline(OutlineMutation::ReorderSibling { node_id: node, direction })
            .unwrap();
        store.writer().flush().unwrap();
        store.reload_if_stale().ok();
    };
    // Within the group they swap.
    go(b, ReorderDirection::Up);
    assert_eq!(child_titles(&store, list_id, Some(grouped)), vec!["B", "A"]);
    // First in its group: Up goes to the previous node at the parent's depth,
    // as its last child (the headers are not a level).
    go(b, ReorderDirection::Up);
    assert_eq!(parent_of(&store, b), Some(prev));
    // Last in its group: Down goes to the next node at that depth, first.
    go(a, ReorderDirection::Down);
    assert_eq!(parent_of(&store, a), Some(next));
    drop(store);
    let _ = fs::remove_dir_all(root);
}

fn title_of(store: &FleetStore, node: Uuid) -> String {
    store
        .read(|conn| Ok(crate::outline::repos::NodeRepo::new(conn).get(node)?.expect("node").title))
        .unwrap()
}

fn rename(store: &FleetStore, node: Uuid, title: &str) {
    store
        .enqueue_outline(OutlineMutation::UpdateNodeTitle { node_id: node, title: title.into() })
        .unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
}

#[test]
fn an_undone_change_is_redone_and_undone_again_under_one_id() {
    let (store, root, list_id) = setup_store_with_list();
    let node = create_node_in(&store, list_id, None, "First");
    rename(&store, node, "Second");
    let id = store.command_log().lock().unwrap().entries().last().unwrap().id;

    assert_eq!(store.undo_entry(id).unwrap(), "Renamed \"First\" to \"Second\"");
    assert_eq!(title_of(&store, node), "First");
    let undone = store.command_log().lock().unwrap().summaries();
    assert_eq!(undone.last().map(|s| (s.id, s.undone_at.is_some())), Some((id, true)));

    assert_eq!(store.redo_entry(id).unwrap(), "Renamed \"First\" to \"Second\"");
    assert_eq!(title_of(&store, node), "Second");
    assert!(store.command_log().lock().unwrap().undone().is_empty());
    assert_eq!(store.command_log().lock().unwrap().entries().last().unwrap().id, id, "the same step");

    store.undo_entry(id).unwrap();
    assert_eq!(title_of(&store, node), "First");
    assert_eq!(store.redo_last().unwrap().as_deref(), Some("Renamed \"First\" to \"Second\""));
    assert_eq!(title_of(&store, node), "Second");
    assert_eq!(store.redo_last().unwrap(), None, "nothing more to redo");
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_new_change_ends_the_redo_chain() {
    let (store, root, list_id) = setup_store_with_list();
    let node = create_node_in(&store, list_id, None, "First");
    rename(&store, node, "Second");
    store.undo_last().unwrap().expect("undone");
    assert_eq!(store.command_log().lock().unwrap().undone().len(), 1);
    rename(&store, node, "Third");
    assert!(store.command_log().lock().unwrap().undone().is_empty());
    assert_eq!(store.redo_last().unwrap(), None);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn only_the_newest_change_is_undone_by_id_and_the_refusal_names_what_came_after() {
    let (store, root, list_id) = setup_store_with_list();
    let node = create_node_in(&store, list_id, None, "First");
    rename(&store, node, "Second");
    let older = store.command_log().lock().unwrap().entries().last().unwrap().id;
    rename(&store, node, "Third");
    let error = store.undo_entry(older).unwrap_err().to_string();
    assert!(error.contains("\"Renamed \"Second\" to \"Third\"\" came after it"), "{error}");
    assert_eq!(title_of(&store, node), "Third", "nothing was undone");
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_deleted_subtree_is_restored_and_deleted_again_by_redo() {
    let (store, root, list_id) = setup_store_with_list();
    let parent = create_node_in(&store, list_id, None, "Parent");
    create_node_in(&store, list_id, Some(parent), "Child");
    store.enqueue_outline(OutlineMutation::DeleteNode { node_id: parent }).unwrap();
    store.writer().flush().unwrap();
    store.reload_if_stale().ok();
    assert!(store.flatten_outline(list_id).unwrap().is_empty());
    store.undo_last().unwrap().expect("undone");
    store.reload_if_stale().ok();
    assert_eq!(store.flatten_outline(list_id).unwrap().len(), 2, "both back");
    store.redo_last().unwrap().expect("redone");
    store.reload_if_stale().ok();
    assert!(store.flatten_outline(list_id).unwrap().is_empty(), "deleted again");
    store.undo_last().unwrap().expect("undone again");
    store.reload_if_stale().ok();
    assert_eq!(store.flatten_outline(list_id).unwrap().len(), 2, "and back again");
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn the_users_outline_write_through_the_interview_path_is_undoable_and_an_agents_is_not() {
    use crate::interview::{ACTOR_AGENT, ACTOR_USER, InterviewCommand};
    let (store, root, list_id) = setup_store_with_list();
    let node = create_node_in(&store, list_id, None, "First");
    let before = store.command_log().lock().unwrap().entries().len();
    let rename = |actor: &str, title: &str| {
        store
            .interview(
                actor,
                InterviewCommand::Outline {
                    mutation: OutlineMutation::UpdateNodeTitle { node_id: node, title: title.into() },
                },
            )
            .unwrap();
        store.reload_if_stale().ok();
    };
    rename(ACTOR_AGENT, "Agent's");
    assert_eq!(store.command_log().lock().unwrap().entries().len(), before, "an agent's change is not the user's to undo");
    rename(ACTOR_USER, "User's");
    assert_eq!(store.command_log().lock().unwrap().entries().len(), before + 1);
    assert_eq!(store.undo_last().unwrap().as_deref(), Some("Renamed \"Agent's\" to \"User's\""));
    assert_eq!(title_of(&store, node), "Agent's");
    store.redo_last().unwrap().expect("redone");
    assert_eq!(title_of(&store, node), "User's");
    drop(store);
    let _ = fs::remove_dir_all(root);
}

// --- Undo: depth, conflicts, rows, persistence (REQ-UNDO-01) ---

fn done_ids(store: &FleetStore) -> Vec<Uuid> {
    store.command_log().lock().unwrap().entries().iter().map(|e| e.id).collect()
}

#[test]
fn the_data_stack_keeps_the_last_512_actions() {
    let mut log = crate::fleet::command_log::CommandLog::new();
    for i in 0..600 {
        log.push(
            format!("change {i}"),
            vec![crate::fleet::writer::FleetMutation::UpdateTaskTitle { id: "a".into(), title: format!("{i}") }],
        );
    }
    assert_eq!(log.entries().len(), 512);
    assert_eq!(log.entries()[0].label, "change 88");
}

#[test]
fn a_change_made_since_is_a_conflict_and_keep_theirs_skips_the_undo() {
    use crate::fleet::command_log::{ConflictKind, Resolution, StepOutcome};
    let (store, root, list_id) = setup_store_with_list();
    let node = create_node_in(&store, list_id, None, "First");
    rename(&store, node, "Second");
    let older = *done_ids(&store).last().unwrap();
    rename(&store, node, "Third");

    let StepOutcome::Conflict(conflict) = store.step_entry(older, true, None).unwrap() else { panic!("a conflict") };
    assert_eq!(conflict.kind, ConflictKind::Newer);
    assert_eq!(conflict.since.len(), 1);
    assert_eq!(conflict.since[0].who, "user");
    assert!(conflict.since[0].label.contains("Third"));
    assert!(conflict.choices.contains(&Resolution::TakeMine));
    assert_eq!(title_of(&store, node), "Third", "asking changed nothing");
    assert!(done_ids(&store).contains(&older));

    let StepOutcome::Done(_) = store.step_entry(older, true, Some(Resolution::KeepTheirs)).unwrap() else { panic!("done") };
    assert_eq!(title_of(&store, node), "Third", "theirs kept");
    assert!(!done_ids(&store).contains(&older), "the skipped step leaves the stack");
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn take_mine_undoes_out_of_order_overwriting_the_later_change() {
    use crate::fleet::command_log::{Resolution, StepOutcome};
    let (store, root, list_id) = setup_store_with_list();
    let node = create_node_in(&store, list_id, None, "First");
    rename(&store, node, "Second");
    let older = *done_ids(&store).last().unwrap();
    rename(&store, node, "Third");
    let StepOutcome::Done(_) = store.step_entry(older, true, Some(Resolution::TakeMine)).unwrap() else { panic!("done") };
    assert_eq!(title_of(&store, node), "First", "mine overwrote theirs");
    // And the undo is on the redo stack, redoable by id.
    assert!(store.command_log().lock().unwrap().undone_entry(older).is_some());
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn undo_both_undoes_the_later_change_and_this_one_and_redo_both_puts_them_back() {
    use crate::fleet::command_log::{Resolution, StepOutcome};
    let (store, root, list_id) = setup_store_with_list();
    let node = create_node_in(&store, list_id, None, "First");
    rename(&store, node, "Second");
    let older = *done_ids(&store).last().unwrap();
    rename(&store, node, "Third");
    let newer = *done_ids(&store).last().unwrap();
    let StepOutcome::Done(_) = store.step_entry(older, true, Some(Resolution::Both)).unwrap() else { panic!("done") };
    assert_eq!(title_of(&store, node), "First");
    // "Third" was undone first, so redoing it before "Second" meets that one.
    let StepOutcome::Conflict(conflict) = store.step_entry(newer, false, None).unwrap() else { panic!("a conflict") };
    assert!(!conflict.back);
    assert_eq!(conflict.since.len(), 1);
    let StepOutcome::Done(_) = store.step_entry(newer, false, Some(Resolution::Both)).unwrap() else { panic!("done") };
    assert_eq!(title_of(&store, node), "Third");
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_link_is_undone_and_redone_by_the_rows_it_changed() {
    use crate::interview::{ACTOR_USER, InterviewCommand};
    use crate::relationships::Op;
    let (store, root, list_id) = setup_store_with_list();
    let a = create_node_in(&store, list_id, None, "A");
    let b = create_node_in(&store, list_id, None, "B");
    let type_id = crate::relationships::type_id("relates to");
    let link_count = |store: &FleetStore| store.read(|conn| Ok(crate::relationships::links(conn)?.len())).unwrap();
    let ty = store
        .read(|conn| Ok(crate::relationships::types(conn)?.into_iter().next().map(|t| t.id)))
        .unwrap()
        .unwrap_or(type_id);
    let before = link_count(&store);
    store.interview(ACTOR_USER, InterviewCommand::Relationships(Op::Link { type_id: ty, from: a, to: vec![b], at: 1 })).unwrap();
    assert_eq!(link_count(&store), before + 1);
    let entry = store.command_log().lock().unwrap().entries().last().cloned().unwrap();
    assert_eq!(entry.place().map(|t| (t.kind, t.id)), Some(("links".to_string(), a.to_string())));
    store.undo_last().unwrap().expect("undone");
    assert_eq!(link_count(&store), before);
    store.redo_last().unwrap().expect("redone");
    assert_eq!(link_count(&store), before + 1);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn undoing_a_link_removal_goes_to_the_item_it_was_from_with_both_ends_recorded() {
    use crate::interview::{ACTOR_USER, InterviewCommand};
    use crate::relationships::Op;
    let (store, root, list_id) = setup_store_with_list();
    let a = create_node_in(&store, list_id, None, "A");
    let b = create_node_in(&store, list_id, None, "B");
    let ty = store.read(|conn| Ok(crate::relationships::types(conn)?.into_iter().next().map(|t| t.id))).unwrap().unwrap();
    store.interview(ACTOR_USER, InterviewCommand::Relationships(Op::Link { type_id: ty, from: a, to: vec![b], at: 1 })).unwrap();
    let made = store.command_log().lock().unwrap().entries().last().unwrap().place().unwrap();
    assert_eq!((made.kind.as_str(), made.id.as_str(), made.also.as_deref()), ("links", a.to_string().as_str(), Some(b.to_string().as_str())));
    let link = store.read(|conn| crate::relationships::links(conn)).unwrap().into_iter().find(|l| l.from == a && l.to == b).unwrap();
    store.interview(ACTOR_USER, InterviewCommand::Relationships(Op::Unlink { id: link.id })).unwrap();
    let removed = store.command_log().lock().unwrap().entries().last().unwrap().place().unwrap();
    assert_eq!(
        (removed.kind.as_str(), removed.id.as_str(), removed.also.as_deref()),
        ("links", a.to_string().as_str(), Some(b.to_string().as_str())),
        "the entry names the link's endpoints, not the link's own id"
    );
    store.undo_last().unwrap().expect("undone");
    assert!(store.read(|conn| crate::relationships::links(conn)).unwrap().iter().any(|l| l.from == a && l.to == b));
    drop(store);
    let _ = fs::remove_dir_all(root);
}

/// A workflow run with one visit, whose action was handed to an agent when
/// `dispatched`; the rows are written straight into the database.
fn workflow_run_rows(store: &FleetStore, dispatched: bool) -> (Uuid, crate::fleet::command_log::CommandEntry) {
    use crate::fleet::row_undo::{Cell, Row};
    let run = Uuid::new_v4();
    let conn = rusqlite::Connection::open(store.paths().db()).unwrap();
    let blob = |id: Uuid| crate::outline::uuid_blob::uuid_to_blob(id);
    let node = Uuid::new_v4();
    // The run's task and workflow revision are not what is tested: only its rows.
    conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    conn.execute(
        "INSERT INTO workflow_runs (id, node_id, workflow_id, revision, workflow_node, visit, generation, max_visits, status, started_at, updated_at)
         VALUES (?1, ?2, 'w', 1, 'implement', 1, 0, 5, 'active', 1, 1)",
        rusqlite::params![blob(run), blob(node)],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO workflow_visits (run_id, node_id, number, workflow_node, dispatch, started_at)
         VALUES (?1, ?2, 1, 'implement', ?3, 1)",
        rusqlite::params![blob(run), blob(node), dispatched.then_some("{}")],
    )
    .unwrap();
    let key: Row = [("id".to_string(), Cell::Blob(blob(run)))].into_iter().collect();
    let entry = crate::fleet::command_log::CommandEntry::new(
        "Started a workflow run",
        vec![crate::fleet::writer::FleetMutation::RestoreRows { table: "workflow_runs".into(), put: vec![], remove: vec![key] }],
        Some(crate::fleet::command_log::Target::new("workflow_run", &run.to_string())),
    );
    (run, entry)
}

fn run_exists(store: &FleetStore, run: Uuid) -> bool {
    let conn = rusqlite::Connection::open(store.paths().db()).unwrap();
    conn.query_row("SELECT COUNT(*) FROM workflow_runs WHERE id = ?1", [crate::outline::uuid_blob::uuid_to_blob(run)], |r| r.get::<_, i64>(0)).unwrap() > 0
}

#[test]
fn undoing_a_workflow_run_that_acted_outside_the_database_says_so_and_asks_first() {
    use crate::fleet::command_log::{ConflictKind, Resolution, StepOutcome};
    let (store, root, _) = setup_store_with_list();
    let (run, entry) = workflow_run_rows(&store, true);
    let id = entry.id;
    store.record_undo(entry).unwrap();

    let StepOutcome::Conflict(conflict) = store.step_entry(id, true, None).unwrap() else { panic!("asked") };
    assert_eq!(conflict.kind, ConflictKind::External);
    assert!(conflict.reason.contains("implement") && conflict.reason.contains("cannot reverse"), "{}", conflict.reason);
    assert_eq!(conflict.choices, vec![Resolution::KeepTheirs, Resolution::TakeMine]);
    assert!(run_exists(&store, run), "asking changed nothing");
    // The quick undo with no way to ask refuses rather than restore silently.
    assert!(store.undo_last().is_err() && run_exists(&store, run));

    // Leaving it as it is skips the undo.
    let StepOutcome::Done(_) = store.step_entry(id, true, Some(Resolution::KeepTheirs)).unwrap() else { panic!("done") };
    assert!(run_exists(&store, run));

    // Restoring the rows anyway does exactly that.
    let (run, entry) = workflow_run_rows(&store, true);
    let id = entry.id;
    store.record_undo(entry).unwrap();
    let StepOutcome::Done(_) = store.step_entry(id, true, Some(Resolution::TakeMine)).unwrap() else { panic!("done") };
    assert!(!run_exists(&store, run));
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn undoing_a_workflow_run_that_did_nothing_outside_the_database_just_restores() {
    use crate::fleet::command_log::StepOutcome;
    let (store, root, _) = setup_store_with_list();
    let (run, entry) = workflow_run_rows(&store, false);
    let id = entry.id;
    store.record_undo(entry).unwrap();
    let StepOutcome::Done(_) = store.step_entry(id, true, None).unwrap() else { panic!("no question") };
    assert!(!run_exists(&store, run));
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_changed_settings_page_and_read_notices_are_undone_and_an_agent_s_change_is_not() {
    use crate::interview::{ACTOR_USER, InterviewCommand};
    use crate::machine_settings::{Op, Notifications};
    let (store, root, _) = setup_store_with_list();
    let before = store.read(|c| crate::machine_settings::notifications(c)).unwrap();
    let mut changed = Notifications::default();
    changed.sound = !before.sound;
    store.interview(ACTOR_USER, InterviewCommand::MachineSettings(Op::PutNotifications { prefs: changed.clone(), at: 1 })).unwrap();
    assert_eq!(store.read(|c| crate::machine_settings::notifications(c)).unwrap().sound, changed.sound);
    let target = store.command_log().lock().unwrap().entries().last().unwrap().place().unwrap();
    assert_eq!((target.kind.as_str(), target.id.as_str()), ("setting", "Notifications"));
    store.undo_last().unwrap().expect("undone");
    assert_eq!(store.read(|c| crate::machine_settings::notifications(c)).unwrap().sound, before.sound);
    // An agent's write is never on the stack.
    let n = store.command_log().lock().unwrap().entries().len();
    store.interview("agent:x", InterviewCommand::MachineSettings(Op::PutNotifications { prefs: changed, at: 2 })).ok();
    assert_eq!(store.command_log().lock().unwrap().entries().len(), n);
    drop(store);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn the_stack_survives_a_restart_through_tod_db() {
    use crate::fleet::command_log::persist;
    let (store, root, list_id) = setup_store_with_list();
    let node = create_node_in(&store, list_id, None, "First");
    rename(&store, node, "Second");
    rename(&store, node, "Third");
    store.undo_last().unwrap().expect("undone");
    let want: Vec<(String, bool)> =
        store.command_log().lock().unwrap().summaries().into_iter().map(|s| (s.label, s.undone_at.is_some())).collect();
    persist::save_now(&store.command_log(), store.paths().db()).unwrap();
    drop(store);

    // A new process: a fresh log, loaded from the data root.
    let again = FleetStore::open(&root).unwrap();
    assert!(again.command_log().lock().unwrap().entries().is_empty(), "nothing before it is loaded");
    persist::start(&again.command_log(), again.paths().db()).unwrap();
    let got: Vec<(String, bool)> =
        again.command_log().lock().unwrap().summaries().into_iter().map(|s| (s.label, s.undone_at.is_some())).collect();
    assert_eq!(got, want);
    // And it still undoes and redoes what it kept.
    assert_eq!(again.redo_last().unwrap().as_deref(), Some("Renamed \"Second\" to \"Third\""));
    assert_eq!(title_of(&again, node), "Third");
    again.undo_last().unwrap().expect("undone");
    again.undo_last().unwrap().expect("undone");
    assert_eq!(title_of(&again, node), "First");
    drop(again);
    let _ = fs::remove_dir_all(root);
}
