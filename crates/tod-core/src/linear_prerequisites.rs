//! Refresh explicit Linear blocker relations for TOD work nodes.

use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::Path;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tod_store::credentials::CredentialStore;
use tod_store::fleet::FleetStore;
use tod_store::interview::InterviewCommand;
use tod_store::outline::{repos::NodeRepo, uuid_blob::blob_to_uuid_sql};
use uuid::Uuid;

const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);

pub struct Source {
    ticket: String,
    pub issue: String,
    key: String,
}

/// Only linked Linear work with a credential configured for its environment.
pub fn source(conn: &Connection, root: &Path, node: Uuid) -> Result<Option<Source>> {
    let Some(ticket) = NodeRepo::new(conn).get_ticket_id(node)? else {
        return Ok(None);
    };
    let Some(issue) = crate::linear_import::parse_ticket_reference(&ticket) else {
        return Ok(None);
    };
    let environment = tod_store::environment::resolve(conn, node)?;
    let credentials = CredentialStore::from_data_root(root);
    let Some(key) = tod_store::environment::linear_api_key(&environment, &credentials) else {
        return Ok(None);
    };
    Ok(Some(Source { ticket, issue, key }))
}

impl Source {
    pub fn refresh(self, node: Uuid) -> Result<InterviewCommand> {
        let prerequisites = tod_store::linear::fetch_prerequisites(&self.key, &self.issue)?;
        Ok(InterviewCommand::SyncLinearPrerequisites {
            node_id: node,
            ticket: self.ticket,
            issue: self.issue,
            prerequisites,
        })
    }
}

/// Used by the background worker and before sending a PR to human review.
pub fn refresh_node(fleet: &FleetStore, node: Uuid) -> Result<Vec<String>> {
    let root = fleet.paths().root();
    let Some(source) = fleet.read(|conn| source(conn, root, node))? else {
        return Ok(Vec::new());
    };
    let command = source.refresh(node)?;
    let result = fleet.interview(tod_store::node_blocks::LINEAR_SYNC, command)?;
    Ok(serde_json::from_value(result["recorded"].clone())?)
}

fn candidates(conn: &Connection) -> Result<Vec<Uuid>> {
    if tod_store::sync::slice::slice_info(conn)?.is_some() {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT l.node_id FROM node_lifecycle l
         JOIN nodes n ON n.id = l.node_id
         JOIN node_fields f ON f.node_id = l.node_id
         WHERE n.managed = 0 AND f.ticket IS NOT NULL
           AND l.state IN ('proposed','design','planning','ready','active','verifying',
                           'review','pr','pr_draft','pr_review','approved')
         ORDER BY CASE WHEN l.state IN ('pr_draft','pr_review','approved') THEN 0 ELSE 1 END,
                  l.updated_at DESC",
    )?;
    let rows = stmt.query_map([], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn refresh_pass(fleet: &FleetStore) -> Result<()> {
    let nodes = fleet
        .read(candidates)
        .context("finding Linear-linked work nodes")?;
    for node in nodes {
        if let Err(error) = refresh_node(fleet, node) {
            tracing::warn!(%node, "could not refresh Linear blockers: {error:#}");
        }
    }
    Ok(())
}

/// Runs once after startup and periodically thereafter. A slow RPC never
/// blocks the runner tick or overlaps the next background pass.
#[derive(Default)]
pub struct Poll {
    next: Option<Instant>,
    worker: Option<JoinHandle<()>>,
}

impl Poll {
    pub fn tick(&mut self, fleet: Arc<FleetStore>) {
        let now = Instant::now();
        if self.next.is_some_and(|next| now < next)
            || self
                .worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished())
        {
            return;
        }
        if self
            .worker
            .take()
            .is_some_and(|worker| worker.join().is_err())
        {
            tracing::error!("Linear blocker refresh worker panicked");
        }
        self.next = Some(now + REFRESH_INTERVAL);
        match thread::Builder::new()
            .name("tod-linear-prerequisites".into())
            .spawn(move || {
                if let Err(error) = refresh_pass(&fleet) {
                    tracing::error!("Linear blocker refresh failed: {error:#}");
                }
            }) {
            Ok(worker) => self.worker = Some(worker),
            Err(error) => tracing::error!("could not start Linear blocker refresh: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autopilot::Outcome;
    use tod_store::fleet::repos::task::TaskRepo;
    use tod_store::node_blocks::{LINEAR_SYNC, LinearPrerequisite};

    #[test]
    fn an_existing_draft_is_selected_and_an_untracked_linear_blocker_holds_it() {
        let fx = crate::interview::test_support::fixture();
        let conn = tod_store::fleet::schema::open_writer_connection(fx.fleet.paths().db()).unwrap();
        TaskRepo::new(&conn)
            .update_ticket(&fx.node.to_string(), Some("ENG-2"))
            .unwrap();
        NodeRepo::new(&conn)
            .set_lifecycle(fx.node, "pr_draft")
            .unwrap();
        assert!(candidates(&conn).unwrap().contains(&fx.node));

        fx.fleet
            .interview(
                LINEAR_SYNC,
                InterviewCommand::SyncLinearPrerequisites {
                    node_id: fx.node,
                    ticket: "ENG-2".into(),
                    issue: "ENG-2".into(),
                    prerequisites: vec![LinearPrerequisite {
                        id: Uuid::new_v4(),
                        identifier: "ENG-1".into(),
                    }],
                },
            )
            .unwrap();
        let outcome = crate::node_block::guard(&fx.fleet, fx.node).unwrap();
        assert!(matches!(outcome, Some(Outcome::Waiting { what, .. }) if what.contains("ENG-1")));

        fx.fleet
            .interview(
                LINEAR_SYNC,
                InterviewCommand::SyncLinearPrerequisites {
                    node_id: fx.node,
                    ticket: "ENG-2".into(),
                    issue: "ENG-2".into(),
                    prerequisites: vec![],
                },
            )
            .unwrap();
        assert!(
            crate::node_block::guard(&fx.fleet, fx.node)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            NodeRepo::new(&conn)
                .get_lifecycle(fx.node)
                .unwrap()
                .as_deref(),
            Some("pr_draft")
        );
    }
}
