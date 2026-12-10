//! The bounded, read-only selection pass for upstream overlay proposals.

use std::collections::BTreeMap;

use anyhow::Result;
use tod_store::{
    TodPaths, TodSettings,
    fleet::FleetStore,
    overlay::upstream::{self, Candidate},
};

pub fn due(fleet: &FleetStore, now: i64) -> Result<BTreeMap<String, Vec<Candidate>>> {
    let settings = TodSettings::load(&TodPaths::at(fleet.paths().root()))?
        .process_review
        .overlay;
    let interval = i64::from(settings.upstream_review_days) * 86_400_000;
    fleet.read(|conn| upstream::due(conn, now, interval, settings.upstream_min_effect_percent))
}

use std::{collections::BTreeSet, fmt::Write};

use anyhow::{Context, ensure};
use tod_agent::AgentPlatform;
use tod_store::{
    fleet::{Workdir, changes::base_ref},
    github::GithubRepo,
    interview::{ACTOR_USER, InterviewCommand},
    overlay::{
        Overlay, PROJECT_ROOT,
        upstream::{Proposal, parse_target},
    },
};
use uuid::Uuid;

fn overlay_for(root: &std::path::Path, project: &str) -> Result<Overlay> {
    let (owner, repo) = project.split_once('/').context("invalid overlay project")?;
    Overlay::open(
        root,
        &GithubRepo {
            owner: owner.into(),
            repo: repo.into(),
        },
    )?
    .context("this project no longer has a local overlay")
}

pub fn accept(fleet: &FleetStore, id: Uuid) -> Result<Uuid> {
    let (proposal, accepted) = fleet
        .read(|conn| upstream::get(conn, id))?
        .context("no such overlay proposal")?;
    if let Some(node) = accepted {
        return Ok(node);
    }
    let overlay = overlay_for(fleet.paths().root(), &proposal.project)?;
    let source = overlay.source_checkout()?;
    let path = source
        .host_path()
        .context("the project checkout is not local")?
        .to_path_buf();
    let result = fleet.interview(
        ACTOR_USER,
        InterviewCommand::AcceptOverlayProposal { id, source: path },
    )?;
    Ok(serde_json::from_value(result["node"].clone())?)
}

pub fn pass(fleet: &FleetStore, now: i64) -> Result<()> {
    let candidates = due(fleet, now)?;
    if candidates.is_empty() {
        return Ok(());
    }
    let settings = TodSettings::load(&TodPaths::at(fleet.paths().root()))?
        .process_review
        .overlay;
    let interval = i64::from(settings.upstream_review_days) * 86_400_000;
    let mut errors = Vec::new();
    for (project, changes) in candidates {
        let result = (|| -> Result<()> {
            let overlay = overlay_for(fleet.paths().root(), &project)?;
            let proposal = prepare(&overlay, &project, &changes, now)?;
            if let Some(proposal) = proposal {
                fleet.interview(
                    ACTOR_USER,
                    InterviewCommand::FileOverlayProposal { proposal, interval },
                )?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            errors.push(format!("{project}: {error:#}"));
        }
    }
    ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}

fn prepare(
    overlay: &Overlay,
    project: &str,
    changes: &[Candidate],
    now: i64,
) -> Result<Option<Proposal>> {
    let source = overlay.source_checkout()?;
    let overlay_dir = Workdir::host(overlay.path());
    let manifest = overlay.manifest()?;
    let mut paths = BTreeMap::<String, Option<String>>::new();
    let mut evidence = String::new();
    let mut included = BTreeSet::new();
    for candidate in changes {
        ensure!(
            parse_target(&candidate.change.draft.target).is_some_and(|(owner, _)| owner == project),
            "the change targets a different project"
        );
        let commit = &candidate.change.draft.commit;
        if !tod_store::improvement_cases::full_commit(commit) {
            anyhow::bail!("change {} has no exact overlay commit", candidate.change.id);
        }
        // Preserve the repository's source shape unless the overlay's shared
        // doc needs to render back to a provider-specific file.
        let relative = candidate.path.as_str();
        let old = project_file(&source, &manifest, relative)?;
        let overlay_presence = overlay_dir.git(&["ls-tree", commit, "--", relative])?;
        if relative.ends_with("AGENT-DOCS.md") && old.is_none() {
            let prefix = relative.strip_suffix("AGENT-DOCS.md").unwrap_or_default();
            for (platform, name, observed) in [
                (AgentPlatform::Claude, "CLAUDE.md", "claude"),
                (AgentPlatform::OpenAi, "AGENTS.md", "open_ai"),
            ] {
                if !candidate.watch.platforms.contains_key(observed) {
                    continue;
                }
                let target = format!("{prefix}{name}");
                let rendered = tod_store::overlay::render_revision(overlay, platform, commit)?;
                let text = rendered
                    .files
                    .get(&target)
                    .map(|bytes| String::from_utf8(bytes.clone()))
                    .transpose()?;
                paths.insert(target, text);
            }
        } else {
            let text = if overlay_presence.is_empty() {
                None
            } else {
                let object = overlay_dir.git_output(&["show", &format!("{commit}:{relative}")])?;
                ensure!(
                    object.status.success(),
                    "could not read {relative} at overlay commit {commit}"
                );
                Some(String::from_utf8(object.stdout)?)
            };
            paths.insert(relative.into(), text);
        }
        included.insert(candidate.change.id);
        for observed in candidate.watch.platforms.values() {
            writeln!(
                evidence,
                "- {} · {} · {} cases / {} nodes → {} cases / {} nodes · {} → {} opening tokens",
                candidate.change.id,
                observed.platform,
                observed.before.cases,
                observed.before.nodes,
                observed.after.cases,
                observed.after.nodes,
                observed.before.opening_tokens,
                observed.after.opening_tokens
            )?;
        }
    }
    let mut patch = String::new();
    for (path, new) in paths {
        let old = project_file(&source, &manifest, &path)?;
        if old == new {
            continue;
        }
        let diff = diff(&path, old.as_deref(), new.as_deref())?;
        if !diff.is_empty() {
            writeln!(patch, "{diff}")?;
        }
    }
    if patch.is_empty() {
        return Ok(None);
    }
    let first = changes
        .first()
        .context("no upstream changes were selected")?;
    Ok(Some(Proposal {
        project: project.into(),
        node: first.change.draft.run,
        changes: included.into_iter().collect(),
        at: now,
        title: format!("Propose verified agent guidance to {project}"),
        body: format!(
            "Apply the following guidance changes to the project's native files. Check that the recorded base still matches and reconcile any intervening upstream edit before opening a pull request.\n\n## Verified effects\n{evidence}\n## Proposed diff\n\n```diff\n{patch}```"
        ),
    }))
}

fn project_file(
    root: &Workdir,
    manifest: &tod_store::overlay::Manifest,
    path: &str,
) -> Result<Option<String>> {
    ensure!(
        tod_store::improvement_cases::safe_path(path),
        "invalid proposal destination {path:?}"
    );
    let module = manifest
        .repositories
        .keys()
        .filter(|repo| {
            repo.as_str() != PROJECT_ROOT
                && path
                    .strip_prefix(repo.as_str())
                    .is_some_and(|prefix| prefix.starts_with('/'))
        })
        .max_by_key(|repo| repo.len());
    let (dir, relative) = match module {
        Some(module) => (root.join(module), &path[module.len() + 1..]),
        None => (root.clone(), path),
    };
    let base = base_ref(&dir)?;
    if dir.git(&["ls-tree", &base, "--", relative])?.is_empty() {
        return Ok(None);
    }
    let file = dir.git_output(&["show", &format!("{base}:{relative}")])?;
    ensure!(
        file.status.success(),
        "could not read {path} from its project default branch"
    );
    Ok(Some(String::from_utf8(file.stdout)?))
}

fn diff(path: &str, old: Option<&str>, new: Option<&str>) -> Result<String> {
    let temporary = tempfile::tempdir()?;
    let before = temporary.path().join("before");
    let after = temporary.path().join("after");
    std::fs::write(&before, old.unwrap_or_default())?;
    std::fs::write(&after, new.unwrap_or_default())?;
    let output = Workdir::host(temporary.path()).git_output(&[
        "diff",
        "--no-index",
        "--no-ext-diff",
        "--no-textconv",
        "--",
        "before",
        "after",
    ])?;
    ensure!(
        matches!(output.status.code(), Some(0 | 1)),
        "Git could not render the guidance diff"
    );
    let raw = String::from_utf8(output.stdout)?;
    let Some(hunks) = raw.find("@@ ") else {
        return Ok(String::new());
    };
    Ok(format!(
        "--- {}\n+++ {}\n{}",
        old.map(|_| format!("a/{path}"))
            .unwrap_or("/dev/null".into()),
        new.map(|_| format!("b/{path}"))
            .unwrap_or("/dev/null".into()),
        &raw[hunks..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_diff_names_the_project_file_and_preserves_line_endings() -> Result<()> {
        let patch = diff("tools/AGENTS.md", Some("old\n"), Some("new\n"))?;
        assert!(patch.starts_with("--- a/tools/AGENTS.md\n+++ b/tools/AGENTS.md\n"));
        assert!(patch.contains("-old\n+new\n"));
        assert!(!patch.contains("No newline"));
        Ok(())
    }
}
