//! What a conversation changed in the outline, one entry per item, and
//! reversing it. Nothing is reversed past the item's later changes, or with
//! items that depend on it, until the user has seen them ([`Ask`]).

use anyhow::{Result, bail};
use rusqlite::Connection;
use std::collections::{BTreeSet, HashSet};
use tod_store::conversation::{
    ActionRow, ContextTarget, ConversationRepo, Entity, EntitySnapshot, NetChange, NetOp, ReverseOutcome,
    capabilities_changes, dependents, inverse, net_changes, snapshot, stale,
};
use tod_store::fleet::{FleetStore, provision};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::outline::repos::{NodeRepo, ObligationRepo, PlanStepRepo};
use tod_store::outline::{Capability, DisplayTitle as _, OutlineMutation};
use uuid::Uuid;

/// One item the conversation changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub entity: Entity,
    pub item: Uuid,
    /// "Added requirement", "Moved task".
    pub what: String,
    /// The task it is on; `None` for a task itself.
    pub on: Option<String>,
    /// Its text before, when that is not its text now.
    pub was: Option<String>,
    /// Its text now, or the last it had.
    pub text: String,
    /// What else changed on it, and where it came from.
    pub notes: Vec<String>,
    /// Why the agent was not sure of it.
    pub unsure: Option<String>,
    /// What [`reverse`] takes to reverse it, or to apply it again.
    pub actions: Vec<i64>,
    pub reversed: bool,
}

/// What reversing would also do, for the user to confirm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ask {
    /// Changed again since the conversation did; those edits are lost.
    pub changed_since: Vec<Change>,
    /// Changes of the conversation that depend on what is reversed.
    pub also: Vec<Change>,
    /// Items the conversation did not make, removed with what holds them.
    pub others: Vec<String>,
}

impl Ask {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Reversed,
    /// Nothing was done: the user has to see this first.
    Confirm(Ask),
}

/// What `conversation` changed, by task in outline order.
pub fn list(conn: &Connection, conversation: Uuid) -> Result<Vec<Change>> {
    let actions = ConversationRepo::new(conn).actions(conversation)?;
    if actions.is_empty() {
        return Ok(Vec::new());
    }
    net_changes(conn, conversation)?.iter().map(|change| describe(conn, change, &actions)).collect()
}

/// Reverse the changes `actions` name ([`Change::actions`]), all or none.
/// `confirmed` is the [`Ask`] the user agreed to; anything not in it is asked
/// about again.
pub fn reverse(fleet: &FleetStore, conversation: Uuid, actions: &[i64], confirmed: Option<&Ask>) -> Result<Outcome> {
    if actions.is_empty() {
        bail!("there is nothing to reverse");
    }
    let (ask, removed) = fleet.read(|conn| look(conn, conversation, actions))?;
    for node in removed {
        let left = provision::locations_in_subtree(fleet, &node.to_string())?;
        if let Some(first) = left.first() {
            bail!(
                "it would delete \"{}\", which has files of its own (a worktree or a sandbox). Delete the task in the outline, which removes them first",
                first.node_title
            );
        }
    }
    if !ask.is_empty() && confirmed != Some(&ask) {
        return Ok(Outcome::Confirm(ask));
    }
    let outcome = fleet.interview(
        ACTOR_USER,
        InterviewCommand::ReverseConversationActions {
            conversation_id: conversation,
            action_ids: actions.to_vec(),
            include_dependents: !ask.also.is_empty(),
            force: !ask.changed_since.is_empty(),
        },
    )?;
    match serde_json::from_value(outcome)? {
        ReverseOutcome::Applied { .. } => Ok(Outcome::Reversed),
        // Something changed between the look and the write.
        ReverseOutcome::NeedsConfirmation { .. } => {
            Ok(Outcome::Confirm(fleet.read(|conn| look(conn, conversation, actions))?.0))
        }
    }
}

/// What reversing `actions` would also do, and the nodes it would delete.
fn look(conn: &Connection, conversation: Uuid, actions: &[i64]) -> Result<(Ask, Vec<Uuid>)> {
    let rows = ConversationRepo::new(conn).actions(conversation)?;
    let depend = dependents(conn, conversation, actions)?;
    let all: BTreeSet<i64> = actions.iter().chain(&depend).copied().collect();
    let selected: Vec<&ActionRow> = rows.iter().filter(|row| all.contains(&row.id)).collect();
    if let Some(gone) = actions.iter().find(|id| !selected.iter().any(|row| row.id == **id)) {
        bail!("change {gone} is not part of this conversation");
    }
    let items: Vec<Uuid> = selected.iter().map(|row| row.entity_id).collect();
    let stale = stale(conn, conversation, &items)?;

    let mut ask = Ask::default();
    for change in net_changes(conn, conversation)? {
        if stale.contains(&change.id) {
            ask.changed_since.push(describe(conn, &change, &rows)?);
        }
        if change.action_ids.iter().any(|id| depend.contains(id)) {
            ask.also.push(describe(conn, &change, &rows)?);
        }
    }

    // Reversing an addition deletes the item with everything in it.
    let (mut nodes, mut specs) = (Vec::new(), Vec::new());
    for row in selected.iter().filter(|row| row.reversed_by.is_none()) {
        for mutation in inverse(row)? {
            match mutation {
                OutlineMutation::DeleteNode { node_id } => nodes.push(node_id),
                OutlineMutation::DisableCapability { node_id, capability: Capability::Spec } => specs.push(node_id),
                _ => {}
            }
        }
    }
    let named: HashSet<Uuid> = items.into_iter().collect();
    let mut inside: Vec<Uuid> = Vec::new();
    for node in &nodes {
        for id in tod_store::outline::references::subtree_node_ids(conn, *node)? {
            if !inside.contains(&id) {
                inside.push(id);
            }
        }
    }
    for id in &inside {
        let Some(node) = NodeRepo::new(conn).get(*id)? else { continue };
        let title = node.display_title();
        if !named.contains(id) {
            ask.others.push(format!("Task \"{title}\""));
        }
        for step in PlanStepRepo::new(conn).list_for_node(*id)?.into_iter().filter(|step| !named.contains(&step.id)) {
            ask.others.push(format!("Plan step on \"{title}\": {}", step.body));
        }
    }
    specs.retain(|id| !inside.contains(id));
    for id in inside.iter().chain(&specs) {
        let Some(node) = NodeRepo::new(conn).get(*id)? else { continue };
        for obligation in ObligationRepo::new(conn).list_for_node(*id)?.into_iter().filter(|o| !named.contains(&o.id)) {
            ask.others.push(format!("{} on \"{}\": {}", capitalized(&obligation.kind), node.display_title(), obligation.body));
        }
    }
    Ok((ask, nodes))
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

fn describe(conn: &Connection, change: &NetChange, rows: &[ActionRow]) -> Result<Change> {
    let mine = || rows.iter().rev().filter(|row| row.entity == change.entity && row.entity_id == change.id);
    // An addition that was reversed has no state before or now.
    let state = change
        .current
        .as_ref()
        .or(change.before.as_ref())
        .or_else(|| mine().find_map(|row| row.after.as_ref().or(row.before.as_ref())));
    let kind = match (change.entity, state) {
        (Entity::Obligation, Some(EntitySnapshot::Obligation { kind, .. })) => kind.replace('_', " "),
        (Entity::Obligation, _) => "obligation".into(),
        (Entity::Node, _) => "task".into(),
        (Entity::PlanStep, _) => "plan step".into(),
        (Entity::Capabilities, _) => "settings".into(),
    };
    let what = match change.op {
        NetOp::Added => format!("Added {kind}"),
        NetOp::Edited => format!("Changed {kind}"),
        NetOp::Moved => format!("Moved {kind}"),
        NetOp::Deleted => format!("Deleted {kind}"),
        NetOp::Reversed => format!("Reversed: {kind}"),
    };
    let title = |node: Uuid| -> Result<Option<String>> { Ok(NodeRepo::new(conn).get(node)?.map(|node| node.display_title())) };
    let on = match (change.entity, change.node_id) {
        (Entity::Node, _) | (_, None) => None,
        (_, Some(node)) => title(node)?,
    };
    let (before, now) = (change.before.as_ref(), change.current.as_ref());
    let mut text = state.map(EntitySnapshot::text).unwrap_or_default();
    let mut notes = Vec::new();
    if change.entity == Entity::Capabilities {
        let changed = capabilities_changes(before, now);
        if !changed.is_empty() {
            text = changed.join("; ");
        }
    } else if let (Some(before), Some(now)) = (before, now) {
        notes = settings_changed(before, now);
    }
    for context in &change.context {
        let name = match &context.target {
            ContextTarget::Node { label, .. } => label.clone(),
            ContextTarget::Item { entity, id, label } => {
                snapshot(conn, *entity, *id)?.map_or_else(|| label.clone(), |item| item.text())
            }
        };
        notes.push(format!("{} \"{name}\"", capitalized(&context.phrase)));
    }
    Ok(Change {
        entity: change.entity,
        item: change.id,
        what,
        on,
        was: (change.entity != Entity::Capabilities && now.is_some())
            .then(|| before.map(EntitySnapshot::text))
            .flatten()
            .filter(|was| *was != text),
        text,
        notes,
        unsure: change.flag.clone(),
        actions: change.action_ids.clone(),
        reversed: change.op == NetOp::Reversed,
    })
}

/// What differs between two states of an item besides its text and place.
fn settings_changed(before: &EntitySnapshot, now: &EntitySnapshot) -> Vec<String> {
    let mut out = Vec::new();
    let mut field = |name: &str, was: &str, is: &str| {
        if was != is {
            let or_none = |value: &str| if value.is_empty() { "none".to_string() } else { value.replace('_', " ") };
            out.push(format!("{name}: {} → {}", or_none(was), or_none(is)));
        }
    };
    match (before, now) {
        (
            EntitySnapshot::Obligation { section, phase, acts_in, visual_design_path, code_only, authority, .. },
            EntitySnapshot::Obligation {
                section: section2,
                phase: phase2,
                acts_in: acts_in2,
                visual_design_path: design2,
                code_only: code_only2,
                authority: authority2,
                ..
            },
        ) => {
            field("Section", section.as_deref().unwrap_or(""), section2.as_deref().unwrap_or(""));
            field("Phase", phase, phase2);
            field("Acts in", acts_in, acts_in2);
            field("Design", visual_design_path.as_deref().unwrap_or(""), design2.as_deref().unwrap_or(""));
            field("Checked in code only", code_only.as_deref().unwrap_or(""), code_only2.as_deref().unwrap_or(""));
            field("Stands behind it", authority, authority2);
        }
        (
            EntitySnapshot::PlanStep { status, note, phase, depends_on, satisfies, .. },
            EntitySnapshot::PlanStep {
                status: status2, note: note2, phase: phase2, depends_on: depends2, satisfies: satisfies2, ..
            },
        ) => {
            field("Status", status, status2);
            field("Note", note.as_deref().unwrap_or(""), note2.as_deref().unwrap_or(""));
            field("Phase", phase, phase2);
            field("Depends on", &count(depends_on.len(), "step"), &count(depends2.len(), "step"));
            field("Satisfies", &count(satisfies.len(), "obligation"), &count(satisfies2.len(), "obligation"));
            if depends_on != depends2 && depends_on.len() == depends2.len() {
                out.push("Depends on other steps".into());
            }
            if satisfies != satisfies2 && satisfies.len() == satisfies2.len() {
                out.push("Satisfies other obligations".into());
            }
        }
        _ => {}
    }
    out
}

fn count(n: usize, of: &str) -> String {
    if n == 1 { format!("1 {of}") } else { format!("{n} {of}s") }
}
