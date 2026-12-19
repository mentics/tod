//! The outline's ancestor chain (what Files, Agent, Environment and lifecycle
//! config resolve along) and the phase rule obligations are filtered by.
//! Obligations themselves are not inherited through the outline: a node
//! receives them only through its own tags (`crate::relationships::node_tags`).

use crate::interview::{PHASE_UNKNOWN, PHASES};
use crate::outline::repos::obligations::NodeObligation;
use crate::outline::repos::{NodeRepo, ObligationRepo, OutlineRepo};
use crate::outline::types::Capability;
use crate::outline::uuid_blob::uuid_to_blob;
use anyhow::Result;
use rusqlite::Connection;
use uuid::Uuid;

/// True when `phase` should be visible to a caller scoped to `max_phase`
/// (using `PHASES` ordering: requirements < design < planning). An
/// obligation still tagged `PHASE_UNKNOWN` (pre-dates phase-tagging) is
/// always visible — filtering it out would silently drop legacy
/// requirements/constraints from agent context.
pub fn phase_visible(phase: &str, max_phase: &str) -> bool {
    if phase == PHASE_UNKNOWN {
        return true;
    }
    let phase_rank = PHASES.iter().position(|p| *p == phase);
    let max_rank = PHASES.iter().position(|p| *p == max_phase);
    match (phase_rank, max_rank) {
        (Some(p), Some(m)) => p <= m,
        _ => true,
    }
}

/// Outline ancestors from root → leaf (inclusive of `node_id`).
///
/// Returns a single-element chain (`[node_id]`) when the node is not in the outline.
pub fn ancestor_chain(conn: &Connection, node_id: Uuid) -> Result<Vec<Uuid>> {
    let outline = OutlineRepo::new(conn);
    let Some(entry) = outline.get_entry(node_id)? else {
        return Ok(vec![node_id]);
    };
    collect_ancestors(conn, node_id, entry.list_id)
}

fn collect_ancestors(conn: &Connection, node_id: Uuid, list_id: Uuid) -> Result<Vec<Uuid>> {
    let outline = OutlineRepo::new(conn);
    let entries = outline.list_for_list(list_id)?;
    let mut parent_map = std::collections::HashMap::new();
    for e in &entries {
        parent_map.insert(e.node_id, e.parent_id);
    }
    let mut chain = Vec::new();
    let mut current = Some(node_id);
    while let Some(id) = current {
        chain.push(id);
        current = parent_map.get(&id).copied().flatten();
    }
    chain.reverse();
    Ok(chain)
}

/// Copy spec capability data from source to target node.
pub fn copy_capabilities(conn: &Connection, source_id: Uuid, target_id: Uuid) -> Result<()> {
    let node_repo = NodeRepo::new(conn);
    node_repo.enable_capabilities(target_id, &[Capability::Spec])?;

    let obl_repo = ObligationRepo::new(conn);
    for ob in obl_repo.list_for_node(source_id)? {
        let copy = NodeObligation {
            id: Uuid::new_v4(),
            node_id: target_id,
            kind: ob.kind,
            ordinal: ob.ordinal,
            section: ob.section,
            body: ob.body,
            phase: ob.phase,
            acts_in: ob.acts_in,
            visual_design_path: None,
            code_only: ob.code_only,
            authority: ob.authority,
        };
        obl_repo.insert(&copy)?;
    }

    // One id for every row of the copy would fail the primary key from the
    // second content type on, and the OR IGNORE hid it: each takes the id its
    // node and type give.
    let contents: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT content_type, body FROM node_extra_content WHERE node_id = ?1")?;
        stmt.query_map([uuid_to_blob(source_id)], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (content_type, body) in contents {
        conn.execute(
            "INSERT OR IGNORE INTO node_extra_content (id, node_id, content_type, body, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                uuid_to_blob(crate::natural_ids::extra_content_id(target_id, &content_type)),
                uuid_to_blob(target_id),
                content_type,
                body,
                crate::outline::uuid_blob::now_ms()
            ],
        )?;
    }

    conn.execute(
        "INSERT OR IGNORE INTO node_media_links (node_id, media_id, role, label, ordinal)
         SELECT ?1, media_id, role, label, ordinal FROM node_media_links WHERE node_id = ?2",
        rusqlite::params![uuid_to_blob(target_id), uuid_to_blob(source_id)],
    )?;

    Ok(())
}
