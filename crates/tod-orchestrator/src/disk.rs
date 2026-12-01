//! The orchestrator's own disk: its free space, and a write that failed for
//! lack of it.
//!
//! The users' databases and transcripts live on the sandbox's root (a RAM-backed
//! overlay of a few GB), so a full disk is this server's to say. It is reported
//! in `GET /health` (`"disk"`), which a deploy reads
//! (`tod_sandbox::orchestrator::disk_warning`), never only on stderr.

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Free space below which the disk is reported as low.
pub use tod_sandbox::orchestrator::DISK_WARN_FREE_BYTES as WARN_FREE_BYTES;

/// The latest write that failed for lack of space: when (unix seconds) and what.
static LAST_FULL: Mutex<Option<(u64, String)>> = Mutex::new(None);

/// Whether `err` is "no space left on device".
pub fn is_full(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::StorageFull || err.raw_os_error() == Some(28)
}

/// Records a failed write when it was for lack of space, and says it on
/// stderr. Returns whether it was.
pub fn note_write_failure(what: &str, err: &std::io::Error) -> bool {
    if !is_full(err) {
        return false;
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    eprintln!("tod-orchestrator: DISK FULL: {what}: {err}");
    *LAST_FULL.lock().unwrap_or_else(|e| e.into_inner()) = Some((now, format!("{what}: {err}")));
    true
}

/// `{free_bytes, total_bytes, warn_below_bytes, low, last_full}` for the disk
/// holding `path`. A disk that cannot be measured says so (`error`).
pub fn status(path: &Path) -> serde_json::Value {
    let last = LAST_FULL.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let last = last.map(|(at, what)| serde_json::json!({ "at": at, "what": what }));
    match (fs2::available_space(path), fs2::total_space(path)) {
        (Ok(free), Ok(total)) => serde_json::json!({
            "free_bytes": free,
            "total_bytes": total,
            "warn_below_bytes": WARN_FREE_BYTES,
            "low": free < WARN_FREE_BYTES,
            "last_full": last,
        }),
        (Err(err), _) | (_, Err(err)) => serde_json::json!({
            "error": format!("could not measure the disk of {}: {err}", path.display()),
            "last_full": last,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enospc_is_recorded_and_other_errors_are_not() {
        let other = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(!note_write_failure("x", &other));
        let full = std::io::Error::from_raw_os_error(28);
        assert!(is_full(&full));
        assert!(note_write_failure("append a transcript", &full));
        let s = status(&std::env::temp_dir());
        assert!(s["free_bytes"].is_u64(), "{s}");
        assert!(s["last_full"]["what"].as_str().unwrap().contains("append a transcript"), "{s}");
    }
}
