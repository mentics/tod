//! The app's saved views and saved collections (`doc/redesign/panel-types.md`):
//! configuration the user owns, kept in `tod.db` so the app, `tod-cli` and
//! `tod-agentd` (the Shepherd's source collection) read the same ones. A view's
//! layout and a collection's chips are the app's own JSON; this module keeps
//! them whole and knows nothing of their shape (`tod_core::collection` reads
//! chips).
//!
//! What a new data root starts with is shipped configuration, written once by
//! `Op::Seed`; after that the rows are the user's to change or delete. A
//! default shipped later reaches an older data root once, through
//! `Op::ApplyDefaults`: each set of such defaults has a version, the data root
//! records the latest it received (`saved_defaults_state`), and every step is
//! conditional, so nothing the user changed or deleted is put back.
//!
//! Machine-local, not synced, not journaled: they arrange this machine's
//! windows and name no node.

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS saved_collections (
        id          TEXT PRIMARY KEY NOT NULL,
        name        TEXT NOT NULL,
        chips       TEXT NOT NULL,
        position    INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS saved_views (
        name        TEXT PRIMARY KEY NOT NULL,
        layout      TEXT NOT NULL,
        position    INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS saved_views_state (
        id          INTEGER PRIMARY KEY CHECK (id = 1),
        current     TEXT,
        seeded_at   INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS saved_defaults_state (
        id          INTEGER PRIMARY KEY CHECK (id = 1),
        version     INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    );
";

/// A saved collection: its chips are the app's JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub chips: serde_json::Value,
}

/// A saved view: its layout is the app's JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub name: String,
    pub layout: serde_json::Value,
}

/// Every saved view, in order, and the one the window shows.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Views {
    pub views: Vec<View>,
    pub current: Option<String>,
    /// Whether the shipped configuration was ever written. Until it is, the
    /// app seeds it; once it is, an empty list is the user's own doing.
    pub seeded: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Write the shipped (or imported) configuration, once: refused when the
    /// data root already has it, so nothing the user changed is put back.
    /// `defaults_version` is the version of the shipped defaults the
    /// configuration already holds, so none of them is offered again.
    Seed {
        collections: Vec<Collection>,
        views: Vec<View>,
        current: Option<String>,
        #[serde(default)]
        defaults_version: i64,
        at: i64,
    },
    /// Bring a data root the shipped defaults of `version`, once: nothing is
    /// done when it already received that version (or a later one). Each step
    /// is applied only where the user left things as they were shipped, and
    /// the answer lists what was applied and what was left, and why.
    ApplyDefaults { version: i64, steps: Vec<DefaultStep>, at: i64 },
    /// Add a collection, or change the one with its id.
    PutCollection { collection: Collection, at: i64 },
    /// Delete a collection; refused while the Shepherd takes tasks from it.
    DeleteCollection { id: String },
    /// Add a view, or change the layout of the one with its name. One view at
    /// a time, so windows on the same data root never overwrite each other's.
    PutView { name: String, layout: serde_json::Value, at: i64 },
    /// Delete a view; the data root keeps at least one. When it was the current
    /// view, the first remaining one becomes current.
    DeleteView { name: String },
    /// Rename a view (the current one follows its name).
    RenameView { from: String, to: String },
    /// The view a window opens with.
    SetCurrent { name: String },
}

/// One change a set of shipped defaults makes to an older data root.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultStep {
    /// Add a collection the data root lacks. Left when one with its id or its
    /// name is already there.
    AddCollection(Collection),
    /// Change a collection's chips from `from` to `to`, only while they are
    /// still exactly `from` (as shipped): a collection the user changed or
    /// deleted is left as it is.
    ReplaceChips { id: String, from: serde_json::Value, to: serde_json::Value },
}

/// The version of the shipped defaults the data root has received; 0 when none.
pub fn defaults_version(conn: &Connection) -> Result<i64> {
    let has_state = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'saved_defaults_state'",
        [],
        |row| row.get::<_, i64>(0),
    )? > 0;
    if !has_state {
        return Ok(0);
    }
    Ok(conn
        .query_row("SELECT version FROM saved_defaults_state WHERE id = 1", [], |row| row.get(0))
        .optional()?
        .unwrap_or(0))
}

fn record_defaults_version(conn: &Connection, version: i64, at: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO saved_defaults_state (id, version, updated_at) VALUES (1, ?1, ?2)
         ON CONFLICT(id) DO UPDATE SET version = MAX(version, ?1), updated_at = ?2",
        params![version, at],
    )?;
    Ok(())
}

/// Apply one step, saying what happened.
fn apply_default_step(conn: &Connection, step: &DefaultStep, at: i64) -> Result<serde_json::Value> {
    use serde_json::json;
    match step {
        DefaultStep::AddCollection(collection) => {
            let present: Option<String> = conn
                .query_row(
                    "SELECT id FROM saved_collections WHERE id = ?1 OR name = ?2 COLLATE NOCASE LIMIT 1",
                    params![collection.id, collection.name],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(id) = present {
                return Ok(json!({ "step": "add_collection", "id": collection.id, "applied": false,
                    "why": format!("the data root already has collection {id} by that id or name") }));
            }
            apply(conn, &Op::PutCollection { collection: collection.clone(), at })?;
            Ok(json!({ "step": "add_collection", "id": collection.id, "applied": true }))
        }
        DefaultStep::ReplaceChips { id, from, to } => {
            let Some(stored) = collection(conn, id)? else {
                return Ok(json!({ "step": "replace_chips", "id": id, "applied": false,
                    "why": "the data root has no such collection" }));
            };
            if &stored.chips == to {
                return Ok(json!({ "step": "replace_chips", "id": id, "applied": false, "why": "it already has them" }));
            }
            if &stored.chips != from {
                return Ok(json!({ "step": "replace_chips", "id": id, "applied": false,
                    "why": "it was changed since it was shipped" }));
            }
            conn.execute(
                "UPDATE saved_collections SET chips = ?2, updated_at = ?3 WHERE id = ?1",
                params![id, to.to_string(), at],
            )?;
            Ok(json!({ "step": "replace_chips", "id": id, "applied": true }))
        }
    }
}

fn has_tables(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'saved_views_state'",
        [],
        |row| row.get::<_, i64>(0),
    )? > 0)
}

pub fn collections(conn: &Connection) -> Result<Vec<Collection>> {
    if !has_tables(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT id, name, chips FROM saved_collections ORDER BY position, id")?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, chips) = row?;
        let chips = serde_json::from_str(&chips)
            .map_err(|error| anyhow::anyhow!("saved collection {id} has chips that cannot be read: {error}"))?;
        out.push(Collection { id, name, chips });
    }
    Ok(out)
}

pub fn collection(conn: &Connection, id: &str) -> Result<Option<Collection>> {
    Ok(collections(conn)?.into_iter().find(|c| c.id == id))
}

pub fn views(conn: &Connection) -> Result<Views> {
    if !has_tables(conn)? {
        return Ok(Views::default());
    }
    let mut stmt = conn.prepare("SELECT name, layout FROM saved_views ORDER BY position, name")?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut views = Vec::new();
    for row in rows {
        let (name, layout) = row?;
        let layout = serde_json::from_str(&layout)
            .map_err(|error| anyhow::anyhow!("saved view {name} has a layout that cannot be read: {error}"))?;
        views.push(View { name, layout });
    }
    let state: Option<Option<String>> =
        conn.query_row("SELECT current FROM saved_views_state WHERE id = 1", [], |row| row.get(0)).optional()?;
    Ok(Views { views, seeded: state.is_some(), current: state.flatten() })
}

/// Apply `op` as `actor`. Views and collections are the user's: an agent
/// session cannot change them.
pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    if crate::conversation::actor_conversation(actor).is_some()
        || crate::conversation::agent_actor_conversation(actor).is_some()
    {
        bail!("saved views and collections are the user's; an agent session cannot change them");
    }
    apply(conn, op)
}

fn put_views(conn: &Connection, views: &[View], current: Option<&str>, at: i64) -> Result<()> {
    let mut names = std::collections::BTreeSet::new();
    for view in views {
        if view.name.trim().is_empty() {
            bail!("a view needs a name");
        }
        if !names.insert(view.name.as_str()) {
            bail!("two views are named {}", view.name);
        }
    }
    if let Some(current) = current
        && !names.contains(current)
    {
        bail!("the current view {current} is not one of the views");
    }
    conn.execute("DELETE FROM saved_views", [])?;
    for (position, view) in views.iter().enumerate() {
        conn.execute(
            "INSERT INTO saved_views (name, layout, position, updated_at) VALUES (?1, ?2, ?3, ?4)",
            params![view.name, view.layout.to_string(), position as i64, at],
        )?;
    }
    conn.execute(
        "INSERT INTO saved_views_state (id, current, seeded_at) VALUES (1, ?1, ?2)
         ON CONFLICT(id) DO UPDATE SET current = ?1",
        params![current, at],
    )?;
    Ok(())
}

fn exists(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row("SELECT COUNT(*) FROM saved_views WHERE name = ?1", params![name], |row| row.get::<_, i64>(0))? > 0)
}

pub fn apply(conn: &Connection, op: &Op) -> Result<serde_json::Value> {
    match op {
        Op::Seed { collections, views, current, defaults_version, at } => {
            if self::views(conn)?.seeded {
                bail!("this data root already has its views and collections");
            }
            record_defaults_version(conn, *defaults_version, *at)?;
            for (position, collection) in collections.iter().enumerate() {
                conn.execute(
                    "INSERT INTO saved_collections (id, name, chips, position, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(id) DO NOTHING",
                    params![collection.id, collection.name, collection.chips.to_string(), position as i64, at],
                )?;
            }
            put_views(conn, views, current.as_deref(), *at)?;
        }
        Op::ApplyDefaults { version, steps, at } => {
            if defaults_version(conn)? >= *version {
                return Ok(serde_json::json!({ "ok": true, "version": version, "steps": [] }));
            }
            let mut done = Vec::new();
            for step in steps {
                done.push(apply_default_step(conn, step, *at)?);
            }
            record_defaults_version(conn, *version, *at)?;
            return Ok(serde_json::json!({ "ok": true, "version": version, "steps": done }));
        }
        Op::PutCollection { collection, at } => {
            if collection.id.trim().is_empty() || collection.name.trim().is_empty() {
                bail!("a collection needs an id and a name");
            }
            conn.execute(
                "INSERT INTO saved_collections (id, name, chips, position, updated_at)
                 VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(position) + 1, 0) FROM saved_collections), ?4)
                 ON CONFLICT(id) DO UPDATE SET name = ?2, chips = ?3, updated_at = ?4",
                params![collection.id, collection.name, collection.chips.to_string(), at],
            )?;
        }
        Op::DeleteCollection { id } => {
            if crate::shepherd::source(conn)?.as_deref() == Some(id.as_str()) {
                bail!("the Shepherd takes its tasks from collection {id}: choose another source first");
            }
            if conn.execute("DELETE FROM saved_collections WHERE id = ?1", params![id])? == 0 {
                bail!("no saved collection {id}");
            }
        }
        Op::PutView { name, layout, at } => {
            if name.trim().is_empty() {
                bail!("a view needs a name");
            }
            conn.execute(
                "INSERT INTO saved_views (name, layout, position, updated_at)
                 VALUES (?1, ?2, (SELECT COALESCE(MAX(position) + 1, 0) FROM saved_views), ?3)
                 ON CONFLICT(name) DO UPDATE SET layout = ?2, updated_at = ?3",
                params![name, layout.to_string(), at],
            )?;
            // The first view written to a data root nobody seeded is its current one.
            conn.execute(
                "INSERT INTO saved_views_state (id, current, seeded_at) VALUES (1, ?1, ?2) ON CONFLICT(id) DO NOTHING",
                params![name, at],
            )?;
        }
        Op::DeleteView { name } => {
            let count: i64 = conn.query_row("SELECT COUNT(*) FROM saved_views", [], |row| row.get(0))?;
            if !exists(conn, name)? {
                bail!("no saved view {name}");
            }
            if count < 2 {
                bail!("a data root keeps at least one view");
            }
            conn.execute("DELETE FROM saved_views WHERE name = ?1", params![name])?;
            let current: Option<String> =
                conn.query_row("SELECT current FROM saved_views_state WHERE id = 1", [], |row| row.get(0)).optional()?.flatten();
            if current.as_deref() == Some(name.as_str()) {
                conn.execute(
                    "UPDATE saved_views_state SET current = (SELECT name FROM saved_views ORDER BY position, name LIMIT 1) WHERE id = 1",
                    [],
                )?;
            }
        }
        Op::RenameView { from, to } => {
            if to.trim().is_empty() {
                bail!("a view needs a name");
            }
            if !exists(conn, from)? {
                bail!("no saved view {from}");
            }
            if from != to && exists(conn, to)? {
                bail!("a view named {to} already exists");
            }
            conn.execute("UPDATE saved_views SET name = ?2 WHERE name = ?1", params![from, to])?;
            conn.execute("UPDATE saved_views_state SET current = ?2 WHERE id = 1 AND current = ?1", params![from, to])?;
        }
        Op::SetCurrent { name } => {
            if !exists(conn, name)? {
                bail!("no saved view {name}");
            }
            conn.execute(
                "INSERT INTO saved_views_state (id, current, seeded_at) VALUES (1, ?1, 0)
                 ON CONFLICT(id) DO UPDATE SET current = ?1",
                params![name],
            )?;
        }
    }
    Ok(serde_json::json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(CREATE_TABLES).unwrap();
        conn.execute_batch("CREATE TABLE nodes (id BLOB PRIMARY KEY);").unwrap();
        crate::shepherd::ensure(&conn).unwrap();
        conn
    }

    fn view(name: &str) -> View {
        View { name: name.into(), layout: serde_json::json!({ "slots": 1 }) }
    }

    #[test]
    fn seeds_once_and_keeps_what_the_user_changed() {
        let conn = db();
        assert!(!views(&conn).unwrap().seeded);
        let collection = Collection { id: "stalled".into(), name: "Stalled".into(), chips: serde_json::json!([]) };
        let seed = Op::Seed {
            collections: vec![collection.clone()],
            views: vec![view("Default"), view("Shepherding")],
            current: Some("Default".into()),
            defaults_version: 3,
            at: 1,
        };
        apply(&conn, &seed).unwrap();
        assert_eq!(defaults_version(&conn).unwrap(), 3, "a new root holds the defaults it was seeded with");
        apply(&conn, &Op::PutView { name: "Mine".into(), layout: view("Mine").layout, at: 2 }).unwrap();
        apply(&conn, &Op::SetCurrent { name: "Mine".into() }).unwrap();
        for gone in ["Default", "Shepherding"] {
            apply(&conn, &Op::DeleteView { name: gone.into() }).unwrap();
        }
        assert!(apply(&conn, &seed).is_err(), "seeding again is refused");
        let read = views(&conn).unwrap();
        assert_eq!(read.views, vec![view("Mine")]);
        assert_eq!(read.current.as_deref(), Some("Mine"));
        assert_eq!(collections(&conn).unwrap(), vec![collection]);
    }

    #[test]
    fn shipped_defaults_reach_an_older_root_once_and_never_undo_the_users_changes() {
        use serde_json::json;
        let conn = db();
        let shipped = json!([{ "Group": "Status" }]);
        let ordered = json!([{ "Group": "Status" }, { "GroupOrder": ["Done"] }]);
        let put = |id: &str, name: &str, chips: serde_json::Value| {
            apply(&conn, &Op::PutCollection { collection: Collection { id: id.into(), name: name.into(), chips }, at: 1 })
                .unwrap();
        };
        put("tasks", "Tasks", shipped.clone());
        put("mine", "Mine", json!([{ "Group": "Kind" }]));
        put("mine-too", "Lessons", json!([]));
        assert_eq!(defaults_version(&conn).unwrap(), 0);
        let activity = Collection { id: "activity".into(), name: "Activity".into(), chips: json!([]) };
        let steps = vec![
            DefaultStep::AddCollection(activity.clone()),
            DefaultStep::ReplaceChips { id: "tasks".into(), from: shipped.clone(), to: ordered.clone() },
            DefaultStep::ReplaceChips { id: "mine".into(), from: shipped.clone(), to: ordered.clone() },
            DefaultStep::ReplaceChips { id: "gone".into(), from: shipped.clone(), to: ordered.clone() },
            // A collection named as the user's own is never added beside it.
            DefaultStep::AddCollection(Collection { id: "lessons".into(), name: "lessons".into(), chips: json!([]) }),
        ];
        let op = Op::ApplyDefaults { version: 1, steps, at: 2 };
        let answer = apply(&conn, &op).unwrap();
        let applied: Vec<bool> = answer["steps"].as_array().unwrap().iter().map(|s| s["applied"].as_bool().unwrap()).collect();
        assert_eq!(applied, [true, true, false, false, false], "{answer}");
        assert_eq!(collection(&conn, "activity").unwrap(), Some(activity));
        assert_eq!(collection(&conn, "tasks").unwrap().unwrap().chips, ordered);
        assert_eq!(collection(&conn, "mine").unwrap().unwrap().chips, json!([{ "Group": "Kind" }]), "changed by the user");
        assert!(collection(&conn, "lessons").unwrap().is_none());
        assert_eq!(defaults_version(&conn).unwrap(), 1);

        // Received once: what the user deletes or changes afterwards stays so.
        apply(&conn, &Op::DeleteCollection { id: "activity".into() }).unwrap();
        put("tasks", "Tasks", shipped.clone());
        let again = apply(&conn, &op).unwrap();
        assert_eq!(again["steps"], json!([]));
        assert!(collection(&conn, "activity").unwrap().is_none(), "a default the user deleted stays deleted");
        assert_eq!(collection(&conn, "tasks").unwrap().unwrap().chips, shipped);
    }

    #[test]
    fn the_shepherds_source_cannot_be_deleted() {
        let conn = db();
        let c = Collection { id: "stalled".into(), name: "Stalled".into(), chips: serde_json::json!([]) };
        apply(&conn, &Op::PutCollection { collection: c, at: 1 }).unwrap();
        crate::shepherd::apply(&conn, &crate::shepherd::Op::Source { collection: Some("stalled".into()), at: 2 }).unwrap();
        assert!(apply(&conn, &Op::DeleteCollection { id: "stalled".into() }).is_err());
        crate::shepherd::apply(&conn, &crate::shepherd::Op::Source { collection: None, at: 3 }).unwrap();
        apply(&conn, &Op::DeleteCollection { id: "stalled".into() }).unwrap();
        assert!(collections(&conn).unwrap().is_empty());
    }

    #[test]
    fn views_are_written_one_at_a_time() {
        let conn = db();
        let put = |name: &str, slots: i64, at: i64| {
            apply(&conn, &Op::PutView { name: name.into(), layout: serde_json::json!({ "slots": slots }), at }).unwrap();
        };
        put("A", 1, 1);
        put("B", 1, 2);
        put("A", 3, 3);
        let read = views(&conn).unwrap();
        assert_eq!(read.views.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["A", "B"], "a rewrite keeps its place");
        assert_eq!(read.views[0].layout["slots"], 3);
        assert_eq!(read.current.as_deref(), Some("A"));
        apply(&conn, &Op::SetCurrent { name: "B".into() }).unwrap();
        apply(&conn, &Op::RenameView { from: "B".into(), to: "C".into() }).unwrap();
        assert_eq!(views(&conn).unwrap().current.as_deref(), Some("C"));
        assert!(apply(&conn, &Op::RenameView { from: "C".into(), to: "A".into() }).is_err());
        apply(&conn, &Op::DeleteView { name: "C".into() }).unwrap();
        assert_eq!(views(&conn).unwrap().current.as_deref(), Some("A"), "the first view opens when the current one goes");
        assert!(apply(&conn, &Op::DeleteView { name: "A".into() }).is_err(), "the last view stays");
        assert!(apply(&conn, &Op::DeleteView { name: "Z".into() }).is_err());
    }

    #[test]
    fn an_agent_session_cannot_change_them() {
        let conn = db();
        let actor = format!("conversation:{}", uuid::Uuid::new_v4());
        let op = Op::PutView { name: "A".into(), layout: view("A").layout, at: 1 };
        assert!(run_op(&conn, &actor, &op).is_err());
    }
}
