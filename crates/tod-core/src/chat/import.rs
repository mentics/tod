//! Brings in the chats the ZGX app kept in its own files
//! (`<data root>/zgx-chats/<hex of the item's key>/<id>.json`, and the same
//! under `windows/<n>/`) before chats were conversations in the store. A file
//! brought in is moved to `zgx-chats-imported/`; one that cannot be stays
//! where it is and is named in the log.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use tod_store::chats::{Imported, Op};
use tod_store::conversation::{Focus, TurnRole};
use tod_store::decisions::DecisionRepo;
use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use uuid::Uuid;

const FOLDER: &str = "zgx-chats";

/// Bring in every saved chat file; how many were, and what went wrong.
pub fn run(fleet: &FleetStore) -> (usize, Vec<String>) {
    let root = fleet.paths().root().join(FOLDER);
    let (mut done, mut problems) = (0, Vec::new());
    let mut files = Vec::new();
    if let Err(error) = collect(&root, &mut files) {
        problems.push(format!("{}: {error}", root.display()));
    }
    for file in files {
        match one(fleet, &root, &file) {
            Ok(()) => done += 1,
            Err(error) => problems.push(format!("{}: {error:#}", file.display())),
        }
    }
    (done, problems)
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect(&path, files)?;
        } else if path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| Uuid::parse_str(s).is_ok())
            && path.extension().is_some_and(|e| e == "json")
        {
            files.push(path);
        }
    }
    Ok(())
}

fn key_of(file: &Path) -> Result<String> {
    let name = file.parent().and_then(Path::file_name).and_then(|n| n.to_str()).context("no folder name")?;
    anyhow::ensure!(name.is_ascii() && name.len() % 2 == 0, "`{name}` is not an item's folder");
    let bytes = (0..name.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&name[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("`{name}` is not an item's folder"))?;
    Ok(String::from_utf8(bytes)?)
}

fn one(fleet: &FleetStore, root: &Path, file: &Path) -> Result<()> {
    let key = key_of(file)?;
    let (node, request) = match key.strip_prefix("decision:") {
        Some(id) => {
            let id: Uuid = id.parse()?;
            let decision = fleet
                .read(|conn| DecisionRepo::new(conn).get(id))?
                .context("the request it is about is no longer there")?;
            (decision.node_id, Some(id))
        }
        None => (key.parse().with_context(|| format!("`{key}` is not an item"))?, None),
    };
    let known = fleet.read(|conn| Ok(tod_store::outline::repos::NodeRepo::new(conn).get(node)?.is_some()))?;
    if !known {
        bail!("the item it is about is no longer there");
    }
    let saved: Value = serde_json::from_slice(&std::fs::read(file)?)?;
    let chat = parse(&saved, Focus::Node(node), request)?;
    if !chat.turns.is_empty() {
        fleet.interview(ACTOR_USER, InterviewCommand::Chats(Op::Import(chat)))?;
    }
    let to = fleet.paths().root().join("zgx-chats-imported").join(file.strip_prefix(root)?);
    std::fs::create_dir_all(to.parent().context("no folder")?)?;
    std::fs::rename(file, to)?;
    Ok(())
}

fn parse(saved: &Value, focus: Focus, request: Option<Uuid>) -> Result<Imported> {
    let platform = match saved["harness"].as_str() {
        Some("Codex") => "open_ai",
        Some("Claude") => "claude",
        other => bail!("unknown agent {other:?}"),
    };
    let updated_at = saved["updated"].as_i64().context("no time")?;
    let mut turns = Vec::new();
    for message in saved["messages"].as_array().context("no messages")? {
        let at = message["started"].as_f64().filter(|s| *s > 0.).map_or(updated_at, |s| (s * 1000.) as i64);
        let user = message["user"].as_bool().context("a message with no author")?;
        let blocks = message["blocks"].as_array().map(Vec::as_slice).unwrap_or_default();
        let mut text = message["text"].as_str().unwrap_or_default().to_string();
        if text.is_empty() {
            let parts: Vec<&str> = blocks.iter().filter_map(|b| b["Text"]["text"].as_str()).collect();
            text = parts.join("\n\n");
        }
        if let Some(switch) = message["switch"].as_array() {
            let name = |i: usize| switch.get(i).and_then(Value::as_str).unwrap_or("another agent");
            turns.push((TurnRole::Rotation, format!("Switched from {} to {}", name(0), name(1)), at));
        } else {
            turns.push((if user { TurnRole::User } else { TurnRole::Agent }, text, at));
        }
    }
    let id = saved["id"].as_str().context("no id")?.parse()?;
    Ok(Imported { id, focus, request, platform: Some(platform.into()), updated_at, turns })
}
