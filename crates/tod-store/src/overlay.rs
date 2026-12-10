//! The project guidance source is a local Git repository in the data root.
//! It has no node ownership and travels with the data root, outside SQLite.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::fleet::Workdir;
use crate::github::GithubRepo;

mod apply;
pub use apply::{applied_commit, applied_node, apply, ensure, ensure_mode, ensure_node, has_sources, managed_paths};
pub(crate) use apply::git_with_overlay;
mod follow;
pub use follow::{Conflict, FollowResult, listed_overlays};
mod golden;
pub use golden::tod_golden_bundle;
mod render;
pub use render::{Rendered, render, render_revision};
mod skills;
pub use skills::{SkillDocument, cached_skills, project_skills};
pub mod review;
pub mod upstream;
mod seed;
pub use seed::seed;

pub const MANIFEST: &str = "overlay.toml";
pub const PROJECT_ROOT: &str = ".";
pub const DEFAULT_GLOBS: &[&str] = &[
    "CLAUDE.md",
    "AGENTS.md",
    "AGENT-DOCS.md",
    "REVIEW.md",
    ".claude/CLAUDE.md",
    ".claude/REVIEW.md",
    ".claude/skills/**",
    ".claude/agents/**",
    ".agents/skills/**",
    ".codex/agents/**",
];

pub struct Overlay {
    path: PathBuf,
    project: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub project: String,
    pub repositories: BTreeMap<String, Repository>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    #[serde(default)]
    pub reconciled_commit: Option<String>,
    #[serde(default)]
    pub removed_paths: Vec<String>,
    #[serde(default = "default_globs")]
    pub agent_doc_globs: Vec<String>,
}

fn default_globs() -> Vec<String> {
    DEFAULT_GLOBS
        .iter()
        .map(|pattern| (*pattern).into())
        .collect()
}

impl Default for Repository {
    fn default() -> Self {
        Self {
            reconciled_commit: None,
            removed_paths: Vec::new(),
            agent_doc_globs: default_globs(),
        }
    }
}

impl Manifest {
    fn new(project: String) -> Self {
        Self {
            project,
            repositories: BTreeMap::from([(PROJECT_ROOT.into(), Repository::default())]),
        }
    }

    fn validate(&self, project: &str) -> Result<()> {
        ensure!(
            self.project == project,
            "the overlay belongs to {} instead of {project}",
            self.project
        );
        ensure!(
            self.repositories.contains_key(PROJECT_ROOT),
            "overlay.toml needs a project repository"
        );
        for (path, settings) in &self.repositories {
            if path != PROJECT_ROOT {
                validate_path(path)?;
            }
            if let Some(commit) = &settings.reconciled_commit {
                ensure!(
                    valid_commit(commit),
                    "invalid reconciled commit for {path}: {commit}"
                );
            }
            for entry in settings
                .removed_paths
                .iter()
                .chain(&settings.agent_doc_globs)
            {
                validate_path(entry)?;
            }
            for path in &settings.removed_paths {
                ensure!(
                    settings.includes(path),
                    "removed path {path} is outside the agent-doc globs"
                );
            }
        }
        Ok(())
    }

    /// The longest matching repository owns the path.
    fn settings_for<'a>(&self, path: &'a str) -> (&Repository, &'a str) {
        self.repositories
            .iter()
            .filter_map(|(prefix, repository)| {
                let rest = path.strip_prefix(prefix)?.strip_prefix('/')?;
                Some((prefix.len(), repository, rest))
            })
            .max_by_key(|(len, _, _)| *len)
            .map(|(_, repository, rest)| (repository, rest))
            .unwrap_or((&self.repositories[PROJECT_ROOT], path))
    }
}

impl Repository {
    pub fn includes(&self, path: &str) -> bool {
        self.agent_doc_globs
            .iter()
            .any(|pattern| glob_matches(pattern.as_bytes(), path.as_bytes()))
    }
}

fn glob_matches(pattern: &[u8], path: &[u8]) -> bool {
    let mut matched = vec![false; path.len() + 1];
    matched[0] = true;
    for &byte in pattern {
        if byte == b'*' {
            for i in 1..matched.len() {
                matched[i] |= matched[i - 1];
            }
        } else {
            for i in (1..matched.len()).rev() {
                matched[i] = matched[i - 1] && (byte == path[i - 1] || byte == b'?');
            }
            matched[0] = false;
        }
    }
    matched[path.len()]
}

pub(crate) fn validate_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty()
            && !path.starts_with('-')
            && !path.contains(['\\', ':', '\t', '\n', '\r', '\0'])
            && !path
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
            && Path::new(path).components().all(|component| {
                matches!(component, Component::Normal(name) if !name.eq_ignore_ascii_case(".git"))
            }),
        "unsafe overlay path {path:?}"
    );
    Ok(())
}

fn valid_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl Overlay {
    fn at(data_root: &Path, project: &GithubRepo) -> Result<Self> {
        for piece in [&project.owner, &project.repo] {
            ensure!(
                !piece.is_empty()
                    && piece != "."
                    && piece != ".."
                    && piece
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
                "invalid project name for an overlay: {project}"
            );
        }
        let owner = project.owner.to_ascii_lowercase();
        let repo = project.repo.to_ascii_lowercase();
        Ok(Self {
            path: data_root.join("agent-docs").join(format!("{owner}-{repo}")),
            project: format!("{owner}/{repo}"),
        })
    }

    pub fn open(data_root: &Path, project: &GithubRepo) -> Result<Option<Self>> {
        let overlay = Self::at(data_root, project)?;
        match fs::symlink_metadata(&overlay.path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("read {}", overlay.path.display()));
            }
            Ok(metadata) => ensure!(
                metadata.file_type().is_dir(),
                "{} must be a directory",
                overlay.path.display()
            ),
        }
        ensure!(
            overlay.path.join(".git").is_dir(),
            "{} is missing its overlay Git repository",
            overlay.path.display()
        );
        overlay.manifest()?;
        Ok(Some(overlay))
    }

    pub fn create(data_root: &Path, project: &GithubRepo) -> Result<Self> {
        Self::initialize(
            data_root,
            project,
            "Create project guidance overlay",
            |_| Ok(()),
        )
    }

    fn initialize(
        data_root: &Path,
        project: &GithubRepo,
        message: &str,
        populate: impl FnOnce(&Overlay) -> Result<()>,
    ) -> Result<Self> {
        if let Some(existing) = Self::open(data_root, project)? {
            return Ok(existing);
        }
        let overlay = Self::at(data_root, project)?;
        let directory = overlay
            .path
            .parent()
            .context("the overlay path has no parent")?;
        fs::create_dir_all(directory)?;
        let tmp = tempfile::tempdir_in(directory)?;
        let staged = Self {
            path: tmp.path().to_path_buf(),
            project: overlay.project.clone(),
        };
        staged.git(&["init", "--template=", "--initial-branch=main"])?;
        fs::create_dir_all(staged.path.join(".git/tod-no-hooks"))?;
        staged.write_manifest(&Manifest::new(staged.project.clone()))?;
        populate(&staged)?;
        staged.commit(message)?;
        match fs::rename(tmp.path(), &overlay.path) {
            Ok(()) => Ok(overlay),
            Err(error) => Self::open(data_root, project)?
                .with_context(|| format!("publish overlay {}: {error}", overlay.path.display())),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn manifest(&self) -> Result<Manifest> {
        let path = self.path.join(MANIFEST);
        let contents =
            fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let manifest: Manifest =
            toml::from_str(&contents).with_context(|| format!("parse {}", path.display()))?;
        manifest.validate(&self.project)?;
        Ok(manifest)
    }

    pub fn write_manifest(&self, manifest: &Manifest) -> Result<()> {
        manifest.validate(&self.project)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.path)?;
        file.write_all(toml::to_string_pretty(manifest)?.as_bytes())?;
        file.persist(self.path.join(MANIFEST))?;
        Ok(())
    }

    pub fn head(&self) -> Result<String> {
        self.git(&["rev-parse", "--verify", "HEAD"])
    }

    pub fn commit(&self, message: &str) -> Result<String> {
        let manifest = self.manifest()?;
        let workdir = Workdir::host(&self.path);
        let files = workdir.git_output(&["ls-files", "--cached", "--others", "-z"])?;
        ensure!(
            files.status.success(),
            "list overlay paths: {}",
            String::from_utf8_lossy(&files.stderr)
        );
        for path in std::str::from_utf8(&files.stdout)?.split_terminator('\0') {
            validate_path(path)?;
            if path == MANIFEST {
                continue;
            }
            let (settings, relative) = manifest.settings_for(path);
            ensure!(
                settings.includes(relative),
                "overlay path {path} is outside the agent-doc globs"
            );
            match fs::symlink_metadata(self.path.join(path)) {
                Ok(metadata) => ensure!(
                    metadata.file_type().is_file(),
                    "overlay path {path} must be a regular file"
                ),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("read overlay path {path}"));
                }
            }
        }
        self.git(&["add", "--all", "--force", "--", "."])?;
        let diff = workdir.git_output(&["diff", "--cached", "--quiet", "--exit-code"])?;
        match diff.status.code() {
            Some(0) => self.head(),
            Some(1) => {
                self.git(&[
                    "-c",
                    "core.hooksPath=.git/tod-no-hooks",
                    "-c",
                    "user.name=tod",
                    "-c",
                    "user.email=tod@localhost",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    message,
                ])?;
                self.head()
            }
            _ => anyhow::bail!(
                "compare overlay index: {}",
                String::from_utf8_lossy(&diff.stderr)
            ),
        }
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        Workdir::host(&self.path).git(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_reopens_and_commits_only_agent_docs() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-overlay");
        let project = GithubRepo {
            owner: "Acme".into(),
            repo: "Service".into(),
        };
        assert!(Overlay::open(&root, &project)?.is_none());
        let overlay = Overlay::create(&root, &project)?;
        let initial = overlay.head()?;
        assert_eq!(overlay.path(), root.join("agent-docs/acme-service"));
        let mut manifest = overlay.manifest()?;
        manifest
            .repositories
            .get_mut(PROJECT_ROOT)
            .unwrap()
            .removed_paths
            .push("AGENTS.md".into());
        overlay.write_manifest(&manifest)?;
        fs::write(overlay.path().join("CLAUDE.md"), "Project guidance\n")?;
        let head = overlay.commit("Update guidance")?;
        assert_ne!(head, initial);
        assert_eq!(overlay.git(&["log", "-1", "--format=%an"])?, "tod");
        assert_eq!(Overlay::create(&root, &project)?.head()?, head);
        assert_eq!(
            Overlay::open(&root, &project)?.unwrap().manifest()?,
            manifest
        );
        fs::write(overlay.path().join("src.rs"), "work")?;
        assert!(
            overlay
                .commit("Refuse this")
                .unwrap_err()
                .to_string()
                .contains("outside")
        );
        assert_eq!(overlay.head()?, head);
        Ok(())
    }
}
