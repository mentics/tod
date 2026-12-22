//! Diagnostic logging init and helpers (no call-site facade).

pub mod buffer;
mod prune;
pub mod reader;

pub use prune::prune_log_dir;
pub use tod_store::LogLevel;

use anyhow::{Context, Result};
use chrono::DateTime;
use chrono::Local;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_rolling_file::{RollingCondition, RollingFileAppender};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;
use tracing_subscriber::reload;

static WORKER_GUARD: Mutex<Option<WorkerGuard>> = Mutex::new(None);
static FILTER_RELOAD: OnceLock<reload::Handle<EnvFilter, tracing_subscriber::Registry>> =
    OnceLock::new();
static CLI_LEVEL_LOCKED: AtomicBool = AtomicBool::new(false);
static MAX_SIZE_BYTES: AtomicU64 = AtomicU64::new(0);
static LOG_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Active `tod.log` plus this many rolled files (`tod.log.1` …).
const MAX_ROLLED_FILES: usize = 9;
/// Slots used to map total max bytes → per-file rotate size (active + rolled).
const FILE_SLOTS: u64 = (MAX_ROLLED_FILES as u64) + 1;

pub struct InitConfig {
    pub log_dir: PathBuf,
    pub level: LogLevel,
    pub max_size_kb: u64,
    /// When true, settings verbosity changes do not reload the filter this run.
    pub cli_override: bool,
}

/// Size condition that reads the live max-bytes setting (mid-run updates apply).
struct SizeCapCondition;

impl RollingCondition for SizeCapCondition {
    fn should_rollover(&mut self, _now: &DateTime<Local>, current_filesize: u64) -> bool {
        let max = MAX_SIZE_BYTES.load(Ordering::Relaxed).max(1);
        let per_file = (max / FILE_SLOTS).max(1);
        current_filesize >= per_file
    }
}

/// The level filter, plus a cap on gpui's macOS font loader. It warns once per
/// duplicate PostScript name in the system UI font family (`.SFNS-Bold` is
/// listed twice by CoreText); the duplicate is skipped correctly and nothing
/// we configure can avoid it, so only its errors are worth keeping.
/// The renderer's own detail is left out too: at `debug` its shader compiler
/// writes 50 MB while the window opens, which rolls tod's entries out of the log.
fn level_filter(level: LogLevel) -> EnvFilter {
    let renderer = if level == LogLevel::Error { "error" } else { "warn" };
    EnvFilter::new(format!(
        "{},gpui_macos::text_system=error,naga={renderer},wgpu={renderer},wgpu_core={renderer},wgpu_hal={renderer}",
        level.as_filter_directive()
    ))
}

/// File logging for an app on `paths`: `log/tod.log` in its data root, at the
/// level the command line gives, else the one in Settings.
pub fn init_app(paths: &tod_store::TodPaths, cli_level: Option<LogLevel>) -> Result<()> {
    let settings = tod_store::TodSettings::load(paths)?;
    init(InitConfig {
        log_dir: paths.log_dir(),
        level: resolve_level(cli_level, settings.log_level),
        max_size_kb: settings.log_max_size_kb,
        cli_override: cli_level.is_some(),
    })
}

/// Log a panic with its place before the usual report on stderr, which an app
/// opened from the desktop shows nobody.
pub fn log_panics() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(target: "panic", "{info}");
        usual(info);
    }));
}

/// Initialize the global tracing subscriber with an NDJSON file sink under `log_dir`.
pub fn init(config: InitConfig) -> Result<()> {
    std::fs::create_dir_all(&config.log_dir).with_context(|| {
        format!(
            "failed to create log directory {}",
            config.log_dir.display()
        )
    })?;

    let max_bytes = config.max_size_kb.saturating_mul(1024);
    MAX_SIZE_BYTES.store(max_bytes, Ordering::Relaxed);
    CLI_LEVEL_LOCKED.store(config.cli_override, Ordering::Relaxed);
    *LOG_DIR.lock().expect("log dir lock") = Some(config.log_dir.clone());

    prune_log_dir(&config.log_dir, max_bytes)?;

    let log_path = config.log_dir.join("tod.log");
    let file_appender = RollingFileAppender::new(&log_path, SizeCapCondition, MAX_ROLLED_FILES)
        .with_context(|| {
            format!(
                "failed to initialize log file appender at {}",
                log_path.display()
            )
        })?;
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
    *WORKER_GUARD.lock().expect("worker guard lock") = Some(guard);

    let filter = level_filter(config.level);
    let (filter_layer, reload_handle) = reload::Layer::new(filter);
    let _ = FILTER_RELOAD.set(reload_handle);

    let fmt_layer = tracing_subscriber::fmt::layer()
        .json()
        .with_ansi(false)
        .with_writer(non_blocking)
        .with_current_span(false)
        .with_span_list(false);

    tracing_subscriber::registry()
        .with(filter_layer)
        .with(fmt_layer)
        .with(buffer::RingLayer)
        .try_init()
        .context("failed to install tracing subscriber")?;

    tracing::info!(
        event = "lifecycle",
        action = "process_start",
        "tod process started"
    );

    Ok(())
}

/// Tracing for a process with no log directory of its own: plain lines on
/// stderr (`RUST_LOG`, default `info`). The resident `tod-agentd` uses it, so
/// the warnings from the cloud sync, notices and runners it hosts reach its
/// `daemon/agentd.log` instead of vanishing. A second install is a no-op.
pub fn init_stderr() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(std::io::stderr))
        .try_init();
}

pub fn cli_level_locked() -> bool {
    CLI_LEVEL_LOCKED.load(Ordering::Relaxed)
}

/// Reload the minimum emit level when settings change mid-run (no-op if CLI locked).
pub fn reload_level(level: LogLevel) -> Result<()> {
    if cli_level_locked() {
        return Ok(());
    }
    let handle = FILTER_RELOAD
        .get()
        .context("logging filter reload handle not initialized")?;
    handle
        .reload(level_filter(level))
        .context("failed to reload log level filter")?;
    Ok(())
}

/// Update the on-disk size cap (bytes = kb × 1024) and prune immediately.
pub fn set_max_size_kb(kb: u64) -> Result<()> {
    let max_bytes = kb.saturating_mul(1024);
    MAX_SIZE_BYTES.store(max_bytes, Ordering::Relaxed);
    if let Some(dir) = LOG_DIR.lock().expect("log dir lock").clone() {
        prune_log_dir(&dir, max_bytes)?;
    }
    Ok(())
}

pub fn absolute_log_dir(log_dir: &Path) -> PathBuf {
    std::path::absolute(log_dir).unwrap_or_else(|_| log_dir.to_path_buf())
}

/// Effective minimum level: CLI if present, else settings, else info.
pub fn resolve_level(cli: Option<LogLevel>, settings: LogLevel) -> LogLevel {
    cli.unwrap_or(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_renderers_detail_never_fills_the_log() {
        let admits = |level, target_is_ours: bool, event: tracing::Level| {
            let subscriber = tracing_subscriber::registry().with(level_filter(level));
            tracing::subscriber::with_default(subscriber, || match (target_is_ours, event) {
                (true, tracing::Level::DEBUG) => tracing::enabled!(target: "tod_core::gate", tracing::Level::DEBUG),
                (false, tracing::Level::DEBUG) => tracing::enabled!(target: "naga::front", tracing::Level::DEBUG),
                (false, _) => tracing::enabled!(target: "wgpu_hal::metal", tracing::Level::WARN),
                (true, _) => tracing::enabled!(target: "tod_core::gate", tracing::Level::WARN),
            })
        };
        assert!(admits(LogLevel::Debug, true, tracing::Level::DEBUG));
        assert!(!admits(LogLevel::Debug, false, tracing::Level::DEBUG));
        assert!(admits(LogLevel::Debug, false, tracing::Level::WARN));
        assert!(!admits(LogLevel::Error, false, tracing::Level::WARN), "error means errors only");
    }

    #[test]
    fn resolve_prefers_cli_over_settings() {
        assert_eq!(
            resolve_level(Some(LogLevel::Error), LogLevel::Debug),
            LogLevel::Error
        );
        assert_eq!(resolve_level(None, LogLevel::Debug), LogLevel::Debug);
        assert_eq!(resolve_level(None, LogLevel::Info), LogLevel::Info);
    }
}
