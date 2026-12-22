//! Cross-platform install bootstrap (`install.toml` under the OS app config dir),
//! and which folder may become the data root on a first run.

use anyhow::{Context, Result, bail};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub use tod_store::install::*;

/// The folder `typed` names, if tod can keep its data there: absolute (`~` is
/// the home folder), an existing folder or one that can be made, and writable.
/// The error is the reason to show the user. Nothing is created: the only write
/// is a probe file, removed at once.
pub fn check_data_root(typed: &str) -> Result<PathBuf> {
    check_with_home(typed, dirs::home_dir().as_deref())
}

fn check_with_home(typed: &str, home: Option<&Path>) -> Result<PathBuf> {
    let typed = typed.trim();
    if typed.is_empty() {
        bail!("Enter a folder.");
    }
    let path = match typed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with(['/', std::path::MAIN_SEPARATOR]) => {
            let home = home.context("tod could not find your home folder. Type the full path instead of ~.")?;
            home.join(rest.trim_start_matches(['/', std::path::MAIN_SEPARATOR]))
        }
        _ => PathBuf::from(typed),
    };
    if !path.is_absolute() {
        bail!("Type the full path of the folder, starting from the top of the disk or from ~.");
    }
    // The folder itself, else the nearest one above it that exists.
    let mut existing = path.as_path();
    loop {
        match std::fs::metadata(existing) {
            Ok(found) if found.is_dir() => break,
            Ok(_) => bail!("{} is a file, not a folder.", existing.display()),
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                if existing.is_symlink() {
                    bail!("{} is a link to something that is not there.", existing.display());
                }
                existing = existing.parent().with_context(|| format!("{} is not on a disk that is there.", path.display()))?;
            }
            Err(error) => bail!("tod cannot open {}: {error}.", existing.display()),
        }
    }
    let path = tod_store::fleet::paths::normalize_absolute(&path)?;
    if home.is_some_and(|home| tod_store::fleet::paths::normalize_absolute(home).is_ok_and(|home| home == path)) {
        bail!("That is your home folder. Choose a folder of its own for tod's data, such as {}.", path.join("tod-data").display());
    }
    if let Err(error) = tempfile::Builder::new().prefix(".tod-check-").tempfile_in(existing).and_then(tempfile::NamedTempFile::close) {
        // The probe's own name says nothing to the user.
        let why = std::io::Error::from(error.kind());
        if existing == path {
            bail!("tod cannot write in {}: {why}.", existing.display());
        }
        bail!("tod cannot make a folder in {}: {why}.", existing.display());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(typed: &str, home: Option<&Path>) -> String {
        format!("{:#}", check_with_home(typed, home).expect_err("refused"))
    }

    #[test]
    fn a_folder_is_taken_and_nothing_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        assert_eq!(check_with_home(&format!("  {} ", base.display()), None).unwrap(), base);
        let new = base.join("a/b");
        assert_eq!(check_with_home(&new.display().to_string(), None).unwrap(), new);
        assert_eq!(check_with_home("~/tod-data", Some(&base)).unwrap(), base.join("tod-data"));
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0, "a check leaves nothing behind");
    }

    #[test]
    fn a_folder_is_refused_with_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let file = base.join("notes.txt");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(refused("  ", None), "Enter a folder.");
        assert!(refused("tod-data", None).contains("full path"));
        assert!(refused("~", Some(&base)).contains("home folder"));
        assert!(refused("~/x", None).contains("home folder"));
        let is_file = format!("{} is a file, not a folder.", file.display());
        assert_eq!(refused(&file.display().to_string(), None), is_file);
        assert_eq!(refused(&file.join("inside").display().to_string(), None), is_file);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        std::os::unix::fs::symlink(base.join("gone"), base.join("link")).unwrap();
        assert!(refused(&base.join("link").display().to_string(), None).contains("not there"));
        let locked = base.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        if tempfile::tempfile_in(&locked).is_ok() {
            return; // Running as root: nothing is unwritable.
        }
        assert!(refused(&locked.display().to_string(), None).contains("cannot write in"));
        assert!(refused(&locked.join("new").display().to_string(), None).contains("cannot make a folder in"));
    }
}
