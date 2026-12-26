//! What a task implements of a product definition (`doc/redesign/product-definitions.md`,
//! REQ-PRODUCT-02), and the revisions of an obligation that make "changed"
//! mean something (REQ-SPEC-01).
//!
//! **Revisions** (`obligation_revisions`, schema v165). Each edit of an
//! obligation's text is a new revision: a trigger on `node_obligations` writes
//! revision 1 when the obligation is made and the next number whenever its body
//! changes, so every write path (the app, `tod-cli`, an undo, a sync) is
//! covered and none can forget. A row's id is the obligation's id and the
//! revision number, so two copies that make the same revision make one row, and
//! the table is synced like the obligation (owned by the obligation's node).
//!
//! **Verdicts record the revision they checked** (`obligation_verdicts.revision`),
//! set when the verdict is written. For a product obligation that gives three
//! states ([`State`]): *not implemented* (no passing verdict at any revision),
//! *changed* (its current revision is newer than the newest one a passing
//! verdict checked) and *current*. A passing verdict stays a passing verdict
//! for this purpose when it is later reopened (an obligation reworded after it
//! was verified reopens it): reopening withdraws the verdict from the task that
//! owned it, it does not make the product forget what was once built.
//!
//! **Choosing** (`node_chosen_obligations`, schema v165). A task receives no
//! obligation of a product it implements; it chooses which, and the choice is
//! a link by id (never a copy), as a tag carries an obligation. The link
//! records the revision chosen. The task's gates count a chosen obligation
//! as one of its own ([`crate::verification::VerdictRepo::standings`]), and
//! the task's verdicts on it are the product obligation's verdicts, which is
//! how they reach the product item. The product lists the not-implemented and
//! changed obligations no open task has chosen ([`unclaimed`]).

use crate::outline::repos::{NodeRepo, ObligationRepo};
use crate::outline::repos::obligations::NodeObligation;
use crate::outline::types::Capability;
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use crate::relationships::derived_id;
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS obligation_revisions (
        id            TEXT PRIMARY KEY NOT NULL,
        node_id       BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        obligation_id BLOB NOT NULL REFERENCES node_obligations(id) ON DELETE CASCADE,
        revision      INTEGER NOT NULL,
        body          TEXT NOT NULL,
        created_at    INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_obligation_revisions_obligation ON obligation_revisions(obligation_id, revision);
    CREATE TABLE IF NOT EXISTS node_chosen_obligations (
        id            BLOB PRIMARY KEY NOT NULL,
        node_id       BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        obligation_id BLOB NOT NULL REFERENCES node_obligations(id) ON DELETE CASCADE,
        product_node  BLOB NOT NULL,
        revision      INTEGER NOT NULL,
        chosen_by     TEXT NOT NULL,
        created_at    INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_chosen_obligations_node ON node_chosen_obligations(node_id);
    CREATE INDEX IF NOT EXISTS idx_chosen_obligations_obligation ON node_chosen_obligations(obligation_id);
";

/// The triggers that write revisions. They stand down while a sync is being
/// applied (`sync_state.suppress`): the sender's own revision rows arrive in
/// the same feed, and a revision the receiver made itself would be a second,
/// diverging copy (`sync::tests::random_edits_on_both_sides_stay_equal`).
/// `OR IGNORE` plus the check against the latest body keep a local write
/// idempotent. Compared with what the store holds on every open
/// (`sync::ensure_triggers`), so a store made before this rule gets it.
const REVISION_TRIGGERS: [(&str, &str); 3] = [
    (
        "trg_obligation_revisions_insert",
        "CREATE TRIGGER trg_obligation_revisions_insert AFTER INSERT ON node_obligations
    WHEN (SELECT suppress FROM sync_state WHERE id = 1) = 0 BEGIN
        INSERT OR IGNORE INTO obligation_revisions (id, node_id, obligation_id, revision, body, created_at)
        VALUES (lower(hex(NEW.id)) || '-1', NEW.node_id, NEW.id, 1, NEW.body, NEW.created_at);
    END",
    ),
    (
        "trg_obligation_revisions_body",
        "CREATE TRIGGER trg_obligation_revisions_body AFTER UPDATE OF body ON node_obligations
    WHEN OLD.body IS NOT NEW.body AND (SELECT suppress FROM sync_state WHERE id = 1) = 0 BEGIN
        INSERT OR IGNORE INTO obligation_revisions (id, node_id, obligation_id, revision, body, created_at)
        SELECT lower(hex(NEW.id)) || '-' || (latest + 1), NEW.node_id, NEW.id, latest + 1, NEW.body, NEW.updated_at
        FROM (
            SELECT COALESCE(MAX(revision), 0) AS latest,
                   (SELECT r.body FROM obligation_revisions r WHERE r.obligation_id = NEW.id
                    ORDER BY r.revision DESC LIMIT 1) AS last_body
            FROM obligation_revisions WHERE obligation_id = NEW.id
        )
        WHERE last_body IS NOT NEW.body;
    END",
    ),
    (
        "trg_obligation_revisions_node",
        "CREATE TRIGGER trg_obligation_revisions_node AFTER UPDATE OF node_id ON node_obligations
    WHEN OLD.node_id IS NOT NEW.node_id AND (SELECT suppress FROM sync_state WHERE id = 1) = 0 BEGIN
        UPDATE obligation_revisions SET node_id = NEW.node_id WHERE obligation_id = NEW.id;
    END",
    ),
];

const SYNC_STATE: &str = "
    CREATE TABLE IF NOT EXISTS sync_state (
        id       INTEGER PRIMARY KEY CHECK (id = 1),
        suppress INTEGER NOT NULL DEFAULT 0
    );
    INSERT OR IGNORE INTO sync_state (id, suppress) VALUES (1, 0);
";

/// Make the tables and the revision triggers, and give an obligation that has
/// no revision yet its first. Idempotent; run on every open (`ensure`) as well
/// as by the v165 step, so a store that skipped the step has them.
pub fn ensure(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_TABLES)?;
    let has_revision = conn
        .prepare("SELECT 1 FROM pragma_table_info('obligation_verdicts') WHERE name = 'revision'")?
        .exists([])?;
    if !has_revision {
        conn.execute_batch("ALTER TABLE obligation_verdicts ADD COLUMN revision INTEGER;")?;
    }
    conn.execute_batch(SYNC_STATE)?;
    let triggers = REVISION_TRIGGERS.map(|(name, create)| (name.to_string(), Some(create.to_string())));
    crate::sync::ensure_triggers(conn, &triggers)?;
    conn.execute_batch(&crate::journey_changes::chosen_obligations_triggers_sql())?;
    Ok(())
}

/// Schema step 165: revision 1 for every obligation that exists, and the
/// verdicts already recorded checked revision 1 (the only one there was).
/// Each copy writes the same rows itself (same ids, same timestamps), so it is
/// not sent.
pub fn migrate_165(conn: &Connection) -> Result<()> {
    ensure(conn)?;
    let has_state = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sync_state'")?
        .exists([])?;
    if has_state {
        conn.execute("UPDATE sync_state SET suppress = 1", [])?;
    }
    let done = (|| -> Result<()> {
        conn.execute(
            "INSERT OR IGNORE INTO obligation_revisions (id, node_id, obligation_id, revision, body, created_at)
             SELECT lower(hex(id)) || '-1', node_id, id, 1, body, created_at FROM node_obligations",
            [],
        )?;
        conn.execute("UPDATE obligation_verdicts SET revision = 1 WHERE revision IS NULL", [])?;
        Ok(())
    })();
    if has_state {
        conn.execute("UPDATE sync_state SET suppress = 0", [])?;
    }
    done
}

/// A chosen link's id: a function of the task and the obligation, so the same
/// choice made on two machines is one row.
pub fn chosen_id(task: Uuid, obligation: Uuid) -> Uuid {
    derived_id(b"tod:node_chosen_obligation", &[task.as_bytes(), obligation.as_bytes()])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    pub revision: i64,
    pub body: String,
    pub created_at: i64,
}

/// Every revision of an obligation, oldest first.
pub fn revisions(conn: &Connection, obligation: Uuid) -> Result<Vec<Revision>> {
    let mut stmt = conn
        .prepare("SELECT revision, body, created_at FROM obligation_revisions WHERE obligation_id = ?1 ORDER BY revision")?;
    let rows = stmt
        .query_map(params![uuid_to_blob(obligation)], |row| {
            Ok(Revision { revision: row.get(0)?, body: row.get(1)?, created_at: row.get(2)? })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The obligation's current revision number (1 when none was recorded).
pub fn current_revision(conn: &Connection, obligation: Uuid) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(revision), 1) FROM obligation_revisions WHERE obligation_id = ?1",
        params![uuid_to_blob(obligation)],
        |row| row.get(0),
    )?)
}

/// The newest revision a passing verdict checked, on any node.
pub fn verified_revision(conn: &Connection, obligation: Uuid) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MAX(COALESCE(revision, 1)) FROM obligation_verdicts WHERE obligation_id = ?1 AND status = 'verified'",
        params![uuid_to_blob(obligation)],
        |row| row.get(0),
    )?)
}

/// Where a product obligation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No passing verdict at any revision.
    NotImplemented,
    /// The current revision is newer than the newest one verified.
    Changed,
    Current,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::NotImplemented => "not implemented",
            Self::Changed => "changed",
            Self::Current => "current",
        }
    }

    pub fn of(current: i64, verified: Option<i64>) -> Self {
        match verified {
            None => Self::NotImplemented,
            Some(verified) if verified < current => Self::Changed,
            Some(_) => Self::Current,
        }
    }

    /// Whether the obligation still has work to do (what a change set takes).
    pub fn needs_work(self) -> bool {
        !matches!(self, Self::Current)
    }
}

/// One obligation of a product item with where it stands and who has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductObligation {
    pub id: Uuid,
    pub kind: String,
    pub body: String,
    pub current_revision: i64,
    pub verified_revision: Option<i64>,
    pub state: State,
    /// The body at the verified revision, for a changed obligation.
    pub verified_body: Option<String>,
    /// The open tasks that have chosen it.
    pub chosen_by: Vec<Uuid>,
}

/// Whether `node` is a product definition: it holds obligations (the Spec
/// capability) and runs no lifecycle, which is what makes a node a work item.
pub fn is_product(conn: &Connection, node: Uuid) -> Result<bool> {
    let capabilities = NodeRepo::new(conn).list_capabilities(node)?;
    Ok(capabilities.contains(&Capability::Spec) && !capabilities.contains(&Capability::Lifecycle))
}

/// Whether the task is not done.
fn is_open(conn: &Connection, task: Uuid) -> Result<bool> {
    let state: Option<String> = conn
        .query_row("SELECT state FROM node_lifecycle WHERE node_id = ?1", params![uuid_to_blob(task)], |row| row.get(0))
        .optional()?;
    Ok(state.is_some_and(|state| state != "done"))
}

fn chosen_by_open_tasks(conn: &Connection, obligation: Uuid) -> Result<Vec<Uuid>> {
    let mut stmt = conn.prepare(
        "SELECT c.node_id FROM node_chosen_obligations c
         JOIN node_lifecycle l ON l.node_id = c.node_id
         WHERE c.obligation_id = ?1 AND l.state != 'done' ORDER BY c.created_at, c.node_id",
    )?;
    let rows = stmt
        .query_map(params![uuid_to_blob(obligation)], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn describe(conn: &Connection, obligation: NodeObligation) -> Result<ProductObligation> {
    let current = current_revision(conn, obligation.id)?;
    let verified = verified_revision(conn, obligation.id)?;
    let state = State::of(current, verified);
    let verified_body = match (state, verified) {
        (State::Changed, Some(at)) => revisions(conn, obligation.id)?.into_iter().find(|r| r.revision == at).map(|r| r.body),
        _ => None,
    };
    Ok(ProductObligation {
        id: obligation.id,
        kind: obligation.kind,
        body: obligation.body,
        current_revision: current,
        verified_revision: verified,
        state,
        verified_body,
        chosen_by: chosen_by_open_tasks(conn, obligation.id)?,
    })
}

/// Each obligation of a product item with where it stands, in the item's order.
pub fn product_obligations(conn: &Connection, product: Uuid) -> Result<Vec<ProductObligation>> {
    ObligationRepo::new(conn).list_for_node(product)?.into_iter().map(|o| describe(conn, o)).collect()
}

/// The not-implemented and changed obligations no open task has chosen.
pub fn unclaimed(conn: &Connection, product: Uuid) -> Result<Vec<ProductObligation>> {
    Ok(product_obligations(conn, product)?.into_iter().filter(|o| o.state.needs_work() && o.chosen_by.is_empty()).collect())
}

/// One obligation a task chose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub obligation: Uuid,
    pub product: Uuid,
    /// The revision chosen.
    pub revision: i64,
    /// The revision now.
    pub current_revision: i64,
    pub body: String,
    pub kind: String,
    /// The newest revision this task's own passing verdict checked.
    pub verified_revision: Option<i64>,
}

/// The obligations `task` chose, oldest choice first.
pub fn chosen_for_task(conn: &Connection, task: Uuid) -> Result<Vec<Chosen>> {
    let mut stmt = conn.prepare(
        "SELECT c.obligation_id, c.product_node, c.revision, o.body, o.kind,
                (SELECT MAX(COALESCE(v.revision, 1)) FROM obligation_verdicts v
                 WHERE v.node_id = c.node_id AND v.obligation_id = c.obligation_id AND v.status = 'verified')
         FROM node_chosen_obligations c JOIN node_obligations o ON o.id = c.obligation_id
         WHERE c.node_id = ?1 ORDER BY c.created_at, o.kind, o.ordinal",
    )?;
    let rows = stmt
        .query_map(params![uuid_to_blob(task)], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<i64>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(obligation, product, revision, body, kind, verified)| {
            let obligation = blob_to_uuid_sql(&obligation)?;
            Ok(Chosen {
                obligation,
                product: blob_to_uuid_sql(&product)?,
                revision,
                current_revision: current_revision(conn, obligation)?,
                body,
                kind,
                verified_revision: verified,
            })
        })
        .collect()
}

/// The obligations `task` chose, as the rows themselves (what the gates count).
pub fn chosen_obligations(conn: &Connection, task: Uuid) -> Result<Vec<NodeObligation>> {
    let repo = ObligationRepo::new(conn);
    let mut out = Vec::new();
    for chosen in chosen_for_task(conn, task)? {
        if let Some(row) = repo.get(chosen.obligation)? {
            out.push(row);
        }
    }
    Ok(out)
}

/// What a task's gates count: its own obligations, then the product
/// obligations it chose.
pub fn owed_obligations(conn: &Connection, task: Uuid) -> Result<Vec<NodeObligation>> {
    let mut owed = ObligationRepo::new(conn).list_for_node(task)?;
    owed.extend(chosen_obligations(conn, task)?);
    Ok(owed)
}

/// Every task (open or done) that chose `obligation`, with the revision it chose.
pub fn chosen_by(conn: &Connection, obligation: Uuid) -> Result<Vec<(Uuid, i64)>> {
    let mut stmt = conn
        .prepare("SELECT node_id, revision FROM node_chosen_obligations WHERE obligation_id = ?1 ORDER BY created_at, node_id")?;
    let rows = stmt
        .query_map(params![uuid_to_blob(obligation)], |row| Ok((blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?, row.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The picker's data: the product's obligations as they stand for `task`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picker {
    pub task: Uuid,
    pub product: Uuid,
    /// Every obligation of the product, with whether `task` has chosen it.
    pub rows: Vec<PickerRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickerRow {
    pub obligation: ProductObligation,
    pub chosen: bool,
    /// The revision the task chose, when it did.
    pub chosen_revision: Option<i64>,
    /// What changed since the verified revision, for a changed obligation.
    pub difference: Vec<Segment>,
}

pub fn picker(conn: &Connection, task: Uuid, product: Uuid) -> Result<Picker> {
    let chosen: HashMap<Uuid, i64> = chosen_for_task(conn, task)?.into_iter().map(|c| (c.obligation, c.revision)).collect();
    let rows = product_obligations(conn, product)?
        .into_iter()
        .map(|obligation| PickerRow {
            chosen: chosen.contains_key(&obligation.id),
            chosen_revision: chosen.get(&obligation.id).copied(),
            difference: obligation.verified_body.as_deref().map(|old| diff(old, &obligation.body)).unwrap_or_default(),
            obligation,
        })
        .collect();
    Ok(Picker { task, product, rows })
}

/// The product items `task` could choose from: those it chose from, and any
/// it is linked to by a relationship that reads from the task.
pub fn products_of(conn: &Connection, task: Uuid) -> Result<Vec<Uuid>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT product_node FROM node_chosen_obligations WHERE node_id = ?1
         UNION SELECT to_node FROM item_links WHERE from_node = ?1
         UNION SELECT from_node FROM item_links WHERE to_node = ?1",
    )?;
    let rows = stmt
        .query_map(params![uuid_to_blob(task)], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for node in rows {
        if seen.insert(node) && is_product(conn, node)? {
            out.push(node);
        }
    }
    Ok(out)
}

/// A piece of a word difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub change: Change,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Same,
    Removed,
    Added,
}

/// The difference between two texts by word (longest common subsequence), as
/// runs of unchanged, removed and added words. Deterministic, no model.
pub fn diff(old: &str, new: &str) -> Vec<Segment> {
    let a: Vec<&str> = old.split_whitespace().collect();
    let b: Vec<&str> = new.split_whitespace().collect();
    let mut table = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            table[i][j] = if a[i] == b[j] { table[i + 1][j + 1] + 1 } else { table[i + 1][j].max(table[i][j + 1]) };
        }
    }
    let mut out: Vec<Segment> = Vec::new();
    let mut push = |change: Change, word: &str| match out.last_mut() {
        Some(last) if last.change == change => {
            last.text.push(' ');
            last.text.push_str(word);
        }
        _ => out.push(Segment { change, text: word.to_string() }),
    };
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            push(Change::Same, a[i]);
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            push(Change::Removed, a[i]);
            i += 1;
        } else {
            push(Change::Added, b[j]);
            j += 1;
        }
    }
    for word in &a[i..] {
        push(Change::Removed, word);
    }
    for word in &b[j..] {
        push(Change::Added, word);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Choose obligations of product items for a task. Chosen ones stay.
    Choose { task: Uuid, obligations: Vec<Uuid>, at: i64 },
    /// Take every not-implemented and changed obligation of `product` that
    /// the task has not already chosen.
    TakeChangeSet { task: Uuid, product: Uuid, at: i64 },
    /// Stop implementing these (the link goes; verdicts already recorded stay).
    Unchoose { task: Uuid, obligations: Vec<Uuid> },
}

fn choose(conn: &Connection, actor: &str, task: Uuid, obligations: &[Uuid], at: i64) -> Result<usize> {
    if NodeRepo::new(conn).get(task)?.is_none() {
        bail!("there is no node {task} to implement obligations");
    }
    if !NodeRepo::new(conn).list_capabilities(task)?.contains(&Capability::Lifecycle) {
        bail!("{task} is not a work item (it has no lifecycle), so it cannot implement obligations");
    }
    let repo = ObligationRepo::new(conn);
    let mut made = 0;
    for id in obligations {
        let Some(row) = repo.get(*id)? else { bail!("there is no obligation {id}") };
        if row.node_id == task {
            bail!("obligation {id} is the task's own; it does not need choosing");
        }
        if !is_product(conn, row.node_id)? {
            bail!("obligation {id} belongs to a node that is not a product definition, so a task cannot choose it");
        }
        let revision = current_revision(conn, *id)?;
        made += conn.execute(
            "INSERT OR IGNORE INTO node_chosen_obligations (id, node_id, obligation_id, product_node, revision, chosen_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![uuid_to_blob(chosen_id(task, *id)), uuid_to_blob(task), uuid_to_blob(*id), uuid_to_blob(row.node_id), revision, actor, at],
        )?;
    }
    Ok(made)
}

pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    use serde_json::json;
    match op {
        Op::Choose { task, obligations, at } => {
            let made = choose(conn, actor, *task, obligations, *at)?;
            Ok(json!({ "chosen": made }))
        }
        Op::TakeChangeSet { task, product, at } => {
            if !is_product(conn, *product)? {
                bail!("{product} is not a product definition, so it has no change set");
            }
            let wanted: Vec<Uuid> = product_obligations(conn, *product)?
                .into_iter()
                .filter(|o| o.state.needs_work())
                .map(|o| o.id)
                .collect();
            let made = choose(conn, actor, *task, &wanted, *at)?;
            Ok(json!({ "chosen": made, "change_set": wanted.len() }))
        }
        Op::Unchoose { task, obligations } => {
            let mut removed = 0;
            for id in obligations {
                removed += conn.execute(
                    "DELETE FROM node_chosen_obligations WHERE node_id = ?1 AND obligation_id = ?2",
                    params![uuid_to_blob(*task), uuid_to_blob(*id)],
                )?;
            }
            Ok(json!({ "removed": removed }))
        }
    }
}

/// Whether the task is open (exposed for readers that list its choices).
pub fn task_is_open(conn: &Connection, task: Uuid) -> Result<bool> {
    is_open(conn, task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::FleetStore;
    use crate::interview::{ACTOR_USER, InterviewCommand};
    use crate::outline::{CreatePosition, OutlineMutation};
    use crate::verification::VerdictRepo;

    struct Fixture {
        fleet: FleetStore,
        product: Uuid,
        task: Uuid,
        other: Uuid,
        _root: std::path::PathBuf,
    }

    fn fixture() -> Fixture {
        let root = tod_test_util::scratch_dir(format!("tod-implements-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let make = |title: &str, capabilities: Vec<Capability>| {
            let id = Uuid::new_v4();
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
            fleet.enqueue_outline(OutlineMutation::EnableCapabilities { node_id: id, capabilities }).unwrap();
            fleet.flush_on_quit().unwrap();
            id
        };
        let product = make("Query bar", vec![Capability::Spec]);
        let task = make("Task one", vec![Capability::Lifecycle]);
        let other = make("Task two", vec![Capability::Spec, Capability::Lifecycle]);
        Fixture { fleet, product, task, other, _root: root }
    }

    fn obligation(fx: &Fixture, body: &str) -> Uuid {
        let id = Uuid::new_v4();
        fx.fleet
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(id),
                node_id: fx.product,
                kind: "requirement".into(),
                after_id: None,
                before: false,
                section: None,
                body: body.into(),
                phase: "requirements".into(),
            })
            .unwrap();
        id
    }

    fn revise(fx: &Fixture, id: Uuid, body: &str) {
        fx.fleet.enqueue_outline(OutlineMutation::UpdateObligationBody { obligation_id: id, body: body.into() }).unwrap();
    }

    fn verify(fx: &Fixture, task: Uuid, obligation: Uuid) {
        fx.fleet
            .interview(
                ACTOR_USER,
                InterviewCommand::RecordObligationVerdict {
                    node_id: task,
                    obligation_id: obligation,
                    conversation_id: None,
                    status: "verified".into(),
                    evidence: "ran it".into(),
                    method: Some("live".into()),
                    ran: None,
                },
            )
            .unwrap();
    }

    fn run(fx: &Fixture, op: Op) -> Result<serde_json::Value, String> {
        fx.fleet.interview(ACTOR_USER, InterviewCommand::Implements(op)).map_err(|e| format!("{e:#}"))
    }

    fn states(fx: &Fixture) -> Vec<(String, State)> {
        fx.fleet
            .read(|conn| Ok(product_obligations(conn, fx.product)?.into_iter().map(|o| (o.body, o.state)).collect()))
            .unwrap()
    }

    #[test]
    fn each_edit_of_the_text_is_a_revision_and_an_unchanged_save_is_not() {
        let fx = fixture();
        let id = obligation(&fx, "One.");
        revise(&fx, id, "One, revised.");
        revise(&fx, id, "One, revised.");
        revise(&fx, id, "One, revised twice.");
        let all = fx.fleet.read(|conn| revisions(conn, id)).unwrap();
        assert_eq!(all.iter().map(|r| (r.revision, r.body.as_str())).collect::<Vec<_>>(), [(1, "One."), (2, "One, revised."), (3, "One, revised twice.")]);
        assert_eq!(fx.fleet.read(|conn| current_revision(conn, id)).unwrap(), 3);
    }

    #[test]
    fn a_verdict_records_the_revision_it_checked_and_the_obligation_reads_changed_after_a_revision() {
        let fx = fixture();
        let id = obligation(&fx, "Opens on Ctrl+K.");
        assert_eq!(states(&fx)[0].1, State::NotImplemented);
        verify(&fx, fx.task, id);
        assert_eq!(states(&fx)[0].1, State::Current);
        revise(&fx, id, "Opens on Ctrl+K and Cmd+K.");
        let rows = fx.fleet.read(|conn| product_obligations(conn, fx.product)).unwrap();
        assert_eq!((rows[0].state, rows[0].verified_revision, rows[0].current_revision), (State::Changed, Some(1), 2));
        assert_eq!(rows[0].verified_body.as_deref(), Some("Opens on Ctrl+K."));
        // Verifying the new wording makes it current at revision 2.
        verify(&fx, fx.other, id);
        let rows = fx.fleet.read(|conn| product_obligations(conn, fx.product)).unwrap();
        assert_eq!((rows[0].state, rows[0].verified_revision), (State::Current, Some(2)));
    }

    #[test]
    fn the_word_difference_marks_what_was_removed_and_added() {
        let segments = diff("Opens on Ctrl+K.", "Opens on Ctrl+K and Cmd+K.");
        assert!(segments.iter().any(|s| s.change == Change::Added && s.text.contains("Cmd+K")));
        let same: Vec<_> = diff("a b c", "a b c");
        assert_eq!(same, [Segment { change: Change::Same, text: "a b c".into() }]);
    }

    #[test]
    fn the_acceptance_walk_take_the_change_set_remove_one_and_verify() {
        let fx = fixture();
        let old = obligation(&fx, "Old and verified.");
        let revised = obligation(&fx, "Will be revised.");
        let current = obligation(&fx, "Stays current.");
        for id in [old, revised, current] {
            verify(&fx, fx.other, id);
        }
        revise(&fx, revised, "Was revised.");
        let new_one = obligation(&fx, "Brand new.");
        let new_two = obligation(&fx, "Another new one.");
        let by_body = |fx: &Fixture| states(fx).into_iter().collect::<std::collections::HashMap<_, _>>();
        let before = by_body(&fx);
        assert_eq!(before["Brand new."], State::NotImplemented);
        assert_eq!(before["Was revised."], State::Changed);
        assert_eq!(before["Stays current."], State::Current);

        // Nothing is chosen on its own: the task has no obligations of the product.
        assert!(fx.fleet.read(|conn| chosen_for_task(conn, fx.task)).unwrap().is_empty());
        assert_eq!(fx.fleet.read(|conn| unclaimed(conn, fx.product)).unwrap().len(), 3);

        let taken = run(&fx, Op::TakeChangeSet { task: fx.task, product: fx.product, at: 5 }).unwrap();
        assert_eq!(taken["chosen"], 3);
        let chosen = fx.fleet.read(|conn| chosen_for_task(conn, fx.task)).unwrap();
        assert_eq!(chosen.iter().map(|c| c.obligation).collect::<HashSet<_>>(), HashSet::from([revised, new_one, new_two]));
        assert_eq!(chosen.iter().find(|c| c.obligation == revised).unwrap().revision, 2);
        assert!(fx.fleet.read(|conn| unclaimed(conn, fx.product)).unwrap().is_empty());

        // Remove one: the product lists it again.
        run(&fx, Op::Unchoose { task: fx.task, obligations: vec![new_two] }).unwrap();
        let unclaimed_now = fx.fleet.read(|conn| unclaimed(conn, fx.product)).unwrap();
        assert_eq!(unclaimed_now.iter().map(|o| o.id).collect::<Vec<_>>(), [new_two]);

        // The task's gates count what it chose, and no more.
        let standings = fx.fleet.read(|conn| VerdictRepo::new(conn).standings(fx.task)).unwrap();
        assert_eq!(standings.iter().map(|s| s.obligation.id).collect::<HashSet<_>>(), HashSet::from([revised, new_one]));
        assert!(standings.iter().all(|s| s.verdict.is_none()));

        for id in [revised, new_one] {
            verify(&fx, fx.task, id);
        }
        let after = by_body(&fx);
        assert_eq!(after["Was revised."], State::Current);
        assert_eq!(after["Brand new."], State::Current);
        assert_eq!(after["Another new one."], State::NotImplemented);
        let standings = fx.fleet.read(|conn| VerdictRepo::new(conn).standings(fx.task)).unwrap();
        assert!(standings.iter().all(|s| s.is_verified()));
        // Verdicts reach the product item: they are the obligation's own.
        assert_eq!(fx.fleet.read(|conn| verified_revision(conn, revised)).unwrap(), Some(2));
    }

    #[test]
    fn a_task_that_is_done_no_longer_holds_an_obligation_back_from_the_product_list() {
        let fx = fixture();
        let id = obligation(&fx, "Needs doing.");
        run(&fx, Op::Choose { task: fx.task, obligations: vec![id], at: 1 }).unwrap();
        assert!(fx.fleet.read(|conn| unclaimed(conn, fx.product)).unwrap().is_empty());
        fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: fx.task, state: "done".into() }).unwrap();
        fx.fleet.flush_on_quit().unwrap();
        assert_eq!(fx.fleet.read(|conn| unclaimed(conn, fx.product)).unwrap().len(), 1);
    }

    #[test]
    fn only_a_product_obligation_can_be_chosen_by_a_work_item() {
        let fx = fixture();
        let id = obligation(&fx, "Product.");
        let error = run(&fx, Op::Choose { task: fx.product, obligations: vec![id], at: 1 }).unwrap_err();
        assert!(error.contains("not a work item"), "{error}");
        // An obligation of a task is not a product's.
        let task_own = Uuid::new_v4();
        fx.fleet
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(task_own),
                node_id: fx.other,
                kind: "requirement".into(),
                after_id: None,
                before: false,
                section: None,
                body: "Its own.".into(),
                phase: "requirements".into(),
            })
            .unwrap();
        let error = run(&fx, Op::Choose { task: fx.task, obligations: vec![task_own], at: 1 }).unwrap_err();
        assert!(error.contains("not a product definition"), "{error}");
        let error = run(&fx, Op::Choose { task: fx.task, obligations: vec![Uuid::new_v4()], at: 1 }).unwrap_err();
        assert!(error.contains("no obligation"), "{error}");
    }

    #[test]
    fn choosing_twice_is_one_link_and_the_picker_marks_it() {
        let fx = fixture();
        let id = obligation(&fx, "Once.");
        run(&fx, Op::Choose { task: fx.task, obligations: vec![id], at: 1 }).unwrap();
        let again = run(&fx, Op::Choose { task: fx.task, obligations: vec![id], at: 2 }).unwrap();
        assert_eq!(again["chosen"], 0);
        let picker = fx.fleet.read(|conn| picker(conn, fx.task, fx.product)).unwrap();
        assert!(picker.rows[0].chosen);
        assert_eq!(picker.rows[0].chosen_revision, Some(1));
    }

    #[test]
    fn revisions_follow_the_obligation_through_the_store_open_again() {
        let fx = fixture();
        let id = obligation(&fx, "First.");
        revise(&fx, id, "Second.");
        let conn_count = fx.fleet.read(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM obligation_revisions", [], |r| r.get::<_, i64>(0))?)).unwrap();
        assert_eq!(conn_count, 2);
        drop(fx.fleet);
        let fleet = FleetStore::open(&fx._root).unwrap();
        assert_eq!(fleet.read(|conn| revisions(conn, id)).unwrap().len(), 2);
    }
}
