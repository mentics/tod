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
//! effective obligations. The obligation is either written here (an id label
//! and its text) or an obligation item (`obligation_ref`, a `node_obligations`
//! row, whose kind, phase, text and verdicts are its own). A **tag** has a
//! definition (`tags`): its description, the scope agents read with the
//! obligations it carries, and optionally an item it **holds** the
//! constraints of (`holds_node`): every constraint-kind obligation of that
//! item, as it stands now, is carried (schema v164; what an ancestor's
//! constraints became when they stopped being inherited). A tag is defined
//! by being used; a row exists only once someone describes it.
//!
//! **No tag inheritance, and nothing through the outline.** A node's tags are
//! its own `node_tags`; being under a node, or carrying a tag that another
//! tag carries, brings nothing ([`node_tags`]).
//!
//! Work data, synced like the outline (schema v161, `tags` v164; `crate::sync`). `item_links`
//! is owned by its `from_node`, so a node's slice carries the links the node
//! starts: what its agents and supervisor read (`Blocked by` blockers, who
//! owns or verifies it). A link that only ends at the node (its `to_node`) is
//! the other node's, and is not in this node's slice; the inspector shows
//! those from the user's own database. `relationship_types`, `tag_effects`, `tags` and
//! `relationship_state` belong to no node and go to every copy and every
//! slice: a link needs its type, and a tag effect decides a node's effective
//! obligations. `item_links` is journaled
//! (`journey_changes::item_links_triggers_sql`, one row for each end).
//! `relationship_types`, `tag_effects` and `tags` name no node and are left
//! out of `journey_changes`: they are the user's configuration, like saved
//! views.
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
        obligation_ref   BLOB,
        kind             TEXT NOT NULL DEFAULT 'constraint',
        phase            TEXT NOT NULL DEFAULT 'unknown',
        UNIQUE (tag, obligation_id)
    );
    CREATE TABLE IF NOT EXISTS tags (
        id          BLOB PRIMARY KEY NOT NULL,
        name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
        description TEXT NOT NULL DEFAULT '',
        holds_node  BLOB,
        created_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    );
";

/// The columns schema step 164 added to `tag_effects`, for a table made
/// before it (`CREATE TABLE IF NOT EXISTS` leaves an existing table alone).
const TAG_EFFECT_COLUMNS: &[(&str, &str)] = &[
    ("obligation_ref", "BLOB"),
    ("kind", "TEXT NOT NULL DEFAULT 'constraint'"),
    ("phase", "TEXT NOT NULL DEFAULT 'unknown'"),
];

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
    /// The obligation item the tag carries, when it carries one rather than
    /// text of its own. `obligation_id` is then that row's id and
    /// `obligation_text` its body as it stands now.
    #[serde(default)]
    pub obligation_ref: Option<Uuid>,
    /// `requirement` or `constraint` (the referenced row's, when there is one).
    #[serde(default = "default_kind")]
    pub kind: String,
    /// The phase the obligation belongs to (`crate::interview::PHASES`, or
    /// `unknown`); the referenced row's, when there is one.
    #[serde(default = "default_phase")]
    pub phase: String,
}

fn default_kind() -> String {
    crate::outline::KIND_CONSTRAINT.to_string()
}

fn default_phase() -> String {
    crate::interview::PHASE_UNKNOWN.to_string()
}

/// A tag's definition: the scope it stands for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// The item whose constraint-kind obligations the tag carries, live (an
    /// ancestor turned into a tag by `tod-cli tags from-ancestors`).
    pub holds: Option<Uuid>,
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
        /// `requirement` or `constraint` (the default).
        #[serde(default)]
        kind: Option<String>,
        /// The phase that introduced it (`requirements`, `design`), `unknown`
        /// by default.
        #[serde(default)]
        phase: Option<String>,
        at: i64,
    },
    /// Say that a tag carries an obligation item (a `node_obligations` row):
    /// its text, kind and phase stay the item's own.
    CarryObligation {
        tag: String,
        obligation: Uuid,
        #[serde(default)]
        applies_to_kinds: Vec<String>,
        at: i64,
    },
    DeleteTagEffect { id: Uuid },
    /// Write a tag's description (made when the tag has no definition yet).
    DescribeTag { tag: String, description: String, at: i64 },
    /// Make a tag hold an item's constraints: every constraint of `node`,
    /// now and later, reaches the tasks carrying the tag. Keeps the tag's
    /// description; refused when the tag already holds another item.
    HoldItem { tag: String, node: Uuid, at: i64 },
}

/// What undo calls a user's change.
pub fn describe_op(op: &Op) -> String {
    match op {
        Op::DefineType { name, .. } => format!("Defined the relationship {name}"),
        Op::EditType { .. } => "Edited a relationship type".into(),
        Op::DeleteType { .. } => "Deleted a relationship type".into(),
        Op::Link { to, .. } => if to.len() == 1 { "Linked an item".into() } else { format!("Linked {} items", to.len()) },
        Op::Unlink { .. } => "Removed a link".into(),
        Op::PutTagEffect { tag, .. } | Op::CarryObligation { tag, .. } => format!("Changed what the tag {tag} carries"),
        Op::DeleteTagEffect { .. } => "Removed what a tag carries".into(),
        Op::DescribeTag { tag, .. } => format!("Described the tag {tag}"),
        Op::HoldItem { tag, .. } => format!("Made the tag {tag} hold an item"),
    }
}

/// What a change is about, for undo to go there: the item it links from, the
/// tag, or the id of the type or link.
pub fn op_subject(op: &Op) -> String {
    match op {
        Op::Link { from, .. } => from.to_string(),
        Op::Unlink { id } | Op::DeleteType { id } | Op::DeleteTagEffect { id } | Op::EditType { id, .. } => id.to_string(),
        Op::DefineType { id, .. } => id.to_string(),
        Op::PutTagEffect { tag, .. } | Op::CarryObligation { tag, .. } | Op::DescribeTag { tag, .. } | Op::HoldItem { tag, .. } => tag.clone(),
    }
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

/// A tag definition's id, a function of its name (compared case-insensitively).
pub fn tag_id(name: &str) -> Uuid {
    derived_id(b"tod:tag", &[name.trim().to_lowercase().as_bytes()])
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
    for (column, definition) in TAG_EFFECT_COLUMNS {
        let has = conn
            .prepare("SELECT 1 FROM pragma_table_info('tag_effects') WHERE name = ?1")?
            .exists([column])?;
        if !has {
            conn.execute_batch(&format!("ALTER TABLE tag_effects ADD COLUMN {column} {definition};"))?;
        }
    }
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
    // A carried obligation item reads as it stands now: its text, kind and
    // phase are the item's. One that was deleted keeps the text it last had
    // here, marked, so the loss is visible rather than silent.
    let mut stmt = conn.prepare(
        "SELECT e.id, e.tag, e.obligation_id, e.obligation_text, e.applies_to_kinds, e.obligation_ref,
                e.kind, e.phase, o.body, o.kind, o.phase
         FROM tag_effects e LEFT JOIN node_obligations o ON o.id = e.obligation_ref
         ORDER BY e.tag, e.created_at, e.obligation_id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            (
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<Vec<u8>>>(5)?,
            ),
            (
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
            ),
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let ((id, tag, obligation_id, text, kinds, reference), (kind, phase, live_body, live_kind, live_phase)) = row?;
        let reference = reference.map(|r| blob_to_uuid_sql(&r)).transpose()?;
        let obligation_text = match (&reference, live_body) {
            (Some(_), Some(body)) => body,
            (Some(_), None) => format!("(deleted) {text}"),
            (None, _) => text,
        };
        out.push(TagEffect {
            id: blob_to_uuid_sql(&id)?,
            tag,
            obligation_id,
            obligation_text,
            applies_to_kinds: kinds_of(&kinds),
            obligation_ref: reference,
            kind: live_kind.unwrap_or(kind),
            phase: live_phase.unwrap_or(phase),
        });
    }
    Ok(out)
}

/// Every tag definition, by name.
pub fn tags(conn: &Connection) -> Result<Vec<Tag>> {
    if !has_table(conn, "tags")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT id, name, description, holds_node FROM tags ORDER BY name")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, Option<Vec<u8>>>(3)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, description, source) = row?;
        out.push(Tag {
            id: blob_to_uuid_sql(&id)?,
            name,
            description,
            holds: source.map(|s| blob_to_uuid_sql(&s)).transpose()?,
        });
    }
    Ok(out)
}

/// One obligation a node receives through one of its own tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagObligation {
    /// The tag as the node carries it.
    pub tag: String,
    pub effect: TagEffect,
    /// Carried because the tag holds its item's constraints, rather than by
    /// an effect of its own: a change to it reaches the node as an incoming
    /// change (`crate::incoming`), like a carried item's rewording.
    pub held: bool,
}

/// One of a node's own tags with its description and what it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeTag {
    pub tag: String,
    /// Empty when the tag has no definition.
    pub description: String,
    pub obligations: Vec<TagObligation>,
}

/// What `node`'s own tags bring it, tag by tag in the node's order. Only the
/// node's own `node_tags` count: nothing comes from its place in the outline
/// or from another tag. When `max_phase` is given, only obligations at or
/// before it (and `unknown`-phase ones) are kept, as for its own.
pub fn node_tags(conn: &Connection, node: Uuid, max_phase: Option<&str>) -> Result<Vec<NodeTag>> {
    let carried = crate::outline::repos::NodeRepo::new(conn).get_tags(node)?;
    if carried.is_empty() {
        return Ok(Vec::new());
    }
    let effects = tag_effects(conn)?;
    let definitions = tags(conn)?;
    let kind = kind_of_node(conn, node)?;
    let mut live = std::collections::HashSet::new();
    for id in effects.iter().filter_map(|e| e.obligation_ref) {
        let exists = conn
            .prepare("SELECT 1 FROM node_obligations WHERE id = ?1")?
            .exists([uuid_to_blob(id)])?;
        if exists {
            live.insert(id);
        }
    }
    let mut out = Vec::new();
    for tag in carried {
        let definition = definitions.iter().find(|d| d.name.eq_ignore_ascii_case(&tag));
        let description = definition.map(|d| d.description.clone()).unwrap_or_default();
        let mut held = Vec::new();
        if let Some(holder) = definition.and_then(|d| d.holds) {
            let mut stmt = conn.prepare(
                "SELECT id, body, kind, phase FROM node_obligations WHERE node_id = ?1 AND kind = ?2 ORDER BY ordinal",
            )?;
            let rows = stmt.query_map(params![uuid_to_blob(holder), crate::outline::KIND_CONSTRAINT], |row| {
                Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?))
            })?;
            for row in rows {
                let (id, body, kind, phase) = row?;
                let id = blob_to_uuid_sql(&id)?;
                if max_phase.is_some_and(|max| !crate::outline::phase_visible(&phase, max)) {
                    continue;
                }
                held.push(TagObligation {
                    tag: tag.clone(),
                    effect: TagEffect {
                        id: tag_effect_id(&tag, &id.to_string()),
                        tag: tag.clone(),
                        obligation_id: id.to_string(),
                        obligation_text: body,
                        applies_to_kinds: Vec::new(),
                        obligation_ref: Some(id),
                        kind,
                        phase,
                    },
                    held: true,
                });
            }
        }
        let mut obligations: Vec<TagObligation> = effects
            .iter()
            .filter(|e| e.tag.eq_ignore_ascii_case(&tag))
            .filter(|e| e.applies_to_kinds.is_empty() || e.applies_to_kinds.iter().any(|k| k.eq_ignore_ascii_case(kind)))
            .filter(|e| max_phase.is_none_or(|max| crate::outline::phase_visible(&e.phase, max)))
            // A carried item that was deleted carries nothing; its deletion
            // reached every node carrying the tag as an incoming change.
            .filter(|e| e.obligation_ref.is_none_or(|id| live.contains(&id)))
            .map(|e| TagObligation { tag: tag.clone(), effect: e.clone(), held: false })
            .collect();
        for one in held {
            if !obligations.iter().any(|o| o.effect.obligation_ref == one.effect.obligation_ref) {
                obligations.push(one);
            }
        }
        out.push(NodeTag { tag, description, obligations });
    }
    Ok(out)
}

/// The obligation items (`node_obligations` rows) `node`'s tags carry, with
/// the tag each comes through: what verification may rule on besides the
/// node's own.
pub fn tag_obligation_items(conn: &Connection, node: Uuid) -> Result<Vec<(String, Uuid)>> {
    let mut out: Vec<(String, Uuid)> = Vec::new();
    for tag in node_tags(conn, node, None)? {
        for carried in tag.obligations {
            if let Some(id) = carried.effect.obligation_ref
                && !out.iter().any(|(_, held)| *held == id)
            {
                out.push((carried.tag, id));
            }
        }
    }
    Ok(out)
}

/// The nodes that carry `tag` (any case).
pub fn nodes_with_tag(conn: &Connection, tag: &str) -> Result<Vec<Uuid>> {
    let mut stmt = conn.prepare(
        "SELECT t.node_id FROM node_tags t, json_each(t.tags) j WHERE lower(j.value) = lower(?1)",
    )?;
    let rows = stmt.query_map([tag.trim()], |row| row.get::<_, Vec<u8>>(0))?;
    let mut out = Vec::new();
    for row in rows {
        let id = blob_to_uuid_sql(&row?)?;
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// The tags that hold `node`'s constraints.
pub fn tags_holding(conn: &Connection, node: Uuid) -> Result<Vec<String>> {
    if !has_table(conn, "tags")? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT name FROM tags WHERE holds_node = ?1 ORDER BY name")?;
    let rows = stmt.query_map([uuid_to_blob(node)], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The tags whose effects carry obligation item `obligation`.
pub fn tags_carrying(conn: &Connection, obligation: Uuid) -> Result<Vec<String>> {
    if !has_tables(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT DISTINCT tag FROM tag_effects WHERE obligation_ref = ?1 ORDER BY tag")?;
    let rows = stmt.query_map([uuid_to_blob(obligation)], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn has_table(conn: &Connection, table: &str) -> Result<bool> {
    Ok(conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?
        .exists([table])?)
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
        Op::PutTagEffect { tag, obligation_id, obligation_text, applies_to_kinds, kind, phase, at } => {
            if tag.trim().is_empty() || obligation_id.trim().is_empty() || obligation_text.trim().is_empty() {
                bail!("a tag effect needs a tag, an obligation id and its text");
            }
            let kind = kind.as_deref().map(str::trim).unwrap_or(crate::outline::KIND_CONSTRAINT);
            if kind != crate::outline::KIND_CONSTRAINT && kind != crate::outline::KIND_REQUIREMENT {
                bail!("a tag effect's kind is requirement or constraint, not {kind:?}");
            }
            let phase = phase.as_deref().map(str::trim).unwrap_or("unknown");
            conn.execute(
                "INSERT INTO tag_effects (id, tag, obligation_id, obligation_text, applies_to_kinds, kind, phase, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(tag, obligation_id) DO UPDATE SET
                     obligation_text = excluded.obligation_text, applies_to_kinds = excluded.applies_to_kinds,
                     kind = excluded.kind, phase = excluded.phase",
                params![
                    uuid_to_blob(tag_effect_id(tag, obligation_id)),
                    tag.trim(),
                    obligation_id.trim(),
                    obligation_text.trim(),
                    kinds_text(applies_to_kinds),
                    kind,
                    phase,
                    at
                ],
            )?;
            Ok(json!({}))
        }
        Op::CarryObligation { tag, obligation, applies_to_kinds, at } => {
            if tag.trim().is_empty() {
                bail!("a tag effect needs a tag");
            }
            let id = carry_obligation(conn, tag, *obligation, applies_to_kinds, *at)?;
            Ok(json!({ "id": id.to_string() }))
        }
        Op::DeleteTagEffect { id } => {
            conn.execute("DELETE FROM tag_effects WHERE id = ?1", params![uuid_to_blob(*id)])?;
            Ok(json!({}))
        }
        Op::DescribeTag { tag, description, at } => {
            if tag.trim().is_empty() {
                bail!("name the tag to describe");
            }
            describe_tag(conn, tag, description, *at)?;
            Ok(json!({ "id": tag_id(tag).to_string() }))
        }
        Op::HoldItem { tag, node, at } => {
            if tag.trim().is_empty() {
                bail!("name the tag that holds the item");
            }
            let description = tags(conn)?
                .into_iter()
                .find(|t| t.name.eq_ignore_ascii_case(tag))
                .map(|t| t.description)
                .unwrap_or_default();
            define_holding_tag(conn, tag, &description, *node, *at)?;
            Ok(json!({ "id": tag_id(tag).to_string() }))
        }
    }
}

/// Make `tag` carry obligation item `obligation` (or refresh the copy of its
/// text kept for when the item is deleted). Returns the effect's id.
pub fn carry_obligation(conn: &Connection, tag: &str, obligation: Uuid, applies_to_kinds: &[String], at: i64) -> Result<Uuid> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT body, kind, phase FROM node_obligations WHERE id = ?1",
            params![uuid_to_blob(obligation)],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((body, kind, phase)) = row else {
        bail!("there is no obligation {obligation}");
    };
    let obligation_id = obligation.to_string();
    let id = tag_effect_id(tag, &obligation_id);
    conn.execute(
        "INSERT INTO tag_effects
             (id, tag, obligation_id, obligation_text, applies_to_kinds, created_at, obligation_ref, kind, phase)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(tag, obligation_id) DO UPDATE SET
             obligation_text = excluded.obligation_text, applies_to_kinds = excluded.applies_to_kinds,
             obligation_ref = excluded.obligation_ref, kind = excluded.kind, phase = excluded.phase",
        params![
            uuid_to_blob(id),
            tag.trim(),
            obligation_id,
            body.trim(),
            kinds_text(applies_to_kinds),
            at,
            uuid_to_blob(obligation),
            kind,
            phase
        ],
    )?;
    Ok(id)
}

/// Write `tag`'s description, making its definition when it has none.
pub fn describe_tag(conn: &Connection, tag: &str, description: &str, at: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO tags (id, name, description, holds_node, created_at, updated_at)
         VALUES (?1, ?2, ?3, NULL, ?4, ?4)
         ON CONFLICT(id) DO UPDATE SET description = excluded.description, updated_at = excluded.updated_at",
        params![uuid_to_blob(tag_id(tag)), tag.trim(), description.trim(), at],
    )?;
    Ok(())
}

/// Define `tag` as holding `node`'s constraints, with `description`.
/// Refused when the tag already holds another item's.
pub fn define_holding_tag(conn: &Connection, tag: &str, description: &str, node: Uuid, at: i64) -> Result<()> {
    if let Some(existing) = tags(conn)?.into_iter().find(|t| t.name.eq_ignore_ascii_case(tag))
        && let Some(held) = existing.holds
        && held != node
    {
        bail!("tag {} already holds the constraints of {held}", existing.name);
    }
    conn.execute(
        "INSERT INTO tags (id, name, description, holds_node, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(id) DO UPDATE SET description = excluded.description, holds_node = excluded.holds_node,
             updated_at = excluded.updated_at",
        params![uuid_to_blob(tag_id(tag)), tag.trim(), description.trim(), uuid_to_blob(node), at],
    )?;
    Ok(())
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
