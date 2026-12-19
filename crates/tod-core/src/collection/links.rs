//! Typed links between items as collections and inspectors read them
//! (`doc/redesign/tags-and-relationships.md`, REQ-RELATIONSHIP-01). The store
//! keeps the types and the links (`tod_store::relationships`); this is the
//! index both ends are read from, so an item shows `Exercised by` where its
//! task shows `Exercises`, and a collection can select by either.

use std::{collections::HashMap, sync::Arc};

use anyhow::Result;
use rusqlite::Connection;
pub use tod_store::relationships::{Effect, Link, RelationshipType};

use super::model::{Chip, Field, Operator};

/// One link as an item sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Edge {
    pub link: Arc<str>,
    pub type_id: Arc<str>,
    /// What the item is to `other`: the type's name from the `from` end, its
    /// reverse label from the `to` end.
    pub label: Arc<str>,
    pub other: Arc<str>,
    /// The item waits for `other` to be resolved (a `Blocks` type, read from
    /// the `from` end).
    pub blocks: bool,
    pub created_by: Arc<str>,
}

/// A link between items named by text ids.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Named {
    pub id: String,
    pub type_id: uuid::Uuid,
    pub from: String,
    pub to: String,
    pub created_by: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Links {
    pub types: Vec<RelationshipType>,
    by_item: HashMap<Arc<str>, Vec<Edge>>,
}

/// Which end of a type a label names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum End {
    From,
    To,
}

impl Links {
    pub fn build(types: Vec<RelationshipType>, links: &[Link]) -> Self {
        let named: Vec<Named> = links
            .iter()
            .map(|l| Named {
                id: l.id.to_string(),
                type_id: l.type_id,
                from: l.from.to_string(),
                to: l.to.to_string(),
                created_by: l.created_by.clone(),
            })
            .collect();
        Self::build_named(types, &named)
    }

    /// The same, for items named by text ids (the fixture's are not UUIDs).
    pub fn build_named(types: Vec<RelationshipType>, links: &[Named]) -> Self {
        let mut by_item: HashMap<Arc<str>, Vec<Edge>> = HashMap::new();
        for link in links {
            let Some(kind) = types.iter().find(|t| t.id == link.type_id) else { continue };
            let (from, to): (Arc<str>, Arc<str>) = (link.from.as_str().into(), link.to.as_str().into());
            let edge = |label: &str, other: &Arc<str>, blocks| Edge {
                link: link.id.as_str().into(),
                type_id: kind.id.to_string().into(),
                label: label.into(),
                other: other.clone(),
                blocks,
                created_by: link.created_by.as_str().into(),
            };
            by_item.entry(from.clone()).or_default().push(edge(&kind.name, &to, kind.effect == Effect::Blocks));
            by_item.entry(to.clone()).or_default().push(edge(&kind.reverse_name, &from, false));
        }
        Self { types, by_item }
    }

    pub fn load(conn: &Connection) -> Result<Self> {
        Ok(Self::build(tod_store::relationships::types(conn)?, &tod_store::relationships::links(conn)?))
    }

    pub fn edges(&self, item: &str) -> &[Edge] {
        self.by_item.get(item).map_or(&[], Vec::as_slice)
    }

    /// The type a label names, and which end of it. A symmetric type reads as
    /// its `From` end.
    pub fn type_named(&self, label: &str) -> Option<(&RelationshipType, End)> {
        let label = label.trim();
        self.types.iter().find_map(|t| {
            if t.name.eq_ignore_ascii_case(label) {
                Some((t, End::From))
            } else if t.reverse_name.eq_ignore_ascii_case(label) {
                Some((t, End::To))
            } else {
                None
            }
        })
    }

    /// Whether `item` has a link the criterion `value` describes: `<label>:
    /// <item or name>`, or just `<label>` (any item), from either end.
    pub fn matches<'a>(&self, item: &str, value: &str, name_of: impl Fn(&str) -> Option<&'a str>) -> bool {
        let (label, target) = split_criterion(value);
        self.edges(item).iter().any(|edge| {
            edge.label.eq_ignore_ascii_case(label)
                && target.is_none_or(|target| {
                    edge.other.as_ref() == target
                        || name_of(&edge.other).is_some_and(|name| name.eq_ignore_ascii_case(target))
                })
        })
    }

    /// The items `item` waits on that are not resolved: a link whose type
    /// blocks, to an item `resolved` does not accept.
    pub fn blockers(&self, item: &str, resolved: impl Fn(&str) -> bool) -> Vec<&Edge> {
        self.edges(item).iter().filter(|edge| edge.blocks && !resolved(&edge.other)).collect()
    }
}

/// `Exercised by: Query bar` is the label and the item; no colon, only a
/// label; `any` (or nothing) after it is any item.
fn split_criterion(value: &str) -> (&str, Option<&str>) {
    match value.split_once(':') {
        Some((label, target)) => {
            let target = target.trim();
            (label.trim(), (!target.is_empty() && !target.eq_ignore_ascii_case("any")).then_some(target))
        }
        None => (value.trim(), None),
    }
}

/// The collection criterion for items linked by `label` to `target` (an item
/// id or name), in either direction.
pub fn criterion(label: &str, target: &str) -> Chip {
    Chip::Filter {
        field: Field::Relationship,
        operator: Operator::Is,
        value: format!("{}: {}", label.trim(), target.trim()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::{Config, model};
    use std::collections::BTreeSet;
    use uuid::Uuid;

    fn item(id: Uuid, name: &str) -> model::Item {
        model::Item {
            id: id.to_string().into(),
            name: name.into(),
            kind: "Task",
            status: "Active",
            phase: "".into(),
            tags: Arc::from([]),
            cost: None,
            unpriced: 0,
            session: None,
            at: 0,
            parent: None,
            detail: None,
        }
    }

    fn kinds() -> (RelationshipType, RelationshipType) {
        let shares = RelationshipType {
            id: Uuid::new_v4(),
            name: "Shares interaction with".into(),
            reverse_name: "Shares interaction with".into(),
            effect: Effect::None,
            from_kinds: vec![],
            to_kinds: vec![],
        };
        let blocked = RelationshipType {
            id: Uuid::new_v4(),
            name: "Blocked by".into(),
            reverse_name: "Blocks".into(),
            effect: Effect::Blocks,
            from_kinds: vec![],
            to_kinds: vec![],
        };
        (shares, blocked)
    }

    fn link(kind: &RelationshipType, from: Uuid, to: Uuid) -> Link {
        Link { id: Uuid::new_v4(), type_id: kind.id, from, to, created_by: "user".into(), created_at: 0 }
    }

    #[test]
    fn a_link_is_seen_from_both_ends_and_selects_by_either() {
        let (query, palette, other) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (_, blocked) = kinds();
        let links = Links::build(vec![blocked.clone()], &[link(&blocked, query, palette)]);
        assert_eq!(links.edges(&query.to_string())[0].label.as_ref(), "Blocked by");
        assert_eq!(links.edges(&palette.to_string())[0].label.as_ref(), "Blocks");
        let items = vec![item(query, "Query bar"), item(palette, "Command palette"), item(other, "Other")];
        let config = |chip| Config { id: "c".into(), name: "c".into(), chips: vec![chip] };
        let by_name = crate::collection::selected_in(&items, &links, &config(criterion("Blocked by", "Command palette")));
        assert_eq!(by_name, BTreeSet::from([items[0].id.clone()]));
        let reverse = crate::collection::selected_in(&items, &links, &config(criterion("Blocks", "Query bar")));
        assert_eq!(reverse, BTreeSet::from([items[1].id.clone()]));
        let any = crate::collection::selected_in(&items, &links, &config(criterion("Blocks", "any")));
        assert_eq!(any, BTreeSet::from([items[1].id.clone()]));
        // Without links known, nothing is linked.
        assert!(crate::collection::selected(&items, &config(criterion("Blocks", "any"))).is_empty());
    }

    #[test]
    fn a_symmetric_type_reads_the_same_from_both_ends() {
        let (query, palette) = (Uuid::new_v4(), Uuid::new_v4());
        let (shares, _) = kinds();
        let links = Links::build(vec![shares.clone()], &[link(&shares, query, palette)]);
        assert_eq!(links.edges(&query.to_string())[0].label, links.edges(&palette.to_string())[0].label);
        assert!(links.matches(&palette.to_string(), "shares interaction with", |_| None));
    }

    #[test]
    fn a_rename_keeps_links_on_the_same_type() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let (_, mut blocked) = kinds();
        let held = link(&blocked, a, b);
        blocked.name = "Waits on".into();
        let links = Links::build(vec![blocked], &[held]);
        assert_eq!(links.edges(&a.to_string())[0].label.as_ref(), "Waits on");
    }

    #[test]
    fn unresolved_blockers_are_those_not_accepted() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (_, blocked) = kinds();
        let links = Links::build(vec![blocked.clone()], &[link(&blocked, a, b), link(&blocked, a, c)]);
        let open = links.blockers(&a.to_string(), |other| other == b.to_string());
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].other.as_ref(), c.to_string());
        assert!(links.blockers(&b.to_string(), |_| false).is_empty(), "only the from end waits");
    }

    fn with(chips: Vec<model::Chip>) -> Config {
        Config { id: "c".into(), name: "c".into(), chips }
    }

    fn shown(rows: &[model::Row]) -> Vec<(String, usize)> {
        rows.iter().map(|r| (r.name.clone(), r.depth)).collect()
    }

    #[test]
    fn nest_by_a_relationship_puts_an_item_under_what_it_is_that_to() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (_, blocked) = kinds();
        // B is blocked by A; C is blocked by B.
        let links = Links::build(vec![blocked.clone()], &[link(&blocked, b, a), link(&blocked, c, b)]);
        let items = vec![item(a, "A"), item(b, "B"), item(c, "C")];
        let chips = vec![model::Chip::NestBy("Blocked by".into())];
        let rows = model::rows_in(&items, &links, &with(chips), &BTreeSet::new());
        assert_eq!(shown(&rows), [("A".into(), 0), ("B".into(), 1), ("C".into(), 2)]);
        // Read from the other end it nests the other way round.
        let reverse = model::rows_in(&items, &links, &with(vec![model::Chip::NestBy("Blocks".into())]), &BTreeSet::new());
        assert_eq!(shown(&reverse), [("C".into(), 0), ("B".into(), 1), ("A".into(), 2)]);
        // An unknown relationship nests nothing.
        let none = model::rows_in(&items, &links, &with(vec![model::Chip::NestBy("Nope".into())]), &BTreeSet::new());
        assert!(none.iter().all(|r| r.depth == 0));
        // A parent outside the collection leaves the child at the top.
        let only_bc = vec![items[1].clone(), items[2].clone()];
        let rows = model::rows_in(&only_bc, &links, &with(vec![model::Chip::NestBy("Blocked by".into())]), &BTreeSet::new());
        assert_eq!(shown(&rows), [("B".into(), 0), ("C".into(), 1)]);
    }

    #[test]
    fn a_cycle_is_entered_at_its_first_member_and_never_repeats() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let (_, blocked) = kinds();
        let links = Links::build(vec![blocked.clone()], &[link(&blocked, a, b), link(&blocked, b, a)]);
        let items = vec![item(a, "A"), item(b, "B")];
        let rows = model::rows_in(&items, &links, &with(vec![model::Chip::NestBy("Blocked by".into())]), &BTreeSet::new());
        assert_eq!(rows.len(), 2, "each item once");
        assert_eq!(rows[0].depth, 0);
        assert_eq!(rows[1].depth, 1);
    }

    #[test]
    fn an_item_with_several_parents_shows_once_under_each_with_keys_of_its_own() {
        let (a, b, c, d) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let (_, blocked) = kinds();
        // C is blocked by A and by B; D is blocked by C.
        let links = Links::build(
            vec![blocked.clone()],
            &[link(&blocked, c, a), link(&blocked, c, b), link(&blocked, d, c)],
        );
        let items = vec![item(a, "A"), item(b, "B"), item(c, "C"), item(d, "D")];
        let config = with(vec![model::Chip::NestBy("Blocked by".into())]);
        let rows = model::rows_in(&items, &links, &config, &BTreeSet::new());
        assert_eq!(
            shown(&rows),
            [("A".into(), 0), ("C".into(), 1), ("D".into(), 2), ("B".into(), 0), ("C".into(), 1), ("D".into(), 2)]
        );
        let keys: BTreeSet<_> = rows.iter().map(|r| r.key.clone()).collect();
        assert_eq!(keys.len(), rows.len(), "every placement has its own key");
        assert_eq!(rows[1].key, model::RowKey::item(c.to_string()), "the first placement keeps the item key");
        assert!(matches!(rows[4].key, model::RowKey::Placed { .. }));
        assert!(matches!(rows[5].key, model::RowKey::Placed { .. }), "what sits below a later placement is placed too");
        // Every row of one item marks as that item.
        assert_eq!(rows[1].key.mark_key(), rows[4].key.mark_key());
        assert_eq!(rows[4].key.item_id().map(|id| id.as_ref()), Some(c.to_string().as_str()));
        // Folding one placement leaves the other open.
        let folded = BTreeSet::from([rows[4].key.clone()]);
        let rows = model::rows_in(&items, &links, &config, &folded);
        assert_eq!(rows.len(), 5, "only the later C's child is hidden");
    }

    #[test]
    fn nest_by_part_of_still_follows_the_outline_and_a_chip_parses() {
        assert_eq!(model::Chip::from_parts(model::Field::Nest, model::Operator::By, "Part of"), Some(model::Chip::Nest));
        assert_eq!(
            model::Chip::from_parts(model::Field::Nest, model::Operator::By, "Blocked  by"),
            Some(model::Chip::NestBy("Blocked by".into()))
        );
        assert_eq!(model::Chip::NestBy("Blocked by".into()).label(), "Nest by Blocked by");
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let mut child = item(b, "B");
        child.parent = Some(a.to_string().into());
        let items = vec![item(a, "A"), child];
        let rows = model::rows_in(&items, &Links::default(), &with(vec![model::Chip::Nest]), &BTreeSet::new());
        assert_eq!(shown(&rows), [("A".into(), 0), ("B".into(), 1)]);
    }

    #[test]
    fn group_by_lifecycle_phase_names_items_without_one_no_value() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut one = item(a, "A");
        one.phase = "pr_draft".into();
        let mut two = item(b, "B");
        two.phase = "active".into();
        let three = item(c, "C");
        let chips = vec![model::Chip::Group(model::GroupField::Phase)];
        let rows = model::rows_in(&[one, two, three], &Links::default(), &with(chips), &BTreeSet::new());
        let headings: Vec<_> = rows.iter().filter(|r| r.item.is_none()).map(|r| (r.name.as_str(), r.count)).collect();
        assert_eq!(headings, [("Implement", Some(1)), ("No value", Some(1)), ("PR draft", Some(1))]);
        assert_eq!(model::Chip::Group(model::GroupField::Phase).label(), "Group by Lifecycle phase");
        assert_eq!(
            model::Chip::from_parts(model::Field::Group, model::Operator::By, "phase"),
            Some(model::Chip::Group(model::GroupField::Phase))
        );
    }
}
