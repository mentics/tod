use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use super::seed::{default_commit, read_tree};
use super::{MANIFEST, Manifest, Overlay, PROJECT_ROOT};
use crate::fleet::Workdir;
use crate::github::GithubRepo;

const SOURCE: &str = "tod.overlayCheckout";
const LAST: &str = ".git/tod-overlay-follow-at";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub repository: String,
    pub path: String,
    pub base_commit: String,
    pub project_commit: String,
    pub base: Option<String>,
    pub project: Option<String>,
    pub overlay: Option<String>,
}

#[derive(Debug, Default)]
pub struct FollowResult {
    pub commit: Option<String>,
    pub changed: Vec<String>,
    pub conflicts: Vec<Conflict>,
    pub notes: Vec<String>,
}

pub fn listed_overlays(root: &Path) -> Result<Vec<Overlay>> {
    let dirs = match fs::read_dir(root.join("agent-docs")) {
        Ok(dirs) => dirs,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context("list project overlays"),
    };
    let mut found = Vec::new();
    for dir in dirs {
        let dir = dir?;
        let name = dir.file_name();
        if !dir.file_type()?.is_dir() || name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = dir.path().join(MANIFEST);
        let manifest: Manifest = toml::from_str(&fs::read_to_string(&path)?)
            .with_context(|| format!("parse {}", path.display()))?;
        manifest.validate(&manifest.project)?;
        let (owner, repo) = manifest
            .project
            .split_once('/')
            .context("overlay project must name an owner and repository")?;
        let overlay = Overlay::open(
            root,
            &GithubRepo {
                owner: owner.into(),
                repo: repo.into(),
            },
        )?
        .context("the listed overlay is missing")?;
        ensure!(
            overlay.path() == dir.path(),
            "overlay manifest at {} names another location",
            dir.path().display()
        );
        found.push(overlay);
    }
    found.sort_by(|a, b| a.project.cmp(&b.project));
    Ok(found)
}

impl Overlay {
    pub fn project(&self) -> &str {
        &self.project
    }

    pub(super) fn remember_source(&self, checkout: &Workdir) -> Result<()> {
        let path = checkout
            .host_path()
            .context("overlay following needs an initialized local checkout")?;
        self.git(&[
            "config",
            "--local",
            SOURCE,
            path.to_str()
                .context("overlay checkout path is not UTF-8")?,
        ])?;
        Ok(())
    }

    pub fn source_checkout(&self) -> Result<Workdir> {
        let source = self.git(&["config", "--local", "--get", SOURCE])
            .context("seed the overlay again to record the project checkout")?;
        let checkout = Workdir::host(source);
        ensure!(checkout.is_dir(), "the saved project checkout is unavailable");
        Ok(checkout)
    }

    pub fn last_followed(&self) -> Result<Option<i64>> {
        match fs::read_to_string(self.path.join(LAST)) {
            Ok(value) => Ok(Some(value.trim().parse()?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).context("read last overlay follow attempt"),
        }
    }

    pub fn follow(&self, at: i64) -> Result<FollowResult> {
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.join(".git/tod-overlay-follow.lock"))?;
        if let Err(error) = lock.try_lock_exclusive() {
            if error.kind() == fs2::lock_contended_error().kind() {
                return Ok(FollowResult::default());
            }
            return Err(error).context("lock the overlay follow pass");
        }
        let mut last = tempfile::NamedTempFile::new_in(self.path.join(".git"))?;
        use std::io::Write;
        writeln!(last, "{at}")?;
        last.persist(self.path.join(LAST))?;
        let source = self
            .git(&["config", "--local", "--get", SOURCE])
            .context("seed the overlay again to record the project checkout")?;
        let checkout = Workdir::host(&source);
        ensure!(
            checkout.is_dir(),
            "the saved project checkout {source} is unavailable"
        );
        let mut manifest = self.manifest()?;
        let old_manifest = manifest.clone();
        let mut report = FollowResult::default();
        let mut changes = BTreeMap::<String, Option<Vec<u8>>>::new();
        let head = self.head()?;
        let overlay = Workdir::host(&self.path);
        let known_repos: BTreeSet<_> = manifest.repositories.keys().cloned().collect();
        for (path, settings) in &mut manifest.repositories {
            let Some(base) = settings.reconciled_commit.clone() else {
                continue;
            };
            let repo = if path == PROJECT_ROOT {
                checkout.clone()
            } else {
                checkout.join(path)
            };
            ensure!(
                repo.git(&["rev-parse", "--show-prefix"])?.is_empty(),
                "the project repository {repo} is not initialized"
            );
            repo.git(&["fetch", "--quiet", "--no-recurse-submodules", "origin"])?;
            let current = default_commit(&repo)?;
            if current == base {
                continue;
            }
            let before = read_tree(&repo, &base, settings)?;
            let project = read_tree(&repo, &current, settings)?;
            for sub in &project.submodules {
                let nested = joined(path, sub);
                if !known_repos.contains(&nested) {
                    report.notes.push(format!(
                        "new submodule {nested} has no overlay configuration"
                    ));
                }
            }
            let overlay_tree = if path == PROJECT_ROOT {
                head.clone()
            } else {
                let object = format!("{head}:{path}");
                let check = overlay.git_output(&["cat-file", "-t", &object])?;
                if check.status.success() {
                    overlay.git(&["rev-parse", "--verify", &object])?
                } else if check.status.code() == Some(128) {
                    // A repository with no matching docs has no flattened
                    // directory in this overlay revision.
                    String::new()
                } else {
                    anyhow::bail!(
                        "read overlay submodule {path}: {}",
                        String::from_utf8_lossy(&check.stderr)
                    );
                }
            };
            let rendered = if overlay_tree.is_empty() {
                BTreeMap::new()
            } else {
                read_tree(&overlay, &overlay_tree, settings)?.documents
            };
            let files: BTreeSet<_> = before
                .documents
                .keys()
                .chain(project.documents.keys())
                .collect();
            let mut conflicted = false;
            for file in files {
                let old = before.documents.get(file);
                let incoming = project.documents.get(file);
                if old == incoming {
                    continue;
                }
                let present = if settings.removed_paths.contains(file) {
                    None
                } else {
                    rendered.get(file)
                };
                if present == incoming {
                    continue;
                }
                let full = joined(path, file);
                if present == old {
                    changes.insert(full.clone(), incoming.cloned());
                    report.changed.push(full);
                    if incoming.is_none() && !settings.removed_paths.contains(file) {
                        settings.removed_paths.push(file.to_string());
                    }
                    if incoming.is_some() {
                        settings.removed_paths.retain(|removed| removed != file);
                    }
                } else {
                    conflicted = true;
                    report.conflicts.push(Conflict {
                        repository: path.clone(),
                        path: full,
                        base_commit: base.clone(),
                        project_commit: current.clone(),
                        base: text(old)?,
                        project: text(incoming)?,
                        overlay: text(present)?,
                    });
                }
            }
            if !conflicted {
                settings.reconciled_commit = Some(current);
            }
        }
        if manifest != old_manifest || !changes.is_empty() {
            report.commit = Some(self.commit_follow(
                &head,
                &manifest,
                &changes,
                "Reconcile unchanged project guidance",
            )?);
        }
        Ok(report)
    }

    pub(super) fn commit_follow(
        &self,
        head: &str,
        manifest: &Manifest,
        changes: &BTreeMap<String, Option<Vec<u8>>>,
        message: &str,
    ) -> Result<String> {
        ensure!(
            self.git(&["status", "--porcelain"])?.is_empty(),
            "finish local overlay edits before applying upstream guidance"
        );
        ensure!(
            self.head()? == head,
            "the overlay changed during the follow pass"
        );
        let scratch =
            tempfile::tempdir_in(self.path.parent().context("overlay path has no parent")?)?;
        let checkout = scratch.path().join("overlay");
        let printable = checkout
            .to_str()
            .context("overlay staging path is not UTF-8")?;
        self.git(&[
            "-c",
            "core.hooksPath=.git/tod-no-hooks",
            "worktree",
            "add",
            "--detach",
            printable,
            head,
        ])?;
        let staging = Overlay {
            path: checkout.clone(),
            project: self.project.clone(),
        };
        let result = (|| -> Result<String> {
            for (path, data) in changes {
                let file = staging.path.join(path);
                if let Some(data) = data {
                    fs::create_dir_all(file.parent().context("overlay doc has no parent")?)?;
                    fs::write(file, data)?;
                } else if file.try_exists()? {
                    fs::remove_file(file)?;
                }
            }
            staging.write_manifest(manifest)?;
            let next = staging.commit(message)?;
            ensure!(
                self.head()? == head,
                "the overlay changed while preparing its upstream guidance"
            );
            self.git(&[
                "-c",
                "core.hooksPath=.git/tod-no-hooks",
                "merge",
                "--ff-only",
                &next,
            ])?;
            Ok(next)
        })();
        let cleanup = self.git(&["worktree", "remove", "--force", printable]);
        match (result, cleanup) {
            (Ok(commit), Ok(_)) => Ok(commit),
            (Err(error), Ok(_)) | (Ok(_), Err(error)) => Err(error),
            (Err(error), Err(cleanup)) => {
                Err(error.context(format!("remove overlay staging checkout: {cleanup:#}")))
            }
        }
    }
}

fn joined(repo: &str, path: &str) -> String {
    if repo == PROJECT_ROOT {
        path.to_string()
    } else {
        format!("{repo}/{path}")
    }
}

fn text(value: Option<&Vec<u8>>) -> Result<Option<String>> {
    value
        .map(|bytes| Ok(std::str::from_utf8(bytes)?.into()))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_upstream_only_docs_and_preserves_the_base_of_a_conflict() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-overlay-follow");
        let project = root.join("project");
        let local = root.join("source");
        fs::create_dir(&project)?;
        let upstream = Workdir::host(&project);
        upstream.git(&["init", "--initial-branch=main"])?;
        let commit = |message| -> Result<String> {
            upstream.git(&["add", "-A"])?;
            upstream.git(&[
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
            upstream.git(&["rev-parse", "HEAD"])
        };
        fs::write(project.join("CLAUDE.md"), "Original Claude")?;
        fs::write(project.join("AGENTS.md"), "Original Codex")?;
        let base = commit("Original guidance")?;
        upstream.git(&["clone", ".", local.to_str().unwrap()])?;
        let source = Workdir::host(&local);
        let key = GithubRepo {
            owner: "acme".into(),
            repo: "fixture".into(),
        };
        let overlay = Overlay::create(&root, &key)?;
        overlay.remember_source(&source)?;
        let mut manifest = overlay.manifest()?;
        manifest
            .repositories
            .get_mut(PROJECT_ROOT)
            .unwrap()
            .reconciled_commit = Some(base.clone());
        overlay.write_manifest(&manifest)?;
        fs::write(overlay.path().join("CLAUDE.md"), "Original Claude")?;
        fs::write(overlay.path().join("AGENTS.md"), "Overlay Codex")?;
        overlay.commit("Overlay edits")?;
        fs::write(project.join("CLAUDE.md"), "Updated Claude")?;
        fs::write(project.join("AGENTS.md"), "Upstream Codex")?;
        let changed = commit("Project edits")?;
        let result = overlay.follow(100)?;
        assert_eq!(result.changed, vec!["CLAUDE.md"]);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].base_commit, base);
        assert_eq!(result.conflicts[0].project_commit, changed);
        assert_eq!(
            fs::read_to_string(overlay.path().join("AGENTS.md"))?,
            "Overlay Codex"
        );
        assert_eq!(
            fs::read_to_string(overlay.path().join("CLAUDE.md"))?,
            "Updated Claude"
        );
        assert_eq!(listed_overlays(&root)?.len(), 1);
        assert_eq!(overlay.last_followed()?, Some(100));
        assert!(overlay.follow(200)?.commit.is_none());
        Ok(())
    }
}
