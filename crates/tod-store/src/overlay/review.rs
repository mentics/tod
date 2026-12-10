//! Durable review inputs and decisions for a local project overlay merge.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Conflict, Overlay, PROJECT_ROOT, valid_commit, validate_path};
use crate::fleet::Workdir;
use crate::github::GithubRepo;
use crate::improvement_changes::{self, Mechanism, NewChange};
use crate::lessons::{self, Attribution, NewLesson};
use crate::outline::repos::NodeRepo;
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use crate::patterns;

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS overlay_reviews (
        node_id BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        project TEXT NOT NULL,
        repository TEXT NOT NULL,
        upstream TEXT NOT NULL,
        evidence TEXT NOT NULL,
        choices TEXT NOT NULL DEFAULT '{}',
        applied_commit TEXT,
        created_at INTEGER NOT NULL
    );
    CREATE UNIQUE INDEX IF NOT EXISTS idx_overlay_review_open
        ON overlay_reviews(project, repository) WHERE applied_commit IS NULL;
";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Queue {
    pub node: Uuid,
    pub project: String,
    pub conflicts: Vec<Conflict>,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Review {
    pub node: Uuid,
    pub project: String,
    pub conflicts: Vec<Conflict>,
    pub choices: BTreeMap<String, Choice>,
    pub applied_commit: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Choice {
    pub path: String,
    pub take: Take,
    pub text: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Take {
    Project,
    Overlay,
    Merge,
}

impl std::str::FromStr for Take {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "project" => Ok(Self::Project),
            "overlay" => Ok(Self::Overlay),
            "merge" => Ok(Self::Merge),
            _ => anyhow::bail!("choose project, overlay, or merge"),
        }
    }
}

pub fn pending_for(conn: &Connection, project: &str, repository: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM overlay_reviews WHERE project = ?1 AND repository = ?2 AND applied_commit IS NULL)",
        params![project, repository], |row| row.get(0),
    )?)
}

pub fn merged_pending(conn: &Connection) -> Result<Vec<Uuid>> {
    let mut stmt = conn.prepare(
        "SELECT r.node_id FROM overlay_reviews r JOIN node_lifecycle l ON l.node_id = r.node_id
         WHERE r.applied_commit IS NULL AND l.state IN ('merged','released','learn','done')
         ORDER BY r.created_at",
    )?;
    let rows = stmt.query_map([], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn get(conn: &Connection, node: Uuid) -> Result<Option<Review>> {
    let row = conn.query_row(
        "SELECT project, evidence, choices, applied_commit FROM overlay_reviews WHERE node_id = ?1",
        [uuid_to_blob(node)], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?,
            row.get::<_, String>(2)?, row.get::<_, Option<String>>(3)?)),
    ).optional()?;
    row.map(|(project, evidence, choices, applied_commit)| {
        Ok(Review {
            node,
            project,
            conflicts: serde_json::from_str(&evidence)?,
            choices: serde_json::from_str(&choices)?,
            applied_commit,
        })
    })
    .transpose()
}

pub(crate) fn queue(conn: &Connection, input: &Queue) -> Result<()> {
    let first = input
        .conflicts
        .first()
        .context("an overlay review needs a conflict")?;
    let mut paths = BTreeSet::new();
    for conflict in &input.conflicts {
        validate_path(&conflict.path)?;
        ensure!(
            conflict.repository == first.repository
                && conflict.base_commit == first.base_commit
                && conflict.project_commit == first.project_commit
                && valid_commit(&conflict.base_commit)
                && valid_commit(&conflict.project_commit)
                && paths.insert(&conflict.path),
            "an overlay review needs distinct paths from one upstream revision"
        );
    }
    conn.execute(
        "INSERT INTO overlay_reviews (node_id, project, repository, upstream, evidence, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            uuid_to_blob(input.node),
            input.project,
            first.repository,
            first.project_commit,
            serde_json::to_string(&input.conflicts)?,
            input.at
        ],
    )?;
    Ok(())
}

pub(crate) fn decide(conn: &Connection, node: Uuid, choice: &Choice) -> Result<()> {
    let mut review = get(conn, node)?.context("this is not an overlay reconciliation review")?;
    ensure!(
        review.applied_commit.is_none(),
        "this overlay review already merged"
    );
    let state = NodeRepo::new(conn)
        .get_lifecycle(node)?
        .context("this review has no lifecycle")?;
    ensure!(
        matches!(
            state.as_str(),
            "proposed" | "design" | "planning" | "ready" | "active" | "verifying"
        ),
        "the review decisions are frozen for approval"
    );
    ensure!(
        !choice.reason.trim().is_empty(),
        "record why this version should be used"
    );
    ensure!(
        (choice.take == Take::Merge) == choice.text.is_some(),
        "only a merged version needs explicit text"
    );
    ensure!(
        review
            .conflicts
            .iter()
            .any(|conflict| conflict.path == choice.path),
        "this path was not offered in the review"
    );
    review.choices.insert(choice.path.clone(), choice.clone());
    conn.execute(
        "UPDATE overlay_reviews SET choices = ?2 WHERE node_id = ?1",
        params![uuid_to_blob(node), serde_json::to_string(&review.choices)?],
    )?;
    Ok(())
}

pub fn ready(conn: &Connection, node: Uuid) -> Result<Review> {
    let review = get(conn, node)?.context("no overlay review for this task")?;
    let state = NodeRepo::new(conn)
        .get_lifecycle(node)?
        .context("this review has no lifecycle")?;
    ensure!(
        matches!(
            state.as_str(),
            "review" | "approved" | "merged" | "released" | "learn" | "done"
        ),
        "finish the overlay review before accepting its decisions"
    );
    ensure!(
        review
            .conflicts
            .iter()
            .all(|conflict| review.choices.contains_key(&conflict.path)),
        "this review needs a decision for every offered path"
    );
    Ok(review)
}

pub fn apply_approved(root: &Path, review: &Review) -> Result<String> {
    if let Some(commit) = &review.applied_commit {
        return Ok(commit.clone());
    }
    let (owner, repo) = review
        .project
        .split_once('/')
        .context("invalid overlay review project")?;
    let overlay = Overlay::open(
        root,
        &GithubRepo {
            owner: owner.into(),
            repo: repo.into(),
        },
    )?
    .context("the reviewed overlay is no longer available")?;
    let marker = format!("tod-overlay-review {}", review.node);
    let existing = overlay.git(&[
        "log",
        "-1",
        "--format=%H",
        "--fixed-strings",
        "--grep",
        &marker,
    ])?;
    if !existing.is_empty() {
        ensure!(
            valid_commit(&existing),
            "the saved overlay merge has an invalid commit"
        );
        return Ok(existing);
    }

    let first = review
        .conflicts
        .first()
        .context("overlay review is missing its evidence")?;
    let head = overlay.head()?;
    let mut manifest = overlay.manifest()?;
    let settings = manifest
        .repositories
        .get_mut(&first.repository)
        .context("reviewed overlay repository is gone")?;
    ensure!(
        settings.reconciled_commit.as_deref() == Some(&first.base_commit),
        "the overlay reconciled base changed during review"
    );
    let checkout = Workdir::host(overlay.path());
    let mut changes = BTreeMap::new();
    for conflict in &review.conflicts {
        let choice = review
            .choices
            .get(&conflict.path)
            .context("missing review decision")?;
        let rel = if conflict.repository == PROJECT_ROOT {
            conflict.path.as_str()
        } else {
            conflict
                .path
                .strip_prefix(&conflict.repository)
                .and_then(|path| path.strip_prefix('/'))
                .context("review evidence belongs to a different repository")?
        };
        validate_path(rel)?;
        ensure!(
            settings.includes(rel),
            "the reviewed path is outside the overlay globs"
        );
        let tracked = checkout.git_output(&[
            "--literal-pathspecs",
            "ls-tree",
            "--name-only",
            &head,
            "--",
            &conflict.path,
        ])?;
        ensure!(
            tracked.status.success(),
            "list reviewed path in overlay: {}",
            String::from_utf8_lossy(&tracked.stderr)
        );
        let current = if tracked.stdout.is_empty()
            || settings.removed_paths.iter().any(|path| path == rel)
        {
            None
        } else {
            let blob =
                checkout.git_output(&["cat-file", "blob", &format!("{head}:{}", conflict.path)])?;
            ensure!(
                blob.status.success(),
                "read reviewed path in overlay: {}",
                String::from_utf8_lossy(&blob.stderr)
            );
            Some(String::from_utf8(blob.stdout)?)
        };
        ensure!(
            current == conflict.overlay,
            "the overlay changed {} during review",
            conflict.path
        );
        let next = match choice.take {
            Take::Project => &conflict.project,
            Take::Overlay => &conflict.overlay,
            Take::Merge => &choice.text,
        };
        if next != &current {
            changes.insert(
                conflict.path.clone(),
                next.as_ref().map(|value| value.as_bytes().to_vec()),
            );
        }
        if next.is_none() {
            if !settings.removed_paths.iter().any(|path| path == rel) {
                settings.removed_paths.push(rel.into());
            }
        } else {
            settings.removed_paths.retain(|path| path != rel);
        }
    }
    settings.reconciled_commit = Some(first.project_commit.clone());
    overlay.commit_follow(
        &head,
        &manifest,
        &changes,
        &format!("Reconcile reviewed project guidance\n\n{marker}"),
    )
}

pub(crate) fn complete(conn: &Connection, node: Uuid, commit: &str) -> Result<()> {
    let review = ready(conn, node)?;
    ensure!(
        valid_commit(commit),
        "an overlay merge needs its full Git commit"
    );
    if let Some(existing) = &review.applied_commit {
        ensure!(
            existing == commit,
            "this review already merged another commit"
        );
        return Ok(());
    }
    for conflict in &review.conflicts {
        let choice = &review.choices[&conflict.path];
        let target = format!("project {}/{}", review.project, conflict.path);
        let title = format!("The project changed {}", conflict.path);
        let draft = NewLesson {
            node_id: node,
            source: lessons::SOURCE_OVERLAY.into(),
            category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
            target: target.clone(),
            summary: title.clone(),
            attribution: Attribution {
                cause: Some("upstream_guidance".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let key = format!("overlay:{node}:{}", conflict.path);
        let lesson = lessons::record_once(conn, &draft, &key)?
            .or(lessons::by_event(conn, &key)?)
            .context("overlay evidence was not recorded")?;
        let pattern = patterns::create(conn, &target, "upstream_guidance", &title)?;
        patterns::attach(conn, lesson.id, pattern)?;
        improvement_changes::record(
            conn,
            &NewChange {
                run: node,
                pattern,
                target,
                evidence: vec![lesson.id],
                mechanism: Mechanism::Consolidation,
                stronger_ruled_out: choice.reason.clone(),
                expects: format!(
                    "Reconcile the overlay with project revision {}",
                    conflict.project_commit
                ),
                contradicts: None,
                reconciled: None,
                commit: commit.into(),
            },
        )?;
        conn.execute(
            "UPDATE improvement_lessons SET status = ?2, applied_ref = ?3, updated_at = ?4 WHERE id = ?1",
            params![
                uuid_to_blob(lesson.id),
                if choice.take == Take::Overlay {
                    lessons::STATUS_DECLINED
                } else {
                    lessons::STATUS_APPLIED
                },
                commit,
                crate::outline::now_ms(),
            ],
        )?;
        conn.execute(
            "UPDATE improvement_patterns SET status = 'resolved' WHERE id = ?1",
            [uuid_to_blob(pattern)],
        )?;
    }
    conn.execute(
        "UPDATE overlay_reviews SET applied_commit = ?2 WHERE node_id = ?1",
        params![uuid_to_blob(node), commit],
    )?;
    let nodes = NodeRepo::new(conn);
    if matches!(
        nodes.get_lifecycle(node)?.as_deref(),
        Some("review" | "approved")
    ) {
        nodes.set_lifecycle_by(
            node,
            "merged",
            true,
            Some("Approved the local project overlay merge"),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepting_a_review_advances_the_base_and_records_the_local_commit_once() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-overlay-accept");
        let project = GithubRepo {
            owner: "acme".into(),
            repo: "fixture".into(),
        };
        let overlay = Overlay::create(&root, &project)?;
        let mut manifest = overlay.manifest()?;
        let base = "a".repeat(40);
        let next = "b".repeat(40);
        manifest
            .repositories
            .get_mut(PROJECT_ROOT)
            .unwrap()
            .reconciled_commit = Some(base.clone());
        overlay.write_manifest(&manifest)?;
        std::fs::write(overlay.path().join("CLAUDE.md"), "Overlay version")?;
        overlay.commit("Fixture guidance")?;
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        let node = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(node, "review", "Review")?;
        NodeRepo::new(&conn).enable_capabilities(node, &[crate::outline::Capability::Lifecycle])?;
        queue(
            &conn,
            &Queue {
                node,
                project: project.to_string(),
                at: 1,
                conflicts: vec![Conflict {
                    repository: PROJECT_ROOT.into(),
                    path: "CLAUDE.md".into(),
                    base_commit: base,
                    project_commit: next.clone(),
                    base: Some("Old project".into()),
                    project: Some("Updated project".into()),
                    overlay: Some("Overlay version".into()),
                }],
            },
        )?;
        let choice = Choice {
            path: "CLAUDE.md".into(),
            take: Take::Project,
            text: None,
            reason: "Retire the compatibility fork".into(),
        };
        decide(&conn, node, &choice)?;
        assert!(ready(&conn, node).is_err());
        NodeRepo::new(&conn).set_lifecycle(node, "review")?;
        assert!(decide(&conn, node, &choice).is_err());
        let review = ready(&conn, node)?;
        let merged = apply_approved(&root, &review)?;
        assert_eq!(apply_approved(&root, &review)?, merged);
        complete(&conn, node, &merged)?;
        complete(&conn, node, &merged)?;
        assert!(!pending_for(&conn, "acme/fixture", PROJECT_ROOT)?);
        assert_eq!(
            std::fs::read_to_string(overlay.path().join("CLAUDE.md"))?,
            "Updated project"
        );
        assert_eq!(
            overlay.manifest()?.repositories[PROJECT_ROOT].reconciled_commit,
            Some(next)
        );
        assert_eq!(
            NodeRepo::new(&conn).get_lifecycle(node)?.as_deref(),
            Some("merged")
        );
        let ledger = improvement_changes::for_run(&conn, node)?;
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0].draft.commit, merged);
        assert_eq!(
            ledger[0].draft.stronger_ruled_out,
            "Retire the compatibility fork"
        );
        Ok(())
    }
}
