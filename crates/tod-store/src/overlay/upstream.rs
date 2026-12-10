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
