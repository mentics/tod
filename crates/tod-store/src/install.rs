//! Cross-platform install bootstrap (`install.toml` under the OS app config dir).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const INSTALL_VERSION: u32 = 1;

/// Env var overriding the app config directory that holds `install.toml`.
/// Tests must set this so they never touch the user's real bootstrap file.
pub const TOD_CONFIG_DIR_ENV: &str = "TOD_CONFIG_DIR";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallConfig {
    pub data_root: PathBuf,
    #[serde(default = "default_version")]
    pub version: u32,
}

fn default_version() -> u32 {
    INSTALL_VERSION
}

/// App config directory: `{TOD_CONFIG_DIR}` if set, else the OS-standard `…/tod/`.
pub fn app_config_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(TOD_CONFIG_DIR_ENV).filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    dirs::config_dir()
        .map(|dir| dir.join("tod"))
        .context("failed to resolve OS config directory")
}

/// Env var overriding where tod installs agent adapters for itself.
pub const TOD_ADAPTERS_DIR_ENV: &str = "TOD_ADAPTERS_DIR";

/// Where tod installs Claude's ACP adapter for itself, when the user chooses
/// that over a global install: `{TOD_ADAPTERS_DIR}/claude-agent-acp`, else
/// under the OS's local (not roaming) data directory. One per machine, not
/// per data root, so data roots share it.
pub fn claude_adapter_dir() -> Option<PathBuf> {
    adapter_dir("claude-agent-acp")
}

pub fn codex_adapter_dir() -> Option<PathBuf> {
    adapter_dir("codex-acp")
}

fn adapter_dir(name: &str) -> Option<PathBuf> {
    let base = match std::env::var_os(TOD_ADAPTERS_DIR_ENV).filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => dirs::data_local_dir()?.join("tod").join("adapters"),
    };
    Some(base.join(name))
}

/// The environment variable the daemon is started with: the directory of the
/// installed programs, since it runs from a copy (`doc/agentd.md`) and the
/// directory it runs from holds none of its siblings.
pub const TOD_PROGRAM_DIR_ENV: &str = "TOD_PROGRAM_DIR";

/// The directory the tod programs are installed in (`tod-cli`, `process/`,
/// `media/`, the Zed shim): `TOD_PROGRAM_DIR`, else [`executable_dir`].
pub fn program_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(TOD_PROGRAM_DIR_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    executable_dir()
}

/// The directory the running executable was installed in: the one it was
/// copied from when [`PROGRAM_DIR_FILE`] beside it names one, else its own.
pub fn executable_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|exe| exe.parent().map(installed_dir))
}

/// The file beside a copied program that names the directory it was copied
/// from. The daemon's copy of `tod-cli` (`tod_agentd::pinned_cli`) is also run
/// by the app's agents and from terminals, which set no `TOD_PROGRAM_DIR`.
pub const PROGRAM_DIR_FILE: &str = "program-dir";

fn installed_dir(dir: &Path) -> PathBuf {
    match std::fs::read_to_string(dir.join(PROGRAM_DIR_FILE)) {
        Ok(source) => PathBuf::from(source),
        Err(_) => dir.to_path_buf(),
    }
}

/// Suggested default data root on first launch (same directory as `install.toml`).
pub fn default_data_root() -> Result<PathBuf> {
    app_config_dir()
}

pub fn install_config_path() -> Result<PathBuf> {
    Ok(app_config_dir()?.join("install.toml"))
}

pub fn load_install_config() -> Result<Option<InstallConfig>> {
    let path = install_config_path()?;
    if !path.is_file() {
        return Ok(None);
    }
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if contents.trim().is_empty() {
        return Ok(None);
    }
    let config: InstallConfig = toml::from_str(&contents)
        .with_context(|| format!("failed to parse install config {}", path.display()))?;
    Ok(Some(config))
}

pub fn save_data_root(data_root: &Path) -> Result<()> {
    let config_dir = app_config_dir()?;
    std::fs::create_dir_all(&config_dir)
        .with_context(|| format!("failed to create {}", config_dir.display()))?;
    let normalized = crate::fleet::paths::normalize_absolute(data_root)?;
    let config = InstallConfig {
        data_root: normalized,
        version: INSTALL_VERSION,
    };
    let contents = toml::to_string_pretty(&config).context("failed to serialize install config")?;
    let path = install_config_path()?;
    std::fs::write(&path, contents)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn env_lock() -> MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn a_copied_program_knows_where_it_was_installed() {
        let dir = tod_test_util::scratch_dir(format!("tod-install-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(installed_dir(&dir), dir);
        std::fs::write(dir.join(PROGRAM_DIR_FILE), "/opt/my tod/bin").unwrap();
        assert_eq!(installed_dir(&dir), PathBuf::from("/opt/my tod/bin"));
    }

    #[test]
    fn round_trip_install_config() {
        let _lock = env_lock();
        let base = tod_test_util::scratch_dir(format!("tod-install-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        // `dirs::config_dir()` ignores XDG_CONFIG_HOME on Windows and macOS, so
        // only the tod-specific override reliably keeps this test off the real file.
        let prev = std::env::var_os(TOD_CONFIG_DIR_ENV);
        let config_dir = base.join("config");
        unsafe {
            std::env::set_var(TOD_CONFIG_DIR_ENV, &config_dir);
        }
        assert_eq!(
            install_config_path().unwrap(),
            config_dir.join("install.toml")
        );

        let data_root = base.join("tod-data");
        save_data_root(&data_root).unwrap();
        let loaded = load_install_config().unwrap().expect("install config");
        assert_eq!(
            loaded.data_root,
            data_root.canonicalize().unwrap_or(data_root)
        );
        assert_eq!(loaded.version, INSTALL_VERSION);

        // What a start with no `--data-root` and no `TOD_DATA_ROOT` goes by.
        if crate::paths::resolve_data_root(None).is_none() {
            assert_eq!(crate::paths::resolve_startup_data_root(None).unwrap(), Some(loaded.data_root));
            std::fs::write(install_config_path().unwrap(), "data_root = [").unwrap();
            let error = crate::paths::resolve_startup_data_root(None).unwrap_err();
            assert!(format!("{error:#}").contains("install.toml"), "a broken file is named, not taken for a first run: {error:#}");
            std::fs::remove_file(install_config_path().unwrap()).unwrap();
            assert_eq!(crate::paths::resolve_startup_data_root(None).unwrap(), None);
        }

        unsafe {
            if let Some(v) = prev {
                std::env::set_var(TOD_CONFIG_DIR_ENV, v);
            } else {
                std::env::remove_var(TOD_CONFIG_DIR_ENV);
            }
        }
        let _ = std::fs::remove_dir_all(base);
    }
}
