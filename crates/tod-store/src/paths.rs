use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

static DATA_ROOT_OVERRIDE: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Env var for the persistent data root (see README “Data locations”).
pub const TOD_DATA_ROOT_ENV: &str = "TOD_DATA_ROOT";

/// Recommended repo-relative path for dogfooding durable state.
pub const DOGFOOD_DATA_ROOT: &str = ".local/data";

/// Recommended repo-relative prefix for isolated test sandboxes.
pub const TEST_DATA_ROOT: &str = ".local/test";

/// Resolve data root from CLI `--data-root` or `{TOD_DATA_ROOT}`.
pub fn resolve_data_root(cli: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = cli {
        return Some(root.to_path_buf());
    }
    std::env::var(TOD_DATA_ROOT_ENV)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

/// Resolve startup data root: CLI, env, then `install.toml` bootstrap. `None`
/// means none is configured. An `install.toml` that cannot be read is an error:
/// it names a root nobody can see, and must not pass for a first run.
pub fn resolve_startup_data_root(cli: Option<&Path>) -> Result<Option<PathBuf>> {
    if let Some(root) = resolve_data_root(cli) {
        return Ok(Some(root));
    }
    Ok(crate::install::load_install_config()?.map(|config| config.data_root))
}

/// Pin all durable tod paths under `root`. Call once at process start before `TodPaths::discover()`.
pub fn set_data_root(root: PathBuf) {
    let mut guard = DATA_ROOT_OVERRIDE.write().expect("data root override lock");
    *guard = Some(root);
}

pub fn is_data_root_configured() -> bool {
    DATA_ROOT_OVERRIDE
        .read()
        .expect("data root override lock")
        .is_some()
}

pub fn clear_data_root_override() {
    *DATA_ROOT_OVERRIDE.write().expect("data root override lock") = None;
}

/// The settings file, in the data root.
pub const SETTINGS_FILE: &str = "tod.yml";

/// Resolved paths for durable tod data.
#[derive(Debug, Clone)]
pub struct TodPaths {
    /// Durable state root (`tod.db`, `tod.yml`, …).
    data_root: PathBuf,
    config_dir: PathBuf,
}

impl TodPaths {
    /// Resolve the configured data root.
    pub fn discover() -> Result<Self> {
        let data_root = DATA_ROOT_OVERRIDE
            .read()
            .expect("data root override lock")
            .clone()
            .context("data root is not configured")?;
        Ok(Self::new(data_root))
    }

    /// Paths for an explicit data root, bypassing the configured override.
    pub fn at(data_root: impl Into<PathBuf>) -> Self {
        Self::new(data_root.into())
    }

    fn new(data_root: PathBuf) -> Self {
        let config_dir = data_root.clone();
        Self {
            data_root,
            config_dir,
        }
    }

    /// Durable state root (`tod.db`, logs, scratchpads).
    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    pub fn local_home(&self) -> PathBuf {
        self.data_root.clone()
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join(SETTINGS_FILE)
    }

    /// Segregated secret storage (`linear_api_key.enc`, …).
    pub fn credentials_dir(&self) -> PathBuf {
        self.data_root.join("credentials")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.data_root.join("log")
    }

    /// Fleet persistence root (same as data root).
    pub fn fleet_storage_root(&self) -> PathBuf {
        self.data_root.clone()
    }

    /// Tod-owned Treehouse state (`TREEHOUSE_HOME`, `config.toml`).
    pub fn treehouse_home(&self) -> PathBuf {
        self.data_root.join("treehouse")
    }

    /// Directory holding saved visual-design mockup HTML files for one node.
    pub fn visual_design_dir(&self, node_id: uuid::Uuid) -> PathBuf {
        self.data_root
            .join("visual-design")
            .join(node_id.to_string())
    }

    /// Root directory for per-node and project journeys (`doc/journeys/spec.md`).
    pub fn journeys_dir(&self) -> PathBuf {
        self.data_root.join("journeys")
    }

    pub fn ensure_config_dir(&self) -> Result<()> {
        std::fs::create_dir_all(&self.config_dir)
            .with_context(|| format!("failed to create config dir {}", self.config_dir.display()))
    }

    pub fn ensure_log_dir(&self) -> Result<()> {
        let dir = self.log_dir();
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("failed to create log dir {}", dir.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    /// The data-root override is process-wide, and tests run in parallel:
    /// every test that sets or clears it holds this for its duration.
    static OVERRIDE: Mutex<()> = Mutex::new(());

    fn hold_override() -> MutexGuard<'static, ()> {
        OVERRIDE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn paths_are_flat_under_data_root() {
        let _override = hold_override();
        let root = tod_test_util::scratch_dir(format!("tod-paths-{}", uuid::Uuid::new_v4()));
        set_data_root(root.clone());
        let paths = TodPaths::discover().unwrap();
        assert_eq!(paths.data_root(), root.as_path());
        assert_eq!(paths.config_dir(), root.as_path());
        assert_eq!(paths.settings_path(), root.join("tod.yml"));
        assert_eq!(paths.log_dir(), root.join("log"));
        assert_eq!(paths.fleet_storage_root(), root);
        clear_data_root_override();
    }

    #[test]
    fn discover_honors_data_root_override() {
        let _override = hold_override();
        let root = tod_test_util::scratch_dir(format!("tod-paths-{}", uuid::Uuid::new_v4()));
        set_data_root(root.clone());
        let paths = TodPaths::discover().unwrap();
        assert_eq!(paths.data_root(), root.as_path());
        clear_data_root_override();
    }

    #[test]
    fn discover_fails_without_data_root() {
        let _override = hold_override();
        clear_data_root_override();
        assert!(TodPaths::discover().is_err());
    }

    #[test]
    fn resolve_data_root_prefers_cli() {
        let cli = PathBuf::from("/cli/root");
        let prev = std::env::var(TOD_DATA_ROOT_ENV).ok();
        unsafe {
            std::env::set_var(TOD_DATA_ROOT_ENV, "/env/root");
        }
        let resolved = resolve_data_root(Some(cli.as_path()));
        unsafe {
            if let Some(v) = prev {
                std::env::set_var(TOD_DATA_ROOT_ENV, v);
            } else {
                std::env::remove_var(TOD_DATA_ROOT_ENV);
            }
        }
        assert_eq!(resolved, Some(cli));
    }

    #[test]
    fn resolve_data_root_uses_env_when_cli_absent() {
        let prev = std::env::var(TOD_DATA_ROOT_ENV).ok();
        unsafe {
            std::env::set_var(TOD_DATA_ROOT_ENV, ".local/data");
        }
        let resolved = resolve_data_root(None);
        unsafe {
            if let Some(v) = prev {
                std::env::set_var(TOD_DATA_ROOT_ENV, v);
            } else {
                std::env::remove_var(TOD_DATA_ROOT_ENV);
            }
        }
        assert_eq!(resolved, Some(PathBuf::from(".local/data")));
    }

    #[test]
    fn resolve_data_root_none_without_cli_or_env() {
        let prev = std::env::var(TOD_DATA_ROOT_ENV).ok();
        unsafe {
            std::env::remove_var(TOD_DATA_ROOT_ENV);
        }
        assert_eq!(resolve_data_root(None), None);
        unsafe {
            if let Some(v) = prev {
                std::env::set_var(TOD_DATA_ROOT_ENV, v);
            }
        }
    }
}
