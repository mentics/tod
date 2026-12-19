//! Which running cloud nodes a set of synced changes affects
//! (`doc/cloud-sandboxes/autonomous-nodes.md`, "Changes that affect a
//! running node").
//!
//! A change affects an active node when it touches:
//!
//! - the node itself (any of its rows, but not the bookkeeping in
//!   [`IGNORED_TABLES`]), its tags included;
//! - what one of its own tags gives it: the tag's definition (`tags`: its
//!   description, what item it holds), its effects (`tag_effects`), an
//!   obligation item an effect carries, or an obligation of the item the tag
//!   holds (`node_obligations`). Being under a changed node affects nothing:
//!   obligations are not inherited through the outline;
//! - a node one of its own obligations references with `[[slug]]` (a
//!   reusable component): any of that node's rows.
//!
//! Changes the node's own supervisor sent (origin `supervisor-<node>`) never
//! affect that node: it made them. [`affected`] is pure: the outline is read
//! through [`OutlineView`], which [`SqlOutline`] implements over a
//! connection for the orchestrator.

use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use tod_store::sync::{Change, SqlValue};
use uuid::Uuid;

/// Tables whose changes are never context: they are the node's running
/// bookkeeping, or the conversation between the node and the user, which
/// the supervisor reads as it goes.
pub const IGNORED_TABLES: &[&str] = &[
    "cloud_nodes",
    "waits",
    "node_events",
    "node_timeline",
    "node_suggestions",
    "pr_pushes",
    "node_requests",
    "run_state",
    "decisions",
    "decision_answers",
    "conversations",
    "conversation_openings",
    "conversation_turns",
    "conversation_actions",
    "conversation_flags",
    "conversation_reports",
    "node_agent",
    "node_gate_evaluations",
];

/// Why a change affects a node.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    /// It changed the node's own rows.
    Own,
    /// It changed what one of the node's tags gives it (named as the node
    /// carries it).
    Tag { tag: String },
    /// It changed a node the node's obligations reference.
    Referenced { component: Uuid },
}

/// What [`affected`] needs from the outline and the tags, as they stand
/// after the changes.
pub trait OutlineView {
    /// `node`'s own tags.
    fn tags(&self, node: Uuid) -> Vec<String>;
    /// The item whose constraints `tag` holds, if it holds one.
    fn holder(&self, tag: &str) -> Option<Uuid>;
    /// The obligation items `tag`'s effects carry.
    fn carried(&self, tag: &str) -> Vec<Uuid>;
    /// The nodes `node`'s own obligations reference, other than itself.
    fn referenced(&self, node: Uuid) -> Vec<Uuid>;
}

/// The sync client id a node's supervisor sends as.
pub fn supervisor_client(node: Uuid) -> String {
    format!("supervisor-{node}")
}

/// A text column of a change's row, from its key, after or before image.
fn text(change: &Change, column: &str) -> Vec<String> {
    let mut out = Vec::new();
    for row in [Some(&change.key), change.after.as_ref(), change.before.as_ref()].into_iter().flatten() {
        if let Some(SqlValue::Text(value)) = row.get(column)
            && !out.contains(value)
        {
            out.push(value.clone());
        }
    }
    out
}

/// A uuid column of a change's row (hex-encoded blob).
fn uuid(change: &Change, column: &str) -> Vec<Uuid> {
    let mut out = Vec::new();
    for row in [Some(&change.key), change.after.as_ref(), change.before.as_ref()].into_iter().flatten() {
        if let Some(SqlValue::Blob(hex)) = row.get(column)
            && let Ok(id) = Uuid::parse_str(hex)
            && !out.contains(&id)
        {
            out.push(id);
        }
    }
    out
}

/// For each of `active` that `changes` (all sent by `origin`) affect, why.
/// Nodes nothing affects are left out.
pub fn affected(
    changes: &[Change],
    origin: Option<&str>,
    active: &[Uuid],
    outline: &dyn OutlineView,
) -> BTreeMap<Uuid, BTreeSet<Reason>> {
    let mut out: BTreeMap<Uuid, BTreeSet<Reason>> = BTreeMap::new();
    let relevant: Vec<&Change> = changes.iter().filter(|c| !IGNORED_TABLES.contains(&c.table.as_str())).collect();
    if relevant.is_empty() {
        return out;
    }
    for &node in active {
        if origin.is_some_and(|o| o == supervisor_client(node)) {
            continue;
        }
        let tags = outline.tags(node);
        let holders: Vec<(&String, Uuid)> = tags.iter().filter_map(|t| outline.holder(t).map(|h| (t, h))).collect();
        let carried: Vec<(&String, Vec<Uuid>)> = tags.iter().map(|t| (t, outline.carried(t))).collect();
        let referenced: BTreeSet<Uuid> = outline.referenced(node).into_iter().filter(|r| *r != node).collect();
        let carries = |name: &str| tags.iter().find(|t| t.eq_ignore_ascii_case(name));
        for change in &relevant {
            let mut reasons = Vec::new();
            match change.table.as_str() {
                "tags" => {
                    for name in text(change, "name") {
                        if let Some(tag) = carries(&name) {
                            reasons.push(Reason::Tag { tag: tag.clone() });
                        }
                    }
                }
                "tag_effects" => {
                    for name in text(change, "tag") {
                        if let Some(tag) = carries(&name) {
                            reasons.push(Reason::Tag { tag: tag.clone() });
                        }
                    }
                }
                _ => {}
            }
            if let Some(changed) = change.node_id {
                if changed == node {
                    reasons.push(Reason::Own);
                } else if referenced.contains(&changed) {
                    reasons.push(Reason::Referenced { component: changed });
                } else if change.table == "node_obligations" {
                    for (tag, held) in &holders {
                        if *held == changed {
                            reasons.push(Reason::Tag { tag: (*tag).clone() });
                        }
                    }
                    for id in uuid(change, "id") {
                        for (tag, items) in &carried {
                            if items.contains(&id) {
                                reasons.push(Reason::Tag { tag: (*tag).clone() });
                            }
                        }
                    }
                }
            }
            if !reasons.is_empty() {
                out.entry(node).or_default().extend(reasons);
            }
        }
    }
    out
}

/// [`OutlineView`] over a database. References are resolved from the
/// obligations' text, not the `node_references` cache, which only
/// `OutlineMutation` keeps current (synced rows are applied beneath it).
pub struct SqlOutline<'a>(pub &'a Connection);

impl OutlineView for SqlOutline<'_> {
    fn tags(&self, node: Uuid) -> Vec<String> {
        let raw: Option<String> = self
            .0
            .query_row("SELECT tags FROM node_tags WHERE node_id = ?1", [node.as_bytes().to_vec()], |r| r.get(0))
            .ok();
        raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default()
    }

    fn holder(&self, tag: &str) -> Option<Uuid> {
        let held: Option<Vec<u8>> = self
            .0
            .query_row("SELECT holds_node FROM tags WHERE name = ?1 COLLATE NOCASE", [tag], |r| r.get(0))
            .ok()
            .flatten();
        held.and_then(|b| Uuid::from_slice(&b).ok())
    }

    fn carried(&self, tag: &str) -> Vec<Uuid> {
        self.0
            .prepare("SELECT obligation_ref FROM tag_effects WHERE tag = ?1 COLLATE NOCASE AND obligation_ref IS NOT NULL")
            .and_then(|mut stmt| {
                stmt.query_map([tag], |r| r.get::<_, Vec<u8>>(0))?.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default()
            .into_iter()
            .filter_map(|b| Uuid::from_slice(&b).ok())
            .collect()
    }

    fn referenced(&self, node: Uuid) -> Vec<Uuid> {
        let bodies: Vec<String> = self
            .0
            .prepare("SELECT body FROM node_obligations WHERE node_id = ?1")
            .and_then(|mut stmt| {
                stmt.query_map([node.as_bytes().to_vec()], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()
            })
            .unwrap_or_default();
        let mut out = Vec::new();
        for slug in bodies.iter().flat_map(|b| tod_store::outline::references::referenced_slugs(b)) {
            let id: Option<Vec<u8>> = self
                .0
                .query_row("SELECT id FROM nodes WHERE lower(slug) = lower(?1)", [&slug], |r| r.get(0))
                .ok();
            if let Some(id) = id.and_then(|b| Uuid::from_slice(&b).ok())
                && id != node
                && !out.contains(&id)
            {
                out.push(id);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tod_store::sync::Row;

    #[derive(Default)]
    struct Fake {
        tags: HashMap<Uuid, Vec<String>>,
        holders: HashMap<String, Uuid>,
        carried: HashMap<String, Vec<Uuid>>,
        refs: HashMap<Uuid, Vec<Uuid>>,
    }

    impl OutlineView for Fake {
        fn tags(&self, node: Uuid) -> Vec<String> {
            self.tags.get(&node).cloned().unwrap_or_default()
        }
        fn holder(&self, tag: &str) -> Option<Uuid> {
            self.holders.get(tag).copied()
        }
        fn carried(&self, tag: &str) -> Vec<Uuid> {
            self.carried.get(tag).cloned().unwrap_or_default()
        }
        fn referenced(&self, node: Uuid) -> Vec<Uuid> {
            self.refs.get(&node).cloned().unwrap_or_default()
        }
    }

    fn change(table: &str, node: Option<Uuid>) -> Change {
        Change { seq: 1, node_id: node, table: table.into(), key: Row::new(), before: None, after: Some(Row::new()) }
    }

    fn with(mut change: Change, column: &str, value: SqlValue) -> Change {
        change.after.get_or_insert_with(Row::new).insert(column.into(), value);
        change
    }

    fn id() -> Uuid {
        Uuid::new_v4()
    }

    fn tag(name: &str) -> Reason {
        Reason::Tag { tag: name.into() }
    }

    #[test]
    fn a_change_to_the_node_itself_affects_it() {
        let node = id();
        let got = affected(&[change("node_plan_steps", Some(node))], Some("app-1"), &[node], &Fake::default());
        assert_eq!(got[&node], BTreeSet::from([Reason::Own]));
    }

    #[test]
    fn unrelated_changes_affect_nothing() {
        let (node, other) = (id(), id());
        let got = affected(&[change("node_obligations", Some(other))], Some("app-1"), &[node], &Fake::default());
        assert!(got.is_empty());
    }

    #[test]
    fn the_held_items_obligations_affect_the_nodes_carrying_the_tag_and_nothing_else_does() {
        let (holder, tagged, untagged) = (id(), id(), id());
        let mut outline = Fake::default();
        outline.tags.insert(tagged, vec!["Billing".into()]);
        outline.holders.insert("Billing".into(), holder);
        let got = affected(&[change("node_obligations", Some(holder))], None, &[tagged, untagged], &outline);
        assert_eq!(got[&tagged], BTreeSet::from([tag("Billing")]));
        assert!(!got.contains_key(&untagged), "being under it, or anywhere, brings nothing");
        let got = affected(&[change("node_extra_content", Some(holder))], None, &[tagged], &outline);
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn a_tags_definition_effects_and_carried_items_affect_its_carriers() {
        let (node, owner, item) = (id(), id(), id());
        let mut outline = Fake::default();
        outline.tags.insert(node, vec!["Keyboard".into()]);
        outline.carried.insert("Keyboard".into(), vec![item]);
        let described = with(change("tags", None), "name", SqlValue::Text("keyboard".into()));
        let effect = with(change("tag_effects", None), "tag", SqlValue::Text("Keyboard".into()));
        let other = with(change("tag_effects", None), "tag", SqlValue::Text("Other".into()));
        let reworded = with(change("node_obligations", Some(owner)), "id", SqlValue::Blob(item.simple().to_string()));
        for c in [described, effect, reworded] {
            let got = affected(std::slice::from_ref(&c), None, &[node], &outline);
            assert_eq!(got[&node], BTreeSet::from([tag("Keyboard")]), "{}", c.table);
        }
        assert!(affected(&[other], None, &[node], &outline).is_empty());
    }

    #[test]
    fn any_change_to_a_referenced_component_affects_the_node() {
        let (node, component) = (id(), id());
        let mut outline = Fake::default();
        outline.refs.insert(node, vec![component]);
        let got = affected(
            &[change("node_extra_content", Some(component)), change("node_obligations", Some(component))],
            Some("app-1"),
            &[node],
            &outline,
        );
        assert_eq!(got[&node], BTreeSet::from([Reason::Referenced { component }]));
    }

    #[test]
    fn the_nodes_own_supervisor_changes_are_ignored_but_reach_other_nodes() {
        let (a, b) = (id(), id());
        let mut outline = Fake::default();
        outline.refs.insert(b, vec![a]);
        let origin = supervisor_client(a);
        let got = affected(&[change("node_plan_steps", Some(a))], Some(&origin), &[a, b], &outline);
        assert!(!got.contains_key(&a));
        assert_eq!(got[&b], BTreeSet::from([Reason::Referenced { component: a }]));
    }

    #[test]
    fn bookkeeping_tables_and_rows_without_a_node_are_ignored() {
        let node = id();
        let changes: Vec<Change> = IGNORED_TABLES.iter().map(|t| change(t, Some(node))).chain([change("lists", None)]).collect();
        assert!(affected(&changes, Some("app-1"), &[node], &Fake::default()).is_empty());
    }

    #[test]
    fn reasons_combine_and_inactive_nodes_are_left_out() {
        let (holder, node, idle) = (id(), id(), id());
        let mut outline = Fake::default();
        outline.tags.insert(node, vec!["Root".into()]);
        outline.tags.insert(idle, vec!["Root".into()]);
        outline.holders.insert("Root".into(), holder);
        let got = affected(
            &[change("node_obligations", Some(holder)), change("nodes", Some(node))],
            None,
            &[node],
            &outline,
        );
        assert_eq!(got.len(), 1);
        assert_eq!(got[&node], BTreeSet::from([Reason::Own, tag("Root")]));
    }

    #[test]
    fn sql_outline_reads_tags_holders_carried_items_and_references() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE nodes (id BLOB PRIMARY KEY, slug TEXT);
             CREATE TABLE node_obligations (id BLOB PRIMARY KEY, node_id BLOB, body TEXT);
             CREATE TABLE node_tags (node_id BLOB PRIMARY KEY, tags TEXT);
             CREATE TABLE tags (name TEXT, holds_node BLOB);
             CREATE TABLE tag_effects (tag TEXT, obligation_ref BLOB);",
        )
        .unwrap();
        let (root, node, comp, item) = (id(), id(), id(), id());
        for (n, slug) in [(root, "root"), (node, "node"), (comp, "Comp")] {
            conn.execute("INSERT INTO nodes VALUES (?1, ?2)", rusqlite::params![n.as_bytes().to_vec(), slug]).unwrap();
        }
        conn.execute(
            "INSERT INTO node_obligations VALUES (?1, ?2, 'use [[comp]] and [[node]] and [[missing]]')",
            rusqlite::params![id().as_bytes().to_vec(), node.as_bytes().to_vec()],
        )
        .unwrap();
        conn.execute("INSERT INTO node_tags VALUES (?1, '[\"Root\"]')", [node.as_bytes().to_vec()]).unwrap();
        conn.execute("INSERT INTO tags VALUES ('Root', ?1)", [root.as_bytes().to_vec()]).unwrap();
        conn.execute("INSERT INTO tag_effects VALUES ('root', ?1)", [item.as_bytes().to_vec()]).unwrap();
        let outline = SqlOutline(&conn);
        assert_eq!(outline.tags(node), vec!["Root".to_string()]);
        assert_eq!(outline.holder("root"), Some(root));
        assert_eq!(outline.carried("Root"), vec![item]);
        assert_eq!(outline.referenced(node), vec![comp]);
    }
}
