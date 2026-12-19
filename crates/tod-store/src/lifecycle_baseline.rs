//! What a node's obligations and plan looked like when it left `planning`.
//!
//! Everything from `ready` on is built on the obligations design settled and
//! the plan planning made from them. If either changes afterwards, the
//! lifecycle state no longer holds (`tod_core::lifecycle_validity`). The
//! comparison is against this snapshot, not against edit timestamps, so a
//! change that is reversed stops counting: only the *net* difference matters.
//!
//! [`NodeRepo::set_lifecycle`](crate::outline::repos::NodeRepo::set_lifecycle)
//! takes the snapshot whenever a node enters `ready` and drops it when the
//! node goes back before `ready`. A node that got past `ready` before this
//! existed has no snapshot, and is not judged on it.

use crate::outline::repos::{ObligationRepo, PlanStepRepo};
use crate::outline::uuid_blob::{now_ms, uuid_to_blob};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS lifecycle_baselines (
        node_id    BLOB PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
        snapshot   TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineObligation {
    pub id: Uuid,
    pub kind: String,
    pub body: String,
    /// `active` in snapshots taken before obligations had it.
    #[serde(default = "acts_in_active")]
    pub acts_in: String,
}

fn acts_in_active() -> String {
    crate::outline::ACTS_IN_ACTIVE.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineStep {
    pub id: Uuid,
    pub body: String,
    /// `active` in snapshots taken before steps had phases.
    #[serde(default = "active_phase")]
    pub phase: String,
}

fn active_phase() -> String {
    crate::outline::repos::plan_steps::PHASE_ACTIVE.to_string()
}

/// The node's own obligations and plan steps at the moment it entered `ready`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Baseline {
    pub obligations: Vec<BaselineObligation>,
    pub plan_steps: Vec<BaselineStep>,
    /// Recorded actions the node has been checked against since this
    /// snapshot (`crate::incoming`): an evaluation resolved them, so the node
    /// counts as current against them.
    #[serde(default)]
    pub checked_actions: Vec<i64>,
    /// The id of the node's latest incoming verdict when the snapshot was
    /// taken. A later `plan`/`obligations` verdict is one the node has not
    /// yet been back through planning or design for.
    #[serde(default)]
    pub verdicts_through: i64,
    /// What the node's own tags gave it at the snapshot (`crate::relationships::node_tags`).
    /// `None` in snapshots taken before tags carried obligations (schema
    /// 164): such a node is not judged on its tags until it is snapshotted
    /// again, or `tod-cli tags from-ancestors --apply` records them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<BaselineTag>>,
    /// The product obligations the task had chosen at the snapshot
    /// (`crate::implements`, REQ-PRODUCT-02), judged like its own. `None` in
    /// snapshots taken before the baseline counted them: not judged on them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen: Option<Vec<BaselineObligation>>,
}

/// The product obligations `node_id` has chosen, as a baseline records them.
pub fn chosen_now(conn: &Connection, node_id: Uuid) -> Result<Vec<BaselineObligation>> {
    Ok(crate::implements::chosen_obligations(conn, node_id)?
        .into_iter()
        .map(|o| BaselineObligation { id: o.id, kind: o.kind, body: o.body, acts_in: o.acts_in })
        .collect())
}

/// One of a node's tags at a snapshot: the parts a change to which a node
/// is judged on by comparison. A carried obligation item's own rewording is
/// not here: it reaches the node through the incoming queue, which is
/// evaluated (`crate::incoming`), not compared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineTag {
    pub name: String,
    pub description: String,
    /// Each obligation the tag's own effects carry: its id (an item's uuid,
    /// or a written effect's label) and, for a written one, its text; empty
    /// for an item. Those a held item gives are left out: they come and go
    /// as that item's constraints do, which the incoming queue reports.
    pub obligations: Vec<(String, String)>,
}

/// The node's tags as a baseline records them.
pub fn tags_now(conn: &Connection, node_id: Uuid) -> Result<Vec<BaselineTag>> {
    Ok(crate::relationships::node_tags(conn, node_id, None)?
        .into_iter()
        .map(|tag| BaselineTag {
            name: tag.tag,
            description: tag.description,
            obligations: tag
                .obligations
                .into_iter()
                .filter(|o| !o.held)
                .map(|o| {
                    let text = if o.effect.obligation_ref.is_some() { String::new() } else { o.effect.obligation_text };
                    (o.effect.obligation_id, text)
                })
                .collect(),
        })
        .collect())
}

pub struct BaselineRepo<'a> {
    conn: &'a Connection,
}

impl<'a> BaselineRepo<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    /// Record `node_id`'s obligations and plan as they stand now, replacing
    /// any earlier snapshot.
    pub fn take(&self, node_id: Uuid) -> Result<()> {
        let baseline = Baseline {
            obligations: ObligationRepo::new(self.conn)
                .list_for_node(node_id)?
                .into_iter()
                .map(|o| BaselineObligation {
                    id: o.id,
                    kind: o.kind,
                    body: o.body,
                    acts_in: o.acts_in,
                })
                .collect(),
            plan_steps: PlanStepRepo::new(self.conn)
                .list_for_node(node_id)?
                .into_iter()
                .map(|s| BaselineStep {
                    id: s.id,
                    body: s.body,
                    phase: s.phase,
                })
                .collect(),
            checked_actions: Vec::new(),
            verdicts_through: self.conn.query_row(
                "SELECT COALESCE(MAX(id), 0) FROM incoming_verdicts WHERE node_id = ?1",
                params![uuid_to_blob(node_id)],
                |row| row.get(0),
            )?,
            tags: Some(tags_now(self.conn, node_id)?),
            chosen: Some(chosen_now(self.conn, node_id)?),
        };
        self.write(node_id, &baseline)
    }

    /// Record the node's tags as they stand now in its snapshot, leaving the
    /// rest of it alone. A node with no snapshot has nothing to record in.
    pub fn record_tags(&self, node_id: Uuid) -> Result<()> {
        let Some(mut baseline) = self.get(node_id)? else {
            return Ok(());
        };
        baseline.tags = Some(tags_now(self.conn, node_id)?);
        self.write(node_id, &baseline)
    }

    fn write(&self, node_id: Uuid, baseline: &Baseline) -> Result<()> {
        self.conn.execute(
            "INSERT INTO lifecycle_baselines (node_id, snapshot, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(node_id) DO UPDATE SET snapshot = excluded.snapshot,
                                                created_at = excluded.created_at",
            params![
                uuid_to_blob(node_id),
                serde_json::to_string(baseline)?,
                now_ms()
            ],
        )?;
        Ok(())
    }

    pub fn get(&self, node_id: Uuid) -> Result<Option<Baseline>> {
        let snapshot: Option<String> = self
            .conn
            .query_row(
                "SELECT snapshot FROM lifecycle_baselines WHERE node_id = ?1",
                params![uuid_to_blob(node_id)],
                |row| row.get(0),
            )
            .optional()?;
        snapshot
            .map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }

    /// Note that the node has been checked against `action_ids`. A node
    /// with no snapshot (not yet `ready`) has nothing to note it in.
    pub fn record_checked(&self, node_id: Uuid, action_ids: &[i64]) -> Result<()> {
        let Some(mut baseline) = self.get(node_id)? else {
            return Ok(());
        };
        for id in action_ids {
            if !baseline.checked_actions.contains(id) {
                baseline.checked_actions.push(*id);
            }
        }
        self.write(node_id, &baseline)
    }

    pub fn clear(&self, node_id: Uuid) -> Result<()> {
        self.conn.execute(
            "DELETE FROM lifecycle_baselines WHERE node_id = ?1",
            params![uuid_to_blob(node_id)],
        )?;
        Ok(())
    }
}
