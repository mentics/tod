//! Proven overlay changes and their project proposal records.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::{
    improvement_changes::{self, Change},
    outline::uuid_blob::blob_to_uuid_sql,
    watch,
};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS overlay_proposals (
        id BLOB PRIMARY KEY NOT NULL REFERENCES node_suggestions(id) ON DELETE CASCADE,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        project TEXT NOT NULL,
        changes TEXT NOT NULL,
        payload TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        accepted_node BLOB REFERENCES nodes(id) ON DELETE SET NULL
    );
    CREATE INDEX IF NOT EXISTS idx_overlay_proposals_project ON overlay_proposals(project, created_at);
";

#[derive(Debug, Clone)]
pub struct Candidate {
    pub project: String,
    pub path: String,
    pub change: Change,
    pub watch: watch::Record,
}

pub fn parse_target(target: &str) -> Option<(String, String)> {
    let mut parts = target.strip_prefix("project ")?.splitn(3, '/');
    let (owner, repository, path) = (parts.next()?, parts.next()?, parts.next()?);
    let project = format!("{owner}/{repository}");
    (crate::improvement_cases::safe_path(&project) && crate::improvement_cases::safe_path(path))
        .then(|| (project.to_ascii_lowercase(), path.to_owned()))
}

pub fn due(
    conn: &Connection,
    now: i64,
    interval: i64,
    minimum_effect_percent: u32,
) -> Result<BTreeMap<String, Vec<Candidate>>> {
    let mut statement = conn.prepare(
        "SELECT id FROM improvement_changes c WHERE verdict = 'confirmed' AND target LIKE 'project %'
         AND watch IS NOT NULL AND NOT EXISTS (
             SELECT 1 FROM overlay_proposals p, json_each(p.changes) change
             WHERE replace(change.value, '-', '') = lower(hex(c.id))
         ) ORDER BY created_at, id",
    )?;
    let ids = statement
        .query_map([], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut projects = BTreeMap::<String, Vec<Candidate>>::new();
    for id in ids {
        let change = improvement_changes::get(conn, id)?.context("overlay change disappeared")?;
        let (project, path) =
            parse_target(&change.draft.target).context("invalid upstream proposal target")?;
        let recent: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM overlay_proposals WHERE project = ?1 AND created_at > ?2)",
            params![project, now.saturating_sub(interval)],
            |row| row.get(0),
        )?;
        if recent {
            continue;
        }
        let watch = watch::record_for_change(conn, id)?
            .context("confirmed overlay change is missing measured evidence")?;
        if watch.overall() == Some(watch::Verdict::Confirmed)
            && effect(&change, &watch, minimum_effect_percent)
        {
            projects
                .entry(project.clone())
                .or_default()
                .push(Candidate {
                    project,
                    path,
                    change,
                    watch,
                });
        }
    }
    Ok(projects)
}

fn effect(change: &Change, record: &watch::Record, percent: u32) -> bool {
    let tokens = change.draft.expects.starts_with("opening_tokens_down: ");
    record
        .platforms
        .values()
        .filter(|item| item.verdict == watch::Verdict::Confirmed)
        .any(|item| {
            let (before, after) = if tokens {
                (item.before.mean_tokens(), item.after.mean_tokens())
            } else {
                (item.before.rate(), item.after.rate())
            };
            before > 0.0 && (before - after) / before >= f64::from(percent) / 100.0
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outline::repos::NodeRepo;
    use crate::watch::{Cohort, Observation, Verdict};
    use std::collections::BTreeSet;

    #[test]
    fn only_measured_overlay_improvements_above_the_threshold_are_due() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-upstream-selection");
        let db = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        let node = Uuid::new_v4();
        NodeRepo::new(&db).create_with_id(node, "overlay", "Overlay")?;
        let target = "project acme/tool/AGENT-DOCS.md";
        let pattern = crate::patterns::create(&db, target, "unclear", "Clarify defaults")?;
        let id = improvement_changes::record(
            &db,
            &improvement_changes::NewChange {
                run: node,
                pattern,
                target: target.into(),
                evidence: vec![Uuid::new_v4()],
                mechanism: improvement_changes::Mechanism::Rule,
                stronger_ruled_out: "Use the project docs".into(),
                expects: "Reduce the pattern rate".into(),
                contradicts: None,
                reconciled: None,
                commit: "abc".into(),
            },
        )?;
        assert!(due(&db, 100, 30, 30)?.is_empty());
        let before = Cohort {
            nodes: 10,
            cases: 5,
            opening_tokens: 100,
            through: 10,
            first_version: "base".into(),
            versions: BTreeSet::from(["base".into()]),
        };
        let after = Cohort {
            cases: 3,
            through: 20,
            first_version: "changed".into(),
            ..before.clone()
        };
        watch::record(
            &db,
            id,
            11,
            BTreeSet::from(["claude".into()]),
            vec![Observation {
                platform: "claude".into(),
                phase: "review".into(),
                verdict: Verdict::Confirmed,
                before,
                after,
            }],
        )?;
        assert!(due(&db, 100, 30, 50)?.is_empty());
        let offered = due(&db, 100, 30, 30)?;
        assert_eq!(offered["acme/tool"][0].change.id, id);
        assert_eq!(offered["acme/tool"][0].path, "AGENT-DOCS.md");
        Ok(())
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Proposal {
    pub project: String,
    pub node: Uuid,
    pub changes: Vec<Uuid>,
    pub title: String,
    pub body: String,
    pub at: i64,
}

pub fn get(conn: &Connection, id: Uuid) -> Result<Option<(Proposal, Option<Uuid>)>> {
    use crate::outline::uuid_blob::uuid_to_blob;
    use rusqlite::OptionalExtension;
    let saved = conn
        .query_row(
            "SELECT payload, accepted_node FROM overlay_proposals WHERE id = ?1",
            [uuid_to_blob(id)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<Vec<u8>>>(1)?
                        .as_deref()
                        .map(blob_to_uuid_sql)
                        .transpose()?,
                ))
            },
        )
        .optional()?;
    saved
        .map(|(payload, node)| Ok((serde_json::from_str(&payload)?, node)))
        .transpose()
}

pub(crate) fn file(conn: &Connection, proposal: &Proposal, interval: i64) -> Result<Option<Uuid>> {
    use crate::outline::uuid_blob::uuid_to_blob;
    let busy: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM overlay_proposals p JOIN node_suggestions s ON s.id = p.id
            WHERE p.project = ?1 AND (p.created_at > ?2 OR s.status = 'open'))",
        params![proposal.project, proposal.at.saturating_sub(interval)],
        |row| row.get(0),
    )?;
    if busy {
        return Ok(None);
    }
    anyhow::ensure!(
        !proposal.changes.is_empty(),
        "an overlay proposal needs confirmed changes"
    );
    for id in &proposal.changes {
        let change =
            improvement_changes::get(conn, *id)?.context("the proposed change disappeared")?;
        anyhow::ensure!(
            change.verdict.as_deref() == Some("confirmed")
                && parse_target(&change.draft.target)
                    .is_some_and(|(project, _)| project == proposal.project),
            "the change {id} is no longer confirmed for {}",
            proposal.project
        );
    }
    let mut suggestion = crate::suggestions::NewSuggestion::follow_up_ticket(
        proposal.node,
        &proposal.title,
        &proposal.body,
        crate::suggestions::FILED_BY_APP,
    );
    suggestion.duplicates_note =
        "Accepting creates a local lifecycle task for the project's agent docs.".into();
    let filed = crate::suggestions::file(conn, &suggestion)?;
    conn.execute(
        "INSERT INTO overlay_proposals (id, node_id, project, changes, payload, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(id) DO NOTHING",
        params![
            uuid_to_blob(filed.id),
            uuid_to_blob(proposal.node),
            proposal.project,
            serde_json::to_string(&proposal.changes)?,
            serde_json::to_string(proposal)?,
            proposal.at
        ],
    )?;
    Ok(Some(filed.id))
}

pub(crate) fn accept(
    conn: &Connection,
    media_root: &std::path::Path,
    id: Uuid,
    source: &std::path::Path,
) -> Result<Uuid> {
    use crate::{
        fleet::repos::{
            files_place::{FilesPlace, FilesPlaceRepo},
            node_files::{AgentDocs, NodeFilesRepo},
        },
        interview::{self, ACTOR_USER, InterviewCommand},
        outline::{
            Capability, CreatePosition, EXTRA_CONTENT_DETAILS, OutlineMutation,
            repos::{NodeRepo, OutlineRepo},
            uuid_blob::uuid_to_blob,
        },
        suggestions,
    };
    let (proposal, accepted) = get(conn, id)?.context("no such overlay proposal")?;
    if let Some(accepted) = accepted {
        return Ok(accepted);
    }
    let suggestion = suggestions::get(conn, id)?.context("the overlay suggestion disappeared")?;
    anyhow::ensure!(
        suggestion.is_open(),
        "the suggestion has already been resolved"
    );
    let parent = OutlineRepo::new(conn)
        .get_entry(proposal.node)?
        .context("the proposal node has no outline position")?;
    let node = Uuid::new_v4();
    let source = source
        .to_str()
        .context("the project checkout path is not UTF-8")?;
    let mut place = FilesPlace {
        id: Uuid::new_v4().to_string(),
        name: format!("{} project guidance", proposal.project),
        repo: Some(source.into()),
        use_worktree: true,
        dev_container: None,
    };
    let places = FilesPlaceRepo::new(conn);
    if let Some(existing) = places
        .list()?
        .into_iter()
        .find(|saved| saved.recipe_key() == place.recipe_key())
    {
        place = existing;
    } else {
        place = places.save(&place)?;
    }
    for mutation in [
        OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id: parent.list_id,
            parent_id: Some(proposal.node),
            anchor_id: None,
            position: CreatePosition::Child,
            title: proposal.title.clone(),
        },
        OutlineMutation::EnableCapabilities {
            node_id: node,
            capabilities: vec![Capability::Spec, Capability::Files, Capability::Lifecycle],
        },
        OutlineMutation::SetExtraContent {
            node_id: node,
            content_type: EXTRA_CONTENT_DETAILS.into(),
            body: proposal.body,
        },
    ] {
        interview::execute(
            conn,
            media_root,
            ACTOR_USER,
            &InterviewCommand::Outline { mutation },
        )?;
    }
    let branch = format!("tod/overlay-proposal/{}", &id.simple().to_string()[..12]);
    NodeRepo::new(conn).set_fields(node, None, Some(&branch), None, None, &[])?;
    let files = NodeFilesRepo::new(conn);
    files.set_place(&node.to_string(), Some(&place.id))?;
    files.set_agent_docs(&node.to_string(), AgentDocs::Project)?;
    suggestions::resolve(
        conn,
        id,
        suggestions::STATUS_ACCEPTED,
        &node.to_string(),
        "",
        ACTOR_USER,
    )?;
    conn.execute(
        "UPDATE overlay_proposals SET accepted_node = ?2 WHERE id = ?1",
        params![uuid_to_blob(id), uuid_to_blob(node)],
    )?;
    Ok(node)
}

#[cfg(test)]
mod acceptance_tests {
    use super::*;
    use crate::{
        interview::{self, ACTOR_USER, InterviewCommand},
        outline::{CreatePosition, OutlineMutation, repos::list::ListRepo},
    };

    #[test]
    fn upstream_suggestion_creates_one_local_project_task_only_after_acceptance() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-upstream-accept");
        let db = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        let outline = |mutation| {
            interview::execute(
                &db,
                &root,
                ACTOR_USER,
                &InterviewCommand::Outline { mutation },
            )
        };
        outline(OutlineMutation::CreateList {
            slug: "work".into(),
            title: "Work".into(),
        })?;
        let list = ListRepo::new(&db).get_by_slug("work")?.unwrap();
        let node = Uuid::new_v4();
        outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id: list.id,
            parent_id: None,
            anchor_id: None,
            position: CreatePosition::Child,
            title: "Overlay review".into(),
        })?;
        let target = "project acme/tool/AGENTS.md";
        let pattern = crate::patterns::create(&db, target, "stale", "Guidance stale")?;
        let change = improvement_changes::record(
            &db,
            &improvement_changes::NewChange {
                run: node,
                pattern,
                target: target.into(),
                evidence: vec![Uuid::new_v4()],
                mechanism: improvement_changes::Mechanism::Rule,
                stronger_ruled_out: "Use a scoped rule".into(),
                expects: "Fewer stale cases".into(),
                contradicts: None,
                reconciled: None,
                commit: "fixture".into(),
            },
        )?;
        db.execute(
            "UPDATE improvement_changes SET verdict = 'confirmed' WHERE id = ?1",
            [crate::outline::uuid_to_blob(change)],
        )?;
        let proposal = Proposal {
            project: "acme/tool".into(),
            node,
            changes: vec![change],
            title: "Improve project docs".into(),
            body: "--- a/AGENTS.md\n+++ b/AGENTS.md".into(),
            at: 100,
        };
        let id = file(&db, &proposal, 30)?.unwrap();
        assert!(file(&db, &proposal, 30)?.is_none());
        assert!(get(&db, id)?.unwrap().1.is_none());
        let child = accept(&db, &root, id, &root)?;
        assert_eq!(accept(&db, &root, id, &root)?, child);
        let files = crate::fleet::repos::node_files::NodeFilesRepo::new(&db)
            .get(&child.to_string())?
            .unwrap();
        assert_eq!(
            files.agent_docs,
            crate::fleet::repos::node_files::AgentDocs::Project
        );
        assert!(crate::github::NodePrRepo::new(&db).links(child)?.is_empty());
        Ok(())
    }
}
