//! Typed relationships between items (`doc/redesign/tags-and-relationships.md`,
//! REQ-RELATIONSHIP-01) and what a tag carries (REQ-TAG-01).
//!
//! A **relationship type** has a name, a reverse label (`Exercised by` /
//! `Exercises`; a symmetric type has the same label both ways), an effect and
//! optional restrictions on the kinds of item it connects. A **link** joins a
//! `from` item to a `to` item by a type, so the inspector of each end shows it
//! with its own label. Links hold the type's id, so renaming a type keeps every
//! link attached.
//!
//! The effect is its own field, editable apart from the label: `none`
//! (descriptive) or `blocks` (the `from` item waits for its targets to be
//! resolved, `tod_core::collection::links::blockers`). Starter types are
//! written once, when the tables are first made (`ensure`), and are the user's
//! to rename, change or delete after that.
//!
//! A **tag effect** says that an item carrying a tag receives an obligation
//! (`tag_effects`): the data behind "Tag Keyboard-first" in an inspector's
//! effective obligations.
//!
//! Work data, synced like the outline (schema v161; `crate::sync`). `item_links`
//! is owned by its `from_node`, so a node's slice carries the links the node
//! starts: what its agents and supervisor read (`Blocked by` blockers, who
//! owns or verifies it). A link that only ends at the node (its `to_node`) is
//! the other node's, and is not in this node's slice; the inspector shows
//! those from the user's own database. `relationship_types`, `tag_effects` and
//! `relationship_state` belong to no node and go to every copy and every
//! slice: a link needs its type, and a tag effect decides a node's effective
//! obligations. `item_links` is journaled
//! (`journey_changes::item_links_triggers_sql`, one row for each end).
//! `relationship_types` and `tag_effects` name no node and are left out of
//! `journey_changes`: they are the user's configuration, like saved views.
//!
//! **Seeding converges.** Each starter type and the starter tag effect has a
//! fixed id (in the shipped `defaults/relationships.json`), so two copies
//! that seed on their own write the same rows. Whether a copy has seeded is
//! `relationship_state`, which is synced too, so a starter the user deleted
//! stays deleted on a copy made later.

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS relationship_types (
        id           BLOB PRIMARY KEY NOT NULL,
        name         TEXT NOT NULL,
        reverse_name TEXT NOT NULL,
        effect       TEXT NOT NULL DEFAULT 'none',
        from_kinds   TEXT NOT NULL DEFAULT '',
        to_kinds     TEXT NOT NULL DEFAULT '',
        created_at   INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS item_links (
        id          BLOB PRIMARY KEY NOT NULL,
        type_id     BLOB NOT NULL REFERENCES relationship_types(id) ON DELETE RESTRICT,
        from_node   BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        to_node     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        created_by  TEXT NOT NULL,
        created_at  INTEGER NOT NULL,
        UNIQUE (type_id, from_node, to_node)
    );
    CREATE INDEX IF NOT EXISTS idx_item_links_from ON item_links(from_node);
    CREATE INDEX IF NOT EXISTS idx_item_links_to ON item_links(to_node);
    CREATE TABLE IF NOT EXISTS relationship_state (
        id        INTEGER PRIMARY KEY CHECK (id = 1),
        seeded_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS tag_effects (
        id               BLOB PRIMARY KEY NOT NULL,
        tag              TEXT NOT NULL COLLATE NOCASE,
        obligation_id    TEXT NOT NULL,
        obligation_text  TEXT NOT NULL,
        applies_to_kinds TEXT NOT NULL DEFAULT '',
        created_at       INTEGER NOT NULL,
        UNIQUE (tag, obligation_id)
    );
";

/// What a link's type does beyond naming it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// Descriptive only.
    None,
    /// The `from` item cannot move on until every target is resolved.
    Blocks,
}

impl Effect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Blocks => "blocks",
        }
    }

    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "none" => Ok(Self::None),
            "blocks" => Ok(Self::Blocks),
            other => bail!("unknown relationship effect {other}; it is none or blocks"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationshipType {
    pub id: Uuid,
    pub name: String,
    pub reverse_name: String,
    pub effect: Effect,
    /// Item kinds the `from` end may be; empty is any.
    pub from_kinds: Vec<String>,
    pub to_kinds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub id: Uuid,
    pub type_id: Uuid,
    pub from: Uuid,
    pub to: Uuid,
    pub created_by: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagEffect {
    pub id: Uuid,
    pub tag: String,
    pub obligation_id: String,
    pub obligation_text: String,
    /// Item kinds the tag brings the obligation to; empty is any.
    pub applies_to_kinds: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Make a type, usable at once. `id` is the caller's, so a retry does not
    /// make two.
    DefineType {
        id: Uuid,
        name: String,
        reverse_name: String,
        #[serde(default = "default_effect")]
        effect: Effect,
        #[serde(default)]
        from_kinds: Vec<String>,
        #[serde(default)]
        to_kinds: Vec<String>,
        at: i64,
    },
    /// Change a type. Its links stay attached whatever it is now called.
    EditType {
        id: Uuid,
        name: Option<String>,
        reverse_name: Option<String>,
        effect: Option<Effect>,
        from_kinds: Option<Vec<String>>,
        to_kinds: Option<Vec<String>>,
    },
    /// Delete a type; refused while links use it.
    DeleteType { id: Uuid },
    /// Link `from` to each of `to` by the type (the type's name read from
    /// `from`, its reverse label read from each target). Links that exist are
    /// kept; one bad target refuses the whole action.
    Link { type_id: Uuid, from: Uuid, to: Vec<Uuid>, at: i64 },
    Unlink { id: Uuid },
    /// Say that a tag carries an obligation (or change what it says).
    PutTagEffect {
        tag: String,
        obligation_id: String,
        obligation_text: String,
        #[serde(default)]
        applies_to_kinds: Vec<String>,
        at: i64,
    },
    DeleteTagEffect { id: Uuid },
}

fn default_effect() -> Effect {
    Effect::None
}

/// The starter types and tag effect, shipped as data with their fixed ids
/// (`defaults/relationships.json`). Copied into a database once; the user's
/// after that. No relationship is defined in code: behaviour keys on a type's
/// stored effect, never its name.
pub const SHIPPED_STARTERS: &str = include_str!("../defaults/relationships.json");

#[derive(Debug, Clone, Deserialize)]
pub struct StarterType {
    pub id: Uuid,
    pub name: String,
    pub reverse_name: String,
    pub effect: Effect,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StarterTagEffect {
    pub id: Uuid,
    pub tag: String,
    pub obligation_id: String,
    pub obligation_text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Starters {
    pub types: Vec<StarterType>,
    pub tag_effects: Vec<StarterTagEffect>,
}

/// The shipped starters. The file is part of the build, so a parse failure is
/// a bug caught by this crate's tests.
pub fn starters() -> Starters {
    serde_json::from_str(SHIPPED_STARTERS).expect("defaults/relationships.json is a valid set of starters")
}

/// A link's id is a function of what it joins, so the same link made on two
/// machines is the same row (`UNIQUE (type_id, from_node, to_node)` would
/// otherwise make the second a conflict on arrival). Stable and name-free.
pub fn link_id(type_id: Uuid, from: Uuid, to: Uuid) -> Uuid {
    derived_id(b"tod:item_link", &[type_id.as_bytes(), from.as_bytes(), to.as_bytes()])
}

/// A user-defined relationship type's id, a function of its name (compared
/// case-insensitively), so two machines defining the same type make one row.
pub fn type_id(name: &str) -> Uuid {
    derived_id(b"tod:relationship_type", &[name.trim().to_lowercase().as_bytes()])
}

/// A tag effect's id, likewise a function of (tag, obligation id); the tag
/// compares case-insensitively, as the table's unique key does.
pub fn tag_effect_id(tag: &str, obligation_id: &str) -> Uuid {
    derived_id(b"tod:tag_effect", &[tag.trim().to_lowercase().as_bytes(), obligation_id.trim().as_bytes()])
}

pub(crate) fn derived_id(namespace: &[u8], parts: &[&[u8]]) -> Uuid {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(namespace);
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    let digest = hash.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Schema step 162: links and tag effects take the ids derived from what they
/// join, so two machines that made the same one agree on its row. Each was
/// unique already, so the rewrite never collides; the change log sends the
/// old key's delete and the new key's insert, and every copy follows.
pub fn migrate_162(conn: &Connection) -> Result<()> {
    let links: Vec<(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>)> = {
        let mut stmt = conn.prepare("SELECT id, type_id, from_node, to_node FROM item_links")?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, type_id, from, to) in links {
        let wanted = uuid_to_blob(link_id(blob_to_uuid_sql(&type_id)?, blob_to_uuid_sql(&from)?, blob_to_uuid_sql(&to)?));
        if wanted != id {
            conn.execute("UPDATE item_links SET id = ?1 WHERE id = ?2", params![wanted, id])?;
        }
    }
    let effects: Vec<(Vec<u8>, String, String)> = {
        let mut stmt = conn.prepare("SELECT id, tag, obligation_id FROM tag_effects")?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect::<rusqlite::Result<_>>()?
    };
    for (id, tag, obligation) in effects {
        let wanted = uuid_to_blob(tag_effect_id(&tag, &obligation));
        if wanted != id {
            conn.execute("UPDATE tag_effects SET id = ?1 WHERE id = ?2", params![wanted, id])?;
        }
    }
    Ok(())
}

/// Make the tables and their journal triggers.
pub fn create(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_TABLES)?;
    conn.execute_batch(&crate::journey_changes::item_links_triggers_sql())?;
    Ok(())
}

/// Schema step 161: the rows that were seeded with random ids take the fixed
/// ones, and links follow their type. A starter the user renamed or changed
/// the effect of is theirs and is left alone. The type's foreign key is
/// `RESTRICT`, so the new row is made, the links repointed, then the old row
/// removed.
pub fn rekey_starters(conn: &Connection) -> Result<()> {
    let starters = starters();
    for StarterType { id, name, reverse_name: reverse, effect } in &starters.types {
        let fixed = uuid_to_blob(*id);
        let old: Vec<(Vec<u8>, String, String, i64)> = {
            let mut stmt = conn.prepare(
                "SELECT id, from_kinds, to_kinds, created_at FROM relationship_types
                 WHERE name = ?1 AND reverse_name = ?2 AND effect = ?3 AND id != ?4",
            )?;
            stmt.query_map(params![name, reverse, effect.as_str(), fixed], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        for (old_id, from_kinds, to_kinds, created_at) in old {
            let has_fixed: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM relationship_types WHERE id = ?1)",
                params![fixed],
                |row| row.get(0),
            )?;
            if has_fixed {
                // Never both at once in practice; a link would otherwise
                // collide with its twin, so the old row's links go.
                conn.execute(
                    "DELETE FROM item_links WHERE type_id = ?1 AND EXISTS (
                         SELECT 1 FROM item_links o WHERE o.type_id = ?2
                         AND o.from_node = item_links.from_node AND o.to_node = item_links.to_node)",
                    params![old_id, fixed],
                )?;
            } else {
                // The name is not unique in the table, so the old row stays
                // until its links are repointed.
                conn.execute(
                    "INSERT INTO relationship_types (id, name, reverse_name, effect, from_kinds, to_kinds, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![fixed, name, reverse, effect.as_str(), from_kinds, to_kinds, created_at],
                )?;
            }
            conn.execute("UPDATE item_links SET type_id = ?1 WHERE type_id = ?2", params![fixed, old_id])?;
            conn.execute("DELETE FROM relationship_types WHERE id = ?1", params![old_id])?;
        }
    }
    for StarterTagEffect { id, tag, obligation_id, .. } in &starters.tag_effects {
        conn.execute(
            "UPDATE tag_effects SET id = ?3 WHERE tag = ?1 AND obligation_id = ?2 AND id != ?3",
            params![tag, obligation_id, uuid_to_blob(*id)],
        )?;
    }
    Ok(())
}

/// Make the tables and, the first time only, write the starter types and tag
/// effects; after that they are the user's. The starters have fixed ids and
/// are written only when absent, so two copies seeding on their own agree.
pub fn ensure(conn: &Connection) -> Result<()> {
    create(conn)?;
    let seeded: Option<i64> = conn
        .query_row("SELECT seeded_at FROM relationship_state WHERE id = 1", [], |row| row.get(0))
        .optional()?;
    if seeded.is_some() {
        return Ok(());
    }
    // Not sent: every copy writes the same rows itself. (A fresh store has
    // its sync triggers from step 161 on; a slice must start with no log.)
    let has_state = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sync_state'")?
        .exists([])?;
    if has_state {
        conn.execute("UPDATE sync_state SET suppress = 1", [])?;
    }
    let seeded = seed(conn);
    if has_state {
        conn.execute("UPDATE sync_state SET suppress = 0", [])?;
    }
    seeded
}

fn seed(conn: &Connection) -> Result<()> {
    // The same timestamp everywhere: rows two copies write alone must be equal.
    let at = 0;
    let starters = starters();
    for starter in &starters.types {
        conn.execute(
            "INSERT OR IGNORE INTO relationship_types (id, name, reverse_name, effect, from_kinds, to_kinds, created_at)
             VALUES (?1, ?2, ?3, ?4, '', '', ?5)",
            params![uuid_to_blob(starter.id), starter.name, starter.reverse_name, starter.effect.as_str(), at],
        )?;
    }
    for starter in &starters.tag_effects {
        conn.execute(
            "INSERT OR IGNORE INTO tag_effects (id, tag, obligation_id, obligation_text, applies_to_kinds, created_at)
             VALUES (?1, ?2, ?3, ?4, '', ?5)",
            params![uuid_to_blob(starter.id), starter.tag, starter.obligation_id, starter.obligation_text, at],
        )?;
    }
    conn.execute("INSERT OR IGNORE INTO relationship_state (id, seeded_at) VALUES (1, ?1)", params![at])?;
    Ok(())
}

fn kinds_text(kinds: &[String]) -> String {
    kinds.iter().map(|kind| kind.trim()).filter(|kind| !kind.is_empty()).collect::<Vec<_>>().join(",")
}

fn kinds_of(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|kind| !kind.is_empty()).map(str::to_string).collect()
}

fn has_tables(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'relationship_state'",
        [],
        |row| row.get::<_, i64>(0),
    )? > 0)
}

pub fn types(conn: &Connection) -> Result<Vec<RelationshipType>> {
    if !has_tables(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, name, reverse_name, effect, from_kinds, to_kinds FROM relationship_types ORDER BY created_at, name",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, reverse_name, effect, from_kinds, to_kinds) = row?;
        out.push(RelationshipType {
            id: blob_to_uuid_sql(&id)?,
            effect: Effect::parse(&effect).map_err(|error| anyhow::anyhow!("relationship type {name}: {error}"))?,
            name,
            reverse_name,
            from_kinds: kinds_of(&from_kinds),
            to_kinds: kinds_of(&to_kinds),
        });
    }
    Ok(out)
}

/// Every link, oldest first.
pub fn links(conn: &Connection) -> Result<Vec<Link>> {
    if !has_tables(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare("SELECT id, type_id, from_node, to_node, created_by, created_at FROM item_links ORDER BY created_at, rowid")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, Vec<u8>>(1)?,
            row.get::<_, Vec<u8>>(2)?,
            row.get::<_, Vec<u8>>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, type_id, from, to, created_by, created_at) = row?;
        out.push(Link {
            id: blob_to_uuid_sql(&id)?,
            type_id: blob_to_uuid_sql(&type_id)?,
            from: blob_to_uuid_sql(&from)?,
            to: blob_to_uuid_sql(&to)?,
            created_by,
            created_at,
        });
    }
    Ok(out)
}

pub fn tag_effects(conn: &Connection) -> Result<Vec<TagEffect>> {
    if !has_tables(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT id, tag, obligation_id, obligation_text, applies_to_kinds FROM tag_effects ORDER BY tag, obligation_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, Vec<u8>>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, tag, obligation_id, obligation_text, kinds) = row?;
        out.push(TagEffect {
            id: blob_to_uuid_sql(&id)?,
            tag,
            obligation_id,
            obligation_text,
            applies_to_kinds: kinds_of(&kinds),
        });
    }
    Ok(out)
}

/// The kind a node is listed as: the names `tod_core::collection::kind_of` uses.
pub fn kind_of_node(conn: &Connection, node: Uuid) -> Result<&'static str> {
    use crate::outline::{repos::NodeRepo, types::Capability};
    let capabilities = NodeRepo::new(conn).list_capabilities(node)?;
    let task = capabilities.contains(&Capability::Lifecycle) && crate::fleet::node_actions::is_task_node(conn, node)?;
    Ok(if task {
        "Task"
    } else if capabilities.contains(&Capability::Spec) {
        "Product definition"
    } else {
        "Node"
    })
}

fn name_taken(conn: &Connection, label: &str, except: Option<Uuid>) -> Result<bool> {
    let all = types(conn)?;
    Ok(all.iter().any(|t| {
        Some(t.id) != except && (t.name.eq_ignore_ascii_case(label) || t.reverse_name.eq_ignore_ascii_case(label))
    }))
}

fn check_labels(conn: &Connection, id: Option<Uuid>, name: &str, reverse: &str) -> Result<()> {
    if name.trim().is_empty() || reverse.trim().is_empty() {
        bail!("a relationship type needs a name and a reverse label");
    }
    for label in [name, reverse] {
        if name_taken(conn, label, id)? {
            bail!("{label} already names a relationship type");
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_type(
    conn: &Connection,
    id: Uuid,
    name: &str,
    reverse: &str,
    effect: Effect,
    from_kinds: &[String],
    to_kinds: &[String],
    at: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO relationship_types (id, name, reverse_name, effect, from_kinds, to_kinds, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            uuid_to_blob(id),
            name.trim(),
            reverse.trim(),
            effect.as_str(),
            kinds_text(from_kinds),
            kinds_text(to_kinds),
            at
        ],
    )?;
    Ok(())
}

/// Apply `op` as `actor`. Agents may define types and link with the same
/// operations people use; the link records who made it.
pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    use serde_json::json;
    match op {
        Op::DefineType { id, name, reverse_name, effect, from_kinds, to_kinds, at } => {
            check_labels(conn, None, name, reverse_name)?;
            insert_type(conn, *id, name, reverse_name, *effect, from_kinds, to_kinds, *at)?;
            Ok(json!({ "id": id.to_string() }))
        }
        Op::EditType { id, name, reverse_name, effect, from_kinds, to_kinds } => {
            let Some(current) = types(conn)?.into_iter().find(|t| t.id == *id) else {
                bail!("there is no relationship type {id}");
            };
            let name = name.clone().unwrap_or(current.name);
            let reverse = reverse_name.clone().unwrap_or(current.reverse_name);
            check_labels(conn, Some(*id), &name, &reverse)?;
            conn.execute(
                "UPDATE relationship_types SET name = ?2, reverse_name = ?3, effect = ?4, from_kinds = ?5, to_kinds = ?6
                 WHERE id = ?1",
                params![
                    uuid_to_blob(*id),
                    name.trim(),
                    reverse.trim(),
                    effect.unwrap_or(current.effect).as_str(),
                    kinds_text(&from_kinds.clone().unwrap_or(current.from_kinds)),
                    kinds_text(&to_kinds.clone().unwrap_or(current.to_kinds)),
                ],
            )?;
            Ok(json!({}))
        }
        Op::DeleteType { id } => {
            let used: i64 = conn.query_row(
                "SELECT COUNT(*) FROM item_links WHERE type_id = ?1",
                params![uuid_to_blob(*id)],
                |row| row.get(0),
            )?;
            if used > 0 {
                bail!("{used} links use this relationship type; unlink them first");
            }
            conn.execute("DELETE FROM relationship_types WHERE id = ?1", params![uuid_to_blob(*id)])?;
            Ok(json!({}))
        }
        Op::Link { type_id, from, to, at } => {
            let Some(kind) = types(conn)?.into_iter().find(|t| t.id == *type_id) else {
                bail!("there is no relationship type {type_id}");
            };
            if to.is_empty() {
                bail!("link to at least one item");
            }
            let from_kind = kind_of_node(conn, *from)?;
            if !kind.from_kinds.is_empty() && !kind.from_kinds.iter().any(|k| k.eq_ignore_ascii_case(from_kind)) {
                bail!("{} cannot start from a {from_kind} (it takes {})", kind.name, kind.from_kinds.join(" or "));
            }
            let mut made = Vec::new();
            for target in to {
                if target == from {
                    bail!("an item cannot be linked to itself");
                }
                let to_kind = kind_of_node(conn, *target)?;
                if !kind.to_kinds.is_empty() && !kind.to_kinds.iter().any(|k| k.eq_ignore_ascii_case(to_kind)) {
                    bail!("{} cannot end at a {to_kind} (it takes {})", kind.name, kind.to_kinds.join(" or "));
                }
                let id = link_id(*type_id, *from, *target);
                let inserted = conn.execute(
                    "INSERT OR IGNORE INTO item_links (id, type_id, from_node, to_node, created_by, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![uuid_to_blob(id), uuid_to_blob(*type_id), uuid_to_blob(*from), uuid_to_blob(*target), actor, at],
                )?;
                if inserted > 0 {
                    made.push(id.to_string());
                }
            }
            Ok(json!({ "links": made }))
        }
        Op::Unlink { id } => {
            conn.execute("DELETE FROM item_links WHERE id = ?1", params![uuid_to_blob(*id)])?;
            Ok(json!({}))
        }
        Op::PutTagEffect { tag, obligation_id, obligation_text, applies_to_kinds, at } => {
            if tag.trim().is_empty() || obligation_id.trim().is_empty() || obligation_text.trim().is_empty() {
                bail!("a tag effect needs a tag, an obligation id and its text");
            }
            conn.execute(
                "INSERT INTO tag_effects (id, tag, obligation_id, obligation_text, applies_to_kinds, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(tag, obligation_id) DO UPDATE SET
                     obligation_text = excluded.obligation_text, applies_to_kinds = excluded.applies_to_kinds",
                params![
                    uuid_to_blob(tag_effect_id(tag, obligation_id)),
                    tag.trim(),
                    obligation_id.trim(),
                    obligation_text.trim(),
                    kinds_text(applies_to_kinds),
                    at
                ],
            )?;
            Ok(json!({}))
        }
        Op::DeleteTagEffect { id } => {
            conn.execute("DELETE FROM tag_effects WHERE id = ?1", params![uuid_to_blob(*id)])?;
            Ok(json!({}))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::FleetStore;
    use crate::outline::{CreatePosition, OutlineMutation};

    fn store() -> (FleetStore, Vec<Uuid>, std::path::PathBuf) {
        let root = tod_test_util::scratch_dir(format!("tod-relationships-{}", Uuid::new_v4()));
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
        (fleet, nodes, root)
    }

    fn run(fleet: &FleetStore, op: Op) -> Result<serde_json::Value, String> {
        fleet
            .interview(crate::interview::ACTOR_USER, crate::interview::InterviewCommand::Relationships(op))
            .map_err(|error| format!("{error:#}"))
    }

    #[test]
    fn starter_types_are_written_once_and_the_users_after() {
        let (fleet, _, root) = store();
        let all = fleet.read(types).unwrap();
        assert!(all.iter().any(|t| t.name == "Exercised by" && t.reverse_name == "Exercises"));
        let blocked = all.iter().find(|t| t.name == "Blocked by").unwrap();
        assert_eq!(blocked.effect, Effect::Blocks);
        run(&fleet, Op::DeleteType { id: blocked.id }).unwrap();
        // A second open does not put it back.
        drop(fleet);
        let fleet = FleetStore::open(&root).unwrap();
        assert!(fleet.read(types).unwrap().iter().all(|t| t.name != "Blocked by"));
        let effects = fleet.read(tag_effects).unwrap();
        assert_eq!(effects[0].tag, "Keyboard-first");
        assert_eq!(effects[0].obligation_id, "CON-KEYBOARD-01");
    }

    #[test]
    fn the_shipped_starters_parse_and_are_what_a_new_store_holds() {
        let shipped = starters();
        assert_eq!(shipped.types.len(), 4);
        let (fleet, _, _root) = store();
        let held = fleet.read(types).unwrap();
        for starter in &shipped.types {
            let found = held.iter().find(|t| t.id == starter.id).expect("starter written with its fixed id");
            assert_eq!((&found.name, found.effect), (&starter.name, starter.effect));
        }
        assert_eq!(held.len(), shipped.types.len());
        assert_eq!(fleet.read(tag_effects).unwrap()[0].id, shipped.tag_effects[0].id);
    }

    #[test]
    fn step_161_gives_randomly_seeded_starters_their_fixed_ids_and_keeps_links_attached() {
        let (fleet, nodes, root) = store();
        let blocked = fleet.read(types).unwrap().into_iter().find(|t| t.name == "Blocked by").unwrap();
        run(&fleet, Op::Link { type_id: blocked.id, from: nodes[0], to: vec![nodes[1]], at: 1 }).unwrap();
        let (old_type, old_effect) = (Uuid::new_v4(), Uuid::new_v4());
        let conn = Connection::open(fleet.paths().db()).unwrap();
        // How a store seeded before 161 looks: the same rows under random ids.
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute(
            "UPDATE relationship_types SET id = ?1 WHERE id = ?2",
            params![uuid_to_blob(old_type), uuid_to_blob(blocked.id)],
        )
        .unwrap();
        conn.execute("UPDATE item_links SET type_id = ?1", params![uuid_to_blob(old_type)]).unwrap();
        conn.execute("UPDATE tag_effects SET id = ?1", params![uuid_to_blob(old_effect)]).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        rekey_starters(&conn).unwrap();
        let held = types(&conn).unwrap();
        assert_eq!(held.iter().filter(|t| t.name == "Blocked by").count(), 1);
        assert_eq!(held.iter().find(|t| t.name == "Blocked by").unwrap().id, blocked.id);
        let all = links(&conn).unwrap();
        assert_eq!((all.len(), all[0].type_id), (1, blocked.id), "the link followed its type");
        assert_eq!(tag_effects(&conn).unwrap()[0].id, starters().tag_effects[0].id);
        // A user-made type keeps its id.
        let own = Uuid::new_v4();
        run_op(&conn, "user", &Op::DefineType {
            id: own, name: "Mine".into(), reverse_name: "Mine back".into(),
            effect: Effect::None, from_kinds: vec![], to_kinds: vec![], at: 1,
        })
        .unwrap();
        rekey_starters(&conn).unwrap();
        assert!(types(&conn).unwrap().iter().any(|t| t.id == own));
        drop(conn);
        drop(fleet);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_link_reads_both_ways_and_survives_a_rename() {
        let (fleet, nodes, _root) = store();
        let id = Uuid::new_v4();
        run(
            &fleet,
            Op::DefineType {
                id,
                name: "Shares interaction with".into(),
                reverse_name: "Shares interaction with".into(),
                effect: Effect::None,
                from_kinds: vec![],
                to_kinds: vec![],
                at: 1,
            },
        )
        .unwrap();
        run(&fleet, Op::Link { type_id: id, from: nodes[0], to: vec![nodes[1], nodes[2]], at: 2 }).unwrap();
        // Linking again keeps what is there.
        run(&fleet, Op::Link { type_id: id, from: nodes[0], to: vec![nodes[1]], at: 3 }).unwrap();
        let all = fleet.read(links).unwrap();
        assert_eq!(all.len(), 2);
        run(
            &fleet,
            Op::EditType {
                id,
                name: Some("Co-designed with".into()),
                reverse_name: Some("Co-designed with".into()),
                effect: None,
                from_kinds: None,
                to_kinds: None,
            },
        )
        .unwrap();
        let after = fleet.read(links).unwrap();
        assert_eq!(after, all, "links keep the type through a rename");
        assert!(run(&fleet, Op::DeleteType { id }).unwrap_err().contains("2 links"));
    }

    #[test]
    fn a_name_cannot_be_taken_twice_nor_an_item_linked_to_itself() {
        let (fleet, nodes, _root) = store();
        let define = |name: &str, reverse: &str| Op::DefineType {
            id: Uuid::new_v4(),
            name: name.into(),
            reverse_name: reverse.into(),
            effect: Effect::None,
            from_kinds: vec![],
            to_kinds: vec![],
            at: 1,
        };
        assert!(run(&fleet, define("exercises", "Foo")).unwrap_err().contains("already names"));
        let blocked = fleet.read(types).unwrap().into_iter().find(|t| t.name == "Blocked by").unwrap();
        assert!(run(&fleet, Op::Link { type_id: blocked.id, from: nodes[0], to: vec![nodes[0]], at: 1 }).is_err());
    }

    #[test]
    fn a_restricted_type_refuses_the_wrong_kind() {
        let (fleet, nodes, _root) = store();
        let id = Uuid::new_v4();
        run(
            &fleet,
            Op::DefineType {
                id,
                name: "Implemented by".into(),
                reverse_name: "Implements".into(),
                effect: Effect::None,
                from_kinds: vec!["Product definition".into()],
                to_kinds: vec!["Task".into()],
                at: 1,
            },
        )
        .unwrap();
        let error = run(&fleet, Op::Link { type_id: id, from: nodes[0], to: vec![nodes[1]], at: 2 }).unwrap_err();
        assert!(error.contains("cannot start from a Node"), "{error}");
    }

    #[test]
    fn linking_is_journaled_at_both_ends() {
        let (fleet, nodes, _root) = store();
        let blocked = fleet.read(types).unwrap().into_iter().find(|t| t.name == "Blocked by").unwrap();
        run(&fleet, Op::Link { type_id: blocked.id, from: nodes[0], to: vec![nodes[1]], at: 1 }).unwrap();
        let seen: Vec<Uuid> = fleet
            .read(|conn| {
                let mut stmt = conn.prepare("SELECT node_id FROM journey_changes WHERE tbl = 'item_links'")?;
                let rows = stmt.query_map([], |r| blob_to_uuid_sql(&r.get::<_, Vec<u8>>(0)?))?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .unwrap();
        assert!(seen.contains(&nodes[0]) && seen.contains(&nodes[1]), "{seen:?}");
    }
}
