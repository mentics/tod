//! Obligations repository.

use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use uuid::Uuid;

pub const KIND_REQUIREMENT: &str = "requirement";
pub const KIND_CONSTRAINT: &str = "constraint";

/// Where an obligation is acted on: the lifecycle state whose agent takes
/// action on it, apart from `phase`, the state it was *introduced* in. An
/// obligation nearly always acts in `active` (it is built). `design` is for a
/// high-level obligation that the design phase's own work carries out (through
/// design obligations that refine it), so no plan step delivers it and
/// verification does not rule on it directly. `verifying` is for one that
/// only needs checking, not building; `pr` is for one only the pull
/// request's own CI checks on its current head can show true (tod records
/// its verdict from those checks: `tod_core::ci_obligations`), so nothing
/// builds it and verification does not rule on it; `merged` and `released`
/// are for what only those phases can deliver.
pub const ACTS_IN_DESIGN: &str = "design";
pub const ACTS_IN_ACTIVE: &str = "active";
pub const ACTS_IN_VERIFYING: &str = "verifying";
pub const ACTS_IN_PR: &str = "pr";
pub const ACTS_IN_MERGED: &str = "merged";
pub const ACTS_IN_RELEASED: &str = "released";
/// The values `acts_in` may take, earliest first.
pub const OBLIGATION_ACTS_IN: [&str; 6] = [
    ACTS_IN_DESIGN,
    ACTS_IN_ACTIVE,
    ACTS_IN_VERIFYING,
    ACTS_IN_PR,
    ACTS_IN_MERGED,
    ACTS_IN_RELEASED,
];

/// Who stands behind an obligation (`node_obligations.authority`,
/// `doc/requests/design.md` section 10). The default, `agent`: an agent wrote
/// it, and the phase that wrote it (or an earlier one) may still change it.
pub const AUTHORITY_AGENT: &str = "agent";
/// The user created or edited it: no agent may change or remove it.
pub const AUTHORITY_USER: &str = "user";
/// The user said it is correct (an answer that affirms it, or Approve in the
/// obligations panel): protected exactly as a `user` one.
pub const AUTHORITY_APPROVED: &str = "approved";
/// The values `authority` may take.
pub const OBLIGATION_AUTHORITIES: [&str; 3] = [AUTHORITY_AGENT, AUTHORITY_USER, AUTHORITY_APPROVED];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ObligationCounts {
    pub requirements: usize,
    pub constraints: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeObligation {
    pub id: Uuid,
    pub node_id: Uuid,
    pub kind: String,
    pub ordinal: i32,
    pub section: Option<String>,
    pub body: String,
    /// The lifecycle state this obligation was introduced in
    /// (`requirements` | `design`).
    pub phase: String,
    /// The lifecycle state whose agent acts on it (see [`ACTS_IN_ACTIVE`]).
    pub acts_in: String,
    /// Path (relative to the data root) of the associated visual-design
    /// mockup HTML file, when one has been saved. At most one per
    /// obligation — saving again overwrites this rather than adding another.
    pub visual_design_path: Option<String>,
    /// Why this obligation is checked in the code alone (a pure function, a
    /// refactor, a rename), so a unit or static check verifies it. `None`
    /// means it is live: verification must exercise it against the running
    /// work. Set only by the design phase agent or the user.
    pub code_only: Option<String>,
    /// Who stands behind it: [`AUTHORITY_AGENT`], [`AUTHORITY_USER`] or
    /// [`AUTHORITY_APPROVED`].
    pub authority: String,
}

pub struct ObligationRepo<'a> {
    conn: &'a Connection,
}

impl NodeObligation {
    /// Whether the user stands behind it (`user` or `approved`): no agent may
    /// change or remove it.
    pub fn user_owned(&self) -> bool {
        self.authority != AUTHORITY_AGENT
    }

    /// Whether plan steps deliver this obligation, so the planning trace
    /// gate needs one for it. A `design` obligation is carried out by the
    /// design work, a `verifying` one only needs checking, and a `pr` one is
    /// shown by the pull request's CI.
    pub fn needs_plan_step(&self) -> bool {
        self.acts_in != ACTS_IN_DESIGN && self.acts_in != ACTS_IN_VERIFYING && self.acts_in != ACTS_IN_PR
    }
}

/// `node_obligations.authority` (schema v108). Idempotent.
pub fn add_authority(conn: &Connection) -> Result<()> {
    let has: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('node_obligations') WHERE name = 'authority'",
        [],
        |row| row.get(0),
    )?;
    if !has {
        conn.execute_batch(
            "ALTER TABLE node_obligations ADD COLUMN authority TEXT NOT NULL DEFAULT 'agent'
                 CHECK (authority IN ('agent', 'user', 'approved'));",
        )?;
    }
    Ok(())
}

/// The `acts_in` CHECK before `pr` (schema v79 to v157).
pub(crate) const ACTS_IN_CHECK_V79: &str =
    "CHECK (acts_in IN ('design', 'active', 'verifying', 'merged', 'released'))";
/// The `acts_in` CHECK from schema v158.
pub const ACTS_IN_CHECK: &str =
    "CHECK (acts_in IN ('design', 'active', 'verifying', 'pr', 'merged', 'released'))";

/// Schema v158 (idempotent): `node_obligations.acts_in` may be `pr`. A table
/// whose `acts_in` CHECK is neither the old nor the new one is an error
/// naming it, never left as it is.
pub fn widen_acts_in(conn: &Connection) -> Result<()> {
    let Some(sql) = table_sql(conn)? else {
        return Ok(());
    };
    if sql.contains(ACTS_IN_CHECK) || !sql.contains("acts_in") {
        return Ok(());
    }
    if !sql.contains(ACTS_IN_CHECK_V79) {
        anyhow::bail!(
            "node_obligations.acts_in has a CHECK tod does not know, so `pr` cannot be added to it: {sql}"
        );
    }
    rebuild_with_check(conn, ACTS_IN_CHECK_V79, ACTS_IN_CHECK)
        .context("rebuilding node_obligations so acts_in may be `pr`")
}

fn table_sql(conn: &Connection) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'node_obligations'",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

/// Rebuild `node_obligations` with its CHECK `from` replaced by `to`. SQLite
/// cannot alter a CHECK, so the table is made again from its own definition,
/// every row copied as it is, and its indexes and triggers (journey, sync,
/// staleness, references) made again from their own definitions. Foreign keys
/// are off for the rebuild and `legacy_alter_table` is on for the rename, so
/// the tables that reference `node_obligations(id)` keep naming it and nothing
/// cascades.
pub(crate) fn rebuild_with_check(conn: &Connection, from: &str, to: &str) -> Result<()> {
    let sql = table_sql(conn)?.context("node_obligations does not exist")?;
    if !sql.contains(from) {
        anyhow::bail!("node_obligations has no `{from}` to replace: {sql}");
    }
    let rebuilt_sql = sql.replacen(from, to, 1);
    let mut stmt = conn.prepare(
        "SELECT sql FROM sqlite_master WHERE tbl_name = 'node_obligations' AND type IN ('index', 'trigger') \
         AND sql IS NOT NULL ORDER BY type, name",
    )?;
    let dependents: Vec<String> = stmt.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('node_obligations') ORDER BY cid")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let columns = columns.join(", ");
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let rebuilt = (|| -> Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
        tx.execute_batch("ALTER TABLE node_obligations RENAME TO node_obligations_rebuilt;")?;
        tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
        tx.execute_batch(&rebuilt_sql)?;
        tx.execute_batch(&format!(
            "INSERT INTO node_obligations ({columns}) SELECT {columns} FROM node_obligations_rebuilt;
             DROP TABLE node_obligations_rebuilt;"
        ))?;
        for definition in &dependents {
            tx.execute_batch(definition)
                .with_context(|| format!("making node_obligations' `{definition}` again"))?;
        }
        tx.commit()?;
        Ok(())
    })();
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    rebuilt
}

impl<'a> ObligationRepo<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn insert(&self, row: &NodeObligation) -> Result<()> {
        let now = now_ms();
        self.conn.execute(
            "INSERT INTO node_obligations (id, node_id, kind, ordinal, section, body, phase, acts_in, visual_design_path, code_only, authority, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?12, ?11, ?11)",
            params![
                uuid_to_blob(row.id),
                uuid_to_blob(row.node_id),
                row.kind,
                row.ordinal,
                row.section,
                row.body,
                row.phase,
                row.acts_in,
                row.visual_design_path,
                row.code_only,
                now,
                row.authority
            ],
        )?;
        Ok(())
    }

    pub fn get(&self, id: Uuid) -> Result<Option<NodeObligation>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, node_id, kind, ordinal, section, body, phase, acts_in, visual_design_path, code_only, authority FROM node_obligations WHERE id = ?1",
        )?;
        let row = stmt
            .query_row(params![uuid_to_blob(id)], map_obligation)
            .optional()?;
        Ok(row)
    }

    pub fn list_for_node(&self, node_id: Uuid) -> Result<Vec<NodeObligation>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, node_id, kind, ordinal, section, body, phase, acts_in, visual_design_path, code_only, authority FROM node_obligations
             WHERE node_id = ?1 ORDER BY kind, ordinal",
        )?;
        let rows = stmt
            .query_map(params![uuid_to_blob(node_id)], map_obligation)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every node's obligations (not global ones), grouped by node, then
    /// kind and ordinal. Backs the project-wide `tod-cli obligations list`.
    pub fn list_all(&self) -> Result<Vec<NodeObligation>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, node_id, kind, ordinal, section, body, phase, acts_in, visual_design_path, code_only, authority FROM node_obligations
             ORDER BY node_id, kind, ordinal",
        )?;
        let rows = stmt
            .query_map([], map_obligation)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_ids_for_kind(&self, node_id: Uuid, kind: &str) -> Result<Vec<Uuid>> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM node_obligations WHERE node_id = ?1 AND kind = ?2 ORDER BY ordinal",
        )?;
        let rows = stmt
            .query_map(params![uuid_to_blob(node_id), kind], |row| {
                let blob: Vec<u8> = row.get(0)?;
                blob_to_uuid_sql(&blob)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_body(&self, id: Uuid, body: &str) -> Result<()> {
        let unchanged = self.get(id)?.is_some_and(|o| o.body == body);
        let n = self.conn.execute(
            "UPDATE node_obligations SET body = ?1, updated_at = ?2 WHERE id = ?3",
            params![body, now_ms(), uuid_to_blob(id)],
        )?;
        if n == 0 {
            anyhow::bail!("obligation not found");
        }
        if unchanged {
            return Ok(());
        }
        // Verification confirmed the old wording, not this one.
        crate::verification::VerdictRepo::new(self.conn).reopen_obligation(
            id,
            "The obligation was reworded after this was verified.",
        )?;
        Ok(())
    }

    pub fn update_section(&self, id: Uuid, section: Option<&str>) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE node_obligations SET section = ?1, updated_at = ?2 WHERE id = ?3",
            params![section, now_ms(), uuid_to_blob(id)],
        )?;
        if n == 0 {
            anyhow::bail!("obligation not found");
        }
        Ok(())
    }

    pub fn update_phase(&self, id: Uuid, phase: &str) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE node_obligations SET phase = ?1, updated_at = ?2 WHERE id = ?3",
            params![phase, now_ms(), uuid_to_blob(id)],
        )?;
        if n == 0 {
            anyhow::bail!("obligation not found");
        }
        Ok(())
    }

    pub fn update_acts_in(&self, id: Uuid, acts_in: &str) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE node_obligations SET acts_in = ?1, updated_at = ?2 WHERE id = ?3",
            params![acts_in, now_ms(), uuid_to_blob(id)],
        )?;
        if n == 0 {
            anyhow::bail!("obligation not found");
        }
        Ok(())
    }

    /// Mark the obligation code-only with `reason`, or live again with `None`.
    pub fn update_code_only(&self, id: Uuid, reason: Option<&str>) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE node_obligations SET code_only = ?1, updated_at = ?2 WHERE id = ?3",
            params![reason, now_ms(), uuid_to_blob(id)],
        )?;
        if n == 0 {
            anyhow::bail!("obligation not found");
        }
        Ok(())
    }

    /// Set who stands behind the obligation (see [`AUTHORITY_AGENT`]). The
    /// wording is unchanged, so no verdict reopens.
    pub fn update_authority(&self, id: Uuid, authority: &str) -> Result<()> {
        if !OBLIGATION_AUTHORITIES.contains(&authority) {
            anyhow::bail!(
                "`{authority}` is not an obligation authority (expected one of {})",
                OBLIGATION_AUTHORITIES.join(", ")
            );
        }
        let n = self.conn.execute(
            "UPDATE node_obligations SET authority = ?1, updated_at = ?2 WHERE id = ?3",
            params![authority, now_ms(), uuid_to_blob(id)],
        )?;
        if n == 0 {
            anyhow::bail!("obligation not found");
        }
        Ok(())
    }

    /// Set (or clear, with `None`) the associated visual-design mockup path.
    /// Overwrites any previous value — an obligation has at most one.
    pub fn update_visual_design_path(&self, id: Uuid, path: Option<&str>) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE node_obligations SET visual_design_path = ?1, updated_at = ?2 WHERE id = ?3",
            params![path, now_ms(), uuid_to_blob(id)],
        )?;
        if n == 0 {
            anyhow::bail!("obligation not found");
        }
        Ok(())
    }

    pub fn delete(&self, id: Uuid) -> Result<Option<NodeObligation>> {
        let Some(row) = self.get(id)? else {
            return Ok(None);
        };
        self.conn.execute(
            "DELETE FROM node_obligations WHERE id = ?1",
            params![uuid_to_blob(id)],
        )?;
        self.rewrite_ordinals(row.node_id, &row.kind)?;
        Ok(Some(row))
    }

    /// Insert `id` into `kind` at `index` (0-based), shifting later items.
    pub fn insert_at(
        &self,
        id: Uuid,
        node_id: Uuid,
        kind: &str,
        index: usize,
        section: Option<&str>,
        body: &str,
        phase: &str,
    ) -> Result<()> {
        let mut ids = self.list_ids_for_kind(node_id, kind)?;
        let index = index.min(ids.len());
        let temp_ordinal = 10_000 + ids.len() as i32;
        self.insert(&NodeObligation {
            id,
            node_id,
            kind: kind.to_string(),
            ordinal: temp_ordinal,
            section: section.map(str::to_string),
            body: body.to_string(),
            phase: phase.to_string(),
            acts_in: ACTS_IN_ACTIVE.to_string(),
            visual_design_path: None,
            code_only: None,
            authority: AUTHORITY_AGENT.to_string(),
        })?;
        ids.insert(index, id);
        self.write_ordinals(node_id, kind, &ids)?;
        Ok(())
    }

    /// Bulk-rename every obligation in `kind` whose section matches `old_section`
    /// (`None` meaning the implicit "no section" bucket) to `new_section`.
    pub fn rename_section(
        &self,
        node_id: Uuid,
        kind: &str,
        old_section: Option<&str>,
        new_section: &str,
    ) -> Result<()> {
        let now = now_ms();
        match old_section {
            Some(old) => {
                self.conn.execute(
                    "UPDATE node_obligations SET section = ?1, updated_at = ?2
                     WHERE node_id = ?3 AND kind = ?4 AND section = ?5",
                    params![new_section, now, uuid_to_blob(node_id), kind, old],
                )?;
            }
            None => {
                self.conn.execute(
                    "UPDATE node_obligations SET section = ?1, updated_at = ?2
                     WHERE node_id = ?3 AND kind = ?4 AND section IS NULL",
                    params![new_section, now, uuid_to_blob(node_id), kind],
                )?;
            }
        }
        Ok(())
    }

    /// Move an obligation to another node, appended after that node's
    /// existing obligations of the same kind.
    pub fn move_to_node(&self, id: Uuid, target_node_id: Uuid) -> Result<()> {
        let row = self.get(id)?.context("obligation not found")?;
        if row.node_id == target_node_id {
            return Ok(());
        }
        self.conn.execute(
            "DELETE FROM node_obligations WHERE id = ?1",
            params![uuid_to_blob(id)],
        )?;
        self.rewrite_ordinals(row.node_id, &row.kind)?;
        let ordinal = self.list_ids_for_kind(target_node_id, &row.kind)?.len() as i32 + 1;
        self.insert(&NodeObligation {
            id,
            node_id: target_node_id,
            kind: row.kind,
            ordinal,
            section: row.section,
            body: row.body,
            phase: row.phase,
            acts_in: row.acts_in,
            visual_design_path: row.visual_design_path,
            code_only: row.code_only,
            authority: row.authority,
        })?;
        Ok(())
    }

    pub fn reorder(&self, id: Uuid, delta: i32) -> Result<()> {
        let row = self.get(id)?.context("obligation not found")?;
        let mut ids = self.list_ids_for_kind(row.node_id, &row.kind)?;
        let Some(pos) = ids.iter().position(|item| *item == id) else {
            return Ok(());
        };
        let new_pos = pos as i32 + delta;
        if new_pos < 0 || new_pos as usize >= ids.len() {
            return Ok(());
        }
        ids.swap(pos, new_pos as usize);
        self.write_ordinals(row.node_id, &row.kind, &ids)?;
        Ok(())
    }

    /// Move `id` to the 0-based `index` within its node and kind.
    pub fn place(&self, id: Uuid, index: usize) -> Result<()> {
        let row = self.get(id)?.context("obligation not found")?;
        let mut ids = self.list_ids_for_kind(row.node_id, &row.kind)?;
        ids.retain(|item| *item != id);
        ids.insert(index.min(ids.len()), id);
        self.write_ordinals(row.node_id, &row.kind, &ids)
    }

    pub fn counts_for_list(&self, list_id: Uuid) -> Result<HashMap<Uuid, ObligationCounts>> {
        let mut stmt = self.conn.prepare(
            "SELECT o.node_id, o.kind, COUNT(*)
             FROM node_obligations o
             INNER JOIN outline_entries e ON e.node_id = o.node_id
             WHERE e.list_id = ?1
             GROUP BY o.node_id, o.kind",
        )?;
        let mut out: HashMap<Uuid, ObligationCounts> = HashMap::new();
        let rows = stmt.query_map(params![uuid_to_blob(list_id)], |row| {
            let blob: Vec<u8> = row.get(0)?;
            Ok((
                blob_to_uuid_sql(&blob)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)? as usize,
            ))
        })?;
        for row in rows {
            let (node_id, kind, count) = row?;
            let entry = out.entry(node_id).or_default();
            match kind.as_str() {
                KIND_REQUIREMENT => entry.requirements = count,
                KIND_CONSTRAINT => entry.constraints = count,
                _ => {}
            }
        }
        Ok(out)
    }

    fn rewrite_ordinals(&self, node_id: Uuid, kind: &str) -> Result<()> {
        let ids = self.list_ids_for_kind(node_id, kind)?;
        self.write_ordinals(node_id, kind, &ids)
    }

    fn write_ordinals(&self, node_id: Uuid, kind: &str, ids: &[Uuid]) -> Result<()> {
        let now = now_ms();
        for (i, id) in ids.iter().enumerate() {
            self.conn.execute(
                "UPDATE node_obligations SET ordinal = ?1, updated_at = ?2
                 WHERE id = ?3 AND node_id = ?4 AND kind = ?5",
                params![
                    -(i as i32 + 1),
                    now,
                    uuid_to_blob(*id),
                    uuid_to_blob(node_id),
                    kind
                ],
            )?;
        }
        for (i, id) in ids.iter().enumerate() {
            self.conn.execute(
                "UPDATE node_obligations SET ordinal = ?1 WHERE id = ?2",
                params![i as i32 + 1, uuid_to_blob(*id)],
            )?;
        }
        Ok(())
    }
}

fn map_obligation(row: &rusqlite::Row<'_>) -> rusqlite::Result<NodeObligation> {
    let id_blob: Vec<u8> = row.get(0)?;
    let node_blob: Vec<u8> = row.get(1)?;
    Ok(NodeObligation {
        id: blob_to_uuid_sql(&id_blob)?,
        node_id: blob_to_uuid_sql(&node_blob)?,
        kind: row.get(2)?,
        ordinal: row.get(3)?,
        section: row.get(4)?,
        body: row.get(5)?,
        phase: row.get(6)?,
        acts_in: row.get(7)?,
        visual_design_path: row.get(8)?,
        code_only: row.get(9)?,
        authority: row.get(10)?,
    })
}
