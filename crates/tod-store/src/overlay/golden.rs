use std::path::Path;

use anyhow::{Context, Result, ensure};

use super::apply::{STATE, payload_files, render_bundle};
use super::{Overlay, PROJECT_ROOT, valid_commit};
use crate::fleet::Workdir;
use crate::github::GithubRepo;

const BUNDLE_ROOT: &str = "project-overlays";
pub(super) const BAKED_DIRECTORY: &str = "/opt/tod/project-overlays";

/// Called only when composing the payload for a new managed tod golden.
pub fn tod_golden_bundle(root: &Path, repository: &str) -> Result<Vec<(String, Vec<u8>)>> {
    let (owner, repo) = repository
        .split_once('/')
        .context("golden repository has no owner")?;
    let project = GithubRepo {
        owner: owner.into(),
        repo: repo.into(),
    };
    let mut bundle = vec![(format!("{BUNDLE_ROOT}/current"), Vec::new())];
    if let Some(overlay) = Overlay::open(root, &project)?
        && overlay.manifest()?.repositories[PROJECT_ROOT]
            .reconciled_commit
            .is_some()
    {
        let rendered = render_bundle(&overlay)?;
        bundle[0].1 = format!(
            "{}\n{}\n",
            project.to_string().to_ascii_lowercase(),
            rendered.commit
        )
        .into_bytes();
        for (path, bytes) in payload_files(&rendered)? {
            bundle.push((format!("{BUNDLE_ROOT}/{}/{path}", rendered.commit), bytes));
        }
    }
    Ok(bundle)
}

pub(super) fn might_have_baked(workdir: &Workdir) -> Result<bool> {
    Ok(match workdir {
        Workdir::Host(_) => Path::new(BAKED_DIRECTORY).join("current").try_exists()?,
        Workdir::Sandbox { .. } => true,
        Workdir::Container { .. } => false,
    })
}

const APPLY_BAKED: &str = r#"set -eu
from=$1
project=$2
wanted=$3
stage=$4
state=$5
[ -s "$from/current" ] || exit 0
{
    IFS= read -r repo
    IFS= read -r commit
} < "$from/current"
[ "$repo" = "$project" ] || exit 0
case "$commit" in ''|*[!0-9a-f]*) echo "invalid baked overlay commit" >&2; exit 1 ;; esac
case "${#commit}" in 40|64) ;; *) echo "invalid baked overlay commit length" >&2; exit 1 ;; esac
[ -z "$wanted" ] || [ "$wanted" = "$commit" ] || exit 0
[ "$(cat "$from/$commit/commit")" = "$commit" ] || { echo "baked overlay commit does not match its manifest" >&2; exit 1; }
umask 077
mkdir "$stage"
trap 'test ! -d "$stage" || rm -rf "$stage"' EXIT
cp -R "$from/$commit/." "$stage"
sh "$stage/tod-overlay" install "$stage" "$state" >&2
cat "$state/applied"
"#;

pub(super) fn apply_baked(
    workdir: &Workdir,
    project: &GithubRepo,
    expected: Option<&str>,
    directory: &str,
) -> Result<Option<String>> {
    let git_dir = workdir.git(&["rev-parse", "--absolute-git-dir"])?;
    let project = project.to_string().to_ascii_lowercase();
    let stage = format!("{git_dir}/tod-overlay-baked-{}", uuid::Uuid::new_v4());
    let state = format!("{git_dir}/{STATE}");
    let out = workdir.output(
        "sh",
        &[
            "-c",
            APPLY_BAKED,
            "tod-overlay",
            directory,
            &project,
            expected.unwrap_or(""),
            &stage,
            &state,
        ],
    )?;
    ensure!(
        out.status.success(),
        "apply guidance from the tod golden: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let actual = std::str::from_utf8(&out.stdout)?.trim();
    if actual.is_empty() {
        return Ok(None);
    }
    ensure!(
        valid_commit(actual),
        "invalid applied commit from the tod golden"
    );
    Ok(Some(actual.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fork_uses_only_the_matching_golden_guidance_revision() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-golden-overlay");
        let checkout = root.join("checkout");
        let baked = root.join("baked");
        std::fs::create_dir(&checkout)?;
        let place = Workdir::host(&checkout);
        place.git(&["init", "--initial-branch=main"])?;
        std::fs::write(checkout.join("CLAUDE.md"), "Project guidance")?;
        place.git(&["add", "CLAUDE.md"])?;
        place.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "Fixture",
        ])?;
        place.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/fixture.git",
        ])?;
        let overlay = crate::overlay::seed(&root, &place, None)?;
        std::fs::write(overlay.path().join("CLAUDE.md"), "Baked guidance")?;
        let revision = overlay.commit("Baked fixture")?;
        let bundle = tod_golden_bundle(&root, "acme/fixture")?;
        for (path, bytes) in &bundle {
            let file = baked.join(path.strip_prefix("project-overlays/").unwrap());
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(file, bytes)?;
        }
        let project = GithubRepo {
            owner: "acme".into(),
            repo: "fixture".into(),
        };
        let other = GithubRepo {
            owner: "acme".into(),
            repo: "other".into(),
        };
        let path = baked.to_str().context("non-UTF-8 fixture path")?;
        assert_eq!(apply_baked(&place, &other, None, path)?, None);
        assert_eq!(apply_baked(&place, &project, Some("stale"), path)?, None);
        assert_eq!(
            apply_baked(&place, &project, Some(&revision), path)?,
            Some(revision)
        );
        assert_eq!(
            std::fs::read_to_string(checkout.join("CLAUDE.md"))?,
            "Baked guidance"
        );
        assert_eq!(place.git(&["status", "--porcelain"])?, "");
        Ok(())
    }
}
