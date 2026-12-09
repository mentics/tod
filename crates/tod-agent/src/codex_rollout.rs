//! Codex stores active threads as dated JSONL rollouts in its own home.

use std::path::{Path, PathBuf};

pub fn home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".codex")))
}

/// The portable mirror key is `codex-<timestamp>__<thread id>`.
pub fn key(filename: &str) -> Option<(String, &str)> {
    let stem = filename.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let (timestamp, session) = stem.split_at_checked(19)?;
    let session = session.strip_prefix('-')?;
    let project = format!("codex-{timestamp}");
    relative_path(&project, session)?;
    Some((project, session))
}

pub fn is_project(project: &str) -> bool {
    timestamp(project).is_some()
}

fn timestamp(project: &str) -> Option<&str> {
    let stamp = project.strip_prefix("codex-")?;
    (stamp.len() == 19
        && stamp.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 | 13 | 16 => b == b'-',
            10 => b == b'T',
            _ => b.is_ascii_digit(),
        }))
    .then_some(stamp)
}

/// The relative path inside Codex home for this rollout.
pub fn relative_path(project: &str, session: &str) -> Option<String> {
    let stamp = timestamp(project)?;
    if session.len() != 36 || uuid::Uuid::parse_str(session).is_err() {
        return None;
    }
    Some(format!(
        "sessions/{}/{}/{}/rollout-{stamp}-{session}.jsonl",
        &stamp[..4],
        &stamp[5..7],
        &stamp[8..10]
    ))
}

pub fn active_paths(home: &Path) -> impl Iterator<Item = PathBuf> {
    children(&home.join("sessions"))
        .flat_map(|year| children(&year))
        .flat_map(|month| children(&month))
        .flat_map(|day| children(&day))
        .filter_map(|path| {
            let (project, session) = key(path.file_name()?.to_str()?)?;
            (path == home.join(relative_path(&project, session)?) && path.is_file()).then_some(path)
        })
}

fn children(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
}

pub fn find(home: &Path, session: &str) -> Option<PathBuf> {
    active_paths(home)
        .chain(children(&home.join("archived_sessions")))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .and_then(key)
                .is_some_and(|(_, id)| id == session)
        })
        .max_by_key(|path| std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0))
}
