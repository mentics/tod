use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use anyhow::{Context, Result, ensure};
use tod_agent::AgentPlatform;
use tod_agent::devcontainer::{ContainerExec, docker_bin};

use super::golden::{BAKED_DIRECTORY, apply_baked, might_have_baked};
use super::{Overlay, PROJECT_ROOT, Rendered, render, valid_commit, validate_path};
use crate::fleet::{AgentDocs, FleetStore, Workdir, sandbox::SandboxExec};
use crate::github::parse_remote_url;

pub const STATE: &str = "tod-overlay-state";
pub(super) const APPLY: &str = include_str!("../../../../assets/overlay/tod-overlay");
const INSTALL: &str = r#"set -eu
stage=$1
archive=${2:--}
umask 077
mkdir "$stage"
trap 'if [ "$archive" != "-" ]; then rm -f "$archive"; fi; test ! -d "$stage" || rm -rf "$stage"' EXIT
tar -xf "$archive" -C "$stage"
sh "$stage/tod-overlay" install "$stage" "$3"
"#;

pub fn applied_commit(workdir: &Workdir) -> Result<Option<String>> {
    let directory = workdir.git(&["rev-parse", "--absolute-git-dir"])?;
    let marker = format!("{directory}/{STATE}/applied");
    let text = match workdir {
        Workdir::Host(_) => match fs::read_to_string(&marker) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).with_context(|| format!("read {marker}")),
        },
        _ => {
            let out = workdir.output(
                "sh",
                &[
                    "-c",
                    "if test -f \"$1\"; then cat \"$1\"; fi",
                    "tod-overlay",
                    &marker,
                ],
            )?;
            checked(&out, "read applied overlay commit")?;
            String::from_utf8(out.stdout)?
        }
    };
    let commit = text.trim();
    if commit.is_empty() {
        return Ok(None);
    }
    ensure!(
        valid_commit(commit),
        "invalid applied overlay commit in {workdir}"
    );
    Ok(Some(commit.into()))
}

/// Checkout-relative overlay paths grouped by their actual Git repository.
pub fn managed_paths(workdir: &Workdir) -> Result<std::collections::BTreeMap<String, Vec<String>>> {
    let directory = workdir.git(&["rev-parse", "--absolute-git-dir"])?;
    let state = format!("{directory}/{STATE}");
    let contents = if let Workdir::Host(_) = workdir {
        let dir = Path::new(&state);
        if dir.join("applied").try_exists()? {
            fs::read_to_string(dir.join("managed"))?
        } else {
            String::new()
        }
    } else {
        let out = workdir.output(
            "sh",
            &[
                "-c",
                "if test -f \"$1/applied\"; then cat \"$1/managed\"; fi",
                "tod-overlay",
                &state,
            ],
        )?;
        checked(&out, "read applied overlay paths")?;
        String::from_utf8(out.stdout)?
    };
    let mut result = std::collections::BTreeMap::<String, Vec<String>>::new();
    for line in contents.lines() {
        let mut columns = line.split('\t');
        let (Some(repo), Some(action), Some(path), Some(kind), None) = (
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
            columns.next(),
        ) else {
            anyhow::bail!("invalid applied overlay entry in {workdir}");
        };
        if repo != PROJECT_ROOT {
            validate_path(repo)?;
        }
        validate_path(path)?;
        ensure!(
            matches!(action, "copy" | "remove") && matches!(kind, "tracked" | "new"),
            "invalid applied overlay entry in {workdir}"
        );
        result.entry(repo.into()).or_default().push(path.into());
    }
    Ok(result)
}

pub fn has_sources(data_root: &Path) -> Result<bool> {
    Ok(data_root.join("agent-docs").try_exists()?
        || Path::new(BAKED_DIRECTORY).join("current").try_exists()?)
}

pub fn ensure(data_root: &Path, workdir: &Workdir) -> Result<Option<String>> {
    let baked = might_have_baked(workdir)?;
    if has_sources(data_root)? || baked {
        let remote = workdir.git_output(&["remote", "get-url", "origin"])?;
        if remote.status.success() {
            if let Some(project) = parse_remote_url(std::str::from_utf8(&remote.stdout)?) {
                if let Some(overlay) = Overlay::open(data_root, &project)?
                    && overlay.manifest()?.repositories[PROJECT_ROOT]
                        .reconciled_commit
                        .is_some()
                {
                    let head = overlay.head()?;
                    if applied_commit(workdir)?.as_deref() == Some(&head) {
                        return Ok(Some(head));
                    }
                    if baked
                        && let Some(commit) =
                            apply_baked(workdir, &project, Some(&head), BAKED_DIRECTORY)?
                    {
                        return Ok(Some(commit));
                    }
                    return apply(&overlay, workdir).map(Some);
                }
                if let Some(commit) = applied_commit(workdir)? {
                    return Ok(Some(commit));
                }
                if baked
                    && let Some(commit) = apply_baked(workdir, &project, None, BAKED_DIRECTORY)?
                {
                    return Ok(Some(commit));
                }
            }
        } else if remote.status.code() != Some(2) {
            checked(&remote, "resolve overlay project remote")?;
        }
    }
    if let Some(commit) = applied_commit(workdir)? {
        return Ok(Some(commit));
    }
    if run_cached_action(workdir, "enable")? {
        return applied_commit(workdir);
    }
    Ok(None)
}

pub fn ensure_mode(data_root: &Path, workdir: &Workdir, mode: AgentDocs) -> Result<Option<String>> {
    match mode {
        AgentDocs::Overlay => ensure(data_root, workdir),
        AgentDocs::Project => {
            run_cached_action(workdir, "disable")?;
            Ok(None)
        }
    }
}

fn run_cached_action(workdir: &Workdir, action: &str) -> Result<bool> {
    let directory = workdir.git(&["rev-parse", "--absolute-git-dir"])?;
    let script = format!("{directory}/tod-overlay");
    let output = if let Workdir::Host(_) = workdir {
        if !Path::new(&script).try_exists()? {
            return Ok(false);
        }
        workdir.output(&script, &[action])?
    } else {
        workdir.output(
            "sh",
            &[
                "-c",
                "if test -x \"$1\"; then exec \"$1\" \"$2\"; fi",
                "tod-overlay",
                &script,
                action,
            ],
        )?
    };
    checked(&output, "set the project guidance overlay mode")?;
    Ok(true)
}

/// Only per-node locations carry overlays. Shared project checkouts remain
/// the source for other tasks and for independent Git work.
pub fn ensure_node(fleet: &FleetStore, node: &str, workdir: &Workdir) -> Result<Option<String>> {
    match node_mode(fleet, node, workdir)? {
        Some(mode) => ensure_mode(fleet.paths().root(), workdir, mode),
        None => Ok(None),
    }
}

pub fn applied_node(fleet: &FleetStore, node: &str, workdir: &Workdir) -> Result<Option<String>> {
    if node_mode(fleet, node, workdir)? == Some(AgentDocs::Overlay) {
        return applied_commit(workdir);
    }
    Ok(None)
}

fn node_mode(fleet: &FleetStore, node: &str, workdir: &Workdir) -> Result<Option<AgentDocs>> {
    let Some(files) = fleet.resolve_files_for_node(node)? else {
        return Ok(None);
    };
    let mode = files.agent_docs;
    let matches = files.per_node()
        && files
            .location
            .and_then(|location| location.directory())
            .is_some_and(|dir| dir.same_location(workdir));
    Ok(matches.then_some(mode))
}

pub fn apply(overlay: &Overlay, workdir: &Workdir) -> Result<String> {
    let head = overlay.head()?;
    if applied_commit(workdir)?.as_deref() == Some(&head) {
        return Ok(head);
    }
    let bundle = render_bundle(overlay)?;
    install(workdir, &bundle)?;
    Ok(bundle.commit)
}

pub(super) fn render_bundle(overlay: &Overlay) -> Result<Rendered> {
    let claude = render(overlay, AgentPlatform::Claude)?;
    let codex = render(overlay, AgentPlatform::OpenAi)?;
    ensure!(
        claude.commit == codex.commit,
        "the overlay changed while it was being rendered"
    );
    let mut unified = claude.unified.clone();
    unified.extend(codex.unified.clone());
    for (path, bytes) in &claude.files {
        let Some(counterpart) = super::render::codex_counterpart(path) else {
            continue;
        };
        let Some(other) = codex.files.get(&counterpart) else {
            continue;
        };
        if unified.contains_key(path) {
            continue;
        }
        if let Some(both) = super::render::unify(path, bytes, other)? {
            unified.insert(counterpart, both.clone());
            unified.insert(path.clone(), both);
        }
    }
    let mut bundle = claude;
    bundle.files.extend(codex.files);
    bundle.removed.extend(codex.removed);
    bundle.unified = unified;
    bundle
        .removed
        .retain(|file| !bundle.files.contains_key(file));
    Ok(bundle)
}

pub(crate) fn install(workdir: &Workdir, payload: &Rendered) -> Result<()> {
    let directory = workdir.git(&["rev-parse", "--absolute-git-dir"])?;
    let stage = format!("{directory}/tod-overlay-stage-{}", uuid::Uuid::new_v4());
    let state = format!("{directory}/{STATE}");
    let archive = tempfile::NamedTempFile::new()?;
    let bytes = payload_archive(payload)?;
    fs::write(archive.path(), &bytes)?;

    let result = match workdir {
        Workdir::Host(path) => Command::new("sh")
            .current_dir(path)
            .args(["-c", INSTALL, "tod-overlay", &stage, "-", &state])
            .stdin(fs::File::open(archive.path())?)
            .output()?,
        Workdir::Container { container, path } => {
            let exec = ContainerExec::connect(container)?;
            let mut command = Command::new(docker_bin());
            command.args(["exec", "-i", "-w", path]);
            if let Some(user) = exec.user {
                command.args(["-u", &user]);
            }
            command
                .arg(exec.id)
                .args(["sh", "-c", INSTALL, "tod-overlay", &stage, "-", &state])
                .stdin(Stdio::from(fs::File::open(archive.path())?))
                .output()?
        }
        Workdir::Sandbox { sandbox, .. } => {
            let remote = format!("{stage}.tar");
            SandboxExec::new(sandbox).upload_compressed(&remote, &bytes, "0600")?;
            workdir.output(
                "sh",
                &["-c", INSTALL, "tod-overlay", &stage, &remote, &state],
            )?
        }
    };
    checked(&result, "apply project guidance overlay")
}

pub(crate) fn payload_archive(payload: &Rendered) -> Result<Vec<u8>> {
    let root = tempfile::tempdir()?;
    for (path, bytes) in payload_files(payload)? {
        let dest = root.path().join(path);
        fs::create_dir_all(dest.parent().context("overlay file has no directory")?)?;
        fs::write(dest, bytes)?;
    }
    let out = Command::new("tar")
        .args(["-cf", "-", "-C"])
        .arg(root.path())
        .arg(".")
        .output()?;
    checked(&out, "pack rendered overlay")?;
    Ok(out.stdout)
}

pub(super) fn payload_files(payload: &Rendered) -> Result<Vec<(String, Vec<u8>)>> {
    let mut files = vec![
        (
            "commit".into(),
            format!("{}\n", payload.commit).into_bytes(),
        ),
        ("tod-overlay".into(), APPLY.as_bytes().to_vec()),
    ];
    let mut index = String::new();
    for (path, contents) in &payload.files {
        let (repo, relative) = payload_path(payload, path)?;
        files.push((format!("files/{path}"), contents.clone()));
        index.push_str(&format!("{repo}\tcopy\t{relative}\n"));
    }
    for (path, contents) in &payload.unified {
        validate_path(path)?;
        files.push((format!("unified/{path}"), contents.clone()));
    }
    for path in &payload.removed {
        let (repo, relative) = payload_path(payload, path)?;
        index.push_str(&format!("{repo}\tremove\t{relative}\n"));
    }
    files.push(("paths".into(), index.into_bytes()));
    Ok(files)
}

fn payload_path<'a>(payload: &'a Rendered, path: &'a str) -> Result<(&'a str, &'a str)> {
    validate_path(path)?;
    Ok(payload
        .repositories
        .iter()
        .filter_map(|repo| {
            path.strip_prefix(repo)?
                .strip_prefix('/')
                .map(|rest| (repo.as_str(), rest))
        })
        .max_by_key(|(repo, _)| repo.len())
        .unwrap_or((PROJECT_ROOT, path)))
}

/// Keep branch moves on the same Git path in every place. A submodule
/// operation lifts the owning checkout's payload, which also manages the
/// submodule, and passes Git the original working directory and arguments.
pub(crate) fn git_with_overlay(
    workdir: &Workdir,
    args: &[&str],
    limit: Option<std::time::Duration>,
) -> Result<Option<Output>> {
    let Some(root) = overlay_root(workdir)? else {
        return Ok(None);
    };
    let git_dir = root.git(&["rev-parse", "--absolute-git-dir"])?;
    let script = format!("{git_dir}/tod-overlay");
    let target = workdir.path_text();
    let mut launch = vec!["git-at", target.as_str()];
    launch.extend(args);
    if let Workdir::Host(_) = &root {
        if !Path::new(&script).try_exists()? {
            return Ok(None);
        }
        return root.output(&script, &launch).map(Some);
    }
    let mut remote = vec![
        "-c",
        "if test -x \"$1\"; then script=$1; shift; exec \"$script\" \"$@\"; fi; shift; shift; cwd=$1; shift; exec git -c safe.directory='*' -C \"$cwd\" \"$@\"",
        "tod-overlay",
        script.as_str(),
    ];
    remote.extend(launch);
    match limit {
        Some(limit) => root.output_within(limit, "sh", &remote),
        None => root.output("sh", &remote),
    }
    .map(Some)
}

pub(super) fn overlay_root(workdir: &Workdir) -> Result<Option<Workdir>> {
    let top = workdir.git_output(&["rev-parse", "--show-toplevel"])?;
    if !top.status.success() {
        return Ok(None);
    }
    let mut root = workdir.at(std::str::from_utf8(&top.stdout)?.trim());
    loop {
        let outer = root.git(&["rev-parse", "--show-superproject-working-tree"])?;
        if outer.is_empty() {
            break;
        }
        let parent = root.at(&outer);
        ensure!(
            !parent.same_location(&root),
            "Git returned {root} as its own superproject"
        );
        root = parent;
    }
    Ok(Some(root))
}

fn checked(out: &Output, operation: &str) -> Result<()> {
    ensure!(
        out.status.success(),
        "{operation}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::GithubRepo;

    fn commit(repo: &Workdir, message: &str) -> Result<()> {
        repo.git(&["add", "--all"])?;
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
        Ok(())
    }

    #[test]
    fn applies_superproject_and_submodule_without_staging_guidance() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-overlay-apply");
        let project_path = root.join("project");
        let sub_path = root.join("sub");
        fs::create_dir_all(&project_path)?;
        fs::create_dir_all(&sub_path)?;
        let project = Workdir::host(&project_path);
        let sub = Workdir::host(&sub_path);
        for (repo, path) in [(&project, &project_path), (&sub, &sub_path)] {
            repo.git(&["init", "--initial-branch=main"])?;
            fs::write(path.join("CLAUDE.md"), "Upstream")?;
            fs::write(path.join("REVIEW.md"), "Upstream review")?;
            commit(repo, "Upstream")?;
        }
        project.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub_path.to_str().unwrap(),
            "lib",
        ])?;
        commit(&project, "Add submodule")?;
        let dir = root.join("worktree");
        project.git(&["worktree", "add", "-b", "fixture", dir.to_str().unwrap()])?;
        let worktree = Workdir::host(&dir);
        worktree.git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
        ])?;
        let overlay = Overlay::create(
            &root,
            &GithubRepo {
                owner: "acme".into(),
                repo: "project".into(),
            },
        )?;
        let mut manifest = overlay.manifest()?;
        manifest
            .repositories
            .insert("lib".into(), Default::default());
        manifest
            .repositories
            .get_mut("lib")
            .unwrap()
            .removed_paths
            .push("REVIEW.md".into());
        overlay.write_manifest(&manifest)?;
        fs::create_dir_all(overlay.path().join("lib"))?;
        for (file, body) in [
            ("CLAUDE.md", "Overlay"),
            ("AGENTS.md", "Codex overlay"),
            ("lib/CLAUDE.md", "Overlay submodule"),
        ] {
            fs::write(overlay.path().join(file), body)?;
        }
        let commit = overlay.commit("Overlay docs")?;
        assert_eq!(apply(&overlay, &worktree)?, commit);
        assert_eq!(applied_commit(&worktree)?, Some(commit));
        assert_eq!(fs::read_to_string(dir.join("CLAUDE.md"))?, "Overlay");
        assert_eq!(
            fs::read_to_string(dir.join("lib/CLAUDE.md"))?,
            "Overlay submodule"
        );
        assert!(!dir.join("lib/REVIEW.md").exists());
        for repo in [&worktree, &worktree.join("lib")] {
            assert_eq!(repo.git(&["status", "--porcelain"])?, "");
            repo.git(&["add", "--all"])?;
            assert_eq!(repo.git(&["diff", "--cached", "--name-only"])?, "");
        }
        assert_eq!(
            fs::read_to_string(project_path.join("CLAUDE.md"))?,
            "Upstream"
        );
        fs::write(project_path.join("AGENTS.md"), "Unrelated untracked file")?;
        assert!(
            project
                .git(&["status", "--short"])?
                .contains("?? AGENTS.md")
        );
        Ok(())
    }
    /// A project in the vendor-neutral layout (`CLAUDE.md` a link to
    /// `AGENTS.md`, `.claude/skills` a link to `.agents/skills`) gets one file
    /// every platform reads where the two names are one file, and its links
    /// stay links. A project with separate files gets each platform's own.
    #[cfg(unix)]
    #[test]
    fn writes_one_file_where_the_project_links_the_platforms_names() -> Result<()> {
        use std::os::unix::fs::symlink;
        let root = tod_test_util::scratch_dir("tod-overlay-linked");
        let overlay = Overlay::create(
            &root,
            &GithubRepo {
                owner: "acme".into(),
                repo: "linked".into(),
            },
        )?;
        fs::write(
            overlay.path().join("AGENT-DOCS.md"),
            "Shared\n<!-- tod:claude -->\nClaude\n<!-- tod:end -->\n<!-- tod:codex -->\nCodex\n<!-- tod:end -->\n",
        )?;
        let skill = overlay.path().join(".agents/skills/dev");
        fs::create_dir_all(&skill)?;
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: dev\ndescription: local checks\n---\nRun the checks.\n",
        )?;
        overlay.commit("Overlay docs")?;

        let linked_path = root.join("linked");
        fs::create_dir_all(linked_path.join(".agents/skills/dev"))?;
        fs::create_dir_all(linked_path.join(".claude"))?;
        let linked = Workdir::host(&linked_path);
        linked.git(&["init", "--initial-branch=main"])?;
        fs::write(linked_path.join("AGENTS.md"), "Upstream")?;
        symlink("AGENTS.md", linked_path.join("CLAUDE.md"))?;
        symlink("../.agents/skills", linked_path.join(".claude/skills"))?;
        fs::write(
            linked_path.join(".agents/skills/dev/SKILL.md"),
            "---\nname: dev\ndescription: upstream\n---\nUpstream.\n",
        )?;
        commit(&linked, "Upstream")?;

        apply(&overlay, &linked)?;
        assert!(fs::symlink_metadata(linked_path.join("CLAUDE.md"))?.file_type().is_symlink());
        assert!(fs::symlink_metadata(linked_path.join(".claude/skills"))?.file_type().is_symlink());
        assert_eq!(
            fs::read_to_string(linked_path.join("AGENTS.md"))?,
            "Shared\nClaude\nCodex\n"
        );
        let skill = fs::read_to_string(linked_path.join(".agents/skills/dev/SKILL.md"))?;
        assert!(skill.contains("disable-model-invocation: true"), "{skill}");
        assert!(skill.contains("description: local checks"), "{skill}");
        assert!(
            fs::read_to_string(linked_path.join(".agents/skills/dev/agents/openai.yaml"))?
                .contains("allow_implicit_invocation: false")
        );
        assert_eq!(linked.git(&["status", "--porcelain"])?, "");
        assert!(
            managed_paths(&linked)?[PROJECT_ROOT]
                .iter()
                .all(|path| !path.starts_with(".claude/skills/") && path != "CLAUDE.md")
        );
        run_cached_action(&linked, "disable")?;
        assert_eq!(fs::read_to_string(linked_path.join("AGENTS.md"))?, "Upstream");
        assert!(fs::symlink_metadata(linked_path.join("CLAUDE.md"))?.file_type().is_symlink());
        assert!(!linked_path.join(".agents/skills/dev/agents/openai.yaml").exists());
        assert_eq!(linked.git(&["status", "--porcelain"])?, "");
        // Applying again from the saved state resolves the links again (as a
        // checkout that changes the project's layout does).
        run_cached_action(&linked, "enable")?;
        assert_eq!(
            fs::read_to_string(linked_path.join("AGENTS.md"))?,
            "Shared\nClaude\nCodex\n"
        );
        run_cached_action(&linked, "disable")?;

        // Seeding from the linked layout keeps the documents, not their links.
        linked.git(&["remote", "add", "origin", "https://github.com/acme/seeded.git"])?;
        let seeded = crate::overlay::seed(&root.join("seed-root"), &linked, None)?;
        assert!(seeded.path().join("AGENTS.md").is_file());
        assert!(seeded.path().join(".agents/skills/dev/SKILL.md").is_file());
        assert!(!seeded.path().join("CLAUDE.md").exists());
        assert!(!seeded.path().join(".claude/skills").exists());

        let split_path = root.join("split");
        fs::create_dir_all(&split_path)?;
        let split = Workdir::host(&split_path);
        split.git(&["init", "--initial-branch=main"])?;
        fs::write(split_path.join("CLAUDE.md"), "Upstream")?;
        commit(&split, "Upstream")?;
        apply(&overlay, &split)?;
        assert_eq!(fs::read_to_string(split_path.join("CLAUDE.md"))?, "Shared\nClaude\n");
        assert_eq!(fs::read_to_string(split_path.join("AGENTS.md"))?, "Shared\nCodex\n");
        assert!(split_path.join(".claude/skills/dev/SKILL.md").is_file());
        assert!(split_path.join(".agents/skills/dev/SKILL.md").is_file());
        Ok(())
    }

    #[test]
    fn ensure_refreshes_committed_guidance_and_preserves_the_previous_apply_on_conflict()
    -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-overlay-refresh");
        let checkout = root.join("checkout");
        fs::create_dir_all(&checkout)?;
        let worktree = Workdir::host(&checkout);
        worktree.git(&["init", "--initial-branch=main"])?;
        fs::write(checkout.join("CLAUDE.md"), "Project")?;
        commit(&worktree, "Project rules")?;
        worktree.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/fixture.git",
        ])?;
        let overlay = crate::overlay::seed(&root, &worktree, None)?;
        let first = ensure(&root, &worktree)?.unwrap();
        assert_eq!(ensure(&root, &worktree)?, Some(first.clone()));
        fs::write(overlay.path().join("CLAUDE.md"), "Changed overlay")?;
        assert_eq!(ensure(&root, &worktree)?, Some(first.clone()));
        let second = overlay.commit("Changed overlay")?;
        assert_eq!(ensure(&root, &worktree)?, Some(second.clone()));
        assert_eq!(
            fs::read_to_string(checkout.join("CLAUDE.md"))?,
            "Changed overlay"
        );
        fs::write(checkout.join("AGENTS.md"), "Manual file")?;
        fs::write(overlay.path().join("AGENTS.md"), "New overlay file")?;
        overlay.commit("Add Codex guidance")?;
        assert!(ensure(&root, &worktree).is_err());
        assert_eq!(applied_commit(&worktree)?, Some(second));
        assert_eq!(
            fs::read_to_string(checkout.join("CLAUDE.md"))?,
            "Changed overlay"
        );
        assert_eq!(
            fs::read_to_string(checkout.join("AGENTS.md"))?,
            "Manual file"
        );
        Ok(())
    }

    #[test]
    fn opting_out_lifts_without_reintroducing_guidance_during_a_merge() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-overlay-project-mode");
        let checkout = root.join("checkout");
        fs::create_dir_all(&checkout)?;
        let worktree = Workdir::host(&checkout);
        worktree.git(&["init", "--initial-branch=main"])?;
        fs::write(checkout.join("CLAUDE.md"), "Project guidance")?;
        commit(&worktree, "Project guidance")?;
        let overlay = Overlay::create(
            &root,
            &GithubRepo {
                owner: "acme".into(),
                repo: "fixture".into(),
            },
        )?;
        fs::write(overlay.path().join("CLAUDE.md"), "Overlay guidance")?;
        let revision = overlay.commit("Overlay guidance")?;
        apply(&overlay, &worktree)?;
        assert_eq!(ensure_mode(&root, &worktree, AgentDocs::Project)?, None);
        worktree.git(&["merge", "--no-edit", "HEAD"])?;
        assert_eq!(applied_commit(&worktree)?, None);
        assert_eq!(
            fs::read_to_string(checkout.join("CLAUDE.md"))?,
            "Project guidance"
        );
        let offline = root.join("offline");
        assert_eq!(
            ensure_mode(&offline, &worktree, AgentDocs::Overlay)?,
            Some(revision)
        );
        assert_eq!(
            fs::read_to_string(checkout.join("CLAUDE.md"))?,
            "Overlay guidance"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn lifts_for_a_merge_and_a_checkout_hook_repairs_an_abandoned_lift() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = tod_test_util::scratch_dir("tod-overlay-merge");
        let project_path = root.join("project");
        fs::create_dir_all(&project_path)?;
        let project = Workdir::host(&project_path);
        project.git(&["init", "--initial-branch=main"])?;
        fs::write(project_path.join("CLAUDE.md"), "Original guidance")?;
        commit(&project, "Original")?;
        let fixture_path = root.join("worktree");
        project.git(&[
            "worktree",
            "add",
            "-b",
            "feature",
            fixture_path.to_str().unwrap(),
        ])?;
        let fixture = Workdir::host(&fixture_path);
        let old_hook = project_path.join(".git/hooks/post-checkout");
        fs::write(
            &old_hook,
            "#!/bin/sh\nprintf 'checked out\\n' > \"$(git rev-parse --absolute-git-dir)/old-hook-ran\"\n",
        )?;
        fs::set_permissions(&old_hook, fs::Permissions::from_mode(0o755))?;
        fs::write(project_path.join("CLAUDE.md"), "Upstream after merge")?;
        commit(&project, "Upstream guidance update")?;
        let overlay = Overlay::create(
            &root,
            &GithubRepo {
                owner: "acme".into(),
                repo: "fixture".into(),
            },
        )?;
        fs::write(overlay.path().join("CLAUDE.md"), "Overlay guidance")?;
        let revision = overlay.commit("Fixture overlay")?;
        apply(&overlay, &fixture)?;
        let git_dir = fixture.git(&["rev-parse", "--absolute-git-dir"])?;
        let script = format!("{git_dir}/tod-overlay");
        let merged = fixture.output(&script, &["merge", "--ff-only", "main"])?;
        checked(&merged, "merge with overlay lifted")?;
        assert_eq!(
            fs::read_to_string(fixture_path.join("CLAUDE.md"))?,
            "Overlay guidance"
        );
        assert_eq!(
            fixture.git(&["show", "HEAD:CLAUDE.md"])?,
            "Upstream after merge"
        );
        assert_eq!(applied_commit(&fixture)?, Some(revision.clone()));
        let abandoned = fixture.output(
            "sh",
            &["-c", "\"$1\" lift && kill -KILL $$", "fixture", &script],
        )?;
        assert!(!abandoned.status.success());
        assert_eq!(applied_commit(&fixture)?, None);
        assert_eq!(
            fs::read_to_string(fixture_path.join("CLAUDE.md"))?,
            "Upstream after merge"
        );
        fixture.git(&["checkout", "--detach", "HEAD"])?;
        assert_eq!(applied_commit(&fixture)?, Some(revision));
        assert_eq!(
            fs::read_to_string(fixture_path.join("CLAUDE.md"))?,
            "Overlay guidance"
        );
        assert!(
            std::path::Path::new(&git_dir)
                .join("old-hook-ran")
                .is_file()
        );
        Ok(())
    }

    fn remote_fixture(place: Workdir) -> Result<()> {
        let data = tod_test_util::scratch_dir("tod-remote-overlay");
        let out = place.output("mktemp", &["-d", "/tmp/tod-overlay-fixture.XXXXXX"])?;
        checked(&out, "create remote overlay fixture")?;
        let path = std::str::from_utf8(&out.stdout)?.trim();
        ensure!(
            path.starts_with("/tmp/tod-overlay-fixture."),
            "unexpected fixture directory {path}"
        );
        let checkout = place.at(path);
        let check = || -> Result<()> {
            checkout.git(&["init", "--initial-branch=main"])?;
            let setup =
                checkout.output("sh", &["-c", "printf 'Project guidance\n' > CLAUDE.md"])?;
            checked(&setup, "write remote fixture")?;
            commit(&checkout, "Fixture guidance")?;
            let overlay = Overlay::create(
                &data,
                &GithubRepo {
                    owner: "acme".into(),
                    repo: "fixture".into(),
                },
            )?;
            fs::write(overlay.path().join("CLAUDE.md"), "Overlay guidance\n")?;
            fs::write(overlay.path().join("AGENTS.md"), "Codex guidance\n")?;
            let hash = overlay.commit("Fixture overlay")?;
            assert_eq!(apply(&overlay, &checkout)?, hash);
            let files = checkout.output("cat", &["CLAUDE.md", "AGENTS.md"])?;
            checked(&files, "read remote overlay")?;
            assert_eq!(files.stdout, b"Overlay guidance\nCodex guidance\n");
            checkout.git(&["add", "-A"])?;
            assert_eq!(checkout.git(&["status", "--porcelain"])?, "");
            Ok(())
        };
        let checked_fixture = check();
        let removed = place.output("rm", &["-rf", "--", path])?;
        checked(&removed, "remove remote overlay fixture")?;
        checked_fixture
    }

    #[test]
    fn applies_one_archive_in_a_dev_container() -> Result<()> {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            eprintln!("skipped: set TOD_TEST_DEV_CONTAINER");
            return Ok(());
        };
        remote_fixture(Workdir::container(container, "/tmp"))
    }

    #[test]
    fn applies_one_archive_in_a_sandbox() -> Result<()> {
        let (Ok(sandbox), Ok(data_root)) = (
            std::env::var("TOD_TEST_SANDBOX"),
            std::env::var("TOD_TEST_SANDBOX_ROOT"),
        ) else {
            eprintln!("skipped: set TOD_TEST_SANDBOX and TOD_TEST_SANDBOX_ROOT");
            return Ok(());
        };
        crate::fleet::sandbox::set_data_root(&std::fs::canonicalize(data_root)?);
        remote_fixture(Workdir::sandbox(sandbox, "/tmp"))
    }
}
