//! The window's saved views and collections, kept in the data root's
//! `tod.db` (`tod_store::saved_views`). A data root that has none gets the
//! shipped configuration (`defaults/`), or what an older build kept in its
//! own files (`zgx-views.json`, `zgx-collections.json`), written once; after
//! that the rows are the user's.

use std::{cell::RefCell, rc::Rc};

use crate::shell::views::Views;
use tod_core::collection::model::Configs;
use tod_store::saved_views::Op;

pub struct Saved {
    pub views: Views,
    pub configs: Configs,
    /// Where changes go, in order, off the UI thread.
    pub write: Rc<dyn Fn(Op)>,
    /// Why a change could not be saved, as it happens.
    pub errors: RefCell<Option<tokio::sync::mpsc::UnboundedReceiver<String>>>,
}

/// Now, in milliseconds.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The write that saves every view, in order, and the current one.
pub fn put_views(all: &[crate::shell::views::SavedView], current: &str) -> Op {
    Op::PutViews {
        views: all
            .iter()
            .map(|view| tod_store::saved_views::View {
                name: view.name.clone(),
                layout: serde_json::to_value(&view.layout).expect("a layout is JSON"),
            })
            .collect(),
        current: current.to_string(),
        at: now(),
    }
}

/// The stored form of a collection.
pub fn row_of(config: &tod_core::collection::model::Config) -> tod_store::saved_views::Collection {
    tod_store::saved_views::Collection {
        id: config.id.clone(),
        name: config.name.clone(),
        chips: serde_json::to_value(&config.chips).expect("chips are JSON"),
    }
}

/// The shipped collections (`defaults/collections.json`).
pub fn shipped_collections() -> Configs {
    serde_json::from_str(SHIPPED_COLLECTIONS).expect("defaults/collections.json is a valid set of collections")
}

pub const SHIPPED_COLLECTIONS: &str = include_str!("../defaults/collections.json");

/// A collections file from an older build, if there is one: a set of
/// collections, or one collection without an id (read as `legacy_id`).
pub fn legacy_collections(path: &std::path::Path, legacy_id: &str) -> std::io::Result<Option<Configs>> {
    use tod_core::collection::model::Config;
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if let Ok(configs) = serde_json::from_slice::<Configs>(&bytes) {
        return Ok(Some(configs));
    }
    let mut one: Config = serde_json::from_slice(&bytes).map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: {error}", path.display()))
    })?;
    if one.id.is_empty() {
        one.id = legacy_id.to_string();
    }
    Ok(Some(Configs { collections: vec![one] }))
}

/// The data root's views and collections, seeding them first when it has none.
#[cfg(feature = "live")]
pub fn open(backend: &crate::live::Backend, root: &std::path::Path) -> Result<Saved, Box<dyn std::error::Error>> {
    let (mut stored, mut rows) = backend.saved_config()?;
    if !stored.seeded {
        let views = Views::legacy(&root.join("zgx-views.json"))?.unwrap_or_else(Views::shipped);
        let mut configs = legacy_collections(&root.join("zgx-collections.json"), crate::collection::ID)?
            .unwrap_or_else(|| Configs { collections: Vec::new() });
        for shipped in shipped_collections().collections {
            if configs.get(&shipped.id).is_none() {
                configs.collections.push(shipped);
            }
        }
        backend.write_saved_now(Op::Seed {
            collections: configs.collections.iter().map(row_of).collect(),
            views: views
                .rows()
                .into_iter()
                .map(|(name, layout)| tod_store::saved_views::View { name, layout })
                .collect(),
            current: Some(views.current_name().to_string()),
            at: now(),
        })?;
        (stored, rows) = backend.saved_config()?;
    }
    let views = Views::from_rows(
        stored.views.into_iter().map(|view| (view.name, view.layout)).collect(),
        stored.current.as_deref(),
    )?;
    let mut configs = Configs { collections: Vec::new() };
    for row in rows {
        let chips = serde_json::from_value(row.chips)
            .map_err(|error| format!("The collection {} cannot be read: {error}", row.name))?;
        configs.collections.push(tod_core::collection::model::Config { id: row.id, name: row.name, chips });
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    Ok(Saved { views, configs, write: backend.saved_writer(tx), errors: RefCell::new(Some(rx)) })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shipped_collections_are_the_task_ones_then_self_improvement() {
        let ids: Vec<String> = super::shipped_collections().collections.into_iter().map(|c| c.id).collect();
        assert_eq!(
            ids,
            [
                "all-items",
                "needs-my-decision",
                "stalled",
                "new-lessons",
                "lessons-by-status",
                "patterns",
                "applied-changes",
                "analyses",
                "metrics-and-alerts"
            ]
        );
    }
}
