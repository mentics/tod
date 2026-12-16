//! What the inspector shows for an item (`REQ-PRODUCT-01`, `REQ-OBLIGATIONS-01`):
//! its fields, relationships in both directions, and its effective obligations
//! with where each comes from. Pure, so the rules are tested without a window.

use super::model::Item;

/// A constraint a tag brings to the items that carry it (`REQ-TAG-01`).
const TAG_EFFECTS: &[(&str, &str, &str)] = &[(
    "Keyboard-first",
    "CON-KEYBOARD-01",
    "Operate every component by keyboard",
)];

#[derive(Debug, PartialEq, Eq)]
pub struct Link {
    /// How the inspected item relates to the target, e.g. `Exercised by`.
    pub label: &'static str,
    pub target: String,
    pub name: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Obligation {
    pub id: String,
    pub text: String,
    /// Every path that brings it to the item, each shown once.
    pub sources: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Facts {
    pub fields: Vec<(&'static str, String)>,
    pub links: Vec<Link>,
    pub obligations: Vec<Obligation>,
}

pub fn facts(item: &Item, items: &[Item]) -> Facts {
    let mut fields = vec![("Kind", item.kind.to_string())];
    if !item.status.is_empty() {
        fields.push(("Status", item.status.to_string()));
    }
    if !item.phase.is_empty() {
        fields.push(("Phase", item.phase.to_string()));
    }
    if let Some(cost) = item.cost {
        fields.push(("Agent cost", format!("${cost}")));
    }
    if !item.tags.is_empty() {
        fields.push(("Tags", item.tags.join(", ")));
    }
    Facts { fields, links: links(item, items), obligations: obligations(item, items) }
}

fn link(label: &'static str, other: &Item) -> Link {
    Link { label, target: other.id.to_string(), name: other.name.to_string() }
}

fn links(item: &Item, items: &[Item]) -> Vec<Link> {
    let mut out = Vec::new();
    if let Some(parent) = item.parent.as_ref().and_then(|id| items.iter().find(|other| other.id == *id)) {
        out.push(link(
            match (item.kind, parent.kind) {
                ("Task", "Product component") => "Exercises",
                ("Requirement", _) => "Owned by",
                _ => "Part of",
            },
            parent,
        ));
    }
    for child in items.iter().filter(|other| other.parent.as_ref() == Some(&item.id)) {
        out.push(link(
            match (item.kind, child.kind) {
                ("Product component", "Task") => "Exercised by",
                ("Product component", "Requirement") => "Owns",
                _ => "Contains",
            },
            child,
        ));
    }
    out
}

fn obligations(item: &Item, items: &[Item]) -> Vec<Obligation> {
    let mut out: Vec<Obligation> = Vec::new();
    let mut add = |id: &str, text: &str, source: String| match out.iter_mut().find(|held| held.id == id) {
        Some(held) => {
            if !held.sources.contains(&source) {
                held.sources.push(source);
            }
        }
        None => out.push(Obligation { id: id.into(), text: text.into(), sources: vec![source] }),
    };
    if item.kind == "Requirement" {
        add(&item.id, &item.name, "This item".into());
    }
    for owned in items.iter().filter(|other| other.parent.as_ref() == Some(&item.id) && other.kind == "Requirement") {
        add(&owned.id, &owned.name, "Owned directly".into());
    }
    for tag in item.tags.iter() {
        for (name, id, text) in TAG_EFFECTS {
            if tag == name {
                add(id, text, format!("Tag {tag}"));
            }
        }
    }
    // Work receives the obligations of the product item it exercises.
    if item.kind == "Task"
        && let Some(component) = item.parent.as_ref().and_then(|id| items.iter().find(|other| other.id == *id))
    {
        for inherited in obligations(component, items) {
            for source in inherited.sources {
                add(&inherited.id, &inherited.text, format!("{source} on {}", component.name));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::model;
    use std::sync::Arc;

    fn all() -> Vec<Item> {
        let mut items = model::items();
        for item in &mut items {
            if item.id.as_ref() == "collection-panel" {
                item.tags = Arc::from(["Design".to_string(), "Keyboard-first".to_string()]);
            }
        }
        items
    }

    fn get<'a>(items: &'a [Item], id: &str) -> &'a Item {
        items.iter().find(|item| item.id.as_ref() == id).unwrap()
    }

    #[test]
    fn component_links_follow_both_directions() {
        let items = all();
        let facts = facts(get(&items, "collection-panel"), &items);
        assert!(facts.links.iter().any(|l| l.label == "Exercised by" && l.target == "verify-keyboard"));
        assert!(facts.links.iter().any(|l| l.label == "Owns" && l.target == "REQ-COLLECTION-01"));
        let task = super::facts(get(&items, "verify-keyboard"), &items);
        assert!(task.links.iter().any(|l| l.label == "Exercises" && l.target == "collection-panel"));
    }

    #[test]
    fn a_tag_brings_its_constraint_with_the_tag_as_source() {
        let items = all();
        let facts = facts(get(&items, "collection-panel"), &items);
        let keyboard = facts.obligations.iter().find(|o| o.id == "CON-KEYBOARD-01").unwrap();
        assert_eq!(keyboard.sources, ["Tag Keyboard-first"]);
        let own = facts.obligations.iter().find(|o| o.id == "REQ-COLLECTION-01").unwrap();
        assert_eq!(own.sources, ["Owned directly"]);
    }

    #[test]
    fn work_receives_the_product_items_obligations_once_each() {
        let items = all();
        let facts = facts(get(&items, "verify-keyboard"), &items);
        let keyboard: Vec<_> = facts.obligations.iter().filter(|o| o.id == "CON-KEYBOARD-01").collect();
        assert_eq!(keyboard.len(), 1);
        assert_eq!(keyboard[0].sources, ["Tag Keyboard-first on Collection panel"]);
    }

    #[test]
    fn an_obligation_reached_two_ways_shows_once_with_both_sources() {
        let mut items = all();
        // The requirement owned directly is also named by a tag effect.
        items.push(Item { id: "CON-KEYBOARD-01".into(), kind: "Requirement", parent: Some("collection-panel".into()), ..get(&items, "REQ-COLLECTION-01").clone() });
        let facts = facts(get(&items, "collection-panel"), &items);
        let keyboard: Vec<_> = facts.obligations.iter().filter(|o| o.id == "CON-KEYBOARD-01").collect();
        assert_eq!(keyboard.len(), 1);
        assert_eq!(keyboard[0].sources, ["Owned directly", "Tag Keyboard-first"]);
    }

    #[test]
    fn fields_skip_what_the_item_lacks() {
        let items = all();
        let facts = facts(get(&items, "collection-panel"), &items);
        assert!(facts.fields.iter().all(|(label, _)| *label != "Phase" && *label != "Agent cost"));
    }
}
