//! What a tag carries and what changing tags would change
//! (`doc/redesign/tags-and-relationships.md`, REQ-TAG-01). Which obligation a
//! tag brings is data (`tod_store::relationships::TagEffect`), never a table
//! in code.

use std::sync::Arc;

pub use tod_store::relationships::{Tag, TagEffect, tag_id};

use super::model::Item;

/// An obligation a tag brings to an item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Carried {
    pub id: String,
    pub text: String,
    pub tag: String,
}

/// The obligations the tags `tags` bring to an item of `kind`.
pub fn carried(effects: &[TagEffect], tags: &[String], kind: &str) -> Vec<Carried> {
    let mut out = Vec::new();
    for tag in tags {
        for effect in effects.iter().filter(|effect| effect.tag.eq_ignore_ascii_case(tag)) {
            if !effect.applies_to_kinds.is_empty() && !effect.applies_to_kinds.iter().any(|k| k.eq_ignore_ascii_case(kind)) {
                continue;
            }
            out.push(Carried { id: effect.obligation_id.clone(), text: effect.obligation_text.clone(), tag: tag.clone() });
        }
    }
    out
}

/// One obligation a change to an item's tags would add or remove.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub id: String,
    pub text: String,
    pub tag: String,
    pub added: bool,
}

/// What one item's tags becoming `after` would do.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemChange {
    pub item: Arc<str>,
    pub name: Arc<str>,
    pub changes: Vec<Change>,
    /// Work that exercises this item, which receives its obligations too.
    pub reaches: Vec<Arc<str>>,
}

/// Tags typed as `a, b, c`: trimmed, no empties, no repeats (any case).
pub fn parse(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in text.split(',').map(str::trim).filter(|tag| !tag.is_empty()) {
        if !out.iter().any(|held| held.eq_ignore_ascii_case(tag)) {
            out.push(tag.to_string());
        }
    }
    out
}

/// The obligations that would be added or removed if each item in `edits`
/// took the tags given for it. An obligation still brought by another tag is
/// not removed. Items the change does not touch are left out. One item, a
/// marked selection or a whole result set are the same call.
pub fn preview(items: &[Item], effects: &[TagEffect], edits: &[(Arc<str>, Vec<String>)]) -> Vec<ItemChange> {
    let mut out = Vec::new();
    for (id, after) in edits {
        let Some(item) = items.iter().find(|item| item.id == *id) else { continue };
        let before = carried(effects, &item.tags, item.kind);
        let now = carried(effects, after, item.kind);
        let mut changes = Vec::new();
        for gained in now.iter().filter(|c| !before.iter().any(|b| b.id == c.id)) {
            if !changes.iter().any(|c: &Change| c.id == gained.id) {
                changes.push(Change { id: gained.id.clone(), text: gained.text.clone(), tag: gained.tag.clone(), added: true });
            }
        }
        for lost in before.iter().filter(|c| !now.iter().any(|n| n.id == c.id)) {
            if !changes.iter().any(|c: &Change| c.id == lost.id) {
                changes.push(Change { id: lost.id.clone(), text: lost.text.clone(), tag: lost.tag.clone(), added: false });
            }
        }
        if changes.is_empty() {
            continue;
        }
        let reaches = items
            .iter()
            .filter(|other| other.parent.as_ref() == Some(&item.id) && other.kind == "Task")
            .map(|other| other.id.clone())
            .collect();
        out.push(ItemChange { item: item.id.clone(), name: item.name.clone(), changes, reaches });
    }
    out
}

/// The items a change to the effects of `tag` would reach: those carrying it.
pub fn carriers<'a>(items: &'a [Item], tag: &str) -> Vec<&'a Item> {
    items.iter().filter(|item| item.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(tag: &str, id: &str) -> TagEffect {
        TagEffect {
            id: uuid::Uuid::new_v4(),
            tag: tag.into(),
            obligation_id: id.into(),
            obligation_text: format!("Text of {id}"),
            applies_to_kinds: vec![],
            obligation_ref: None,
            kind: "constraint".into(),
            phase: "unknown".into(),
        }
    }

    fn item(id: &str, kind: &'static str, tags: &[&str], parent: Option<&str>) -> Item {
        Item {
            id: id.into(),
            name: id.into(),
            kind,
            status: "",
            phase: "".into(),
            tags: tags.iter().map(|t| t.to_string()).collect::<Vec<_>>().into(),
            cost: None,
            unpriced: 0,
            session: None,
            at: 0,
            parent: parent.map(Into::into),
            detail: None,
        }
    }

    #[test]
    fn adding_a_tag_adds_its_obligation_and_names_the_work_it_reaches() {
        let items = vec![item("query", "Product component", &[], None), item("proto", "Task", &[], Some("query"))];
        let effects = [effect("Keyboard-first", "CON-KEYBOARD-01")];
        let edits = [("query".into(), vec!["Keyboard-first".to_string()])];
        let changes = preview(&items, &effects, &edits);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].changes[0].id, "CON-KEYBOARD-01");
        assert!(changes[0].changes[0].added);
        assert_eq!(changes[0].reaches, vec![Arc::<str>::from("proto")]);
    }

    #[test]
    fn removing_one_of_two_tags_that_bring_an_obligation_keeps_it() {
        let items = vec![item("a", "Task", &["X", "Y"], None)];
        let effects = [effect("X", "OB-1"), effect("Y", "OB-1"), effect("Y", "OB-2")];
        let changes = preview(&items, &effects, &[("a".into(), vec!["X".into()])]);
        assert_eq!(changes[0].changes.len(), 1);
        assert_eq!(changes[0].changes[0].id, "OB-2");
        assert!(!changes[0].changes[0].added);
        // A tag with no effect changes nothing to preview.
        assert!(preview(&items, &effects, &[("a".into(), vec!["X".into(), "Y".into(), "Plain".into()])]).is_empty());
    }

    #[test]
    fn an_effect_restricted_to_a_kind_skips_the_others() {
        let mut restricted = effect("K", "OB");
        restricted.applies_to_kinds = vec!["Product component".into()];
        assert!(carried(&[restricted.clone()], &["k".into()], "Task").is_empty());
        assert_eq!(carried(&[restricted], &["k".into()], "Product component").len(), 1);
    }

    #[test]
    fn typed_tags_are_cleaned() {
        assert_eq!(parse(" Design, ,keyboard-first,design "), ["Design", "keyboard-first"]);
    }
}
