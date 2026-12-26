use super::*;
use crate::fleet::FleetStore;
use crate::outline::{Capability, CreatePosition, KIND_REQUIREMENT, OutlineMutation};
use std::cell::{RefCell, RefMut};
use std::rc::Rc;

struct Side {
    root: std::path::PathBuf,
    fleet: FleetStore,
    cursor: i64,
    /// Opening parses the whole schema, so each side keeps its connections.
    /// Both are in autocommit between calls, so each sees what the fleet writer
    /// (or the other one) committed.
    reader: Rc<Connection>,
    /// Kept apart from `reader` because applying changes needs `&mut`.
    writer: RefCell<Connection>,
}

fn open_conn(db: &std::path::Path) -> Connection {
    let conn = Connection::open(db).unwrap();
    conn.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    conn
}

impl Side {
    /// A side whose cursor is at the end of what `fleet` has logged so far.
    fn new(root: std::path::PathBuf, fleet: FleetStore) -> Side {
        let reader = Rc::new(open_conn(fleet.paths().db()));
        let writer = RefCell::new(open_conn(fleet.paths().db()));
        let cursor = last_seq(&reader).unwrap();
        Side { root, fleet, cursor, reader, writer }
    }

    fn conn(&self) -> Rc<Connection> {
        Rc::clone(&self.reader)
    }

    fn conn_mut(&self) -> RefMut<'_, Connection> {
        self.writer.borrow_mut()
    }

    fn ids(&self, sql: &str) -> Vec<Uuid> {
        let conn = self.conn();
        let mut stmt = conn.prepare(sql).unwrap();
        stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))
            .unwrap()
            .map(|b| Uuid::from_slice(&b.unwrap()).unwrap())
            .collect()
    }

    fn apply(&self, m: OutlineMutation) {
        // A mutation on a row the other side deleted may fail; that is fine.
        let _ = self.fleet.enqueue_outline(m);
        let _ = self.fleet.writer().flush();
    }
}

fn temp_root(tag: &str) -> std::path::PathBuf {
    let root = tod_test_util::scratch_dir(format!("tod-sync-{tag}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    root
}

/// Two stores seeded from one snapshot.
fn pair() -> (Side, Side) {
    let root_a = temp_root("a");
    let fleet_a = FleetStore::open_without_reload(&root_a).unwrap();
    fleet_a
        .enqueue_outline(OutlineMutation::CreateList {
            slug: "t".into(),
            title: "T".into(),
        })
        .unwrap();
    fleet_a.writer().flush().unwrap();

    let root_b = temp_root("b");
    let snap = root_b.join("seed.db");
    snapshot(fleet_a.paths().db(), &snap).unwrap();
    // Open once so the data root's layout exists, then replace its database.
    let db_b = {
        let f = FleetStore::open_without_reload(&root_b).unwrap();
        f.paths().db().to_path_buf()
    };
    restore(&snap, &db_b).unwrap();
    let fleet_b = FleetStore::open_without_reload(&root_b).unwrap();

    (Side::new(root_a, fleet_a), Side::new(root_b, fleet_b))
}

/// Every synced table's rows, keyed and sorted, for comparing two copies.
fn dump(conn: &Connection) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for table in SYNCED_TABLES {
        let Some(info) = table_info(conn, table).unwrap() else {
            continue;
        };
        let sql = format!("SELECT {} FROM {}", json_of("", &info.columns), quote(table));
        let mut stmt = conn.prepare(&sql).unwrap();
        let mut rows: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows.sort();
        out.insert(table.to_string(), rows);
    }
    out
}

/// App (`a`) first, as in the design: its changes win, then the other side's
/// changes come back (and a row the app won carries the app's contents).
fn sync(a: &mut Side, b: &mut Side) -> Vec<Conflict> {
    let up = export_changes(&a.conn(), a.cursor).unwrap();
    if let Some(last) = up.iter().map(|c| c.seq).max() {
        a.cursor = last;
    }
    // Over the wire.
    let up: Vec<Change> = serde_json::from_str(&serde_json::to_string(&up).unwrap()).unwrap();
    let report = apply_changes(&mut b.conn_mut(), &up).unwrap();

    let down = export_changes(&b.conn(), b.cursor).unwrap();
    if let Some(last) = down.iter().map(|c| c.seq).max() {
        b.cursor = last;
    }
    // Not asserted empty: when `b` deletes a node (or an obligation) that `a`
    // edited in the same window, `a`'s edit is applied on `b` and then dropped
    // again as an orphan, so `b`'s delete reaches `a` as a conflict, by
    // design. Whether the copies converge is what the tests check.
    let _back = apply_changes(&mut a.conn_mut(), &down).unwrap();
    report.conflicts
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n.max(1)
    }
}

fn random_edit(side: &Side, rng: &mut Lcg, step: usize) {
    let list_id = side.fleet.list_outline_lists().unwrap()[0].id;
    let nodes = side.ids("SELECT id FROM nodes ORDER BY id");
    let obligations = side.ids("SELECT id FROM node_obligations ORDER BY id");
    match rng.next(6) {
        0 | 1 => {
            let node = Uuid::new_v4();
            let parent = if nodes.is_empty() || rng.next(2) == 0 {
                None
            } else {
                Some(nodes[rng.next(nodes.len())])
            };
            side.apply(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: parent,
                anchor_id: None,
                position: CreatePosition::Below,
                title: format!("node {step}"),
            });
            side.apply(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::Spec],
            });
        }
        2 if !nodes.is_empty() => side.apply(OutlineMutation::UpdateNodeTitle {
            node_id: nodes[rng.next(nodes.len())],
            title: format!("renamed {step}"),
        }),
        3 if !nodes.is_empty() => side.apply(OutlineMutation::CreateObligation {
            obligation_id: None,
            node_id: nodes[rng.next(nodes.len())],
            kind: KIND_REQUIREMENT.into(),
            after_id: None,
            before: false,
            section: None,
            body: format!("must {step}"),
            phase: "requirements".into(),
        }),
        4 if !obligations.is_empty() => {
            let id = obligations[rng.next(obligations.len())];
            if rng.next(2) == 0 {
                side.apply(OutlineMutation::UpdateObligationBody {
                    obligation_id: id,
                    body: format!("edited {step}"),
                })
            } else {
                side.apply(OutlineMutation::DeleteObligation { obligation_id: id })
            }
        }
        5 if nodes.len() > 3 => side.apply(OutlineMutation::DeleteNode {
            node_id: nodes[rng.next(nodes.len())],
        }),
        _ => {}
    }
}

#[test]
fn applied_changes_are_not_logged() {
    let (mut a, mut b) = pair();
    random_edit(&a, &mut Lcg(7), 0);
    let b_before = last_seq(&b.conn()).unwrap();
    sync(&mut a, &mut b);
    assert_eq!(last_seq(&b.conn()).unwrap(), b_before);
    assert_eq!(dump(&a.conn()), dump(&b.conn()));
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn changes_applied_from_a_client_reach_the_others_but_not_it() {
    let (a, b) = pair();
    let list_id = a.fleet.list_outline_lists().unwrap()[0].id;
    a.apply(OutlineMutation::CreateNode {
        node_id: None,
        list_id,
        parent_id: None,
        anchor_id: None,
        position: CreatePosition::Below,
        title: "from a".into(),
    });
    // Installing created the triggers: the edit is logged, as an insert.
    assert!(last_seq(&a.conn()).unwrap() > a.cursor, "the edit was not logged");
    let changes = export_changes(&a.conn(), a.cursor).unwrap();
    assert!(changes.iter().any(|c| c.table == "nodes" && c.before.is_none()), "no node insert logged");
    // `b` is the hub; `a` is client "one".
    let hub_before = last_seq(&b.conn()).unwrap();
    apply_changes_from(&mut b.conn_mut(), &changes, "one").unwrap();
    assert!(last_seq(&b.conn()).unwrap() > hub_before, "logged at the hub");
    assert!(export_changes_for(&b.conn(), hub_before, Some("one")).unwrap().is_empty(), "no echo");
    let others = export_changes_for(&b.conn(), hub_before, Some("two")).unwrap();
    assert_eq!(others.len(), changes.len());
    assert_eq!(export_changes(&b.conn(), hub_before).unwrap().len(), changes.len());
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn a_row_changed_on_both_sides_is_a_conflict_and_the_sender_wins() {
    let (mut a, mut b) = pair();
    let list_id = a.fleet.list_outline_lists().unwrap()[0].id;
    let node = Uuid::new_v4();
    a.apply(OutlineMutation::CreateNode {
        node_id: Some(node),
        list_id,
        parent_id: None,
        anchor_id: None,
        position: CreatePosition::Below,
        title: "shared".into(),
    });
    assert!(sync(&mut a, &mut b).is_empty());
    a.apply(OutlineMutation::UpdateNodeTitle {
        node_id: node,
        title: "app".into(),
    });
    b.apply(OutlineMutation::UpdateNodeTitle {
        node_id: node,
        title: "cloud".into(),
    });
    let conflicts = sync(&mut a, &mut b);
    assert!(
        conflicts.iter().any(|c| c.table == "nodes" && c.node_id == Some(node)),
        "{conflicts:?}"
    );
    assert_eq!(dump(&a.conn()), dump(&b.conn()));
    let title: String = b
        .conn()
        .query_row("SELECT title FROM nodes WHERE id = ?1", [node.as_bytes().to_vec()], |r| r.get(0))
        .unwrap();
    assert_eq!(title, "app");
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn random_edits_on_both_sides_stay_equal() {
    let (mut a, mut b) = pair();
    let mut rng = Lcg(0x5eed);
    for round in 0..12 {
        for step in 0..5 {
            random_edit(&a, &mut rng, round * 100 + step);
            random_edit(&b, &mut rng, round * 100 + 50 + step);
        }
        sync(&mut a, &mut b);
        assert_eq!(dump(&a.conn()), dump(&b.conn()), "diverged after round {round}");
    }
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

/// Seeding a node's replica snapshots the user's database on the
/// orchestrator and restores it in the sandbox while the supervisor waits.
/// Both were once the paced backup (5 pages, then 100 ms): 74–87 s for a
/// real 7 MB database. A few-megabyte copy now takes well under a second.
#[test]
fn a_snapshot_and_its_restore_copy_megabytes_at_once() {
    let root = temp_root("snap-speed");
    let db = root.join("big.db");
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE blobs (b BLOB); PRAGMA page_size = 4096;").unwrap();
        let chunk = vec![7u8; 4000];
        let tx = conn.unchecked_transaction().unwrap();
        for _ in 0..2000 {
            tx.execute("INSERT INTO blobs (b) VALUES (?1)", [&chunk]).unwrap();
        }
        tx.commit().unwrap();
    }
    let pages: i64 = Connection::open(&db).unwrap().query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
    assert!(pages >= 2000, "{pages} pages: the paced copy would take 40 s");

    let started = std::time::Instant::now();
    snapshot(&db, &root.join("snap.db")).unwrap();
    restore(&root.join("snap.db"), &root.join("restored.db")).unwrap();
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(10), "snapshot and restore took {took:?}");
    let rows: i64 = Connection::open(root.join("restored.db"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 2000);
    let _ = std::fs::remove_dir_all(&root);
}

/// A pass's `learn_outputs` row never updates (a trigger refuses it), but the
/// receiving side's own `learn_completes_pass` trigger makes that row when the
/// feed moves the node to `done`, so the sender's row then arrives over one
/// that differs in its timestamp or content: the sender's version replaces it
/// instead of the whole sync failing.
#[test]
fn a_learn_output_the_receiver_made_itself_is_replaced_by_the_senders() {
    let (mut a, mut b) = pair();
    let list_id = a.fleet.list_outline_lists().unwrap()[0].id;
    let node = Uuid::new_v4();
    a.apply(OutlineMutation::CreateNode {
        node_id: Some(node),
        list_id,
        parent_id: None,
        anchor_id: None,
        position: CreatePosition::Below,
        title: "learned".into(),
    });
    assert!(sync(&mut a, &mut b).is_empty());
    let blob = node.as_bytes().to_vec();
    let insert = "INSERT INTO learn_outputs (node_id, pass, content, at) VALUES (?1, 1, ?2, ?3)";
    a.conn().execute(insert, rusqlite::params![blob, "from the sender", 1000]).unwrap();
    b.conn().execute(insert, rusqlite::params![blob, "made by the trigger", 2000]).unwrap();
    let conflicts = sync(&mut a, &mut b);
    assert!(conflicts.iter().any(|c| c.table == "learn_outputs"), "{conflicts:?}");
    let content: String = b
        .conn()
        .query_row("SELECT content FROM learn_outputs WHERE node_id = ?1 AND pass = 1", [blob], |r| r.get(0))
        .unwrap();
    assert_eq!(content, "from the sender");
    assert_eq!(dump(&a.conn()), dump(&b.conn()));
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

/// Swapping two obligations' ordinals on one side must not cost the other
/// side the plan-step links of either: the receiver evicts the row holding an
/// ordinal the incoming change needs, and deleting it cascades to its links.
#[test]
fn swapping_obligation_ordinals_keeps_plan_step_links() {
    let (mut a, mut b) = pair();
    let list_id = a.fleet.list_outline_lists().unwrap()[0].id;
    let node = Uuid::new_v4();
    a.apply(OutlineMutation::CreateNode {
        node_id: Some(node),
        list_id,
        parent_id: None,
        anchor_id: None,
        position: CreatePosition::Below,
        title: "n".into(),
    });
    a.apply(OutlineMutation::EnableCapabilities {
        node_id: node,
        capabilities: vec![Capability::Spec],
    });
    for body in ["first", "second"] {
        a.apply(OutlineMutation::CreateObligation {
            obligation_id: None,
            node_id: node,
            kind: KIND_REQUIREMENT.into(),
            after_id: None,
            before: false,
            section: None,
            body: body.into(),
            phase: "requirements".into(),
        });
    }
    let step = Uuid::new_v4();
    a.apply(OutlineMutation::CreatePlanStep {
        step_id: Some(step),
        node_id: node,
        after_id: None,
        before: false,
        body: "step".into(),
    });
    let obligations = a.ids("SELECT id FROM node_obligations ORDER BY ordinal");
    for id in &obligations {
        a.apply(OutlineMutation::LinkPlanStepObligation {
            step_id: step,
            obligation_id: *id,
        });
    }
    sync(&mut a, &mut b);
    let links = |side: &Side| side.ids("SELECT obligation_id FROM node_plan_step_obligations ORDER BY 1");
    assert_eq!(links(&b).len(), 2);

    // The swap, through a spare ordinal as the unique index requires.
    let conn = a.conn();
    let (x, y) = (obligations[0].as_bytes().to_vec(), obligations[1].as_bytes().to_vec());
    let ordinal = |id: &Vec<u8>| -> i64 {
        conn.query_row("SELECT ordinal FROM node_obligations WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    };
    let (ox, oy) = (ordinal(&x), ordinal(&y));
    for (id, to) in [(&x, 99), (&y, ox), (&x, oy)] {
        conn.execute("UPDATE node_obligations SET ordinal = ?1 WHERE id = ?2", rusqlite::params![to, id])
            .unwrap();
    }
    drop(conn);
    sync(&mut a, &mut b);

    assert_eq!(links(&a).len(), 2, "the sender kept its links");
    assert_eq!(links(&b).len(), 2, "the receiver lost links to evicted obligations");
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn every_synced_table_has_an_owner_rule() {
    let a = alone("owner");
    let conn = a.conn();
    for table in SYNCED_TABLES {
        let Some(info) = table_info(&conn, table).unwrap() else {
            continue;
        };
        let owner = owner_expr(table, &info.columns, "NEW", "");
        assert_eq!(
            owner == "NULL",
            UNOWNED_TABLES.contains(table),
            "{table}: give it an owner in `owner_expr`, or list it in UNOWNED_TABLES with a rule in `slice::Scope`"
        );
    }
    let _ = std::fs::remove_dir_all(&a.root);
}

/// `root` ⟶ (`node` ⟶ `child`, `sibling`), with an obligation on each of the
/// first three, a plan step on `node` and `sibling`, and a conversation with
/// a turn on `node`, on `sibling`, and on the project.
struct Tree {
    root: Uuid,
    node: Uuid,
    sibling: Uuid,
    child: Uuid,
    node_conversation: Uuid,
    sibling_conversation: Uuid,
}

fn create_node(side: &Side, parent: Option<Uuid>, title: &str) -> Uuid {
    let list_id = side.fleet.list_outline_lists().unwrap()[0].id;
    let node = Uuid::new_v4();
    side.apply(OutlineMutation::CreateNode {
        node_id: Some(node),
        list_id,
        parent_id: parent,
        anchor_id: None,
        position: CreatePosition::Below,
        title: title.into(),
    });
    side.apply(OutlineMutation::EnableCapabilities {
        node_id: node,
        capabilities: vec![Capability::Spec, Capability::Lifecycle],
    });
    node
}

fn obligation(side: &Side, node: Uuid, body: &str) {
    obligation_of(side, node, KIND_REQUIREMENT, body);
}

fn obligation_of(side: &Side, node: Uuid, kind: &str, body: &str) {
    side.apply(OutlineMutation::CreateObligation {
        obligation_id: None,
        node_id: node,
        kind: kind.into(),
        after_id: None,
        before: false,
        section: None,
        body: body.into(),
        phase: "requirements".into(),
    });
}

fn conversation(side: &Side, focus: crate::conversation::Focus, says: &str) -> Uuid {
    use crate::conversation::{ConversationRepo, ProtocolKind, TurnRole};
    let conn = side.conn();
    let repo = ConversationRepo::new(&conn);
    let c = repo.create(focus, ProtocolKind::Outline, None, None, None).unwrap();
    repo.append_turn(c.id, TurnRole::User, says).unwrap();
    c.id
}

fn tree(side: &Side) -> Tree {
    use crate::conversation::Focus;
    let root = create_node(side, None, "root");
    let node = create_node(side, Some(root), "node");
    let sibling = create_node(side, Some(root), "sibling");
    let child = create_node(side, Some(node), "child");
    obligation_of(side, root, crate::outline::KIND_CONSTRAINT, "root constraint");
    obligation(side, node, "node requirement");
    // The node carries a tag holding the root's constraints: how it receives
    // them (nothing comes through the outline).
    side.apply(OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Tags] });
    crate::relationships::define_holding_tag(&side.conn(), "Root", "The root's scope", root, 0).unwrap();
    side.apply(OutlineMutation::SetNodeTags { node_id: node, tags: vec!["Root".into()] });
    obligation(side, sibling, "sibling requirement");
    for (n, body) in [(node, "node step"), (sibling, "sibling step")] {
        side.apply(OutlineMutation::CreatePlanStep { step_id: None, node_id: n, after_id: None, before: false, body: body.into() });
    }
    let node_conversation = conversation(side, Focus::Node(node), "node turn");
    let sibling_conversation = conversation(side, Focus::Node(sibling), "sibling turn");
    conversation(side, Focus::Project, "project turn");
    Tree { root, node, sibling, child, node_conversation, sibling_conversation }
}

fn texts(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let mut out: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
    out.sort();
    out
}

/// One tree and one pair of stores for everything a node's slice, scoped feed
/// and confinement do with it.
#[test]
fn a_node_slice_feed_and_confined_writes_cover_the_node_and_what_it_carries() {
    let (a, b) = pair();
    let t = tree(&a);

    // Step "slice contents": a slice holds the node and what it inherits, and
    // nothing else.
    {
        let out = a.root.join("slice.db");
        let info = slice::snapshot_slice(a.fleet.paths().db(), t.node, &out).unwrap();
        assert_eq!(info.slice_id, format!("{}/{}", t.root, t.node), "slice contents");
        assert_eq!(info.last_seq, last_seq(&a.conn()).unwrap(), "slice contents");

        let conn = Connection::open(&out).unwrap();
        assert_eq!(texts(&conn, "SELECT title FROM nodes"), ["node", "root"], "slice contents");
        assert_eq!(texts(&conn, "SELECT body FROM node_obligations"), ["node requirement", "root constraint"], "slice contents");
        assert_eq!(texts(&conn, "SELECT body FROM node_plan_steps"), ["node step"], "slice contents");
        assert_eq!(texts(&conn, "SELECT body FROM conversation_turns"), ["node turn"], "slice contents");
        assert_eq!(texts(&conn, "SELECT slug FROM lists").len(), 1, "slice contents");
        let logged: i64 = conn.query_row("SELECT COUNT(*) FROM sync_changes", [], |r| r.get(0)).unwrap();
        assert_eq!(logged, 0, "slice contents: a slice starts with an empty change log");
        assert_eq!(slice::slice_info(&conn).unwrap(), Some(info), "slice contents");
        // Its triggers are back: a write is logged.
        conn.execute("UPDATE nodes SET title = 'renamed' WHERE id = ?1", [t.node.as_bytes().to_vec()]).unwrap();
        assert_eq!(last_seq(&conn).unwrap(), 1, "slice contents: the slice's triggers are back");
    }

    // Step "referenced row": a slice copies a row outside it that a row in it
    // references.
    {
        // A verdict on the node's obligation, recorded in the sibling's conversation.
        let conn = a.conn();
        let obligation: Vec<u8> = conn
            .query_row("SELECT id FROM node_obligations WHERE node_id = ?1", [t.node.as_bytes().to_vec()], |r| r.get(0))
            .unwrap();
        conn.execute(
            "INSERT INTO obligation_verdicts (node_id, obligation_id, conversation_id, status, evidence, created_at)
             VALUES (?1, ?2, ?3, 'verified', 'seen', 0)",
            rusqlite::params![t.node.as_bytes().to_vec(), obligation, t.sibling_conversation.as_bytes().to_vec()],
        )
        .unwrap();
        let out = a.root.join("slice-referenced.db");
        slice::snapshot_slice(a.fleet.paths().db(), t.node, &out).unwrap();
        let slice = Connection::open(&out).unwrap();
        assert_eq!(texts(&slice, "SELECT evidence FROM obligation_verdicts"), ["seen"], "referenced row");
        let conversations: i64 = slice.query_row("SELECT COUNT(*) FROM conversations", [], |r| r.get(0)).unwrap();
        assert_eq!(conversations, 2, "referenced row: the node's own and the one its verdict names");
        assert_eq!(texts(&slice, "SELECT body FROM conversation_turns"), ["node turn"], "referenced row: not that one's turns");
    }

    // Step "scoped feed": the node's changes and what its tags carry.
    {
        let after = last_seq(&a.conn()).unwrap();
        obligation(&a, t.root, "new root constraint");
        obligation(&a, t.node, "new node requirement");
        obligation(&a, t.sibling, "new sibling requirement");
        obligation(&a, t.child, "new child requirement");
        {
            use crate::conversation::{ConversationRepo, TurnRole};
            let conn = a.conn();
            let repo = ConversationRepo::new(&conn);
            repo.append_turn(t.node_conversation, TurnRole::Agent, "node reply").unwrap();
            repo.append_turn(t.sibling_conversation, TurnRole::Agent, "sibling reply").unwrap();
        }
        a.apply(OutlineMutation::CreatePlanStep { step_id: None, node_id: t.root, after_id: None, before: false, body: "root step".into() });

        let conn = a.conn();
        let scope = slice::Scope::for_node(&conn, "", t.node).unwrap();
        let changes = export_changes_in(&conn, after, None, Some(&scope)).unwrap();
        let bodies: Vec<String> = changes
            .iter()
            .filter_map(|c| match c.after.as_ref()?.get("body")? {
                SqlValue::Text(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        for expected in ["new node requirement", "new root constraint", "node reply"] {
            assert!(bodies.iter().any(|b| b == expected), "scoped feed: {expected} missing from {bodies:?}");
        }
        for left_out in ["new sibling requirement", "new child requirement", "sibling reply", "root step"] {
            assert!(!bodies.iter().any(|b| b == left_out), "scoped feed: {left_out} in {bodies:?}");
        }
        let everything = export_changes(&conn, after).unwrap();
        assert!(everything.len() > changes.len(), "scoped feed: nothing was left out");
    }

    // Step "resolvers": what a node inherits reads the same from its slice as
    // from the whole database: every resolver the supervisor (and the `pr`,
    // `secrets` and `db` nouns) reads up the ancestor chain.
    {
        a.apply(OutlineMutation::EnableCapabilities {
            node_id: t.root,
            capabilities: vec![Capability::Files, Capability::Agent, Capability::Environment, Capability::LifecycleConfig],
        });
        let out = a.root.join("slice-resolvers.db");
        slice::snapshot_slice(a.fleet.paths().db(), t.node, &out).unwrap();
        let resolve = |conn: &Connection| -> Vec<String> {
            let id = t.node.to_string();
            vec![
                format!("{:?}", crate::relationships::node_tags(conn, t.node, None).unwrap()),
                format!("{:?}", crate::fleet::node_actions::resolve_files_for_node(conn, &id).unwrap()),
                format!("{:?}", crate::fleet::node_actions::resolve_agent_for_node(conn, &id).unwrap()),
                format!("{:?}", crate::environment::resolve(conn, t.node).unwrap()),
                format!("{:?}", crate::lifecycle_config::resolve(conn, t.node, "implement").unwrap()),
                format!("{:?}", crate::outline::ancestor_chain(conn, t.node).unwrap()),
            ]
        };
        let whole = resolve(&a.conn());
        assert!(whole[0].contains("root constraint"), "resolvers: the fixture's tag carries an obligation: {}", whole[0]);
        assert!(whole[1].starts_with("Some"), "resolvers: the fixture inherits Files: {}", whole[1]);
        assert_eq!(resolve(&Connection::open(&out).unwrap()), whole, "resolvers");
    }

    // Step "confined writes": a supervisor's changes outside its node are
    // refused. No earlier step has touched `b`.
    {
        // `b` is the orchestrator, with the same tree.
        let changes = export_changes(&a.conn(), 0).unwrap();
        apply_changes(&mut b.conn_mut(), &changes).unwrap();

        let after = last_seq(&a.conn()).unwrap();
        obligation(&a, t.sibling, "written by the node's supervisor");
        let outside = export_changes(&a.conn(), after).unwrap();
        let err = apply_changes_confined(&mut b.conn_mut(), &outside, "supervisor-x", t.node).unwrap_err();
        assert!(format!("{err:#}").contains("node_obligations"), "confined writes: {err:#}");
        assert!(texts(&b.conn(), "SELECT body FROM node_obligations").iter().all(|s| s != "written by the node's supervisor"), "confined writes: the refused row landed");

        let after = last_seq(&a.conn()).unwrap();
        obligation(&a, t.node, "its own");
        obligation(&a, t.child, "under it");
        let inside = export_changes(&a.conn(), after).unwrap();
        apply_changes_confined(&mut b.conn_mut(), &inside, "supervisor-x", t.node).expect("confined writes: its own node's");
    }

    // Step "links" (last: it deletes a starter link type): a slice carries the
    // links its node starts and every type and tag effect.
    {
        let outgoing = define_and_link(&a, t.node, t.sibling);
        {
            use crate::relationships::{Op, run_op};
            let conn = a.conn();
            run_op(&conn, "user", &Op::Link { type_id: outgoing, from: t.sibling, to: vec![t.node], at: 7 }).unwrap();
            run_op(&conn, "user", &Op::Link { type_id: outgoing, from: t.child, to: vec![t.sibling], at: 8 }).unwrap();
        }
        let out = a.root.join("slice-links.db");
        slice::snapshot_slice(a.fleet.paths().db(), t.node, &out).unwrap();
        let slice = Connection::open(&out).unwrap();
        let links = crate::relationships::links(&slice).unwrap();
        assert_eq!(links.len(), 1, "links: the link the node starts, not the one that ends at it nor another node's");
        assert_eq!((links[0].from, links[0].to), (t.node, t.sibling), "links");
        assert_eq!(crate::relationships::types(&slice).unwrap(), crate::relationships::types(&a.conn()).unwrap(), "links: every type");
        assert_eq!(crate::relationships::tag_effects(&slice).unwrap().len(), 1, "links: every tag effect");
        // A starter the user deleted stays deleted in a slice cut afterwards.
        let blocked = type_named(&a.conn(), "Blocked by").id;
        a.conn().execute("DELETE FROM relationship_types WHERE id = ?1", [blocked.as_bytes().to_vec()]).unwrap();
        let again = a.root.join("slice2.db");
        slice::snapshot_slice(a.fleet.paths().db(), t.node, &again).unwrap();
        assert!(crate::relationships::types(&Connection::open(&again).unwrap()).unwrap().iter().all(|t| t.name != "Blocked by"), "links: a deleted starter came back");
        // The scoped feed is the same rule.
        let conn = a.conn();
        let scope = slice::Scope::for_node(&conn, "", t.node).unwrap();
        let cursor = last_seq(&conn).unwrap();
        crate::relationships::run_op(&conn, "user", &crate::relationships::Op::Link { type_id: outgoing, from: t.node, to: vec![t.child], at: 9 }).unwrap();
        crate::relationships::run_op(&conn, "user", &crate::relationships::Op::Link { type_id: outgoing, from: t.sibling, to: vec![t.child], at: 10 }).unwrap();
        let feed = export_changes_in(&conn, cursor, None, Some(&scope)).unwrap();
        let linked: Vec<_> = feed.iter().filter(|c| c.table == "item_links").collect();
        assert_eq!(linked.len(), 1, "links: the scoped feed");
    }
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

fn log_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM sync_changes", [], |r| r.get(0)).unwrap()
}

#[test]
fn a_snapshot_leaves_the_change_log_out_but_keeps_its_numbering() {
    let a = alone("log-out");
    random_edit(&a, &mut Lcg(3), 0);
    let _ = a.fleet.writer().flush();
    assert!(log_count(&a.conn()) > 0);
    let snap = a.root.join("again.db");
    snapshot(a.fleet.paths().db(), &snap).unwrap();
    let copy = Connection::open(&snap).unwrap();
    assert_eq!(log_count(&copy), 0);
    assert_eq!(last_seq(&copy).unwrap(), last_seq(&a.conn()).unwrap());
    let _ = std::fs::remove_dir_all(&a.root);
}

#[test]
fn pruning_sent_entries_keeps_later_ones_and_the_numbering() {
    let a = alone("prune");
    random_edit(&a, &mut Lcg(5), 0);
    let _ = a.fleet.writer().flush();
    let conn = a.conn();
    let last = last_seq(&conn).unwrap();
    assert!(log_count(&conn) > 0);
    let deleted = prune_sent(&conn, last).unwrap();
    assert!(deleted > 0);
    assert_eq!(log_count(&conn), 0);
    assert_eq!(last_seq(&conn).unwrap(), last, "numbering must not start over");
    assert!(export_changes(&conn, 0).unwrap().is_empty());
    drop(conn);
    // A later change is numbered after it and is the only one left to send.
    let list_id = a.fleet.list_outline_lists().unwrap()[0].id;
    a.apply(OutlineMutation::CreateNode {
        node_id: None,
        list_id,
        parent_id: None,
        anchor_id: None,
        position: CreatePosition::Below,
        title: "later".into(),
    });
    let conn = a.conn();
    assert!(last_seq(&conn).unwrap() > last);
    assert!(!export_changes(&conn, last).unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&a.root);
}

#[test]
fn a_change_the_receiver_refuses_is_recorded_and_the_rest_apply() {
    let (a, b) = pair();
    let list_id = a.fleet.list_outline_lists().unwrap()[0].id;
    for title in ["good one", "good two"] {
        a.apply(OutlineMutation::CreateNode {
            node_id: None,
            list_id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: title.into(),
        });
    }
    let mut changes = export_changes(&a.conn(), a.cursor).unwrap();
    let good = changes.len();
    assert!(good >= 2);
    // A node row with none of the required columns: the insert is refused.
    let mut key = Row::new();
    key.insert("id".into(), SqlValue::Blob("00112233445566778899aabbccddeeff".into()));
    changes.insert(
        1,
        Change { seq: 999, node_id: None, table: "nodes".into(), key: key.clone(), before: None, after: Some(key) },
    );
    let report = apply_changes_from(&mut b.conn_mut(), &changes, "one").unwrap();
    assert_eq!(report.rejected, 1);
    assert_eq!(report.applied, good);
    assert_eq!(report.reject_errors.len(), 1);
    assert!(report.reject_errors[0].starts_with("nodes:"), "{:?}", report.reject_errors);
    let (seq, tbl, op): (i64, String, String) = b
        .conn()
        .query_row("SELECT seq, tbl, op FROM sync_rejects", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    assert_eq!((seq, tbl.as_str(), op.as_str()), (999, "nodes", "insert"));
    let titles: i64 = b
        .conn()
        .query_row("SELECT COUNT(*) FROM nodes WHERE title IN ('good one', 'good two')", [], |r| r.get(0))
        .unwrap();
    assert_eq!(titles, 2, "the rows around the bad one applied");
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

/// A request the app writes reaches the other side (it is a synced table), is
/// in the node's slice and not its sibling's, and its consumption travels back.
#[test]
fn a_node_request_syncs_slices_and_its_consumption_comes_back() {
    let (mut a, mut b) = pair();
    let t = tree(&a);
    let at = 1_000;
    let mine = crate::node_requests::record(&a.conn(), t.node, crate::node_requests::KIND_FRESH_SESSION, "app", at).unwrap();
    crate::node_requests::record(&a.conn(), t.sibling, crate::node_requests::KIND_RUN, "app", at).unwrap();
    assert!(sync(&mut a, &mut b).is_empty());
    assert_eq!(crate::node_requests::pending_for_node(&b.conn(), t.node).unwrap().len(), 1);

    let out = a.root.join("slice.db");
    slice::snapshot_slice(a.fleet.paths().db(), t.node, &out).unwrap();
    let conn = Connection::open(&out).unwrap();
    assert_eq!(texts(&conn, "SELECT kind FROM node_requests"), ["fresh_session"], "only the node's own request");

    assert!(crate::node_requests::consume(&b.conn(), mine, "supervisor", 2_000).unwrap());
    assert!(sync(&mut b, &mut a).is_empty());
    let seen = crate::node_requests::list_for_node(&a.conn(), t.node).unwrap();
    assert_eq!(seen[0].consumed_at, Some(2_000));
    assert_eq!(seen[0].consumed_by.as_deref(), Some("supervisor"));
    let journaled: i64 = a
        .conn()
        .query_row("SELECT COUNT(*) FROM journey_changes WHERE tbl = 'node_requests'", [], |r| r.get(0))
        .unwrap();
    assert!(journaled >= 2, "a node-scoped trigger journals the writes: {journaled}");
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

/// Migrate removes a node's `cloud_nodes` row on the app; a late update of the
/// old row from the other side (the orchestrator marking its context, a
/// supervisor's last push) must not insert it again naming a sandbox that is
/// gone. The removal also reaches the other side.
#[test]
fn a_late_update_of_a_removed_cloud_node_row_does_not_bring_it_back() {
    let (mut a, mut b) = pair();
    let node = create_node(&a, None, "n");
    crate::cloud_nodes::upsert(&a.conn(), node, "old-sandbox", "alice", 1).unwrap();
    sync(&mut a, &mut b);
    assert!(crate::cloud_nodes::get(&b.conn(), node).unwrap().is_some(), "the row reached the other side");

    // The other side updates the row (a late push) while the app removes it.
    crate::cloud_nodes::mark_context_changed(&b.conn(), node, 99).unwrap();
    crate::cloud_nodes::remove(&a.conn(), node).unwrap();

    // The app's removal goes up and the other side's update comes down.
    let up = export_changes(&a.conn(), a.cursor).unwrap();
    a.cursor = up.iter().map(|c| c.seq).max().unwrap_or(a.cursor);
    let down = export_changes(&b.conn(), b.cursor).unwrap();
    b.cursor = down.iter().map(|c| c.seq).max().unwrap_or(b.cursor);
    assert!(down.iter().any(|c| c.table == "cloud_nodes"), "the update is in the feed");
    let report = apply_changes(&mut a.conn_mut(), &down).unwrap();
    assert_eq!(report.revival_dropped, vec![node], "the dropped revival is reported");
    assert!(
        crate::cloud_nodes::get(&a.conn(), node).unwrap().is_none(),
        "the removed row is not created again from a pull"
    );
    apply_changes(&mut b.conn_mut(), &up).unwrap();
    assert!(crate::cloud_nodes::get(&b.conn(), node).unwrap().is_none(), "the removal reached the other side");
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn attribution_and_misses_sync_with_their_lesson() {
    use crate::lessons::{self, Attribution, NewLesson, misses};

    let (mut source, mut target) = pair();
    let node = create_node(&source, None, "Review evidence");
    let (lesson, miss) = {
        let conn = source.conn();
        let lesson = lessons::record(&conn, &NewLesson {
            node_id: node,
            source: lessons::SOURCE_REVIEW.into(),
            category: lessons::CATEGORY_UPSTREAM_WRONG.into(),
            summary: "A missed check".into(),
            attribution: Attribution { origin_phase: Some("active".into()), cost_turns: Some(3), ..Default::default() },
            ..Default::default()
        }).unwrap();
        let miss = misses::Miss {
            phase: "review".into(), round: Some(1), reviewer: Some("risk".into()),
            lens: Some("correctness".into()), cause: "shallow_review".into(),
        };
        assert!(misses::record(&conn, lesson.id, &miss).unwrap());
        let row_id: String = conn
            .query_row(
                "SELECT row_id FROM journey_changes WHERE tbl = 'lesson_misses' AND op = 'insert'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let row = crate::journey_rows::fetch_row(&conn, "lesson_misses", &row_id)
            .unwrap()
            .expect("journey resolves the recorded review miss");
        assert_eq!(row["cause"], miss.cause);
        (lesson, miss)
    };
    sync(&mut source, &mut target);
    let conn = target.conn();
    assert_eq!(lessons::get(&conn, lesson.id).unwrap().unwrap(), lesson);
    assert_eq!(misses::list(&conn, lesson.id).unwrap(), [miss]);
}


#[test]
fn confined_context_catalog_requires_an_owned_turn_and_preserves_the_first_sample() {
    use crate::context_versions::{self, Part, Stamp};
    use crate::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
    use tod_agent::{AgentLaunchOptions, AgentPlatform};

    let (mut source, mut target) = pair();
    let node = create_node(&source, None, "Opening context");
    sync(&mut source, &mut target);
    let mut receiver = target.conn_mut();
    let sender = source.conn();
    let cursor = last_seq(&sender).unwrap();
    let conversation = Uuid::new_v4();
    let repo = ConversationRepo::new(&sender);
    repo.create_with_id(conversation, Focus::Node(node), ProtocolKind::Phase, None, None, None)
        .unwrap();
    let seq = repo.append_turn(conversation, TurnRole::User, "Review this.").unwrap().seq;
    let stamp = Stamp {
        phase: "review".into(),
        launch: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
        overlay_commit: None,
        parts: vec![Part {
            kind: "bundle".into(),
            name: "review".into(),
            hash: Some("fixture-content".into()),
            tokens: 31,
            grown_guidance: true,
        }],
        tokens: 31,
    };
    let version = context_versions::record(&sender, conversation, seq, &stamp).unwrap();
    let changes = export_changes(&sender, cursor).unwrap();
    let catalog_only: Vec<_> = changes.iter()
        .filter(|change| context_versions::CATALOG_TABLES.contains(&change.table.as_str()))
        .cloned()
        .collect();
    let error = apply_changes_confined(&mut receiver, &catalog_only, "worker", node).unwrap_err();
    assert!(error.to_string().contains("unreferenced context catalog entry"));

    let mut changed = changes.clone();
    let part = changed.iter_mut().find(|change| change.table == "context_version_parts").unwrap();
    part.after.as_mut().unwrap().insert("hash".into(), SqlValue::Text("wrong hash".into()));
    let error = apply_changes_confined(&mut receiver, &changed, "worker", node).unwrap_err();
    assert!(error.to_string().contains("does not match its manifest"));
    assert!(context_versions::parts(&receiver, &version).unwrap().is_empty());

    let report = apply_changes_confined(&mut receiver, &changes, "worker", node).unwrap();
    assert_eq!(report.rejected, 0);
    assert_eq!(context_versions::current(&receiver, conversation).unwrap(), Some(version.clone()));
    let part = changed.iter_mut().find(|change| change.table == "context_version_parts").unwrap();
    part.after.as_mut().unwrap().insert("tokens".into(), SqlValue::Integer(99));
    apply_changes_confined(&mut receiver, &changed, "worker", node).unwrap();
    assert_eq!(context_versions::parts(&receiver, &version).unwrap(), stamp.parts);
}

/// A store of its own, seeded on its own (not from a snapshot).
fn alone(tag: &str) -> Side {
    let root = temp_root(tag);
    let fleet = FleetStore::open_without_reload(&root).unwrap();
    fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
    fleet.writer().flush().unwrap();
    Side::new(root, fleet)
}

fn type_named(conn: &Connection, name: &str) -> crate::relationships::RelationshipType {
    crate::relationships::types(conn).unwrap().into_iter().find(|t| t.name == name).unwrap()
}

fn define_and_link(side: &Side, from: Uuid, to: Uuid) -> Uuid {
    use crate::relationships::{Effect, Op, run_op};
    let conn = side.conn();
    let id = Uuid::new_v4();
    run_op(&conn, "user", &Op::DefineType {
        id, name: "Shares interaction with".into(), reverse_name: "Shares interaction with".into(),
        effect: Effect::None, from_kinds: vec![], to_kinds: vec![], at: 5,
    })
    .unwrap();
    run_op(&conn, "user", &Op::Link { type_id: id, from, to: vec![to], at: 6 }).unwrap();
    id
}

#[test]
fn a_link_and_its_type_sync_between_databases() {
    let (mut a, mut b) = pair();
    let from = create_node(&a, None, "from");
    let to = create_node(&a, None, "to");
    sync(&mut a, &mut b);
    let type_id = define_and_link(&a, from, to);
    let conflicts = sync(&mut a, &mut b);
    assert!(conflicts.is_empty(), "{conflicts:?}");
    let conn = b.conn();
    assert_eq!(type_named(&conn, "Shares interaction with").id, type_id);
    let links = crate::relationships::links(&conn).unwrap();
    assert_eq!((links.len(), links[0].from, links[0].to, links[0].type_id), (1, from, to, type_id));
    // Unlinking on the other side comes back too.
    conn.execute("DELETE FROM item_links", []).unwrap();
    sync(&mut a, &mut b);
    assert!(crate::relationships::links(&a.conn()).unwrap().is_empty());
    assert_eq!(dump(&a.conn()), dump(&b.conn()));
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn two_databases_that_seed_alone_hold_the_same_starters_and_stay_one_set_after_a_sync() {
    let (mut a, mut b) = (alone("rel-a"), alone("rel-b"));
    let (ta, tb) = (crate::relationships::types(&a.conn()).unwrap(), crate::relationships::types(&b.conn()).unwrap());
    assert_eq!(ta.len(), 4);
    assert_eq!(ta, tb, "the starters have the same ids in both");
    assert_eq!(
        crate::relationships::tag_effects(&a.conn()).unwrap(),
        crate::relationships::tag_effects(&b.conn()).unwrap()
    );
    // What each logged of its own seeding, and the user's type, reach the other.
    a.cursor = 0;
    b.cursor = 0;
    define_and_link_type_only(&a);
    sync(&mut a, &mut b);
    assert_eq!(crate::relationships::types(&b.conn()).unwrap().len(), 5);
    assert_eq!(crate::relationships::types(&a.conn()).unwrap().len(), 5);
    assert_eq!(dump(&a.conn())["relationship_types"], dump(&b.conn())["relationship_types"]);
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

fn define_and_link_type_only(side: &Side) {
    use crate::relationships::{Effect, Op, run_op};
    run_op(&side.conn(), "user", &Op::DefineType {
        id: Uuid::new_v4(), name: "Mine".into(), reverse_name: "Mine back".into(),
        effect: Effect::None, from_kinds: vec![], to_kinds: vec![], at: 5,
    })
    .unwrap();
}

fn rejects(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM sync_rejects", [], |r| r.get(0)).unwrap_or(0)
}

#[test]
fn links_with_random_ids_are_rekeyed_by_the_migration() {
    let a = alone("rekey-links");
    let conn = a.conn();
    let (from, to) = (create_node(&a, None, "x"), create_node(&a, None, "y"));
    let exercised = type_named(&conn, "Exercised by").id;
    let old = Uuid::new_v4();
    conn.execute(
        "INSERT INTO item_links (id, type_id, from_node, to_node, created_by, created_at) VALUES (?1, ?2, ?3, ?4, 'user', 1)",
        rusqlite::params![old.as_bytes().to_vec(), exercised.as_bytes().to_vec(), from.as_bytes().to_vec(), to.as_bytes().to_vec()],
    )
    .unwrap();
    let before = last_seq(&conn).unwrap();
    crate::relationships::migrate_162(&conn).unwrap();
    let links = crate::relationships::links(&conn).unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].id, crate::relationships::link_id(exercised, from, to));
    assert!(last_seq(&conn).unwrap() > before, "the rewrite is in the change log, so other copies follow");
    let _ = std::fs::remove_dir_all(&a.root);
}

/// Syncs until nothing moves, as repeated rounds of the app and its hub do.
fn settle(a: &mut Side, b: &mut Side) {
    for _ in 0..3 {
        sync(a, b);
    }
}

/// A reject is reported by name, not only counted.
fn assert_no_rejects(a: &Side, b: &Side, step: &str) {
    for (name, side) in [("a", a), ("b", b)] {
        let conn = side.conn();
        let mut stmt = conn.prepare("SELECT tbl || ' ' || op || ' ' || row_key || ': ' || error FROM sync_rejects").unwrap();
        let rejected: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert!(rejected.is_empty(), "{step}: rejects on {name}: {rejected:#?}");
    }
}

fn assert_equal_with_no_rejects(a: &Side, b: &Side) {
    assert_eq!(rejects(&a.conn()), 0, "rejects on a");
    assert_eq!(rejects(&b.conn()), 0, "rejects on b");
    assert_eq!(dump(&a.conn()), dump(&b.conn()));
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Everything here is made on both machines while they are apart, then merged
/// by the same syncs: what is one thing becomes one row, what is two stays two,
/// and nothing is rejected.
#[test]
fn things_made_on_two_machines_apart_merge_into_one_or_stay_two_with_no_rejects() {
    use crate::outline::repos::NodeRepo;
    use crate::relationships::{Op, link_id, run_op};
    let (mut a, mut b) = pair();

    // Setup: the tasks both machines already have, and one overlay task each.
    let from = create_node(&a, None, "from");
    let to = create_node(&a, None, "to");
    let shared = create_node(&a, None, "shared task");
    let reviewed = create_node(&a, None, "reviewed");
    let summarized = create_node(&a, None, "has a summary");
    let overlay_one = create_node(&a, None, "overlay one");
    let overlay_two = create_node(&b, None, "overlay two");
    settle(&mut a, &mut b);
    assert_no_rejects(&a, &b, "setup");

    // Apart: two different tasks named alike (made before the "Work" list, so
    // both go in the seeded one).
    let one = create_node(&a, None, "Fix login");
    let two = create_node(&b, None, "Fix login");
    assert_ne!(one, two, "tasks named alike");

    // Apart: slugs that differ only in case.
    let x = create_node(&a, None, "x");
    let y = create_node(&b, None, "y");
    a.conn().execute("UPDATE nodes SET slug = 'Shared' WHERE id = ?1", [x.as_bytes().to_vec()]).unwrap();
    b.conn().execute("UPDATE nodes SET slug = 'shared' WHERE id = ?1", [y.as_bytes().to_vec()]).unwrap();

    // Apart: the same list, with a different node in each.
    for side in [&a, &b] {
        side.apply(OutlineMutation::CreateList { slug: "Work".into(), title: "Work".into() });
    }
    let list = |side: &Side| side.fleet.list_outline_lists().unwrap().into_iter().find(|l| l.slug == "Work").unwrap().id;
    assert_eq!(list(&a), list(&b), "same list: the id comes from the slug");
    for (side, title) in [(&a, "from a"), (&b, "from b")] {
        side.apply(OutlineMutation::CreateNode {
            node_id: None,
            list_id: list(side),
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Below,
            title: title.into(),
        });
    }

    // Apart: obligations and plan steps added at the same place.
    for (side, text) in [(&a, "from a"), (&b, "from b")] {
        obligation(side, shared, text);
        side.apply(OutlineMutation::CreatePlanStep {
            step_id: None,
            node_id: shared,
            after_id: None,
            before: false,
            body: text.into(),
        });
    }

    // Apart: findings numbered alike.
    for (side, text) in [(&a, "finding a"), (&b, "finding b")] {
        side.conn()
            .execute(
                "INSERT INTO review_findings (id, node_id, seq, summary, status, created_at, updated_at)
                 VALUES (?1, ?2, 1, ?3, 'open', 1, 1)",
                rusqlite::params![Uuid::new_v4().as_bytes().to_vec(), reviewed.as_bytes().to_vec(), text],
            )
            .unwrap();
    }

    // Apart: a node's content of one type.
    NodeRepo::new(&a.conn()).set_extra_content(summarized, "summary", "written on a").unwrap();
    NodeRepo::new(&b.conn()).set_extra_content(summarized, "summary", "written on b").unwrap();

    // Apart: each machine links the same pair; one also links another.
    let exercised = type_named(&a.conn(), "Exercised by").id;
    for (side, at) in [(&a, 10), (&b, 11)] {
        run_op(&side.conn(), "user", &Op::Link { type_id: exercised, from, to: vec![to], at }).unwrap();
    }
    run_op(&b.conn(), "agent", &Op::Link { type_id: exercised, from: to, to: vec![from], at: 12 }).unwrap();

    // Apart: the same tag effect.
    for (side, at) in [(&a, 1), (&b, 2)] {
        run_op(&side.conn(), "user", &Op::PutTagEffect {
            tag: "Dense".into(), obligation_id: "CON-DENSE-01".into(),
            obligation_text: "Fit more on screen".into(), applies_to_kinds: vec![], kind: None, phase: None, at,
        })
        .unwrap();
    }

    // Apart: two open overlay reviews for one project.
    for (side, node) in [(&a, overlay_one), (&b, overlay_two)] {
        side.conn()
            .execute(
                "INSERT INTO overlay_reviews (node_id, project, repository, upstream, evidence, created_at)
                 VALUES (?1, 'proj', 'repo', 'abc', '[]', 1)",
                [node.as_bytes().to_vec()],
            )
            .unwrap();
    }

    // Links and tag effects are one row after two syncs.
    sync(&mut a, &mut b);
    sync(&mut a, &mut b);
    assert_no_rejects(&a, &b, "after two syncs");
    for side in [&a, &b] {
        let links = crate::relationships::links(&side.conn()).unwrap();
        assert_eq!(links.len(), 2, "same link: {links:?}");
        assert!(links.iter().any(|l| l.id == link_id(exercised, from, to)), "same link: {links:?}");
        let effects = crate::relationships::tag_effects(&side.conn()).unwrap();
        assert_eq!(effects.iter().filter(|e| e.tag == "Dense").count(), 1, "same tag effect");
    }
    assert_eq!(dump(&a.conn())["item_links"], dump(&b.conn())["item_links"], "same link");
    assert_eq!(dump(&a.conn())["tag_effects"], dump(&b.conn())["tag_effects"], "same tag effect");

    // The rest is checked once nothing moves any more.
    sync(&mut a, &mut b);
    assert_no_rejects(&a, &b, "after three syncs");
    assert_eq!(dump(&a.conn()), dump(&b.conn()), "the copies differ after three syncs");
    for side in [&a, &b] {
        let conn = side.conn();
        // Same list made twice: one list, both nodes.
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM lists WHERE slug = 'Work'"), 1, "same list");
        assert_eq!(side.fleet.flatten_outline(list(side)).unwrap().len(), 2, "same list: its nodes stay two");
        // Two different tasks named alike keep both.
        assert_eq!(count(&conn, "SELECT COUNT(*) FROM nodes WHERE title = 'Fix login'"), 2, "tasks named alike");
        assert_eq!(count(&conn, "SELECT COUNT(DISTINCT lower(slug)) FROM nodes WHERE title = 'Fix login'"), 2, "tasks named alike");
        // Obligations and plan steps added at the same place all stay.
        for table in ["node_obligations", "node_plan_steps"] {
            let here = format!(
                "FROM {table} WHERE node_id = x'{}' AND body IN ('from a', 'from b')",
                shared.simple()
            );
            assert_eq!(count(&conn, &format!("SELECT COUNT(*) {here}")), 2, "same place: {table}");
            assert_eq!(count(&conn, &format!("SELECT COUNT(DISTINCT ordinal) {here}")), 2, "same place: {table} ordinals");
        }
        // Findings numbered alike all stay.
        let findings = format!("SELECT COUNT(DISTINCT seq) FROM review_findings WHERE node_id = x'{}'", reviewed.simple());
        assert_eq!(count(&conn, &findings), 2, "findings numbered alike");
    }
    // A slug that differs only in case is not a reject, and both stay distinct.
    assert_eq!(count(&a.conn(), "SELECT COUNT(DISTINCT lower(slug)) FROM nodes WHERE id IN (SELECT id FROM nodes WHERE title IN ('x', 'y'))"), 2, "slugs differing in case");
    // One content of one type is one row.
    let summaries = format!(
        "SELECT COUNT(*) FROM node_extra_content WHERE node_id = x'{}' AND content_type = 'summary'",
        summarized.simple()
    );
    assert_eq!(count(&a.conn(), &summaries), 1, "same content type");
    // Two open overlay reviews: the smaller node's stays.
    let kept: Vec<u8> = a.conn().query_row("SELECT node_id FROM overlay_reviews", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, [overlay_one, overlay_two].iter().min().unwrap().as_bytes().to_vec(), "overlay reviews");

    // Last: unlinking on one side removes the one row on both.
    let id = link_id(exercised, from, to);
    run_op(&a.conn(), "user", &Op::Unlink { id }).unwrap();
    sync(&mut a, &mut b);
    sync(&mut a, &mut b);
    assert_eq!(crate::relationships::links(&b.conn()).unwrap().len(), 1, "unlink");
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

/// Every unique constraint of a synced table beyond its primary key is in
/// `natural_ids::AUDIT`, which the doc prints: a new one has to be decided.
#[test]
fn every_unique_constraint_of_a_synced_table_is_audited() {
    let a = alone("audit");
    let conn = a.conn();
    let mut found = std::collections::BTreeSet::new();
    for table in SYNCED_TABLES {
        let mut stmt = conn
            .prepare("SELECT COUNT(*) FROM pragma_index_list(?1) WHERE \"unique\" = 1 AND origin != 'pk'")
            .unwrap();
        let n: i64 = stmt.query_row([table], |r| r.get(0)).unwrap();
        if n > 0 {
            found.insert(table.to_string());
        }
    }
    let audited: std::collections::BTreeSet<String> =
        crate::natural_ids::AUDIT.iter().map(|a| a.table.to_string()).collect();
    assert_eq!(found, audited, "a synced table's unique constraint is missing from natural_ids::AUDIT (or the reverse)");
    for entry in crate::natural_ids::AUDIT {
        assert!(SYNCED_TABLES.contains(&entry.table), "{} is not synced", entry.table);
    }
    let _ = std::fs::remove_dir_all(&a.root);
}

#[test]
fn the_same_lesson_miss_case_and_review_stay_made_on_two_machines_are_one_row_each() {
    use crate::lessons::{self, NewLesson, misses::Miss};
    let (mut a, mut b) = pair();
    let node = create_node(&a, None, "learns");
    sync(&mut a, &mut b);
    let conversation = Uuid::new_v4();
    for side in [&a, &b] {
        let conn = side.conn();
        let lesson = lessons::record_once(
            &conn,
            &NewLesson {
                node_id: node,
                source: lessons::SOURCE_REVIEW.into(),
                category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
                summary: "handle it".into(),
                ..Default::default()
            },
            "review:finding-1",
        )
        .unwrap()
        .unwrap();
        lessons::misses::record(
            &conn,
            lesson.id,
            &Miss { phase: "review".into(), round: None, reviewer: None, lens: None, cause: "missed".into() },
        )
        .unwrap();
        crate::efficiency::put_case(
            &conn,
            lesson.id,
            &crate::efficiency::Case {
                node,
                conversation,
                first_turn: 1,
                last_turn: 4,
                calls: Some(3),
                cost_tokens: Some(100),
                estimated: false,
            },
        )
        .unwrap();
        crate::review_capture::enqueue(&conn, node, "review", 10, 20).unwrap();
    }
    settle(&mut a, &mut b);
    assert_equal_with_no_rejects(&a, &b);
    for side in [&a, &b] {
        let conn = side.conn();
        for table in ["improvement_lessons", "lesson_misses", "efficiency_cases", "review_stays"] {
            assert_eq!(count(&conn, &format!("SELECT COUNT(*) FROM {table}")), 1, "{table}");
        }
    }
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn lessons_for_one_event_with_random_ids_are_settled_by_the_smaller_key_on_both_machines() {
    let (mut a, mut b) = pair();
    let node = create_node(&a, None, "old lessons");
    sync(&mut a, &mut b);
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    for (side, id) in [(&a, ids[0]), (&b, ids[1])] {
        side.conn()
            .execute(
                "INSERT INTO improvement_lessons (id, node_id, source, category, summary, created_at, updated_at, event_key)
                 VALUES (?1, ?2, 'review', 'app_should_handle', 'old', 1, 1, 'review:legacy')",
                rusqlite::params![id.as_bytes().to_vec(), node.as_bytes().to_vec()],
            )
            .unwrap();
    }
    settle(&mut a, &mut b);
    assert_equal_with_no_rejects(&a, &b);
    let kept: Vec<Vec<u8>> = {
        let conn = a.conn();
        let mut stmt = conn.prepare("SELECT id FROM improvement_lessons").unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0], ids.iter().min().unwrap().as_bytes().to_vec());
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn rows_with_random_ids_are_rekeyed_by_the_migration_and_the_other_copy_follows() {
    use crate::natural_ids as ids;
    let (mut a, mut b) = pair();
    let node = create_node(&a, None, "rekeyed");
    let conversation = conversation(&a, crate::conversation::Focus::Node(node), "hello");
    sync(&mut a, &mut b);
    let conn = a.conn();
    let random = || Uuid::new_v4().as_bytes().to_vec();
    let (n, c) = (node.as_bytes().to_vec(), conversation.as_bytes().to_vec());
    conn.execute(
        "INSERT INTO node_extra_content (id, node_id, content_type, body, updated_at) VALUES (?1, ?2, 'summary', 'b', 1)",
        rusqlite::params![random(), n],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO review_stays (id, node_id, phase, start_at, end_at) VALUES (?1, ?2, 'review', 5, 6)",
        rusqlite::params![random(), n],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO review_turn_heads (id, node_id, conversation_id, seq, edge, at, evidence)
         VALUES (?1, ?2, ?3, 1, 'before', 1, '{}')",
        rusqlite::params![random(), n, c],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO improvement_cases (id, node_id, event_key, evidence, at) VALUES (?1, ?2, 'k', '{}', 1)",
        rusqlite::params![random(), n],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO session_lookups (id, node_id, conversation_id, session, kind, lookup_key, calls, estimated_tokens, ended_at, profiled_at)
         VALUES (?1, ?2, ?3, 's', 'file', 'f', 1, 1, 1, 1)",
        rusqlite::params![random(), n, c],
    )
    .unwrap();
    sync(&mut a, &mut b);
    let before = last_seq(&conn).unwrap();
    ids::migrate_163(&conn).unwrap();
    assert!(last_seq(&conn).unwrap() > before, "the rewrite is in the change log, so the other copy follows");
    let id = |sql: &str| -> Vec<u8> { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        id("SELECT id FROM node_extra_content WHERE content_type = 'summary'"),
        ids::extra_content_id(node, "summary").as_bytes()
    );
    assert_eq!(id("SELECT id FROM review_stays"), ids::review_stay_id(node, "review", 5).as_bytes());
    assert_eq!(id("SELECT id FROM improvement_cases"), ids::improvement_case_id(node, "k").as_bytes());
    assert_eq!(id("SELECT id FROM review_turn_heads"), ids::review_turn_head_id(conversation, 1, "before").as_bytes());
    assert_eq!(id("SELECT id FROM session_lookups"), ids::session_lookup_id(conversation, "s", "file", "f").as_bytes());
    settle(&mut a, &mut b);
    assert_equal_with_no_rejects(&a, &b);
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn a_list_with_a_random_id_is_rekeyed_with_its_outline_entries_and_the_other_copy_follows() {
    use crate::natural_ids as ids;
    let (mut a, mut b) = pair();
    create_node(&a, None, "in the list");
    let list = a.fleet.list_outline_lists().unwrap()[0].clone();
    // Put the list back to a random id, as stores made before this step have.
    let conn = a.conn();
    let random = Uuid::new_v4();
    conn.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
    conn.execute("UPDATE lists SET id = ?1", [random.as_bytes().to_vec()]).unwrap();
    conn.execute("UPDATE outline_entries SET list_id = ?1", [random.as_bytes().to_vec()]).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    settle(&mut a, &mut b);
    ids::migrate_163(&conn).unwrap();
    let now: Vec<u8> = conn.query_row("SELECT id FROM lists", [], |r| r.get(0)).unwrap();
    assert_eq!(now, ids::list_id(&list.slug).as_bytes());
    settle(&mut a, &mut b);
    assert_eq!(rejects(&b.conn()), 0);
    assert_eq!(count(&b.conn(), "SELECT COUNT(*) FROM lists"), 1);
    assert_eq!(
        count(&b.conn(), "SELECT COUNT(*) FROM outline_entries"),
        count(&a.conn(), "SELECT COUNT(*) FROM outline_entries")
    );
    assert_eq!(dump(&a.conn()), dump(&b.conn()));
    let _ = std::fs::remove_dir_all(&a.root);
    let _ = std::fs::remove_dir_all(&b.root);
}

#[test]
fn copying_a_nodes_capabilities_copies_every_content_type() {
    use crate::outline::repos::NodeRepo;
    let a = alone("copy-content");
    let (from, to) = (create_node(&a, None, "source"), create_node(&a, None, "target"));
    let conn = a.conn();
    let repo = NodeRepo::new(&conn);
    repo.set_extra_content(from, "summary", "s").unwrap();
    repo.set_extra_content(from, "notes", "n").unwrap();
    crate::outline::resolve::copy_capabilities(&conn, from, to).unwrap();
    assert_eq!(
        count(&conn, &format!("SELECT COUNT(*) FROM node_extra_content WHERE node_id = x'{}'", to.simple())),
        2,
        "the copy used one id for every row and the OR IGNORE dropped all but the first"
    );
    let _ = std::fs::remove_dir_all(&a.root);
}

#[test]
fn opening_again_leaves_right_triggers_alone_and_repairs_wrong_ones() {
    let conn = Connection::open_in_memory().unwrap();
    crate::fleet::schema::apply_migrations(&conn).unwrap();
    let triggers = || -> Vec<(String, String)> {
        conn.prepare("SELECT name, sql FROM sqlite_master WHERE type = 'trigger' ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    let version = || conn.query_row("PRAGMA schema_version", [], |r| r.get::<_, i64>(0)).unwrap();
    let (wanted, before) = (triggers(), version());
    crate::fleet::schema::apply_migrations(&conn).unwrap();
    assert_eq!(version(), before, "opening an up-to-date database rewrote its schema");

    conn.execute_batch(
        "DROP TRIGGER trg_sync_nodes_insert;
         DROP TRIGGER trg_sync_nodes_update;
         CREATE TRIGGER trg_sync_nodes_update AFTER UPDATE ON nodes BEGIN SELECT 1; END;",
    )
    .unwrap();
    crate::fleet::schema::apply_migrations(&conn).unwrap();
    assert!(triggers() == wanted, "a missing or outdated trigger was not put right");
}
