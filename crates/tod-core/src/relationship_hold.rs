//! A relationship that holds a lifecycle transition
//! (`doc/redesign/tags-and-relationships.md`, REQ-RELATIONSHIP-01).
//!
//! The rule is a property of the relationship **type**, stored as its effect
//! (`tod_store::relationships::Effect`), never read from its name: a type with
//! effect `blocks` holds the item it starts from at the gate out of its current
//! state until every target of every such link is **resolved**. A target is
//! resolved once its lifecycle has shipped (`released`, `learn`, `done`: the
//! same meaning as a release prerequisite, `tod_store::node_blocks::shipped`).
//! A target with no lifecycle can never be resolved, and the hold says so
//! rather than waiting silently; the user removes such a link or changes the
//! type. Targets are the fixed selection the link was made with.
//!
//! This is deterministic and answers two readers: the gate (a failing
//! criterion on any transition, `phase::settle_gate`) and the inspector, which
//! asks [`held_transition`] and shows the same sentences.

use tod_store::outline::DisplayTitle as _;
use anyhow::Result;
use rusqlite::Connection;
use tod_store::fleet::FleetStore;
use tod_store::outline::{GateCriterion, OUTCOME_FAIL, OUTCOME_PASS};
use tod_store::outline::repos::NodeRepo;
use tod_store::relationships::{self, Effect};
use uuid::Uuid;

use crate::phase::CriterionCheck;

/// Slug of the gate criterion this adds to every transition.
pub const CRITERION: &str = "relationships.blocked-by";

/// What the `blocks` effect does, in words, for the inspector's type editor.
pub const BLOCKS_RULE: &str =
    "Holds the item at its gate until every target is resolved (released or done).";

/// The rule a type's effect carries; `None` for a descriptive type.
pub fn rule_of(effect: Effect) -> Option<&'static str> {
    match effect {
        Effect::None => None,
        Effect::Blocks => Some(BLOCKS_RULE),
    }
}

/// Whether a lifecycle state counts as resolved for a blocking link.
pub fn resolved(state: &str) -> bool {
    tod_store::node_blocks::shipped(state)
}

/// One link that holds an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    pub link: Uuid,
    /// The type's name read from the held item (`Blocked by`).
    pub label: String,
    pub target: Uuid,
    /// The target as a person names it.
    pub target_name: String,
    /// The target's lifecycle state; `None` when it has none or is gone.
    pub state: Option<String>,
}

impl Hold {
    /// Why this link holds, in one sentence.
    pub fn why(&self) -> String {
        match &self.state {
            Some(state) => format!(
                "{} {}: not resolved yet ({}; resolved is released or done)",
                self.label,
                self.target_name,
                tod_store::settings::lifecycle_display_name(state)
            ),
            None => format!("{} {}: it has no lifecycle, so it can never be resolved; remove the link or change the type", self.label, self.target_name),
        }
    }
}

/// The links that hold `node` now: blocking links from it whose target is not
/// resolved. Empty when nothing holds it.
pub fn holds(conn: &Connection, node: Uuid) -> Result<Vec<Hold>> {
    let types = relationships::types(conn)?;
    let nodes = NodeRepo::new(conn);
    let mut out = Vec::new();
    for link in relationships::links(conn)?.into_iter().filter(|l| l.from == node) {
        let Some(kind) = types.iter().find(|t| t.id == link.type_id) else { continue };
        if kind.effect != Effect::Blocks {
            continue;
        }
        let state = nodes.get_lifecycle(link.to)?.filter(|s| !s.is_empty());
        if state.as_deref().is_some_and(resolved) {
            continue;
        }
        let target_name = nodes
            .get(link.to)?
            .map(|n| n.display_title())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| link.to.to_string());
        out.push(Hold { link: link.id, label: kind.name.clone(), target: link.to, target_name, state });
    }
    Ok(out)
}

/// The transition a node is held at, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldTransition {
    pub from: String,
    pub to: String,
    pub holds: Vec<Hold>,
}

/// The gate out of the node's current state, when a relationship holds it.
/// `None` for a node with no lifecycle, one in its last state, or nothing held.
pub fn held_transition(conn: &Connection, node: Uuid) -> Result<Option<HeldTransition>> {
    let Some(from) = NodeRepo::new(conn).get_lifecycle(node)?.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Some(to) = crate::task::model::next_lifecycle(&from) else { return Ok(None) };
    let holds = holds(conn, node)?;
    Ok((!holds.is_empty()).then(|| HeldTransition { from, to: to.to_string(), holds }))
}

/// The criterion every gate gets while a blocking link starts from the node;
/// `None` when it has none (the gate is then as it was). Pass or fail by
/// [`holds`].
pub fn gate_criterion(fleet: &FleetStore, node: Uuid, from: &str, to: &str) -> Result<Option<CriterionCheck>> {
    let (any, held) = fleet.read(|conn| {
        let types = relationships::types(conn)?;
        let any = relationships::links(conn)?
            .iter()
            .any(|l| l.from == node && types.iter().any(|t| t.id == l.type_id && t.effect == Effect::Blocks));
        Ok((any, if any { holds(conn, node)? } else { Vec::new() }))
    })?;
    if !any {
        return Ok(None);
    }
    let detail = if held.is_empty() {
        "Every item this one is blocked by is resolved.".to_string()
    } else {
        held.iter().map(Hold::why).collect::<Vec<_>>().join("\n")
    };
    Ok(Some(CriterionCheck {
        criterion: GateCriterion {
            id: Uuid::from_u128(0x4b1d_7c52_0e3a_4f6e_9a21_5d0c_83b7_e1a4),
            from_state: from.into(),
            to_state: to.into(),
            slug: CRITERION.into(),
            label: "Items it is blocked by are resolved".into(),
            sort_order: 920,
            active: true,
        },
        outcome: if held.is_empty() { OUTCOME_PASS } else { OUTCOME_FAIL },
        detail,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::outline::{CreatePosition, OutlineMutation};
    use tod_store::relationships::Op;

    fn store() -> (FleetStore, Vec<Uuid>) {
        let root = tod_test_util::scratch_dir(format!("tod-hold-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let nodes: Vec<Uuid> = (0..3).map(|_| Uuid::new_v4()).collect();
        for (i, node) in nodes.iter().enumerate() {
            fleet
                .enqueue_outline(OutlineMutation::CreateNode {
                    node_id: Some(*node),
                    list_id,
                    parent_id: None,
                    anchor_id: None,
                    position: CreatePosition::Below,
                    title: format!("Node {i}"),
                })
                .unwrap();
        }
        (fleet, nodes)
    }

    fn type_named(fleet: &FleetStore, name: &str) -> Uuid {
        fleet.read(|c| relationships::types(c)).unwrap().into_iter().find(|t| t.name == name).unwrap().id
    }

    fn link(fleet: &FleetStore, type_id: Uuid, from: Uuid, to: &[Uuid]) {
        fleet
            .interview(
                tod_store::interview::ACTOR_USER,
                tod_store::interview::InterviewCommand::Relationships(Op::Link { type_id, from, to: to.to_vec(), at: 1 }),
            )
            .unwrap();
    }

    fn set(fleet: &FleetStore, node: Uuid, state: &str) {
        crate::lifecycle::set_lifecycle(fleet, node, state).unwrap();
    }

    #[test]
    fn a_blocking_link_holds_until_every_target_is_resolved() {
        let (fleet, n) = store();
        set(&fleet, n[0], "design");
        set(&fleet, n[1], "active");
        set(&fleet, n[2], "verifying");
        link(&fleet, type_named(&fleet, "Blocked by"), n[0], &[n[1], n[2]]);
        let held = fleet.read(|c| held_transition(c, n[0])).unwrap().expect("held");
        assert_eq!((held.from.as_str(), held.to.as_str()), ("design", "planning"));
        assert_eq!(held.holds.len(), 2);
        assert!(held.holds[0].why().contains("Node 1"));
        let gate = gate_criterion(&fleet, n[0], "design", "planning").unwrap().unwrap();
        assert_eq!(gate.outcome, OUTCOME_FAIL);
        assert!(gate.detail.contains("Node 1") && gate.detail.contains("Node 2"));

        set(&fleet, n[1], "done");
        assert_eq!(fleet.read(|c| holds(c, n[0])).unwrap().len(), 1);
        set(&fleet, n[2], "released");
        assert!(fleet.read(|c| held_transition(c, n[0])).unwrap().is_none());
        let gate = gate_criterion(&fleet, n[0], "design", "planning").unwrap().unwrap();
        assert_eq!(gate.outcome, OUTCOME_PASS);
    }

    #[test]
    fn a_descriptive_type_never_holds_and_adds_no_criterion() {
        let (fleet, n) = store();
        set(&fleet, n[0], "design");
        set(&fleet, n[1], "active");
        link(&fleet, type_named(&fleet, "Verified by"), n[0], &[n[1]]);
        assert!(fleet.read(|c| holds(c, n[0])).unwrap().is_empty());
        assert!(gate_criterion(&fleet, n[0], "design", "planning").unwrap().is_none());
    }

    #[test]
    fn the_rule_follows_the_stored_effect_not_the_name() {
        let (fleet, n) = store();
        set(&fleet, n[0], "design");
        set(&fleet, n[1], "active");
        let id = Uuid::new_v4();
        let define = |name: &str, effect| {
            fleet
                .interview(
                    tod_store::interview::ACTOR_USER,
                    tod_store::interview::InterviewCommand::Relationships(Op::DefineType {
                        id,
                        name: name.into(),
                        reverse_name: "Needed by".into(),
                        effect,
                        from_kinds: vec![],
                        to_kinds: vec![],
                        at: 1,
                    }),
                )
                .unwrap()
        };
        define("Waits for", Effect::None);
        link(&fleet, id, n[0], &[n[1]]);
        assert!(fleet.read(|c| holds(c, n[0])).unwrap().is_empty());
        // Editing the type's effect changes it, and a rename keeps the links.
        fleet
            .interview(
                tod_store::interview::ACTOR_USER,
                tod_store::interview::InterviewCommand::Relationships(Op::EditType {
                    id,
                    name: Some("Holds on".into()),
                    reverse_name: None,
                    effect: Some(Effect::Blocks),
                    from_kinds: None,
                    to_kinds: None,
                }),
            )
            .unwrap();
        let held = fleet.read(|c| holds(c, n[0])).unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].label, "Holds on");
        assert_eq!(rule_of(Effect::Blocks), Some(BLOCKS_RULE));
        assert_eq!(rule_of(Effect::None), None);
    }

    #[test]
    fn a_target_with_no_lifecycle_is_said_to_never_resolve() {
        let (fleet, n) = store();
        set(&fleet, n[0], "design");
        link(&fleet, type_named(&fleet, "Blocked by"), n[0], &[n[1]]);
        let held = fleet.read(|c| holds(c, n[0])).unwrap();
        assert_eq!(held.len(), 1);
        assert!(held[0].why().contains("no lifecycle"));
    }

    #[test]
    fn a_node_in_its_last_state_is_not_held() {
        let (fleet, n) = store();
        set(&fleet, n[0], "done");
        link(&fleet, type_named(&fleet, "Blocked by"), n[0], &[n[1]]);
        assert!(fleet.read(|c| held_transition(c, n[0])).unwrap().is_none());
    }

    #[test]
    fn the_gate_out_of_the_current_state_fails_while_held() {
        let (fleet, n) = store();
        set(&fleet, n[0], "design");
        set(&fleet, n[1], "active");
        link(&fleet, type_named(&fleet, "Blocked by"), n[0], &[n[1]]);
        let gate = crate::phase::settle_gate(&fleet, n[0], "task/{slug}").unwrap();
        let held = gate.criteria.iter().find(|c| c.criterion.slug == CRITERION).expect("criterion present");
        assert!(!held.is_clear());
        assert!(!gate.clear());
        set(&fleet, n[1], "done");
        let gate = crate::phase::settle_gate(&fleet, n[0], "task/{slug}").unwrap();
        assert!(gate.criteria.iter().find(|c| c.criterion.slug == CRITERION).unwrap().is_clear());
    }
}
