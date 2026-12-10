//! Sanitized Git histories for review and lifecycle replay.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use anyhow::{Context, Result, ensure};
use tod_store::improvement_cases::{Evidence, Pin};

mod gate;
pub mod lifecycle;
mod review;
pub use gate::{CRITERION, gate_criterion, is_review_surface};
pub use review::{Model, Provider, Score, review};

pub const DEFAULT_IMAGE: &str = "mcr.microsoft.com/devcontainers/base:bookworm";

pub struct Checkout {
    scratch: tempfile::TempDir,
    image: String,
}

fn git(source: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .arg("--no-replace-objects")
        .arg("-C")
        .arg(source);
    cmd
}

fn success(output: Output, operation: &str) -> Result<Output> {
    ensure!(
        output.status.success(),
        "{operation}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output)
}

fn write_pack(source: &Path, pin: &Pin, output: &Path) -> Result<()> {
    let shallow = success(
        git(source)
            .args(["rev-parse", "--is-shallow-repository"])
            .output()?,
        "checking replay source history",
    )?;
    ensure!(
        shallow.stdout.starts_with(b"false"),
        "the replay source must have full history"
    );
    success(
        git(source)
            .args(["merge-base", "--is-ancestor", &pin.base, &pin.head])
            .output()?,
        "the recorded base must be an ancestor of the recorded head",
    )?;
    let mut pack = git(source)
        .args(["pack-objects", "--revs", "--stdout"])
        .stdin(Stdio::piped())
        .stdout(File::create(output)?)
        .stderr(Stdio::piped())
        .spawn()?;
    writeln!(
        pack.stdin.take().context("Git pack stdin is missing")?,
        "{}",
        pin.head
    )?;
    success(
        pack.wait_with_output()?,
        "packing only the replayed Git history",
    )?;
    Ok(())
}

fn docker(image: &str, root: &Path, readonly: bool) -> Result<Command> {
    let directory = root.canonicalize()?;
    let root = directory
        .to_str()
        .context("the replay path must be UTF-8")?;
    ensure!(!root.contains(','), "the replay path cannot contain commas");
    ensure!(
        !image.starts_with('-') && !image.trim().is_empty(),
        "invalid replay container image"
    );
    let mut mount = format!("type=bind,src={root},dst=/replay");
    if readonly {
        mount.push_str(",readonly");
    }
    let mut cmd = Command::new("docker");
    cmd.args([
        "run",
        "--rm",
        "-i",
        "--pull=never",
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--pids-limit=64",
        "--tmpfs=/tmp",
        "--env=HOME=/tmp",
        "--env=GIT_CONFIG_NOSYSTEM=1",
        "--env=GIT_CONFIG_GLOBAL=/dev/null",
        "--mount",
        &mount,
    ]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let owner = directory.metadata()?;
        cmd.arg("--user")
            .arg(format!("{}:{}", owner.uid(), owner.gid()));
    }
    Ok(cmd)
}

impl Checkout {
    pub fn path(&self) -> PathBuf {
        self.scratch.path().join("workspace")
    }

    pub(crate) fn apply_patch(&self, patch: &str) -> Result<()> {
        let mut cmd = docker(&self.image, &self.path(), false)?;
        let mut child = cmd
            .args([
                "--entrypoint",
                "/usr/bin/git",
                &self.image,
                "-c",
                "safe.directory=*",
                "-C",
                "/replay",
                "apply",
                "--index",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("patch input is missing")?
            .write_all(patch.as_bytes())?;
        success(child.wait_with_output()?, "applying the replay patch")?;
        Ok(())
    }

    /// Read Git evidence in the same isolated filesystem view given to replay.
    pub fn git(&self, repo: &str, args: &[&str]) -> Result<Output> {
        ensure!(
            repo.is_empty() || tod_store::improvement_cases::safe_path(repo),
            "invalid replay repository path"
        );
        let path = format!("/replay/{repo}");
        let mut cmd = docker(&self.image, &self.path(), true)?;
        let output = cmd
            .args(["--entrypoint", "/usr/bin/git", &self.image])
            .args(["-c", "safe.directory=*", "-C", &path])
            .args(args)
            .output()?;
        success(output, "reading isolated replay history")
    }
}

fn verify_directory(root: &Path, relative: &str) -> Result<()> {
    let mut path = root.to_path_buf();
    for component in Path::new(relative).components() {
        path.push(component);
        match fs::symlink_metadata(&path) {
            Ok(entry) => ensure!(
                entry.is_dir() && !entry.file_type().is_symlink(),
                "a replay submodule path is not a directory: {}",
                path.display()
            ),
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&path)?,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

const MATERIALIZE: &str = r#"
cd "$1"
git -c safe.directory='*' init -q --initial-branch=replay --object-format="$2"
git -c safe.directory='*' index-pack --stdin >/dev/null
git -c safe.directory='*' update-ref refs/remotes/origin/main "$3"
git -c safe.directory='*' reset --hard -q "$4"
"#;

/// Build fresh repositories from a pack containing only the recorded heads
/// and their ancestors. The original checkout, later objects and expected
/// findings are never mounted in the network-isolated container.
pub fn prepare(
    evidence: &Evidence,
    sources: &BTreeMap<String, PathBuf>,
    image: &str,
) -> Result<Checkout> {
    evidence.validate()?;
    let checkout = Checkout {
        scratch: tempfile::Builder::new().prefix("tod-replay-").tempdir()?,
        image: image.into(),
    };
    let workspace = checkout.path();
    fs::create_dir(&workspace)?;
    for (index, (repo, pin)) in evidence.repositories.iter().enumerate() {
        let source = sources
            .get(&pin.repository)
            .with_context(|| format!("no local checkout was supplied for {}", pin.repository))?;
        let pack = checkout.scratch.path().join(format!("{index}.pack"));
        write_pack(source, pin, &pack)?;
        verify_directory(&workspace, repo)?;
        let format = if pin.head.len() == 64 {
            "sha256"
        } else {
            "sha1"
        };
        let args = [
            OsString::from(format!("/replay/{repo}")),
            format.into(),
            pin.base.as_str().into(),
            pin.head.as_str().into(),
        ];
        let output = docker(image, &workspace, false)?
            .args([
                "--entrypoint",
                "/bin/sh",
                image,
                "-eu",
                "-c",
                MATERIALIZE,
                "materialize",
            ])
            .args(args)
            .stdin(File::open(&pack)?)
            .output()?;
        success(
            output,
            "materializing the replay checkout in the isolated container",
        )?;
        fs::remove_file(pack)?;
    }
    Ok(checkout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::improvement_cases::Finding;

    fn git_text(repo: &Path, args: &[&str]) -> Result<String> {
        let output = success(git(repo).args(args).output()?, "fixture Git command")?;
        Ok(String::from_utf8(output.stdout)?.trim().into())
    }

    #[test]
    #[ignore = "requires a locally cached replay container image"]
    fn replay_container_cannot_see_the_later_fix_or_source_checkout() -> Result<()> {
        let source = tempfile::tempdir()?;
        let root = source.path();
        git_text(root, &["init", "-q", "-b", "main"])?;
        git_text(root, &["config", "user.name", "Fixture"])?;
        git_text(root, &["config", "user.email", "fixture@example.invalid"])?;
        fs::write(root.join("input.txt"), "base")?;
        git_text(root, &["add", "input.txt"])?;
        git_text(root, &["commit", "-qm", "base"])?;
        let base = git_text(root, &["rev-parse", "HEAD"])?;
        fs::write(root.join("input.txt"), "missed")?;
        git_text(root, &["commit", "-qam", "reviewed"])?;
        let head = git_text(root, &["rev-parse", "HEAD"])?;
        fs::write(root.join("input.txt"), "fixed")?;
        git_text(root, &["commit", "-qam", "later fix"])?;
        let fix = git_text(root, &["rev-parse", "HEAD"])?;
        let evidence = Evidence {
            repositories: BTreeMap::from([(
                "".into(),
                Pin {
                    repository: "fixture/source".into(),
                    base,
                    head: head.clone(),
                },
            )]),
            platform: Some("claude".into()),
            brief: "Review fixture".into(),
            expected: vec![Finding {
                path: "input.txt".into(),
                line: Some(1),
                summary: "withheld finding".into(),
            }],
        };
        let checkout = prepare(
            &evidence,
            &BTreeMap::from([("fixture/source".into(), root.into())]),
            DEFAULT_IMAGE,
        )?;
        let refs = String::from_utf8(checkout.git("", &["rev-list", "--all"])?.stdout)?;
        assert!(refs.lines().any(|sha| sha == head));
        assert!(!refs.lines().any(|sha| sha == fix));
        assert!(checkout.git("", &["cat-file", "-e", &fix]).is_err());
        assert!(checkout.git("", &["remote", "get-url", "origin"]).is_err());
        assert!(
            !checkout
                .path()
                .join(".git/objects/info/alternates")
                .exists()
        );
        assert_eq!(
            fs::read_to_string(checkout.path().join("input.txt"))?,
            "missed"
        );
        Ok(())
    }
}
