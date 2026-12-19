//! Collections: the items of a data root as a collection lists them, each
//! with the status a person reads, and the rules that choose and arrange them
//! (`model`). The app's collection panels, Resolve blockers and the Shepherd's
//! source (`tod_core::shepherd`) all read items from here, so a collection
//! selects the same tasks wherever it is used.

pub mod activity;
pub mod detail;
pub mod links;
pub mod model;
pub mod product;
pub mod sessions;
pub mod tags;
pub mod title;

use std::{collections::{BTreeSet, HashMap}, sync::Arc};

use anyhow::Result;
use rusqlite::Connection;
use tod_store::outline::{
    repos::{ListRepo, TreeLoader},
    types::{Capability, FlatNodeRow},
};
use uuid::Uuid;

use crate::next_actor::{NextActor, NodeStanding, YouReason};
pub use model::{Config, Item};

/// What the user is told about a node's standing. `Stalled` and `Ready for
/// you` come from `crate::supervision`, the one rule every view reads;
/// otherwise the standing's own status.
pub fn status_of(standing: &NodeStanding) -> &'static str {
    // Set aside for a while: in neither panel until that ends.
    if standing.deferred.is_some() {
        return "Deferred";
    }
    if let Some(status) = crate::supervision::Supervision::of(standing).status() {
        return status;
    }
    match &standing.actor {
        NextActor::Working { .. } => "Working",
        NextActor::You { why, .. } => match why {
            YouReason::Request { .. } | YouReason::Permission { .. } => "Needs a decision",
            YouReason::Failed { .. } => "Failed",
            YouReason::Stopped { .. } => "Stopped",
            YouReason::Paused => "Paused",
            YouReason::NotStarted => "Not started",
            YouReason::DraftReady { .. } => crate::supervision::READY_FOR_YOU,
        },
        NextActor::Others { .. } => "Waiting",
        NextActor::Done => "Done",
    }
}

/// Every saved outline and each node in it, once, with its status from
/// `standings` (`crate::next_actor::compute`).
pub fn items_of(conn: &Connection, standings: &HashMap<Uuid, NodeStanding>) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    let costs = tod_store::conversation_usage::costs_by_node(conn)?;
    for list in ListRepo::new(conn).list_all()? {
        let list_id: Arc<str> = list.id.to_string().into();
        items.push(outline_item(&list_id, &list.title, &list.slug));
        for row in TreeLoader::new(conn).flatten_all(list.id)? {
            if !seen.insert(row.node.id) {
                continue;
            }
            let task = row.capabilities.contains(&Capability::Lifecycle)
                && tod_store::fleet::node_actions::is_task_node(conn, row.node.id)?;
            let kind = kind_of(task, row.capabilities.contains(&Capability::Spec));
            let mut item = item_of(&row, kind, Some(&list_id));
            if let Some(standing) = standings.get(&row.node.id) {
                item.status = status_of(standing);
            }
            item.cost = costs.get(&row.node.id).and_then(cost_of);
            item.unpriced = costs.get(&row.node.id).map_or(0, unpriced_of);
            items.push(item);
        }
    }
    Ok(items)
}

/// An item's agent cost in whole dollars (rounded), from what its sessions
/// spent at list prices. `None` when nothing was recorded or no recorded turn
/// could be priced: the cost is left blank, never guessed.
pub fn cost_of(spent: &tod_store::conversation_usage::Spent) -> Option<u32> {
    if spent.is_empty() || spent.unpriced_turns == spent.turns {
        return None;
    }
    Some(u32::try_from((spent.micros + 500_000) / 1_000_000).unwrap_or(u32::MAX))
}

/// How many of an item's turns could not be priced (their model has no known
/// price): shown beside the cost, never added to it.
pub fn unpriced_of(spent: &tod_store::conversation_usage::Spent) -> u32 {
    u32::try_from(spent.unpriced_turns).unwrap_or(u32::MAX)
}

/// The item type a node is listed as.
pub fn kind_of(task: bool, specification: bool) -> &'static str {
    if task {
        "Task"
    } else if specification {
        "Product definition"
    } else {
        "Node"
    }
}

/// The collection item for one outline node. A node with no parent of its own
/// sits under `root`, the saved outline it was placed in.
pub fn item_of(row: &FlatNodeRow, kind: &'static str, root: Option<&Arc<str>>) -> Item {
    // A ticket id stored empty is no ticket: no dangling separator.
    let detail = match row.ticket_id.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(ticket) => format!("{} · {ticket}", row.node.slug),
        None => row.node.slug.clone(),
    };
    Item {
        id: row.node.id.to_string().into(),
        name: title::plain_title(&row.node.title).into(),
        kind,
        status: "",
        phase: row.lifecycle.clone().unwrap_or_default().into(),
        tags: row.tags.clone().into(),
        cost: None,
        unpriced: 0,
        session: None,
        at: 0,
        parent: row.parent_id.map(|id| id.to_string().into()).or_else(|| root.cloned()),
        detail: Some(detail.into()),
    }
}

/// The collection item for a saved outline itself.
pub fn outline_item(id: &str, title: &str, slug: &str) -> Item {
    Item {
        id: id.into(),
        name: title::plain_title(title).into(),
        kind: "Outline",
        status: "",
        phase: "".into(),
        tags: Arc::from([]),
        cost: None,
        unpriced: 0,
        session: None,
        at: 0,
        parent: None,
        detail: Some(slug.into()),
    }
}

/// The ids of the items `config` selects (its filters; arrangement aside).
pub fn selected(items: &[Item], config: &Config) -> BTreeSet<Arc<str>> {
    selected_in(items, &links::Links::default(), config)
}

/// The same, with the typed links between the items known, for a
/// **Relationship** criterion.
pub fn selected_in(items: &[Item], links: &links::Links, config: &Config) -> BTreeSet<Arc<str>> {
    model::rows_in(items, links, config, &BTreeSet::new())
        .into_iter()
        .filter_map(|row| row.item.map(|item| item.id))
        .collect()
}
