//! The daemon's own copy of `tod-cli`.
//!
//! The daemon outlives the build it was made from: a deploy replaces the
//! installed `tod-cli` and may restart the daemon only hours later. Until then
//! its agents ran the new `tod-cli`. When the schema changed between the two, that
//! cannot read the database itself and the old daemon refuses it
//! (`tod_core::direct_store::through_daemon`), so finished work could not be
//! recorded and the runs stopped as "no progress" (ENG-3765 and six more nodes
//! on 2026-12-14). The daemon runs from a copy for the same reason
//! (`doc/agentd.md`, "Run from a copy"); this is the same for its `tod-cli`.

use anyhow::{Context, Result, bail};
use std::path::Path;
use tod_store::install::PROGRAM_DIR_FILE;

/// Puts `installed` at `copy`, once it has said it is of build `stamp`.
/// `Ok(false)` when no `tod-cli` is installed (tests); an error, with nothing
/// at `copy` changed, when it is of another build or cannot be copied.
pub fn pin(installed: &Path, copy: &Path, stamp: &str) -> Result<bool> {
    if !installed.is_file() {
        return Ok(false);
    }
    let dir = copy.parent().context("the tod-cli copy has no directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    // Named per process, and ending as the program does: Windows runs only `.exe`.
    let tmp = dir.join(format!("partial-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX));
    let result = place(installed, &tmp, copy, stamp);
    if result.is_err() && tmp.exists() {
        std::fs::remove_file(&tmp).with_context(|| format!("remove {}", tmp.display()))?;
    }
    result.map(|()| true)
}

fn place(installed: &Path, tmp: &Path, copy: &Path, stamp: &str) -> Result<()> {
    if tmp.exists() {
        std::fs::remove_file(tmp).with_context(|| format!("remove {}", tmp.display()))?;
    }
    // A hard link where there can be one, as for the daemon's own copy
    // (`tod_agentd_client::client`): builds replace the file, never write into it.
    let linked = cfg!(unix) && std::fs::hard_link(installed, tmp).is_ok();
    if !linked {
        std::fs::copy(installed, tmp).with_context(|| format!("copy {}", installed.display()))?;
    }
    // The copy is asked, not the installed one: a build may replace that in between.
    let out = std::process::Command::new(tmp)
        .arg("--daemon-stamp")
        .output()
        .with_context(|| format!("run the copy of {}", installed.display()))?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || said != stamp {
        bail!(
            "{} is of a different build than this daemon ({stamp}): it said {said:?} {}",
            installed.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    // Where its bundles are, for whoever runs it without `TOD_PROGRAM_DIR`.
    let from = installed.parent().and_then(Path::to_str).context("the directory of tod-cli is not valid UTF-8")?;
    let note = copy.with_file_name(PROGRAM_DIR_FILE);
    std::fs::write(&note, from).with_context(|| format!("write {}", note.display()))?;
    std::fs::rename(tmp, copy).with_context(|| format!("replace {}", copy.display()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Installs a `tod-cli` of build `stamp` as a build does: by replacing the file.
    fn install(at: &Path, stamp: &str) {
        let new = at.with_extension("new");
        std::fs::write(&new, format!("#!/bin/sh\necho {stamp}\n")).unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&new, at).unwrap();
    }

    fn says(cli: &Path) -> String {
        let out = std::process::Command::new(cli).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn a_rebuild_leaves_the_daemons_copy_until_the_next_daemon_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let (installed, copy) = (dir.path().join("tod-cli"), dir.path().join("daemon/cli/tod-cli"));
        install(&installed, "old");
        assert!(pin(&installed, &copy, "old").unwrap());
        install(&installed, "new");
        assert_eq!(says(&copy), "old", "the running daemon's agents keep their build");
        assert!(pin(&installed, &copy, "new").unwrap());
        assert_eq!(says(&copy), "new");
        assert_eq!(std::fs::read_to_string(copy.with_file_name(PROGRAM_DIR_FILE)).unwrap(), dir.path().to_str().unwrap());
    }

    #[test]
    fn another_build_is_refused_and_nothing_is_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let (installed, copy) = (dir.path().join("tod-cli"), dir.path().join("cli/tod-cli"));
        install(&installed, "new");
        let err = pin(&installed, &copy, "old").unwrap_err().to_string();
        assert!(err.contains("different build"), "{err}");
        assert_eq!(std::fs::read_dir(dir.path().join("cli")).unwrap().count(), 0);
    }

    #[test]
    fn no_installed_cli_pins_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!pin(&dir.path().join("tod-cli"), &dir.path().join("cli/tod-cli"), "x").unwrap());
    }
}
