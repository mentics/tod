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
    /// Every window's error bar: a save failure is shown in all of them, so one
    /// still open sees it when the window that made the change has closed.
    pub error_bars: Rc<RefCell<Vec<zgx::reactive::Signal<String>>>>,
}

/// Now, in milliseconds.
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The store's write for one change to a view.
pub fn op_of(write: crate::shell::views::Write) -> Op {
    use crate::shell::views::Write;
    match write {
        Write::Put { name, layout } => {
            Op::PutView { name, layout: serde_json::to_value(&layout).expect("a layout is JSON"), at: now() }
        }
        Write::Delete(name) => Op::DeleteView { name },
        Write::Rename { from, to } => Op::RenameView { from, to },
        Write::Current(name) => Op::SetCurrent { name },
    }
}

/// Where a window's view changes go: one view at a time, so windows on the
/// same data root never put back each other's changes.
pub fn sink(write: &Rc<dyn Fn(Op)>) -> crate::shell::views::Sink {
    let write = write.clone();
    crate::shell::views::Sink(Rc::new(move |change| write(op_of(change))))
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

/// Defaults shipped after a data root was made (`defaults/upgrades.json`):
/// each set has a version, and a data root receives each set once.
pub const SHIPPED_UPGRADES: &str = include_str!("../defaults/upgrades.json");

#[derive(serde::Deserialize)]
struct Upgrades {
    upgrades: Vec<Upgrade>,
}

#[derive(serde::Deserialize)]
struct Upgrade {
    version: i64,
    steps: Vec<UpgradeStep>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum UpgradeStep {
    /// Add the shipped collection with this id.
    AddCollection(String),
    /// Give the shipped collection its chip of this kind, where the data root
    /// still has that collection as it was shipped without it.
    AddChip { collection: String, chip: String },
    /// The shipped collection's Kind filter once named `was` (the shipped one
    /// names more): changed, where the data root still has it as it was.
    ReplaceKinds { collection: String, was: String },
}

fn upgrades() -> Vec<Upgrade> {
    let upgrades: Upgrades = serde_json::from_str(SHIPPED_UPGRADES).expect("defaults/upgrades.json is a valid set of upgrades");
    upgrades.upgrades
}

/// The version of the shipped defaults this build holds: a new data root is
/// seeded with all of them, so it is recorded as having received them.
pub fn shipped_defaults_version() -> i64 {
    upgrades().iter().map(|upgrade| upgrade.version).max().unwrap_or(0)
}

/// What an older data root, which received the defaults up to `received`, is
/// still owed: one store write per version, oldest first, each a set of
/// conditional steps (`tod_store::saved_views::DefaultStep`).
pub fn owed_defaults(received: i64) -> Result<Vec<Op>, String> {
    use tod_store::saved_views::DefaultStep;
    let shipped = shipped_collections();
    let mut out = Vec::new();
    let mut owed: Vec<Upgrade> = upgrades().into_iter().filter(|upgrade| upgrade.version > received).collect();
    owed.sort_by_key(|upgrade| upgrade.version);
    for upgrade in owed {
        let mut steps = Vec::new();
        for step in upgrade.steps {
            let id = match &step {
                UpgradeStep::AddCollection(id)
                | UpgradeStep::AddChip { collection: id, .. }
                | UpgradeStep::ReplaceKinds { collection: id, .. } => id,
            };
            let config = shipped.get(id).ok_or_else(|| {
                format!("defaults/upgrades.json version {} names collection {id}, which is not shipped", upgrade.version)
            })?;
            let row = row_of(config);
            steps.push(match step {
                UpgradeStep::AddCollection(_) => DefaultStep::AddCollection(row),
                UpgradeStep::ReplaceKinds { collection, was } => {
                    let mut from = row.chips.clone();
                    let mut changed = false;
                    for chip in from.as_array_mut().into_iter().flatten() {
                        if let Some(filter) = chip.get_mut("Filter")
                            && filter.get("field").and_then(|f| f.as_str()) == Some("Kind")
                        {
                            filter["value"] = serde_json::Value::String(was.clone());
                            changed = true;
                        }
                    }
                    if !changed {
                        return Err(format!(
                            "defaults/upgrades.json version {} changes the Kind filter of {collection}, which ships none",
                            upgrade.version
                        ));
                    }
                    DefaultStep::ReplaceChips { id: collection, from, to: row.chips }
                }
                UpgradeStep::AddChip { chip, collection } => {
                    let chips = row.chips.as_array().cloned().unwrap_or_default();
                    let is_kind = |c: &serde_json::Value| c.get(&chip).is_some() || c.as_str() == Some(chip.as_str());
                    if !chips.iter().any(is_kind) {
                        return Err(format!(
                            "defaults/upgrades.json version {} adds a {chip} chip to {collection}, which ships none",
                            upgrade.version
                        ));
                    }
                    let from: Vec<serde_json::Value> = chips.iter().filter(|c| !is_kind(c)).cloned().collect();
                    DefaultStep::ReplaceChips { id: collection, from: serde_json::Value::Array(from), to: row.chips }
                }
            });
        }
        out.push(Op::ApplyDefaults { version: upgrade.version, steps, at: now() });
    }
    Ok(out)
}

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
        let seeded_views: Vec<tod_store::saved_views::View> = views
            .rows()
            .into_iter()
            .map(|(name, layout)| tod_store::saved_views::View { name, layout })
            .collect();
        let seeded_rows: Vec<_> = configs.collections.iter().map(row_of).collect();
        if backend.is_read_only() {
            // Nothing is written: the shipped views and collections are shown for this session only.
            stored = tod_store::saved_views::Views {
                views: seeded_views,
                current: Some(views.current_name().to_string()),
                seeded: true,
            };
            rows = seeded_rows;
        } else {
            backend.write_saved_now(Op::Seed {
                collections: seeded_rows,
                views: seeded_views,
                current: Some(views.current_name().to_string()),
                defaults_version: shipped_defaults_version(),
                at: now(),
            })?;
            (stored, rows) = backend.saved_config()?;
        }
    } else if !backend.is_read_only() {
        // An older data root receives the defaults shipped since it was made,
        // once each. A read-only window leaves them for the next one that writes.
        let owed = owed_defaults(backend.saved_defaults_version()?)?;
        if !owed.is_empty() {
            for op in owed {
                backend.write_saved_answer(op)?;
            }
            (stored, rows) = backend.saved_config()?;
        }
    }
    let views = Views::from_rows(
        stored.views.into_iter().map(|view| (view.name, view.layout)).collect(),
        stored.current.as_deref(),
    )?;
    let mut configs = Configs { collections: Vec::new() };
    for row in rows {
        let chips = tod_core::collection::model::chips_from_value(row.chips)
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
    Ok(Saved { views, configs, write, ask, last_write, errors: RefCell::new(Some(rx)), error_bars: Default::default() })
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

    /// The stored layout of the view `name`.
    fn layout_of(&self, name: &str) -> Option<&serde_json::Value> {
        self.views.iter().find(|(own, _)| own == name).map(|(_, layout)| layout)
    }

    pub fn of_loaded(saved: &Saved, views: &Views) -> Self {
        Stored {
            views: views.rows(),
            current: views.current_name().to_string(),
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
    let mut seen = Stored::of_loaded(saved, &shell.state.with_untracked(|state| state.views.clone()));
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
            let before = std::mem::replace(&mut seen, stored.clone());
            // Another window changed the view this one shows: take its layout,
            // unless a drag here has not been saved yet.
            let current = shell.state.with_untracked(|state| {
                (state.views.current_name().to_string(), serde_json::to_value(state.views.layout()).ok(), state.drag_from.is_some())
            });
            let adopt = !current.2
                && stored.layout_of(&current.0) != before.layout_of(&current.0)
                && stored.layout_of(&current.0) != current.1.as_ref();
            if let Err(why) = apply(&shell, panels.as_ref(), read, adopt) {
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
    adopt: bool,
) -> Result<(), String> {
    let mut configs = Configs { collections: Vec::new() };
    for row in rows {
        let chips = tod_core::collection::model::chips_from_value(row.chips)
            .map_err(|error| format!("The collection {} cannot be read: {error}", row.name))?;
        configs.collections.push(tod_core::collection::model::Config { id: row.id, name: row.name, chips });
    }
    let rows: Vec<_> = views.views.into_iter().map(|view| (view.name, view.layout)).collect();
    let mut failed = None;
    let mut notice = None;
    shell.state.update(|state| match state.views.reload(rows, views.current.as_deref(), adopt) {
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
    /// A root whose Activity is as an older version shipped it comes to list
    /// the secrets changed in Settings and the agent sessions too; one the user
    /// changed keeps its own filter.
    #[cfg(feature = "live")]
    #[test]
    fn activity_comes_to_list_the_newer_kinds_unless_the_user_changed_it() {
        use tod_store::saved_views::{self as store, Op};
        let shipped = super::shipped_collections();
        let activity = super::row_of(shipped.get("activity").unwrap());
        let with_kinds = |kinds: &str| {
            let mut row = activity.clone();
            for chip in row.chips.as_array_mut().unwrap() {
                if let Some(filter) = chip.get_mut("Filter") {
                    filter["value"] = serde_json::Value::String(kinds.into());
                }
            }
            row
        };
        assert!(activity.chips.to_string().contains("Edit, Event, Session, Setting"), "the shipped Activity lists sessions and settings");
        for (stored, version, takes) in [("Edit, Event", 2, true), ("Edit, Event, Setting", 3, true), ("Edit", 2, false)] {
            let scratch = crate::smoke_support::Scratch::new().unwrap();
            let conn = tod_store::fleet::schema::open_writer_connection(&scratch.path().join("tod.db")).unwrap();
            let view = store::View { name: "Default".into(), layout: serde_json::json!({}) };
            store::apply(&conn, &Op::Seed { collections: vec![with_kinds(stored)], views: vec![view], current: None, defaults_version: version, at: 1 }).unwrap();
            for op in super::owed_defaults(version).unwrap() {
                store::apply(&conn, &op).unwrap();
            }
            let now = store::collection(&conn, "activity").unwrap().unwrap().chips;
            assert_eq!(now == activity.chips, takes, "stored {stored}: {now}");
        }
    }

    /// A data root seeded before the Activity collection and the status group
    /// order shipped receives them once, and keeps what its user changed.
    #[cfg(feature = "live")]
    #[test]
    fn an_older_root_receives_the_defaults_shipped_since_once() {
        use tod_store::saved_views::{self as store, Op};
        let scratch = crate::smoke_support::Scratch::new().unwrap();
        let conn = tod_store::fleet::schema::open_writer_connection(&scratch.path().join("tod.db")).unwrap();
        // As an older build seeded it: no Activity, no group order, version 0.
        let shipped = super::shipped_collections();
        let older: Vec<store::Collection> = shipped
            .collections
            .iter()
            .filter(|c| c.id != "activity" && c.id != "running-sessions")
            .map(|c| {
                let mut row = super::row_of(c);
                let kept: Vec<serde_json::Value> =
                    row.chips.as_array().unwrap().iter().filter(|chip| chip.get("GroupOrder").is_none()).cloned().collect();
                row.chips = serde_json::Value::Array(kept);
                row
            })
            .collect();
        let view = store::View { name: "Default".into(), layout: serde_json::json!({}) };
        store::apply(&conn, &Op::Seed { collections: older, views: vec![view], current: None, defaults_version: 0, at: 1 }).unwrap();
        // The user reordered Needs my decision's groups themselves.
        let mut mine = store::collection(&conn, "needs-my-decision").unwrap().unwrap();
        mine.chips.as_array_mut().unwrap().push(serde_json::json!({ "GroupOrder": ["Ready for you"] }));
        store::apply(&conn, &Op::PutCollection { collection: mine.clone(), at: 2 }).unwrap();

        let owed = super::owed_defaults(store::defaults_version(&conn).unwrap()).unwrap();
        assert_eq!(owed.len(), 4, "one step per version shipped since");
        for op in &owed {
            store::apply(&conn, op).unwrap();
        }
        let row = |id: &str| store::collection(&conn, id).unwrap();
        assert_eq!(row("activity").map(|c| c.chips), Some(super::row_of(shipped.get("activity").unwrap()).chips));
        assert_eq!(row("running-sessions").map(|c| c.chips), Some(super::row_of(shipped.get("running-sessions").unwrap()).chips), "version 2 adds the running sessions");
        assert_eq!(row("tasks").unwrap().chips, super::row_of(shipped.get("tasks").unwrap()).chips, "Tasks has the group order");
        assert_eq!(row("needs-my-decision").unwrap(), mine, "the user's own order is kept");
        assert_eq!(store::defaults_version(&conn).unwrap(), super::shipped_defaults_version());
        assert!(super::owed_defaults(super::shipped_defaults_version()).unwrap().is_empty(), "nothing is owed twice");
    }

    #[test]
    fn every_shipped_upgrade_names_shipped_collections_and_chips() {
        assert!(super::shipped_defaults_version() >= 1);
        super::owed_defaults(0).expect("defaults/upgrades.json reads against defaults/collections.json");
    }

    #[test]
    fn the_shipped_collections_are_tasks_then_the_task_ones_then_self_improvement() {
        let ids: Vec<String> = super::shipped_collections().collections.into_iter().map(|c| c.id).collect();
        assert_eq!(
            ids,
            [
                "tasks",
                "all-items",
                "needs-my-decision",
                "stalled",
                "new-lessons",
                "lessons-by-status",
                "patterns",
                "applied-changes",
                "analyses",
                "metrics-and-alerts",
                "activity",
                "running-sessions"
            ]
        );
    }
}
