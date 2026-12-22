//! Archive snapshots for subtree delete / restore.

use crate::outline::display_title::DisplayTitle;
use crate::outline::repos::{NodeRepo, OutlineRepo};
use crate::outline::row_archive::{self, TableRows};
use crate::outline::types::Capability;
use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use uuid::Uuid;

pub const ARCHIVE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeSubtreeArchive {
    pub version: u32,
    pub archived_at: i64,
    pub root_node_id: Uuid,
    pub list_id: Uuid,
    pub root_parent_id: Option<Uuid>,
    pub root_ordinal: i32,
    pub nodes: Vec<ArchivedNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedNode {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub outline: ArchivedOutlineEntry,
    pub capabilities: Vec<String>,
    pub lifecycle: Option<String>,
    pub fields: Option<ArchivedFields>,
    #[serde(default)]
    pub tags: Option<ArchivedTags>,
    pub obligations: Vec<ArchivedObligation>,
    pub capability_archives: Vec<ArchivedCapabilityArchive>,
    #[serde(default)]
    pub files: Option<ArchivedNodeFiles>,
    #[serde(default)]
    pub agent: Option<ArchivedNodeAgent>,
    /// The worktree or sandbox made for the node (it is not deleted with
    /// the node, so restoring puts the node back in it).
    #[serde(default)]
    pub files_location: Option<crate::fleet::repos::files_location::FilesLocation>,
    /// Archives written before plan steps were archived have none.
    #[serde(default)]
    pub plan_steps: Vec<ArchivedPlanStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedOutlineEntry {
    pub list_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub ordinal: i32,
    pub collapsed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedFields {
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub notes: Option<String>,
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default = "empty_json_array")]
    pub ticket_modified_fields: String,
    /// Archives written while a node could have several tickets hold them
    /// here, a JSON array; the first becomes the ticket on restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_issues: Option<String>,
    pub linked_prs: String,
    pub updated_at: i64,
}

impl ArchivedFields {
    /// The ticket, from an archive of either shape.
    fn ticket(&self) -> Option<String> {
        self.ticket
            .clone()
            .or_else(|| first_ticket(self.linked_issues.as_deref()))
    }
}

fn empty_json_array() -> String {
    "[]".into()
}

/// The first id of a legacy `linked_issues` JSON array.
fn first_ticket(linked_issues: Option<&str>) -> Option<String> {
    serde_json::from_str::<Vec<String>>(linked_issues?)
        .ok()?
        .into_iter()
        .map(|t| t.trim().to_string())
        .find(|t| !t.is_empty())
}

/// Files capability row (`node_files`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedNodeFiles {
    pub use_worktree: bool,
    pub worktree_path: Option<String>,
    pub worktree_lease_id: Option<String>,
    pub worktree_lease_holder: Option<String>,
    pub updated_at: i64,
    #[serde(default)]
    pub dev_container: bool,
    #[serde(default)]
    pub container: Option<String>,
    #[serde(default)]
    pub container_repo_on_host: bool,
    #[serde(default = "docker_kind")]
    pub container_kind: String,
    #[serde(default = "image_source")]
    pub sandbox_source: String,
    #[serde(default)]
    pub sandbox_from: String,
    /// The location the capability used (`files_places.id`). Archives made
    /// before locations held the recipe in the columns above instead, which
    /// are not restored.
    #[serde(default)]
    pub place_id: Option<String>,
    #[serde(default)]
    pub agent_docs: crate::fleet::AgentDocs,
}

fn image_source() -> String {
    "image".into()
}

fn docker_kind() -> String {
    "docker".into()
}

/// Agent capability row (`node_agent`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedNodeAgent {
    pub platform: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedTags {
    pub tags: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedObligation {
    pub id: Uuid,
    pub kind: String,
    pub ordinal: i32,
    pub section: Option<String>,
    pub body: String,
    #[serde(default = "default_archived_phase")]
    pub phase: String,
    #[serde(default = "default_archived_acts_in")]
    pub acts_in: String,
    #[serde(default = "default_archived_authority")]
    pub authority: String,
    pub created_at: i64,
    pub updated_at: i64,
}

fn default_archived_authority() -> String {
    crate::outline::repos::obligations::AUTHORITY_AGENT.to_string()
}

/// Archives written before phase-tagging existed deserialize their obligations
/// as `unknown` rather than failing.
fn default_archived_acts_in() -> String {
    crate::outline::ACTS_IN_ACTIVE.to_string()
}

fn default_archived_phase() -> String {
    crate::interview::PHASE_UNKNOWN.to_string()
}

/// A plan step with its outgoing dependencies and obligation links. Edges
/// whose other end is gone at restore time are skipped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedPlanStep {
    pub id: Uuid,
    pub ordinal: i32,
    pub body: String,
    pub status: String,
    #[serde(default)]
    pub note: Option<String>,
    /// The step's `reason` column, as stored (JSON).
    #[serde(default)]
    pub reason: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub depends_on: Vec<Uuid>,
    #[serde(default)]
    pub satisfies: Vec<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedCapabilityArchive {
    pub id: Uuid,
    pub capability: String,
    pub archived_at: i64,
    pub payload: String,
}

/// Build a JSON snapshot of `root_id` and all descendants in the same list.
pub fn build_subtree_archive(conn: &Connection, root_id: Uuid) -> Result<NodeSubtreeArchive> {
    let outline = OutlineRepo::new(conn);
    let entry = outline
        .get_entry(root_id)?
        .context("node missing from outline")?;
    let list_id = entry.list_id;
    let subtree = collect_subtree_ids(&outline, list_id, root_id)?;
    let mut nodes = Vec::with_capacity(subtree.len());
    for node_id in &subtree {
        nodes.push(snapshot_node(conn, *node_id)?);
    }
    Ok(NodeSubtreeArchive {
        version: ARCHIVE_VERSION,
        archived_at: now_ms(),
        root_node_id: root_id,
        list_id,
        root_parent_id: entry.parent_id,
        root_ordinal: entry.ordinal,
        nodes,
    })
}

/// Archive subtree, insert row, delete nodes. Returns (archive id, list id).
pub fn delete_subtree_archived(conn: &Connection, root_id: Uuid) -> Result<(Uuid, Uuid)> {
    validate_delete(conn, root_id)?;
    let archive = build_subtree_archive(conn, root_id)?;
    let list_id = archive.list_id;
    let archive_id = Uuid::new_v4();
    let payload = serde_json::to_string(&archive).context("serialize subtree archive")?;
    conn.execute(
        "INSERT INTO node_subtree_archives (id, root_node_id, list_id, archived_at, payload)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            uuid_to_blob(archive_id),
            uuid_to_blob(root_id),
            uuid_to_blob(list_id),
            archive.archived_at,
            payload,
        ],
    )?;
    let outline = OutlineRepo::new(conn);
    let subtree = collect_subtree_ids(&outline, list_id, root_id)?;
    let delete_order = subtree_delete_order(&outline, list_id, &subtree)?;
    for node_id in delete_order {
        conn.execute(
            "DELETE FROM nodes WHERE id = ?1",
            params![uuid_to_blob(node_id)],
        )?;
    }
    Ok((archive_id, list_id))
}

/// Restore a previously archived subtree. Returns list id. Removes archive row on success.
pub fn restore_subtree(conn: &Connection, archive_id: Uuid, _media_root: &Path) -> Result<Uuid> {
    let (payload, list_id): (String, Vec<u8>) = conn.query_row(
        "SELECT payload, list_id FROM node_subtree_archives WHERE id = ?1",
        params![uuid_to_blob(archive_id)],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let list_id = blob_to_uuid_sql(&list_id)?;
    let archive: NodeSubtreeArchive =
        serde_json::from_str(&payload).context("deserialize subtree archive")?;
    let depth_order = depth_sort(&archive.nodes);
    for node in &depth_order {
        restore_node(conn, node)?;
    }
    // Edges last: a step may depend on a step (or satisfy an obligation) of
    // another node in the same subtree.
    for node in &depth_order {
        restore_plan_step_edges(conn, node)?;
    }
    conn.execute(
        "DELETE FROM node_subtree_archives WHERE id = ?1",
        params![uuid_to_blob(archive_id)],
    )?;
    Ok(list_id)
}

fn truncate_title(title: &str, max_chars: usize) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let truncated: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{truncated}…")
}

fn node_label(conn: &Connection, node_id: Uuid) -> String {
    let title = NodeRepo::new(conn)
        .get(node_id)
        .ok()
        .flatten()
        .map(|node| truncate_title(&node.display_title(), 40))
        .unwrap_or_default();
    if title.is_empty() {
        "this node".into()
    } else {
        format!("node \"{title}\"")
    }
}

/// Why `root_id` and everything below it cannot be deleted now: an agent or a
/// shell runs on one of them.
pub fn validate_delete(conn: &Connection, root_id: Uuid) -> Result<()> {
    let outline = OutlineRepo::new(conn);
    let entry = outline
        .get_entry(root_id)?
        .context("node missing from outline")?;
    let list_id = entry.list_id;
    let subtree = collect_subtree_ids(&outline, list_id, root_id)?;
    for node_id in &subtree {
        let running: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM agent_runs
                     WHERE node_id = ?1 AND ended_at IS NULL AND runtime_status != 'not_running')
                  + (SELECT COUNT(*) FROM shell_sessions WHERE node_id = ?1)",
            params![uuid_to_blob(*node_id)],
            |row| row.get(0),
        )?;
        if running > 0 {
            let label = node_label(conn, root_id);
            anyhow::bail!("{label} has running agents or open shells — stop them before deleting");
        }
    }
    Ok(())
}

fn snapshot_fields(conn: &Connection, node_id: Uuid) -> Result<Option<ArchivedFields>> {
    conn.query_row(
        "SELECT repo, branch, notes, ticket, ticket_modified_fields, linked_prs, updated_at
         FROM node_fields WHERE node_id = ?1",
        params![uuid_to_blob(node_id)],
        |row| {
            Ok(ArchivedFields {
                repo: row.get(0)?,
                branch: row.get(1)?,
                notes: row.get(2)?,
                ticket: row.get(3)?,
                ticket_modified_fields: row.get(4)?,
                linked_issues: None,
                linked_prs: row.get(5)?,
                updated_at: row.get(6)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn snapshot_node_files(conn: &Connection, node_id: Uuid) -> Result<Option<ArchivedNodeFiles>> {
    conn.query_row(
        "SELECT use_worktree, worktree_path, worktree_lease_id, worktree_lease_holder, updated_at,
                dev_container, container, container_repo_on_host, container_kind,
                sandbox_source, sandbox_from, place_id, agent_docs
         FROM node_files WHERE node_id = ?1",
        params![uuid_to_blob(node_id)],
        |row| {
            Ok(ArchivedNodeFiles {
                use_worktree: row.get::<_, i64>(0)? != 0,
                worktree_path: row.get(1)?,
                worktree_lease_id: row.get(2)?,
                worktree_lease_holder: row.get(3)?,
                updated_at: row.get(4)?,
                dev_container: row.get::<_, i64>(5)? != 0,
                container: row.get(6)?,
                container_repo_on_host: row.get::<_, i64>(7)? != 0,
                container_kind: row.get(8)?,
                sandbox_source: row.get(9)?,
                sandbox_from: row.get(10)?,
                place_id: row.get(11)?,
                agent_docs: crate::fleet::AgentDocs::from_column(row, 12)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn snapshot_node_agent(conn: &Connection, node_id: Uuid) -> Result<Option<ArchivedNodeAgent>> {
    conn.query_row(
        "SELECT platform, model, effort, updated_at FROM node_agent WHERE node_id = ?1",
        params![uuid_to_blob(node_id)],
        |row| {
            Ok(ArchivedNodeAgent {
                platform: row.get(0)?,
                model: row.get(1)?,
                effort: row.get(2)?,
                updated_at: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn snapshot_node(conn: &Connection, node_id: Uuid) -> Result<ArchivedNode> {
    let node = NodeRepo::new(conn).get(node_id)?.context("node missing")?;
    let outline = OutlineRepo::new(conn)
        .get_entry(node_id)?
        .context("outline entry missing")?;
    let capabilities = NodeRepo::new(conn)
        .list_capabilities(node_id)?
        .into_iter()
        .map(|c| c.as_str().to_string())
        .collect();
    let lifecycle: Option<String> = conn
        .query_row(
            "SELECT state FROM node_lifecycle WHERE node_id = ?1",
            params![uuid_to_blob(node_id)],
            |row| row.get(0),
        )
        .optional()?;
    let fields = snapshot_fields(conn, node_id)?;
    let tags = conn
        .query_row(
            "SELECT tags, updated_at FROM node_tags WHERE node_id = ?1",
            params![uuid_to_blob(node_id)],
            |row| {
                Ok(ArchivedTags {
                    tags: row.get(0)?,
                    updated_at: row.get(1)?,
                })
            },
        )
        .optional()?;
    let mut obligations = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, kind, ordinal, section, body, phase, acts_in, created_at, updated_at, authority
             FROM node_obligations WHERE node_id = ?1 ORDER BY kind, ordinal",
        )?;
        let rows = stmt.query_map(params![uuid_to_blob(node_id)], |row| {
            let id_blob: Vec<u8> = row.get(0)?;
            Ok(ArchivedObligation {
                id: blob_to_uuid_sql(&id_blob)?,
                kind: row.get(1)?,
                ordinal: row.get(2)?,
                section: row.get(3)?,
                body: row.get(4)?,
                phase: row.get(5)?,
                acts_in: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
                authority: row.get(9)?,
            })
        })?;
        for row in rows {
            obligations.push(row?);
        }
    }
    let plan_steps = snapshot_plan_steps(conn, node_id)?;
    let mut capability_archives = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, capability, archived_at, payload FROM capability_archives WHERE node_id = ?1",
        )?;
        let rows = stmt.query_map(params![uuid_to_blob(node_id)], |row| {
            let id_blob: Vec<u8> = row.get(0)?;
            Ok(ArchivedCapabilityArchive {
                id: blob_to_uuid_sql(&id_blob)?,
                capability: row.get(1)?,
                archived_at: row.get(2)?,
                payload: row.get(3)?,
            })
        })?;
        for row in rows {
            capability_archives.push(row?);
        }
    }
    Ok(ArchivedNode {
        id: node.id,
        slug: node.slug,
        title: node.title,
        created_at: node.created_at.timestamp_millis(),
        updated_at: node.updated_at.timestamp_millis(),
        outline: ArchivedOutlineEntry {
            list_id: outline.list_id,
            parent_id: outline.parent_id,
            ordinal: outline.ordinal,
            collapsed: outline.collapsed,
        },
        capabilities,
        lifecycle,
        fields,
        tags,
        obligations,
        capability_archives,
        files: snapshot_node_files(conn, node_id)?,
        agent: snapshot_node_agent(conn, node_id)?,
        files_location: crate::fleet::repos::files_location::FilesLocationRepo::new(conn)
            .get(&node_id.to_string())?,
        plan_steps,
    })
}

fn snapshot_plan_steps(conn: &Connection, node_id: Uuid) -> Result<Vec<ArchivedPlanStep>> {
    let repo = crate::outline::repos::PlanStepRepo::new(conn);
    let mut steps = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, ordinal, body, status, created_at, updated_at, note, reason
             FROM node_plan_steps WHERE node_id = ?1 ORDER BY ordinal",
        )?;
        let rows = stmt.query_map(params![uuid_to_blob(node_id)], |row| {
            let id_blob: Vec<u8> = row.get(0)?;
            Ok(ArchivedPlanStep {
                id: blob_to_uuid_sql(&id_blob)?,
                ordinal: row.get(1)?,
                body: row.get(2)?,
                status: row.get(3)?,
                note: row.get(6)?,
                reason: row.get(7)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
                depends_on: Vec::new(),
                satisfies: Vec::new(),
            })
        })?;
        for row in rows {
            steps.push(row?);
        }
    }
    for step in &mut steps {
        step.depends_on = repo.list_dependencies(step.id)?;
        step.satisfies = repo.list_obligations(step.id)?;
    }
    Ok(steps)
}

fn restore_plan_step_edges(conn: &Connection, archived: &ArchivedNode) -> Result<()> {
    for step in &archived.plan_steps {
        let from = uuid_to_blob(step.id);
        for dep in &step.depends_on {
            conn.execute(
                "INSERT OR IGNORE INTO node_plan_step_deps (step_id, depends_on_step_id)
                 SELECT ?1, id FROM node_plan_steps WHERE id = ?2",
                params![from, uuid_to_blob(*dep)],
            )?;
        }
        for obligation in &step.satisfies {
            conn.execute(
                "INSERT OR IGNORE INTO node_plan_step_obligations (step_id, obligation_id)
                 SELECT ?1, id FROM node_obligations WHERE id = ?2",
                params![from, uuid_to_blob(*obligation)],
            )?;
        }
    }
    Ok(())
}

/// Current capability archive format: whole rows (see `row_archive`).
const CAPABILITY_ARCHIVE_VERSION: u32 = 2;

/// Everything disabling a capability removes from a node, kept so that
/// [`restore_capability`] can put it all back.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityArchive {
    /// Absent (0) in archives written before capabilities could be restored.
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub rows: Vec<TableRows>,
    /// Files: `node_fields.repo` / `branch`, which disable clears in place.
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// Ticket: `node_fields.ticket` and `linked_prs` (a JSON array).
    #[serde(default)]
    pub ticket: Option<String>,
    /// Archives written while a node could have several tickets: a JSON
    /// array whose first id is the ticket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_issues: Option<String>,
    #[serde(default)]
    pub linked_prs: Option<String>,
}

/// Rows of `table` whose `column` is one of `keys`, followed by every row
/// that deleting them would cascade to, parents before children.
fn collect_cascade(
    conn: &Connection,
    table: &str,
    column: &str,
    keys: &[rusqlite::types::Value],
    seen: &mut Vec<(String, String)>,
    out: &mut Vec<TableRows>,
) -> Result<()> {
    let visit = (table.to_string(), column.to_string());
    if seen.contains(&visit) || keys.is_empty() {
        return Ok(());
    }
    seen.push(visit);
    let rows = row_archive::collect(conn, table, column, keys)?;
    if rows.rows.is_empty() {
        return Ok(());
    }
    let children = row_archive::referencing_table(conn, table)?;
    out.push(rows.clone());
    for (child, child_col, parent_col) in children {
        let parent_keys = row_archive::keys(&rows, &parent_col)?;
        collect_cascade(conn, &child, &child_col, &parent_keys, seen, out)?;
    }
    Ok(())
}

/// Snapshot what disabling `cap` on `node_id` will remove. Run in the same
/// transaction as the disable.
pub fn build_capability_archive(
    conn: &Connection,
    node_id: Uuid,
    cap: Capability,
) -> Result<CapabilityArchive> {
    let node = vec![rusqlite::types::Value::Blob(uuid_to_blob(node_id))];
    let mut rows = Vec::new();
    let mut seen = Vec::new();
    let mut archive = CapabilityArchive {
        version: CAPABILITY_ARCHIVE_VERSION,
        rows: Vec::new(),
        repo: None,
        branch: None,
        ticket: None,
        linked_issues: None,
        linked_prs: None,
    };
    let fields = snapshot_fields(conn, node_id)?;
    match cap {
        Capability::Spec => {
            for table in [
                "node_obligations",
                "node_extra_content",
                "node_media_links",
            ] {
                collect_cascade(conn, table, "node_id", &node, &mut seen, &mut rows)?;
            }
        }
        Capability::Lifecycle => collect_cascade(conn, "node_lifecycle", "node_id", &node, &mut seen, &mut rows)?,
        Capability::Agent => collect_cascade(conn, "node_agent", "node_id", &node, &mut seen, &mut rows)?,
        Capability::Files => {
            collect_cascade(conn, "node_files", "node_id", &node, &mut seen, &mut rows)?;
            archive.repo = fields.as_ref().and_then(|f| f.repo.clone());
            archive.branch = fields.as_ref().and_then(|f| f.branch.clone());
        }
        Capability::Ticket => {
            archive.ticket = fields.as_ref().and_then(|f| f.ticket.clone());
            archive.linked_prs = fields.as_ref().map(|f| f.linked_prs.clone());
        }
        Capability::Tags => collect_cascade(conn, "node_tags", "node_id", &node, &mut seen, &mut rows)?,
        Capability::Environment => {
            collect_cascade(conn, "node_environment", "node_id", &node, &mut seen, &mut rows)?
        }
        Capability::LifecycleConfig => {
            collect_cascade(conn, "node_lifecycle_config", "node_id", &node, &mut seen, &mut rows)?
        }
        Capability::Groups => {
            collect_cascade(conn, "node_groups", "node_id", &node, &mut seen, &mut rows)?
        }
        Capability::Generator => {
            collect_cascade(conn, "node_generator_config", "node_id", &node, &mut seen, &mut rows)?;
            // Managed children, with everything hanging off them.
            let managed: Vec<_> = crate::outline::repos::GeneratorRepo::new(conn)
                .managed_descendants(node_id)?
                .into_iter()
                .map(|id| rusqlite::types::Value::Blob(uuid_to_blob(id)))
                .collect();
            // Their tickets are in their `node_fields` rows, which cascade.
            // Nodes accepted from it keep theirs: nothing ties them to it.
            collect_cascade(conn, "nodes", "id", &managed, &mut seen, &mut rows)?;
        }
    }
    archive.rows = rows;
    Ok(archive)
}

/// Put back what a disable archived and enable the capability again.
/// Returns the node and capability. Removes the archive row on success.
pub fn restore_capability(conn: &Connection, archive_id: Uuid) -> Result<(Uuid, Capability)> {
    let (node_blob, cap, payload): (Vec<u8>, String, String) = conn
        .query_row(
            "SELECT node_id, capability, payload FROM capability_archives WHERE id = ?1",
            params![uuid_to_blob(archive_id)],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .with_context(|| format!("capability archive {archive_id} not found"))?;
    let node_id = blob_to_uuid_sql(&node_blob)?;
    let cap = Capability::parse(&cap)
        .with_context(|| format!("archive {archive_id} names unknown capability `{cap}`"))?;
    let archive: CapabilityArchive =
        serde_json::from_str(&payload).context("deserialize capability archive")?;
    if archive.version < CAPABILITY_ARCHIVE_VERSION {
        anyhow::bail!(
            "{} was disabled before disabling could be reversed; its data was not fully kept",
            cap.label()
        );
    }
    let nodes = NodeRepo::new(conn);
    let enabled = nodes.list_capabilities(node_id)?;
    for excluded in cap.mutually_exclusive() {
        if enabled.contains(excluded) {
            anyhow::bail!(
                "Cannot restore {} while {} is enabled",
                cap.label(),
                excluded.label()
            );
        }
    }
    let rows: Vec<_> = archive.rows.iter().filter(|row| row.table != "interview_transcripts").cloned().collect();
    row_archive::restore(conn, &rows)?;
    conn.execute(
        "INSERT OR IGNORE INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, ?2, ?3)",
        params![uuid_to_blob(node_id), cap.as_str(), now_ms()],
    )?;
    match cap {
        Capability::Files => {
            conn.execute(
                "UPDATE node_fields SET repo = ?2, branch = ?3, updated_at = ?4 WHERE node_id = ?1",
                params![uuid_to_blob(node_id), archive.repo, archive.branch, now_ms()],
            )?;
        }
        Capability::Ticket => {
            let ticket = archive
                .ticket
                .clone()
                .or_else(|| first_ticket(archive.linked_issues.as_deref()));
            conn.execute(
                "UPDATE node_fields SET ticket = COALESCE(?2, ticket),
                     linked_prs = COALESCE(?3, linked_prs), updated_at = ?4
                 WHERE node_id = ?1",
                params![uuid_to_blob(node_id), ticket, archive.linked_prs, now_ms()],
            )?;
        }
        // Its config and children came back with the rows; enabling again
        // would refuse a node that has children.
        Capability::Generator => {}
        // A capability whose own row was never there gets its defaults.
        _ => nodes.enable_capability(node_id, cap)?,
    }
    conn.execute(
        "DELETE FROM capability_archives WHERE id = ?1",
        params![uuid_to_blob(archive_id)],
    )?;
    Ok((node_id, cap))
}

fn restore_node(conn: &Connection, archived: &ArchivedNode) -> Result<()> {
    let blob = uuid_to_blob(archived.id);
    conn.execute(
        "INSERT OR IGNORE INTO nodes (id, slug, title, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            blob,
            archived.slug,
            archived.title,
            archived.created_at,
            archived.updated_at,
        ],
    )?;
    let outline = &archived.outline;
    conn.execute(
        "INSERT OR IGNORE INTO outline_entries (node_id, list_id, parent_id, ordinal, collapsed)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            blob,
            uuid_to_blob(outline.list_id),
            outline.parent_id.map(uuid_to_blob),
            outline.ordinal,
            i32::from(outline.collapsed),
        ],
    )?;
    let now = now_ms();
    for cap in &archived.capabilities {
        conn.execute(
            "INSERT OR IGNORE INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, ?2, ?3)",
            params![blob, cap, now],
        )?;
    }
    if let Some(state) = &archived.lifecycle {
        conn.execute(
            "INSERT OR IGNORE INTO node_lifecycle (node_id, state, updated_at) VALUES (?1, ?2, ?3)",
            params![blob, state, now],
        )?;
    }
    if let Some(fields) = &archived.fields {
        conn.execute(
            "INSERT OR IGNORE INTO node_fields
               (node_id, repo, branch, notes, ticket, ticket_modified_fields, linked_prs, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                blob,
                fields.repo,
                fields.branch,
                fields.notes,
                fields.ticket(),
                fields.ticket_modified_fields,
                fields.linked_prs,
                fields.updated_at,
            ],
        )?;
    }
    if let Some(tags) = &archived.tags {
        conn.execute(
            "INSERT OR IGNORE INTO node_tags (node_id, tags, updated_at) VALUES (?1, ?2, ?3)",
            params![blob, tags.tags, tags.updated_at],
        )?;
    }
    if let Some(files) = &archived.files {
        conn.execute(
            "INSERT OR IGNORE INTO node_files
               (node_id, use_worktree, worktree_path, worktree_lease_id, worktree_lease_holder, updated_at,
                dev_container, container, container_repo_on_host, container_kind,
                sandbox_source, sandbox_from, place_id, agent_docs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                     (SELECT id FROM files_places WHERE id = ?13), ?14)",
            params![
                blob,
                i32::from(files.use_worktree),
                files.worktree_path,
                files.worktree_lease_id,
                files.worktree_lease_holder,
                files.updated_at,
                i32::from(files.dev_container),
                files.container,
                i32::from(files.container_repo_on_host),
                files.container_kind,
                files.sandbox_source,
                files.sandbox_from,
                files.place_id,
                files.agent_docs.as_str(),
            ],
        )?;
    }
    if let Some(location) = &archived.files_location {
        crate::fleet::repos::files_location::FilesLocationRepo::new(conn).upsert(location)?;
    }
    if let Some(agent) = &archived.agent {
        conn.execute(
            "INSERT OR IGNORE INTO node_agent (node_id, platform, model, effort, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                blob,
                agent.platform,
                agent.model,
                agent.effort,
                agent.updated_at
            ],
        )?;
    }
    for obl in &archived.obligations {
        conn.execute(
            "INSERT OR IGNORE INTO node_obligations (id, node_id, kind, ordinal, section, body, phase, acts_in, created_at, updated_at, authority)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                uuid_to_blob(obl.id),
                blob,
                obl.kind,
                obl.ordinal,
                obl.section,
                obl.body,
                obl.phase,
                obl.acts_in,
                obl.created_at,
                obl.updated_at,
                obl.authority,
            ],
        )?;
    }
    for step in &archived.plan_steps {
        conn.execute(
            "INSERT OR IGNORE INTO node_plan_steps
                (id, node_id, ordinal, body, status, note, reason, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                uuid_to_blob(step.id),
                blob,
                step.ordinal,
                step.body,
                step.status,
                step.note,
                step.reason,
                step.created_at,
                step.updated_at,
            ],
        )?;
        if !matches!(step.status.as_str(), "pending" | "ready") {
            crate::branch_starts::mark_worked_for_step(conn, &uuid_to_blob(step.id))?;
        }
    }
    for cap_arch in &archived.capability_archives {
        conn.execute(
            "INSERT OR IGNORE INTO capability_archives (id, node_id, capability, archived_at, payload)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                uuid_to_blob(cap_arch.id),
                blob,
                cap_arch.capability,
                cap_arch.archived_at,
                cap_arch.payload,
            ],
        )?;
    }
    Ok(())
}

fn depth_sort(nodes: &[ArchivedNode]) -> Vec<&ArchivedNode> {
    let parent_map: HashMap<Uuid, Option<Uuid>> =
        nodes.iter().map(|n| (n.id, n.outline.parent_id)).collect();
    let depth = |id: Uuid| -> usize {
        let mut d = 0;
        let mut current = parent_map.get(&id).copied().flatten();
        while let Some(pid) = current {
            d += 1;
            current = parent_map.get(&pid).copied().flatten();
        }
        d
    };
    let mut sorted: Vec<&ArchivedNode> = nodes.iter().collect();
    sorted.sort_by_key(|n| depth(n.id));
    sorted
}

pub fn collect_subtree_ids(
    outline: &OutlineRepo<'_>,
    list_id: Uuid,
    root_id: Uuid,
) -> Result<Vec<Uuid>> {
    let entries = outline.list_for_list(list_id)?;
    let mut ids = vec![root_id];
    let mut queue = vec![root_id];
    while let Some(parent) = queue.pop() {
        for entry in &entries {
            if entry.parent_id == Some(parent) && !ids.contains(&entry.node_id) {
                ids.push(entry.node_id);
                queue.push(entry.node_id);
            }
        }
    }
    Ok(ids)
}

fn subtree_delete_order(
    outline: &OutlineRepo<'_>,
    list_id: Uuid,
    subtree: &[Uuid],
) -> Result<Vec<Uuid>> {
    let entries = outline.list_for_list(list_id)?;
    let depth_of = |id: Uuid| -> usize {
        let mut depth = 0usize;
        let mut current = Some(id);
        while let Some(node_id) = current {
            let Some(entry) = entries.iter().find(|e| e.node_id == node_id) else {
                break;
            };
            if let Some(parent) = entry.parent_id {
                depth += 1;
                current = Some(parent);
            } else {
                break;
            }
        }
        depth
    };
    let mut ordered = subtree.to_vec();
    ordered.sort_by_key(|id| std::cmp::Reverse(depth_of(*id)));
    Ok(ordered)
}

/// Human-readable label for a delete command entry.
pub fn delete_label(archive: &NodeSubtreeArchive) -> String {
    let root_title = archive
        .nodes
        .iter()
        .find(|n| n.id == archive.root_node_id)
        .map(DisplayTitle::display_title)
        .unwrap_or_else(|| "node".to_string());
    let child_count = archive.nodes.len().saturating_sub(1);
    if child_count == 0 {
        format!("Deleted \"{root_title}\"")
    } else {
        format!("Deleted \"{root_title}\" (+ {child_count} children)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outline::repos::ListRepo;
    use crate::outline::types::OutlineEntry;

    fn temp_conn() -> (std::path::PathBuf, Connection) {
        let dir = tod_test_util::scratch_dir(format!("tod-archive-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tod.db");
        let conn = crate::fleet::schema::open_writer_connection(&path).unwrap();
        (dir, conn)
    }

    #[test]
    fn archive_delete_restore_roundtrip() {
        let (dir, conn) = temp_conn();
        let list = ListRepo::new(&conn).create("test", "Test").unwrap();
        let parent_id = Uuid::new_v4();
        let child_id = Uuid::new_v4();
        NodeRepo::new(&conn)
            .create_with_id(parent_id, "parent", "Parent")
            .unwrap();
        NodeRepo::new(&conn)
            .create_with_id(child_id, "child", "Child")
            .unwrap();
        OutlineRepo::new(&conn)
            .insert(&OutlineEntry {
                node_id: parent_id,
                list_id: list.id,
                parent_id: None,
                ordinal: 0,
                collapsed: false,
            })
            .unwrap();
        OutlineRepo::new(&conn)
            .insert(&OutlineEntry {
                node_id: child_id,
                list_id: list.id,
                parent_id: Some(parent_id),
                ordinal: 0,
                collapsed: false,
            })
            .unwrap();

        NodeRepo::new(&conn)
            .enable_capabilities(child_id, &[Capability::Agent, Capability::Files])
            .unwrap();
        let child = child_id.to_string();
        let place = crate::fleet::repos::files_place::FilesPlaceRepo::new(&conn)
            .save(&crate::fleet::repos::files_place::FilesPlace {
                name: "Repo".into(),
                repo: Some("/repo".into()),
                use_worktree: true,
                ..Default::default()
            })
            .unwrap();
        crate::fleet::repos::node_files::NodeFilesRepo::new(&conn)
            .set_place(&child, Some(&place.id))
            .unwrap();
        let locations = crate::fleet::repos::files_location::FilesLocationRepo::new(&conn);
        locations
            .upsert(&crate::fleet::repos::files_location::FilesLocation {
                node_id: child.clone(),
                source_node_id: child.clone(),
                recipe: "r".into(),
                repo: Some("/repo".into()),
                container: None,
                worktree_path: Some("/wt/child".into()),
                worktree_lease_id: None,
                worktree_lease_holder: None,
                sandbox: None,
                created_at: 0,
            })
            .unwrap();
        crate::fleet::repos::node_agent::NodeAgentRepo::new(&conn)
            .upsert(&child, Some("cursor"), None, Some("high"))
            .unwrap();

        let archive_id = delete_subtree_archived(&conn, parent_id).unwrap().0;
        assert!(NodeRepo::new(&conn).get(parent_id).unwrap().is_none());
        assert!(
            crate::fleet::repos::node_files::NodeFilesRepo::new(&conn)
                .get(&child)
                .unwrap()
                .is_none()
        );

        restore_subtree(&conn, archive_id, &dir).unwrap();
        assert!(NodeRepo::new(&conn).get(parent_id).unwrap().is_some());
        assert!(NodeRepo::new(&conn).get(child_id).unwrap().is_some());
        let files = crate::fleet::repos::node_files::NodeFilesRepo::new(&conn)
            .get(&child)
            .unwrap()
            .expect("files restored");
        assert_eq!(files.place_id.as_deref(), Some(place.id.as_str()));
        let location = locations.get(&child).unwrap().expect("location restored");
        assert_eq!(location.worktree_path(), Some("/wt/child"));
        let agent = crate::fleet::repos::node_agent::NodeAgentRepo::new(&conn)
            .get(&child)
            .unwrap()
            .expect("agent restored");
        assert_eq!(agent.platform.as_deref(), Some("cursor"));
        assert_eq!(agent.effort.as_deref(), Some("high"));

        let _ = std::fs::remove_dir_all(dir);
    }
}
