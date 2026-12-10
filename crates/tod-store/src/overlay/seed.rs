use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use super::{Manifest, Overlay, PROJECT_ROOT, Repository, valid_commit, validate_path};
use crate::fleet::{Workdir, worktree};
use crate::github::parse_remote_url;

pub fn seed(data_root: &Path, checkout: &Workdir, candidate: Option<&Path>) -> Result<Overlay> {
    let root = checkout.at(&checkout.git(&["rev-parse", "--show-toplevel"])?);
    let remote = root.git(&["remote", "get-url", "origin"])?;
    let project =
        parse_remote_url(&remote).context("the checkout's origin has no GitHub project")?;
    if let Some(overlay) = Overlay::open(data_root, &project)?
        && overlay.manifest()?.repositories[PROJECT_ROOT]
            .reconciled_commit
            .is_some()
    {
        overlay.remember_source(&root)?;
        return Ok(overlay);
    }
    let mut manifest = Manifest::new(format!(
        "{}/{}",
        project.owner.to_ascii_lowercase(),
        project.repo.to_ascii_lowercase()
    ));
    let mut docs = BTreeMap::new();
    read_repo(&root, PROJECT_ROOT, &mut manifest, &mut docs)?;
    if let Some(candidate) = candidate {
        let project_dir = candidate.join(&project.repo);
        let candidate = if project_dir.is_dir() {
            project_dir.as_path()
        } else {
            candidate
        };
        read_candidate(candidate, candidate, &manifest, &mut docs)?;
    }
    let populate = |overlay: &Overlay| -> Result<()> {
        for (path, data) in &docs {
            let path = overlay.path().join(path);
            fs::create_dir_all(path.parent().context("overlay document has no parent")?)?;
            fs::write(path, data)?;
        }
        overlay.write_manifest(&manifest)
    };
    let overlay = Overlay::initialize(
        data_root,
        &project,
        "Seed project guidance from default branches",
        populate,
    )?;
    if overlay.manifest()?.repositories[PROJECT_ROOT]
        .reconciled_commit
        .is_none()
    {
        ensure!(
            overlay.git(&["status", "--porcelain"])?.is_empty(),
            "the unseeded overlay has local changes"
        );
        populate(&overlay)?;
        overlay.commit("Seed project guidance from default branches")?;
    }
    overlay.remember_source(&root)?;
    Ok(overlay)
}

pub(crate) fn default_commit(repo: &Workdir) -> Result<String> {
    let branch = worktree::resolve_default_branch(repo)?;
    ensure!(
        !branch.is_empty(),
        "could not resolve the default branch of {repo}"
    );
    let remote = format!("refs/remotes/origin/{branch}^{{commit}}");
    let local = format!("refs/heads/{branch}^{{commit}}");
    let result = repo.git_output(&["rev-parse", "--verify", "--quiet", &remote])?;
    let commit = match result.status.code() {
        Some(0) => std::str::from_utf8(&result.stdout)?.trim().to_string(),
        Some(1) => repo.git(&["rev-parse", "--verify", &local])?,
        _ => anyhow::bail!(
            "resolve {remote} in {repo}: {}",
            String::from_utf8_lossy(&result.stderr)
        ),
    };
    ensure!(valid_commit(&commit), "invalid default commit from {repo}");
    Ok(commit)
}

fn read_repo(
    repo: &Workdir,
    prefix: &str,
    manifest: &mut Manifest,
    docs: &mut BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    ensure!(
        repo.git(&["rev-parse", "--show-prefix"])?.is_empty(),
        "{repo} is not an initialized submodule checkout"
    );
    let commit = default_commit(repo)?;
    let settings = Repository {
        reconciled_commit: Some(commit.clone()),
        ..Default::default()
    };
    let tree = read_tree(repo, &commit, &settings)?;
    for (path, bytes) in tree.documents {
        let full = if prefix == PROJECT_ROOT {
            path
        } else {
            format!("{prefix}/{path}")
        };
        docs.insert(full, bytes);
    }
    for path in tree.submodules {
        let full = if prefix == PROJECT_ROOT {
            path.clone()
        } else {
            format!("{prefix}/{path}")
        };
        read_repo(&repo.join(&path), &full, manifest, docs)
            .with_context(|| format!("seed submodule {full}"))?;
    }
    manifest.repositories.insert(prefix.into(), settings);
    Ok(())
}

pub(super) struct Tree {
    pub documents: BTreeMap<String, Vec<u8>>,
    pub submodules: Vec<String>,
}

pub(super) fn read_tree(repo: &Workdir, commit: &str, settings: &Repository) -> Result<Tree> {
    ensure!(valid_commit(commit), "invalid commit {commit} in {repo}");
    let listing = repo.git_output(&["ls-tree", "-r", "-z", commit])?;
    ensure!(
        listing.status.success(),
        "read tree {commit} in {repo}: {}",
        String::from_utf8_lossy(&listing.stderr)
    );
    let mut tree = Tree {
        documents: BTreeMap::new(),
        submodules: Vec::new(),
    };
    for entry in std::str::from_utf8(&listing.stdout)?.split_terminator('\0') {
        let (meta, path) = entry.split_once('\t').context("invalid Git tree entry")?;
        let (mode_kind, id) = meta.rsplit_once(' ').context("invalid Git tree object")?;
        if mode_kind == "120000 blob" {
            // A link is another name for a document the tree already holds
            // (`CLAUDE.md` -> `AGENTS.md`, `.claude/skills` -> `.agents/skills`);
            // the overlay keeps the document itself.
            continue;
        }
        if mode_kind == "160000 commit" {
            validate_path(path)?;
            tree.submodules.push(path.into());
        } else if settings.includes(path) {
            validate_path(path)?;
            ensure!(
                matches!(mode_kind, "100644 blob" | "100755 blob"),
                "{repo}/{path} must be a regular agent doc"
            );
            let blob = repo.git_output(&["cat-file", "blob", id])?;
            ensure!(
                blob.status.success(),
                "read {repo}/{path}: {}",
                String::from_utf8_lossy(&blob.stderr)
            );
            tree.documents.insert(path.into(), blob.stdout);
        }
    }
    Ok(tree)
}

fn read_candidate(
    root: &Path,
    path: &Path,
    manifest: &Manifest,
    docs: &mut BTreeMap<String, Vec<u8>>,
) -> Result<()> {
    for entry in fs::read_dir(path).with_context(|| format!("read candidate {}", path.display()))? {
        let entry = entry?;
        if entry.file_name().eq_ignore_ascii_case(".git") {
            continue;
        }
        let path = entry.path();
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .context("candidate path is not UTF-8")?;
        #[cfg(windows)]
        let relative = &relative.replace('\\', "/");
        let entry_type = entry.file_type()?;
        if entry_type.is_dir() {
            read_candidate(root, &path, manifest, docs)?;
        } else {
            let (settings, inner) = manifest.settings_for(relative);
            if settings.includes(inner) {
                validate_path(relative)?;
                ensure!(
                    entry_type.is_file(),
                    "candidate {relative} must be a regular file"
                );
                docs.insert(relative.into(), fs::read(path)?);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::GithubRepo;

    fn git(repo: &Workdir, args: &[&str]) -> Result<String> {
        let mut configured = vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ];
        configured.extend(args);
        repo.git(&configured)
    }

    #[test]
    fn seeds_committed_docs_default_submodule_docs_and_candidate_mirror() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-overlay-seed");
        let project = root.join("project");
        let source = root.join("submodule");
        fs::create_dir_all(&project)?;
        fs::create_dir_all(&source)?;
        let repo = Workdir::host(&project);
        let sub = Workdir::host(&source);
        for checkout in [&repo, &sub] {
            git(checkout, &["init", "--initial-branch=main"])?;
        }
        fs::write(source.join("CLAUDE.md"), "Submodule committed docs")?;
        git(&sub, &["add", "."])?;
        git(&sub, &["commit", "-m", "Submodule docs"])?;
        git(
            &repo,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                source.to_str().unwrap(),
                "packages/lib",
            ],
        )?;
        let nested = repo.join("packages/lib");
        git(
            &nested,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        )?;
        fs::write(project.join("CLAUDE.md"), "Default branch guidance")?;
        fs::write(project.join("AGENTS.md"), "Default Codex guidance")?;
        fs::write(project.join("app.rs"), "Product code")?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-m", "Project"])?;
        let revision = repo.git(&["rev-parse", "HEAD"])?;
        git(
            &repo,
            &["remote", "add", "origin", "git@github.com:acme/project.git"],
        )?;
        git(&repo, &["checkout", "-b", "feature"])?;
        fs::write(project.join("CLAUDE.md"), "Dirty feature guidance")?;
        let mirror = root.join("candidate");
        fs::create_dir_all(mirror.join("project"))?;
        fs::write(mirror.join("project/AGENTS.md"), "Candidate Codex guidance")?;
        fs::write(
            mirror.join("project/info.txt"),
            "Ignored candidate metadata",
        )?;
        let data = root.join("data");
        let overlay = seed(&data, &repo, Some(&mirror))?;
        assert_eq!(
            fs::read_to_string(overlay.path().join("CLAUDE.md"))?,
            "Default branch guidance"
        );
        assert_eq!(
            fs::read_to_string(overlay.path().join("AGENTS.md"))?,
            "Candidate Codex guidance"
        );
        assert_eq!(
            fs::read_to_string(overlay.path().join("packages/lib/CLAUDE.md"))?,
            "Submodule committed docs"
        );
        assert_eq!(
            fs::read_to_string(project.join("CLAUDE.md"))?,
            "Dirty feature guidance"
        );
        assert!(!overlay.path().join("app.rs").exists());
        let manifest = overlay.manifest()?;
        assert_eq!(
            manifest.repositories[PROJECT_ROOT].reconciled_commit,
            Some(revision)
        );
        assert_eq!(
            manifest.repositories["packages/lib"].reconciled_commit,
            Some(sub.git(&["rev-parse", "HEAD"])?)
        );
        let token = GithubRepo {
            owner: "acme".into(),
            repo: "project".into(),
        };
        assert_eq!(
            Overlay::open(&data, &token)?.unwrap().head()?,
            seed(&data, &repo, None)?.head()?
        );
        Ok(())
    }
}
