//! Periodic upstream reconciliation for projects with a seeded overlay.

use std::collections::BTreeMap;

use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::outline::{Capability, CreatePosition, EXTRA_CONTENT_DETAILS, OutlineMutation};
use tod_store::patterns::Selection;
use tod_store::settings::ProcessReviewSettings;
use uuid::Uuid;

use anyhow::{Context, Result, bail, ensure};
use tod_store::overlay;

pub fn pass(fleet: &FleetStore, now: i64) -> Result<()> {
    let root = fleet.paths().root();
    let overlays = overlay::listed_overlays(root)?;
    let mut errors = Vec::new();
    for node in fleet.read(overlay::review::merged_pending)? {
        let result = (|| -> Result<()> {
            let review = fleet.read(|conn| overlay::review::ready(conn, node))?;
            let commit = overlay::review::apply_approved(root, &review)?;
            fleet.interview(
                ACTOR_USER,
                InterviewCommand::CompleteOverlayReview { node, commit },
            )?;
            Ok(())
        })();
        if let Err(error) = result {
            errors.push(format!("finalizing overlay review {node}: {error:#}"));
        }
    }
    if overlays.is_empty() && errors.is_empty() {
        return Ok(());
    }
    let paths = tod_store::TodPaths::at(root);
    let settings = tod_store::TodSettings::load(&paths)?.process_review;
    let interval = i64::from(settings.overlay.follow_every_hours) * 3_600_000;
    for project in overlays {
        match project.last_followed().and_then(|last| {
            if last.is_some_and(|last| now.saturating_sub(last) < interval) {
                return Ok(None);
            }
            project.follow(now).map(Some)
        }) {
            Ok(Some(result)) => {
                for note in result.notes {
                    tracing::warn!(project = project.project(), "{note}");
                }
                if let Some(commit) = result.commit {
                    tracing::info!(project = project.project(), %commit, paths = result.changed.len(),
                        "reconciled upstream project guidance");
                }
                if let Err(error) =
                    queue_reviews(fleet, &settings, project.project(), result.conflicts, now)
                {
                    errors.push(format!("{}: {error:#}", project.project()));
                }
            }
            Ok(None) => {}
            Err(error) => errors.push(format!("{}: {error:#}", project.project())),
        }
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("\n"));
    }
    Ok(())
}

fn queue_reviews(
    fleet: &FleetStore,
    settings: &ProcessReviewSettings,
    project: &str,
    conflicts: Vec<overlay::Conflict>,
    at: i64,
) -> Result<Vec<Uuid>> {
    if conflicts.is_empty() {
        return Ok(Vec::new());
    }
    let raw = settings
        .project_parent
        .as_deref()
        .or(settings.parent.as_deref())
        .context("set a process-review parent to review incoming project guidance")?;
    let (parent, list_id) = fleet.read(|conn| {
        let parent = crate::process_review::resolve_parent(conn, raw)?;
        let list = tod_store::outline::repos::OutlineRepo::new(conn)
            .get_entry(parent)?
            .context("the overlay review parent has no outline entry")?;
        Ok((parent, list.list_id))
    })?;
    ensure!(
        crate::runner_place::RunnerPlace::of(fleet, parent)?
            == crate::runner_place::RunnerPlace::Local,
        "the overlay review parent must run locally"
    );
    let mut grouped = BTreeMap::<String, Vec<overlay::Conflict>>::new();
    for conflict in conflicts {
        grouped
            .entry(conflict.repository.clone())
            .or_default()
            .push(conflict);
    }
    let mut made = Vec::new();
    for (repository, conflicts) in grouped {
        if fleet.read(|conn| overlay::review::pending_for(conn, project, &repository))? {
            continue;
        }
        let node = Uuid::new_v4();
        let body = conflicts
            .iter()
            .map(|conflict| format!("The project changed `{}`.", conflict.path))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        let mutations = [
            OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: Some(parent),
                anchor_id: None,
                position: CreatePosition::Child,
                title: format!("Review incoming guidance for {project}"),
            },
            OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::Spec, Capability::Lifecycle],
            },
            OutlineMutation::SetExtraContent {
                node_id: node,
                content_type: EXTRA_CONTENT_DETAILS.into(),
                body,
            },
        ];
        let mut commands = mutations
            .into_iter()
            .map(|mutation| InterviewCommand::Outline { mutation })
            .collect::<Vec<_>>();
        commands.push(InterviewCommand::RecordPatternReview {
            node,
            selection: Selection::default(),
            at,
        });
        commands.push(InterviewCommand::QueueOverlayReview {
            review: overlay::review::Queue {
                node,
                project: project.into(),
                conflicts,
                at,
            },
        });
        fleet.interview(ACTOR_USER, InterviewCommand::Batch { commands })?;
        tracing::info!(%node, %project, "queued an upstream project guidance review");
        made.push(node);
    }
    Ok(made)
}

pub(crate) fn render(review: &overlay::review::Review) -> String {
    use std::fmt::Write as _;
    let mut out = format!(
        "## Incoming project guidance for {}

Review the three saved versions of each path. Record each decision with `tod-cli improve overlay decide <PATH> --take project|overlay|merge --reason <TEXT>`. Use `--text <BODY>` for a merged version. The operator approves the local merge after reviewing your decisions.
",
        review.project
    );
    for conflict in &review.conflicts {
        let _ = writeln!(
            out,
            "
### The project changed {}
",
            conflict.path
        );
        for (label, text) in [
            ("Previously reconciled", &conflict.base),
            ("Project", &conflict.project),
            ("Overlay", &conflict.overlay),
        ] {
            let _ = writeln!(
                out,
                "#### {label}

{}",
                text.as_deref().unwrap_or("(file absent)")
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diverged_project_guidance_opens_one_process_review_with_three_versions() -> Result<()> {
        let fx = crate::interview::test_support::fixture();
        let settings = ProcessReviewSettings {
            parent: Some(fx.node.to_string()),
            ..Default::default()
        };
        let conflict = overlay::Conflict {
            repository: overlay::PROJECT_ROOT.into(),
            path: "CLAUDE.md".into(),
            base_commit: "a".repeat(40),
            project_commit: "b".repeat(40),
            base: Some("Before reconciliation".into()),
            project: Some("Current project guidance".into()),
            overlay: Some("Overlay guidance".into()),
        };
        let first = queue_reviews(
            &fx.fleet,
            &settings,
            "acme/project",
            vec![conflict.clone()],
            1,
        )?;
        assert_eq!(first.len(), 1);
        assert!(queue_reviews(&fx.fleet, &settings, "acme/project", vec![conflict], 2)?.is_empty());
        let node = first[0];
        assert!(
            fx.fleet
                .read(|conn| crate::process_review::owed(conn, node))?
        );
        let opening = fx
            .fleet
            .read(|conn| crate::process_review::render_context(conn, node))?;
        for text in [
            "The project changed CLAUDE.md",
            "Before reconciliation",
            "Current project guidance",
            "Overlay guidance",
        ] {
            assert!(opening.contains(text), "missing {text}");
        }
        Ok(())
    }
    #[test]
    fn a_project_docs_worktree_change_reaches_the_overlay_only_after_it_merges() -> Result<()> {
        use tod_store::fleet::{AgentDocs, Workdir};
        use tod_store::github::GithubRepo;
        let fx = crate::interview::test_support::fixture();
        let upstream_path = fx.root.join("project");
        let checkout_path = fx.root.join("source");
        std::fs::create_dir(&upstream_path)?;
        let upstream = Workdir::host(&upstream_path);
        let commit = |repo: &Workdir, message| -> Result<String> {
            repo.git(&["add", "-A"])?;
            repo.git(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                message,
            ])?;
            repo.git(&["rev-parse", "HEAD"])
        };
        upstream.git(&["init", "--initial-branch=main"])?;
        std::fs::write(upstream_path.join("CLAUDE.md"), "Original")?;
        let base = commit(&upstream, "Fixture guidance")?;
        upstream.git(&["clone", ".", checkout_path.to_str().unwrap()])?;
        let overlay = overlay::Overlay::create(
            &fx.root,
            &GithubRepo {
                owner: "acme".into(),
                repo: "fixture".into(),
            },
        )?;
        let mut manifest = overlay.manifest()?;
        manifest
            .repositories
            .get_mut(overlay::PROJECT_ROOT)
            .unwrap()
            .reconciled_commit = Some(base);
        overlay.write_manifest(&manifest)?;
        std::fs::write(overlay.path().join("CLAUDE.md"), "Original")?;
        overlay.commit("Seeded project guidance")?;
        Workdir::host(overlay.path()).git(&[
            "config",
            "--local",
            "tod.overlayCheckout",
            checkout_path.to_str().unwrap(),
        ])?;
        let settings = tod_store::TodSettings {
            process_review: ProcessReviewSettings {
                parent: Some(fx.node.to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        settings.save(&tod_store::TodPaths::at(&fx.root))?;
        let day = 24 * 3_600_000;
        upstream.git(&["checkout", "-b", "task/project-docs"])?;
        assert_eq!(
            overlay::ensure_mode(&fx.root, &upstream, AgentDocs::Project)?,
            None
        );
        std::fs::write(upstream_path.join("CLAUDE.md"), "Task's project docs")?;
        let published = commit(&upstream, "Change the project's guidance")?;
        pass(&fx.fleet, 100)?;
        assert_eq!(
            std::fs::read_to_string(overlay.path().join("CLAUDE.md"))?,
            "Original"
        );

        upstream.git(&["checkout", "main"])?;
        upstream.git(&["merge", "--ff-only", "task/project-docs"])?;
        pass(&fx.fleet, day + 100)?;
        assert_eq!(
            std::fs::read_to_string(overlay.path().join("CLAUDE.md"))?,
            "Task's project docs"
        );
        assert_eq!(
            overlay.manifest()?.repositories[overlay::PROJECT_ROOT].reconciled_commit,
            Some(published)
        );

        std::fs::write(
            overlay.path().join("CLAUDE.md"),
            "Overlay divergent guidance",
        )?;
        overlay.commit("Edit this project's overlay")?;
        std::fs::write(upstream_path.join("CLAUDE.md"), "Second project guidance")?;
        commit(&upstream, "Edit this project's guidance again")?;
        pass(&fx.fleet, 2 * day + 100)?;
        assert!(fx.fleet.read(|conn| overlay::review::pending_for(
            conn,
            "acme/fixture",
            overlay::PROJECT_ROOT
        ))?);
        assert_eq!(
            std::fs::read_to_string(overlay.path().join("CLAUDE.md"))?,
            "Overlay divergent guidance"
        );
        Ok(())
    }
}
