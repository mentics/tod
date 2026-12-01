//! A node's agent transcripts, mirrored here by its supervisor as they are
//! written, so a replacement sandbox can restore them and resume the agent's
//! session (design: "Transcripts"; Agent Drive is the other place a
//! supervisor can mirror to).
//!
//! Stored as `<user root>/transcripts/<node>/<name>.jsonl`.
//!
//! - `GET .../transcripts`: `{"transcripts": [{"name", "size"}, ...]}`.
//! - `GET .../transcripts/<name>`: the file (404 when there is none).
//! - `POST .../transcripts/<name>?offset=<n>`: appends the body. With
//!   `offset`, only when the copy is exactly `n` bytes long (else 409 with
//!   the copy's size), so a retried append is never written twice. Reply:
//!   `{"size": n}`.
//!
//! **Retention.** The orchestrator's disk is small and shared, so a user's
//! transcripts are bounded: a file untouched for [`MAX_AGE`] goes, and when a
//! user's total passes [`MAX_USER_BYTES`] the least recently written go first
//! (never the node being written). It runs after appends, at most every
//! [`PRUNE_EVERY`] per user, and at once when a write fails for lack of space
//! (which is also reported as a problem for the app and in `/health`). A
//! supervisor whose copy was pruned re-sends it from the start (the append's
//! offset no longer matches); the sandbox's own copy is the source.

use crate::http::{Request, Response};
use std::io::Write;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// A transcript untouched for this long is removed.
pub const MAX_AGE: Duration = Duration::from_secs(14 * 24 * 3600);
/// Most bytes of transcripts kept per user.
pub const MAX_USER_BYTES: u64 = 512 * 1024 * 1024;
/// At most this often per user is the directory walked after an append.
pub const PRUNE_EVERY: Duration = Duration::from_secs(300);

static LAST_PRUNE: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);

/// Appends are serialized (they are small and few).
static LOCK: Mutex<()> = Mutex::new(());

/// A transcript name: 1 to 200 of `[A-Za-z0-9._-]`, not starting with `.`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn handle(user_root: &Path, node: &str, method: &str, rest: &[&str], request: &Request) -> Response {
    if let Err(err) = crate::users::validate(node) {
        return Response::text(400, format!("node: {err:#}"));
    }
    let dir = user_root.join("transcripts").join(node);
    match (method, rest) {
        ("GET", []) => list(&dir),
        ("GET", [name]) if valid_name(name) => match std::fs::read(dir.join(format!("{name}.jsonl"))) {
            Ok(bytes) => Response::bytes(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Response::text(404, "no such transcript"),
            Err(err) => Response::text(500, format!("{err}")),
        },
        ("POST", [name]) if valid_name(name) => {
            let offset = match request.query_param("offset").map(str::parse::<u64>) {
                None => None,
                Some(Ok(n)) => Some(n),
                Some(Err(_)) => return Response::text(400, "offset must be a number"),
            };
            append(user_root, &dir, name, offset, &request.body)
        }
        (_, [_]) if !matches!(method, "GET" | "POST") => Response::text(405, "method not allowed"),
        (_, [] | [_]) => Response::text(400, "invalid transcript name"),
        _ => Response::text(404, "not found"),
    }
}

fn list(dir: &Path) -> Response {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            if let Some(name) = file.strip_suffix(".jsonl") {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(serde_json::json!({ "name": name, "size": size }));
            }
        }
    }
    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    json(200, &serde_json::json!({ "transcripts": out }))
}

fn append(user_root: &Path, dir: &Path, name: &str, offset: Option<u64>, body: &[u8]) -> Response {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(format!("{name}.jsonl"));
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(body).and_then(|()| f.flush()))
    };
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if let Some(offset) = offset
        && offset != size
    {
        return json(409, &serde_json::json!({ "size": size }));
    }
    let node = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut written = write();
    if let Err(err) = &written
        && crate::disk::note_write_failure(&format!("append to transcript {name} of node {node}"), err)
    {
        // Make room from what is least needed, tell the app, try once more.
        let freed = prune(user_root, MAX_AGE, MAX_USER_BYTES / 2, node, SystemTime::now());
        crate::problems::report_own(
            user_root,
            &format!(
                "the orchestrator's disk is full: could not append to node {node}'s transcript; removed {} old \
                 transcript file(s), {} MB",
                freed.0,
                freed.1 / (1024 * 1024)
            ),
        );
        // A partial append is not undone by a retry, so check the size first.
        let now = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if now == size {
            written = write();
        }
    }
    match written {
        Ok(()) => {
            prune_if_due(user_root, node);
            json(200, &serde_json::json!({ "size": size + body.len() as u64 }))
        }
        Err(err) => {
            let status = if crate::disk::is_full(&err) { 507 } else { 500 };
            Response::text(status, format!("{err}"))
        }
    }
}

fn prune_if_due(user_root: &Path, keep_node: &str) {
    {
        let mut last = LAST_PRUNE.lock().unwrap_or_else(|e| e.into_inner());
        let last = last.get_or_insert_with(HashMap::new);
        if last.get(user_root).is_some_and(|at| at.elapsed() < PRUNE_EVERY) {
            return;
        }
        last.insert(user_root.to_path_buf(), Instant::now());
    }
    let (files, bytes) = prune(user_root, MAX_AGE, MAX_USER_BYTES, keep_node, SystemTime::now());
    if files > 0 {
        eprintln!(
            "tod-orchestrator: transcripts of {}: removed {files} file(s), {} MB (older than {} days or over {} MB)",
            user_root.display(),
            bytes / (1024 * 1024),
            MAX_AGE.as_secs() / 86400,
            MAX_USER_BYTES / (1024 * 1024)
        );
    }
}

/// Removes the user's transcript files not written for `max_age`, then the
/// least recently written until at most `max_bytes` remain; nothing of
/// `keep_node`. Returns the files removed and the bytes they held. A file that
/// cannot be removed is said on stderr and left.
pub fn prune(user_root: &Path, max_age: Duration, max_bytes: u64, keep_node: &str, now: SystemTime) -> (usize, u64) {
    let root = user_root.join("transcripts");
    // (modified, size, path, is the kept node's)
    let mut files: Vec<(SystemTime, u64, PathBuf, bool)> = Vec::new();
    let Ok(nodes) = std::fs::read_dir(&root) else { return (0, 0) };
    for node in nodes.flatten() {
        let kept = node.file_name().to_string_lossy() == keep_node;
        let Ok(entries) = std::fs::read_dir(node.path()) else { continue };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_file() {
                files.push((meta.modified().unwrap_or(now), meta.len(), entry.path(), kept));
            }
        }
    }
    files.sort_by_key(|f| f.0);
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    let (mut removed, mut freed) = (0usize, 0u64);
    for (modified, size, path, kept) in &files {
        if *kept {
            continue;
        }
        let old = now.duration_since(*modified).is_ok_and(|age| age > max_age);
        if !old && total <= max_bytes {
            continue;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {
                removed += 1;
                freed += size;
                total = total.saturating_sub(*size);
                if let Some(dir) = path.parent() {
                    let _ = std::fs::remove_dir(dir); // only when empty
                }
            }
            Err(err) => eprintln!("tod-orchestrator: could not remove transcript {}: {err}", path.display()),
        }
    }
    (removed, freed)
}

fn json(status: u16, v: &serde_json::Value) -> Response {
    Response { status, content_type: "application/json", body: v.to_string().into_bytes() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, node: &str, name: &str, bytes: usize, age_days: u64, now: SystemTime) {
        let dir = root.join("transcripts").join(node);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}.jsonl"));
        std::fs::write(&path, vec![b'x'; bytes]).unwrap();
        let f = std::fs::File::options().write(true).open(&path).unwrap();
        f.set_modified(now - Duration::from_secs(age_days * 86400)).unwrap();
    }

    #[test]
    fn old_transcripts_go_and_recent_ones_stay() {
        let root = tod_test_util::scratch_dir("orch-transcripts-age");
        let now = SystemTime::now();
        put(&root, "a", "s1", 10, 30, now);
        put(&root, "a", "s2", 10, 1, now);
        put(&root, "b", "s3", 10, 30, now);
        let (n, bytes) = prune(&root, MAX_AGE, MAX_USER_BYTES, "none", now);
        assert_eq!((n, bytes), (2, 20));
        assert!(root.join("transcripts/a/s2.jsonl").exists());
        assert!(!root.join("transcripts/a/s1.jsonl").exists());
        assert!(!root.join("transcripts/b").exists(), "an emptied node directory is removed");
    }

    #[test]
    fn over_budget_removes_the_least_recent_but_never_the_kept_node() {
        let root = tod_test_util::scratch_dir("orch-transcripts-size");
        let now = SystemTime::now();
        put(&root, "old", "s", 100, 5, now);
        put(&root, "mid", "s", 100, 3, now);
        put(&root, "live", "s", 100, 9, now);
        let (n, _) = prune(&root, MAX_AGE, 150, "live", now);
        assert_eq!(n, 2);
        assert!(root.join("transcripts/live/s.jsonl").exists(), "the node being written stays, however old");
        assert!(!root.join("transcripts/old/s.jsonl").exists());
        assert!(!root.join("transcripts/mid/s.jsonl").exists());
    }

    #[test]
    fn an_append_prunes_when_due() {
        let root = tod_test_util::scratch_dir("orch-transcripts-append");
        let now = SystemTime::now();
        put(&root, "gone", "s", 10, 60, now);
        let dir = root.join("transcripts/live");
        let r = append(&root, &dir, "s", Some(0), b"hello");
        assert_eq!(r.status, 200);
        assert!(!root.join("transcripts/gone").exists());
        assert_eq!(std::fs::read(dir.join("s.jsonl")).unwrap(), b"hello");
    }
}
