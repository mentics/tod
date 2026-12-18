//! The window's saved views and collections, kept in the data root's
//! `tod.db` (`tod_store::saved_views`). A data root that has none gets the
//! shipped configuration (`defaults/`), or what an older build kept in its
//! own files (`zgx-views.json`, `zgx-collections.json`), written once; after
//! that the rows are the user's.

use std::{cell::RefCell, rc::Rc};

use crate::shell::views::Views;
use tod_core::collection::model::Configs;
use tod_store::saved_views::Op;

/// Writes one change and answers whether it was saved, in order with the rest.
pub type Asker = Rc<dyn Fn(Op) -> tokio::sync::oneshot::Receiver<Result<(), String>>>;

pub struct Saved {
    pub views: Views,
    pub configs: Configs,
    /// Where changes go, in order, off the UI thread.
    pub write: Rc<dyn Fn(Op)>,
    /// When this window last handed a change to the writer: a change notice
    /// soon after is most likely its own write landing, so a reload waits it out.
    pub last_write: Rc<std::cell::Cell<Option<std::time::Instant>>>,
    /// As `write`, for a change whose refusal is shown where it was made.
    pub ask: Asker,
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
    let last_write: Rc<std::cell::Cell<Option<std::time::Instant>>> = Default::default();
    let (writer, asker) = backend.saved_writer(tx);
    let stamp = last_write.clone();
    let write: Rc<dyn Fn(Op)> = Rc::new(move |op| {
        stamp.set(Some(std::time::Instant::now()));
        writer(op)
    });
    let stamp = last_write.clone();
    let ask: Asker = Rc::new(move |op| {
        stamp.set(Some(std::time::Instant::now()));
        asker(op)
    });
    Ok(Saved { views, configs, write, ask, last_write, errors: RefCell::new(Some(rx)) })
}

/// What the data root held when last read: every view, the current one's name,
/// and every collection. Two reads that are equal changed nothing.
#[derive(Clone, PartialEq)]
pub struct Stored {
    views: Vec<(String, serde_json::Value)>,
    current: String,
    collections: Vec<(String, String, serde_json::Value)>,
}

impl Stored {
    pub fn of_rows(views: &tod_store::saved_views::Views, collections: &[tod_store::saved_views::Collection]) -> Self {
        Stored {
            views: views.views.iter().map(|v| (v.name.clone(), v.layout.clone())).collect(),
            current: views.current.clone().or_else(|| views.views.first().map(|v| v.name.clone())).unwrap_or_default(),
            collections: collections.iter().map(|c| (c.id.clone(), c.name.clone(), c.chips.clone())).collect(),
        }
    }

    pub fn of_loaded(saved: &Saved) -> Self {
        Stored {
            views: saved.views.rows(),
            current: saved.views.current_name().to_string(),
            collections: saved.configs.collections.iter().map(|c| {
                let row = row_of(c);
                (row.id, row.name, row.chips)
            }).collect(),
        }
    }
}

/// How long after this window's own write a change notice is waited out.
const OWN_WRITE_SETTLE: std::time::Duration = std::time::Duration::from_millis(1000);

/// Follow the views and collections other processes change (`tod-cli
/// collections`, `tod-cli views`, another window): on each change notice, read
/// them again off the UI thread and, when they differ from the last read, put
/// them in the window. The current view and its slots stay put; a current view
/// deleted elsewhere is replaced by another with a notice; a collection deleted
/// elsewhere leaves its slot showing an error. A failure is shown, never dropped.
#[cfg(feature = "live")]
pub fn follow(
    saved: &Saved,
    backend: crate::live::Backend,
    tasks: &zgx_desktop::TaskSpawner,
    shell: crate::shell::view::Shell,
    panels: Option<crate::collection::Panels>,
    error: zgx::reactive::Signal<String>,
) {
    let mut events = backend.changes();
    let last_write = saved.last_write.clone();
    let mut seen = Stored::of_loaded(saved);
    tasks.spawn(async move {
        while let Some(event) = events.recv().await {
            if let Err(why) = event {
                error.set(why);
                continue;
            }
            if let Some(at) = last_write.get() {
                let since = at.elapsed();
                if since < OWN_WRITE_SETTLE {
                    zgx::timer::sleep(OWN_WRITE_SETTLE - since).await;
                }
            }
            let read = match backend.reload_saved().await {
                Ok(Ok(read)) => read,
                Ok(Err(why)) => {
                    error.set(format!("Could not read the views and collections again. {why}"));
                    continue;
                }
                Err(why) => {
                    error.set(format!("Could not read the views and collections again. The reload worker failed. {why}"));
                    continue;
                }
            };
            let stored = Stored::of_rows(&read.0, &read.1);
            if stored == seen {
                continue;
            }
            seen = stored;
            if let Err(why) = apply(&shell, panels.as_ref(), read) {
                error.set(why);
            }
        }
    });
}

#[cfg(feature = "live")]
fn apply(
    shell: &crate::shell::view::Shell,
    panels: Option<&crate::collection::Panels>,
    (views, rows): (tod_store::saved_views::Views, Vec<tod_store::saved_views::Collection>),
) -> Result<(), String> {
    let mut configs = Configs { collections: Vec::new() };
    for row in rows {
        let chips = serde_json::from_value(row.chips)
            .map_err(|error| format!("The collection {} cannot be read: {error}", row.name))?;
        configs.collections.push(tod_core::collection::model::Config { id: row.id, name: row.name, chips });
    }
    let rows: Vec<_> = views.views.into_iter().map(|view| (view.name, view.layout)).collect();
    let mut failed = None;
    let mut notice = None;
    shell.state.update(|state| match state.views.reload(rows, views.current.as_deref()) {
        Ok(changed) => notice = changed,
        Err(why) => failed = Some(why),
    });
    if let Some(why) = failed {
        return Err(why);
    }
    if let Some(panels) = panels {
        panels.set_configs(configs);
    }
    if let Some(notice) = notice {
        shell.toast(notice);
    }
    Ok(())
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
