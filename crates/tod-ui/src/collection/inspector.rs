//! What the inspector shows for an item (`REQ-PRODUCT-01`, `REQ-OBLIGATIONS-01`):
//! its fields, relationships in both directions, and its effective obligations
//! with where each comes from. Pure, so the rules are tested without a window.

use super::{
    inspect_more::Taxonomy,
    model::Item,
};
use tod_core::collection::{detail::Detail, tags};

/// What the inspector knows beyond the item list: the typed links, what each
/// tag carries, and the item's recorded history (loaded on demand).
pub struct Context<'a> {
    pub taxonomy: &'a Taxonomy,
    pub detail: Option<&'a Detail>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Link {
    /// How the inspected item relates to the target, e.g. `Exercised by`.
    pub label: String,
    pub target: String,
    pub name: String,
    /// The stored link's id; none for the parent/child links the outline gives.
    pub stored: Option<String>,
    /// Who made it, for a stored link an agent made.
    pub by_agent: bool,
    /// For a link whose type blocks: whether the target is resolved.
    pub blocking: Option<String>,
}

/// The source of an obligation written on the item itself.
const OWN: &str = "Written on this task";

#[derive(Debug, PartialEq, Eq)]
pub struct Obligation {
    pub id: String,
    pub text: String,
    /// Every path that brings it to the item, each shown once.
    pub sources: Vec<String>,
}

impl Obligation {
    /// Written on the item and brought to it by nothing else.
    pub fn only_own(&self) -> bool {
        self.sources == [OWN]
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Facts {
    pub fields: Vec<(&'static str, String)>,
    /// Per model, the turns with no known price: the detail behind the cost line.
    pub unpriced: Vec<String>,
    pub links: Vec<Link>,
    pub obligations: Vec<Obligation>,
    /// The transition a blocking link holds the item at, with the rule and
    /// the reasons (`tod_core::relationship_hold`).
    pub held: Option<tod_core::collection::detail::Held>,
    /// Newest first: `(when in ms, what, failed)`.
    pub activity: Vec<(i64, String, bool)>,
    /// A tagged task's tag changes since it last checked, and the last check's answer.
    pub tag_check: Option<tod_core::collection::detail::TagCheck>,
    /// The outline item's description.
    pub description: Option<String>,
}

pub fn facts(item: &Item, items: &[Item], ctx: &Context<'_>) -> Facts {
    let mut fields = vec![("Kind", item.kind.to_string())];
    if !item.status.is_empty() {
        fields.push(("Status", item.status.to_string()));
    }
    if !item.phase.is_empty() {
        fields.push(("Phase", super::model::phase_label(&item.phase)));
    }
    // The store's own figure when it was loaded (cents, `+ N unpriced` when a
    // turn could not be priced); else the list's whole dollars and count. Blank
    // only when nothing was recorded. Each model with unpriced turns follows.
    let list_cost = super::model::cost_text(item.cost, item.unpriced);
    let cost = ctx.detail.and_then(|detail| detail.cost.clone()).or_else(|| (!list_cost.is_empty()).then_some(list_cost));
    if let Some(cost) = cost {
        fields.push(("Agent cost", cost));
    }
    let unpriced = ctx.detail.map(|detail| detail.unpriced.clone()).unwrap_or_default();
    if !item.tags.is_empty() {
        fields.push(("Tags", item.tags.join(", ")));
    }
    let mut obligations = obligations(item, items, ctx.taxonomy);
    // The item's own, recorded on it: shown in whatever state it is in.
    for (id, text) in ctx.detail.map(|detail| detail.obligations.as_slice()).unwrap_or_default() {
        if !obligations.iter().any(|held| held.text == *text) {
            obligations.push(Obligation { id: id.clone(), text: text.clone(), sources: vec![OWN.into()] });
        }
    }
    let mut activity: Vec<(i64, String, bool)> = ctx
        .detail
        .map(|detail| detail.activity.iter().map(|line| (line.at_ms, line.text.clone(), line.failed)).collect())
        .unwrap_or_default();
    // Newest first across every source, whatever order they came in.
    activity.sort_by(|a, b| b.0.cmp(&a.0));
    let tag_check = ctx.detail.and_then(|detail| detail.tag_check.clone());
    Facts { fields, unpriced, links: links(item, items, ctx), obligations, held: ctx.detail.and_then(|detail| detail.held.clone()), activity, tag_check, description: ctx.detail.and_then(|detail| detail.description.clone()) }
}

fn link(label: &str, other: &Item) -> Link {
    Link {
        label: label.to_string(),
        target: other.id.to_string(),
        name: other.name.to_string(),
        stored: None,
        by_agent: false,
        blocking: None,
    }
}

fn links(item: &Item, items: &[Item], ctx: &Context<'_>) -> Vec<Link> {
    let mut out = Vec::new();
    // Outline position is structure, not a relationship: it reads "Part of" /
    // "Contains" whatever the kinds. Every named relationship is a stored link.
    if let Some(parent) = item.parent.as_ref().and_then(|id| items.iter().find(|other| other.id == *id)) {
        out.push(link("Part of", parent));
    }
    for child in items.iter().filter(|other| other.parent.as_ref() == Some(&item.id)) {
        out.push(link("Contains", child));
    }
    // The typed links the user (or an agent) made, read from either end.
    for edge in ctx.taxonomy.links.edges(&item.id) {
        let Some(other) = items.iter().find(|other| other.id == edge.other) else { continue };
        let mut shown = link(&edge.label, other);
        shown.stored = Some(edge.link.to_string());
        shown.by_agent = edge.created_by.starts_with("agent") || edge.created_by.starts_with("conversation");
        if edge.blocks {
            shown.blocking = Some(if other.status == "Done" {
                format!("resolved ({})", other.status)
            } else {
                format!("blocks until done ({})", if other.status.is_empty() { "no status" } else { other.status })
            });
        }
        out.push(shown);
    }
    out
}

fn obligations(item: &Item, items: &[Item], taxonomy: &Taxonomy) -> Vec<Obligation> {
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
    for carried in tags::carried(&taxonomy.effects, &item.tags, item.kind) {
        add(&carried.id, &carried.text, format!("Tag {}", carried.tag));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::model;

    fn all() -> Vec<Item> {
        model::sample_items()
    }

    fn ctx() -> Context<'static> {
        // Leaked: a test's context lives as long as the test binary.
        let taxonomy: &'static Taxonomy = Box::leak(Box::new(Taxonomy {
            links: Default::default(),
            effects: vec![tod_core::collection::tags::TagEffect {
                id: uuid::Uuid::new_v4(),
                tag: "Keyboard-first".into(),
                obligation_id: "CON-TAG-01".into(),
                obligation_text: "Operate every component by keyboard".into(),
                applies_to_kinds: vec![],
                obligation_ref: None,
                kind: "constraint".into(),
                phase: "unknown".into(),
            }],
            tags: vec![],
        }));
        Context { taxonomy, detail: None }
    }

    fn get<'a>(items: &'a [Item], id: &str) -> &'a Item {
        items.iter().find(|item| item.id.as_ref() == id).unwrap()
    }

    #[test]
    fn component_links_follow_both_directions() {
        let items = all();
        let facts = facts(get(&items, "parent"), &items, &ctx());
        assert!(facts.links.iter().any(|l| l.label == "Contains" && l.target == "task-a"));
        assert!(facts.links.iter().any(|l| l.label == "Contains" && l.target == "req-a"));
        assert!(facts.links.iter().all(|l| l.stored.is_none()), "outline position is not a stored link");
        let task = super::facts(get(&items, "task-a"), &items, &ctx());
        assert!(task.links.iter().any(|l| l.label == "Part of" && l.target == "parent"));
        assert!(task.links.iter().all(|l| l.label != "Exercises" && l.label != "Owned by"));
    }

    #[test]
    fn a_tag_brings_its_constraint_with_the_tag_as_source() {
        let items = all();
        let facts = facts(get(&items, "parent"), &items, &ctx());
        let keyboard = facts.obligations.iter().find(|o| o.id == "CON-TAG-01").unwrap();
        assert_eq!(keyboard.sources, ["Tag Keyboard-first"]);
        let own = facts.obligations.iter().find(|o| o.id == "req-a").unwrap();
        assert_eq!(own.sources, ["Owned directly"]);
    }

    #[test]
    fn nothing_is_inherited_through_the_outline() {
        let items = all();
        let task = facts(get(&items, "task-a"), &items, &ctx());
        assert!(task.obligations.iter().all(|o| o.id != "CON-TAG-01"), "a task under a tagged component does not receive its constraint");
        assert!(task.obligations.iter().all(|o| o.id != "req-a"));
        // An item tagged itself does receive the tag's.
        let mut items = items;
        let tagged = Item { id: "tagged".into(), tags: std::sync::Arc::from(["Keyboard-first".to_string()]), ..get(&items, "task-a").clone() };
        items.push(tagged);
        let shown = facts(get(&items, "tagged"), &items, &ctx());
        let keyboard = shown.obligations.iter().find(|o| o.id == "CON-TAG-01").unwrap();
        assert_eq!(keyboard.sources, ["Tag Keyboard-first"]);
    }

    #[test]
    fn an_obligation_reached_two_ways_shows_once_with_both_sources() {
        let mut items = all();
        // The requirement owned directly is also named by a tag effect.
        items.push(Item { id: "CON-TAG-01".into(), kind: "Requirement", parent: Some("parent".into()), ..get(&items, "req-a").clone() });
        let facts = facts(get(&items, "parent"), &items, &ctx());
        let keyboard: Vec<_> = facts.obligations.iter().filter(|o| o.id == "CON-TAG-01").collect();
        assert_eq!(keyboard.len(), 1);
        assert_eq!(keyboard[0].sources, ["Owned directly", "Tag Keyboard-first"]);
    }

    #[test]
    fn a_stored_link_shows_from_both_ends_and_a_blocking_one_says_why() {
        use tod_core::collection::links::{Effect, Link as Stored, Links, RelationshipType};
        let items = all();
        let (a, b) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let mut items = items;
        items.push(Item { id: a.to_string().into(), name: "A".into(), parent: None, status: "Active", ..get(&items, "task-a").clone() });
        items.push(Item { id: b.to_string().into(), name: "B".into(), parent: None, status: "Working", ..get(&items, "task-a").clone() });
        let blocked = RelationshipType {
            id: uuid::Uuid::new_v4(),
            name: "Blocked by".into(),
            reverse_name: "Blocks".into(),
            effect: Effect::Blocks,
            from_kinds: vec![],
            to_kinds: vec![],
        };
        let links = Links::build(
            vec![blocked.clone()],
            &[Stored { id: uuid::Uuid::new_v4(), type_id: blocked.id, from: a, to: b, created_by: "user".into(), created_at: 0 }],
        );
        let taxonomy = Taxonomy { links, effects: vec![], tags: vec![] };
        let ctx = Context { taxonomy: &taxonomy, detail: None };
        let from = facts(get(&items, &a.to_string()), &items, &ctx);
        let blocked_by = from.links.iter().find(|l| l.label == "Blocked by").unwrap();
        assert_eq!(blocked_by.name, "B");
        assert!(blocked_by.stored.is_some());
        assert_eq!(blocked_by.blocking.as_deref(), Some("blocks until done (Working)"));
        let to = facts(get(&items, &b.to_string()), &items, &ctx);
        assert!(to.links.iter().any(|l| l.label == "Blocks" && l.name == "A" && l.blocking.is_none()));
    }

    #[test]
    fn a_tag_change_not_yet_checked_and_the_last_answer_are_carried_through() {
        use tod_core::collection::detail::{TagCheck, TagChecked};
        let items = all();
        let check = TagCheck {
            pending: vec!["Tag pay's description changed from \"a\" to \"b\"".into()],
            last: Some(TagChecked { at_ms: 7, headline: "No action needed".into(), reason: "Wording only".into(), failed: false }),
        };
        let detail = Detail { tag_check: Some(check.clone()), ..Default::default() };
        let shown = facts(get(&items, "task-b"), &items, &Context { detail: Some(&detail), ..ctx() });
        assert_eq!(shown.tag_check, Some(check));
        assert_eq!(facts(get(&items, "task-b"), &items, &ctx()).tag_check, None, "nothing loaded, nothing shown");
    }

    #[test]
    fn the_stores_cost_and_activity_are_shown_and_a_missing_cost_is_left_out() {
        let items = all();
        let detail = Detail {
            cost: Some("$1.25 + 37 unpriced".into()),
            unpriced: vec!["37 turns on gpt-6.2-sol (1.2M tokens) with no known price".into()],
            activity: vec![tod_core::collection::detail::Line { at_ms: 5, text: "Moved from active to review".into(), failed: false }],
            obligations: vec![("requirement-1".into(), "It keeps working".into())],
            held: Some(tod_core::collection::detail::Held {
                transition: "Design to Planning".into(),
                rule: tod_core::relationship_hold::BLOCKS_RULE.into(),
                reasons: vec!["Blocked by B: not resolved yet".into()],
            }),
            ..Default::default()
        };
        let ctx = Context { detail: Some(&detail), ..ctx() };
        let shown = facts(get(&items, "task-b"), &items, &ctx);
        assert!(shown.fields.contains(&("Agent cost", "$1.25 + 37 unpriced".to_string())));
        assert!(shown.fields.iter().all(|(label, _)| *label != "Unpriced"), "one cost line, not a row per model");
        assert!(shown.unpriced[0].contains("gpt-6.2-sol (1.2M tokens)"));
        let own = shown.obligations.iter().find(|o| o.id == "requirement-1").expect("its own obligation shows in any state");
        assert_eq!(own.sources, ["Written on this task"]);
        assert!(own.only_own());
        assert_eq!(shown.activity[0].1, "Moved from active to review");
        assert_eq!(shown.held.as_ref().unwrap().transition, "Design to Planning");
        let none = facts(get(&items, "parent"), &items, &Context { detail: Some(&Detail::default()), ..self::ctx() });
        assert!(none.fields.iter().all(|(label, _)| *label != "Agent cost"));
    }

    #[test]
    fn activity_is_newest_first_across_sources_with_one_time_format() {
        use tod_core::collection::detail::{Line, ordered};
        let line = |at_ms, text: &str| Line { at_ms, text: text.into(), failed: false };
        let lines = ordered(vec![
            line(1_700_000_100_000, "Pr agent finished"),
            line(1_700_000_200, "Moved from active to pr_draft"),
            line(1_700_000_300_000, "Created"),
        ]);
        let shown: Vec<_> = lines.iter().map(|l| (l.at_ms, l.text.as_str())).collect();
        assert_eq!(
            shown,
            [(1_700_000_300_000, "Created"), (1_700_000_200_000, "Moved from active to PR draft"), (1_700_000_100_000, "PR agent finished")]
        );
        let now = 1_700_000_300_000;
        assert_eq!(crate::collection::inspect_more::when(now - 25 * 60_000, now), "25m");
        assert_eq!(crate::collection::inspect_more::when(now - 3 * 86_400_000, now), "3d");
        let old = crate::collection::inspect_more::when(now - 30 * 86_400_000, now);
        assert!(old.starts_with("Oct "), "a date after a week: {old}");
    }

    #[test]
    fn fields_skip_what_the_item_lacks() {
        let items = all();
        let facts = facts(get(&items, "parent"), &items, &ctx());
        assert!(facts.fields.iter().all(|(label, _)| *label != "Phase" && *label != "Agent cost"));
    }
}
