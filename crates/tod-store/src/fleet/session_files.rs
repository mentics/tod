//! Locate original or retained session logs without launching an agent or
//! contacting a sandbox.

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use anyhow::{Context, Result, bail, ensure};
use tod_agent::{
    AgentPlatform, SessionRead, codex_rollout, read_claude_session, read_codex_session,
};

use crate::conversation::Conversation;

pub struct LocatedSession {
    pub path: PathBuf,
    pub platform: AgentPlatform,
    pub search_problems: Vec<String>,
    session_id: String,
}

impl LocatedSession {
    pub fn read(&self) -> Result<SessionRead> {
        match self.platform {
            AgentPlatform::Claude => read_claude_session(&self.path, &self.session_id),
            AgentPlatform::OpenAi => read_codex_session(&self.path),
            platform => bail!("normalized session reading is unavailable for {platform:?}"),
        }
    }
}

/// Select the largest available copy, since a session can be continued in
/// another place after the host's copy was last written.
pub fn locate(root: &Path, conversation: &Conversation) -> Result<LocatedSession> {
    let locations = Locations {
        claude: tod_agent::run_state::claude_config_dir().map(|dir| dir.join("projects")),
        codex: codex_rollout::home(),
        supervisor: supervisor_mirror()?,
    };
    locate_in(root, conversation, &locations)
}

struct Locations {
    claude: Option<PathBuf>,
    codex: Option<PathBuf>,
    supervisor: Option<PathBuf>,
}

fn supervisor_mirror() -> Result<Option<PathBuf>> {
    if let Some(dir) = std::env::var_os("TOD_TRANSCRIPTS_DIR").filter(|dir| !dir.is_empty()) {
        return Ok(Some(dir.into()));
    }
    #[cfg(target_os = "linux")]
    {
        let path = Path::new(tod_sandbox::drive::MOUNT_PATH);
        let mounts =
            fs::read_to_string("/proc/mounts").context("reading the supervisor's mounts")?;
        Ok(mounts
            .lines()
            .any(|line| line.split_whitespace().nth(1) == path.to_str())
            .then(|| path.to_path_buf()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(None)
    }
}

fn locate_in(
    root: &Path,
    conversation: &Conversation,
    locations: &Locations,
) -> Result<LocatedSession> {
    let id = conversation
        .agent_session_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .with_context(|| format!("conversation {} has no agent session ID", conversation.id))?;
    ensure!(
        !id.contains(['/', '\\']) && id != "." && id != "..",
        "invalid agent session ID {id:?}"
    );
    let platform = conversation
        .platform
        .as_deref()
        .context("conversation has no recorded platform")?;
    let platform = crate::parse_platform(platform)
        .with_context(|| format!("unknown platform {platform:?}"))?;

    let mut findings = Search::default();
    match platform {
        AgentPlatform::Claude => {
            if let Some(projects) = &locations.claude {
                let file = format!("{id}.jsonl");
                for project in children(projects)? {
                    findings.consider(project.join(&file), id, platform, false)?;
                }
            }
        }
        AgentPlatform::OpenAi => {
            if let Some(home) = &locations.codex {
                for year in children(&home.join("sessions"))? {
                    for month in children(&year)? {
                        for day in children(&month)? {
                            for path in children(&day)? {
                                findings.consider(path, id, platform, true)?;
                            }
                        }
                    }
                }
                for path in children(&home.join("archived_sessions"))? {
                    findings.consider(path, id, platform, true)?;
                }
            }
        }
        _ => bail!("normalized session reading is unavailable for {platform:?}"),
    }
    let node = conversation.focus.node_id().map(|node| node.to_string());
    let retained = node
        .as_deref()
        .map(|node| super::session_log::local_dir(root, node));
    let orchestrator = node
        .as_deref()
        .map(|node| root.join("transcripts").join(node));
    for directory in retained
        .iter()
        .chain(orchestrator.iter())
        .chain(locations.supervisor.iter())
    {
        for path in children(directory)? {
            findings.consider(path, id, platform, true)?;
        }
    }
    let Some((_, path)) = findings.largest else {
        let mut reason = format!(
            "no {platform:?} file for session {id} in the host or retained transcript directories"
        );
        if node.is_none() {
            reason.push_str("; this conversation has no node for a retained copy");
        }
        if !findings.problems.is_empty() {
            reason.push_str(&format!("; {}", findings.problems.join("; ")));
        }
        bail!(reason);
    };
    Ok(LocatedSession {
        path,
        platform,
        search_problems: findings.problems,
        session_id: id.into(),
    })
}

fn children(path: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error).with_context(|| format!("listing {}", path.display())),
    };
    entries
        .map(|entry| {
            Ok(entry
                .with_context(|| format!("listing {}", path.display()))?
                .path())
        })
        .collect()
}

#[derive(Default)]
struct Search {
    largest: Option<(u64, PathBuf)>,
    problems: Vec<String>,
}

impl Search {
    fn consider(
        &mut self,
        path: PathBuf,
        id: &str,
        platform: AgentPlatform,
        scan: bool,
    ) -> Result<()> {
        if scan && path.extension().is_none_or(|ext| ext != "jsonl") {
            return Ok(());
        }
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let mirror = name.rsplit_once("__");
        match (platform, scan) {
            (AgentPlatform::Claude, true)
                if !mirror.is_some_and(|(project, session)| {
                    !codex_rollout::is_project(project) && session == id
                }) =>
            {
                return Ok(());
            }
            (AgentPlatform::OpenAi, true)
                if !name.starts_with("rollout-")
                    && !mirror.is_some_and(|(project, _)| codex_rollout::is_project(project)) =>
            {
                return Ok(());
            }
            _ => {}
        }
        let metadata = match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => return Ok(()),
            Err(error)
                if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
            {
                return Ok(());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("checking {}", path.display()));
            }
        };
        if platform == AgentPlatform::OpenAi {
            match codex_id(&path, &metadata) {
                Ok(found) if found == id => {}
                Ok(_) => return Ok(()),
                Err(error) => {
                    self.problems.push(format!("{error:#}"));
                    return Ok(());
                }
            }
        }
        if self
            .largest
            .as_ref()
            .is_none_or(|(size, _)| metadata.len() > *size)
        {
            self.largest = Some((metadata.len(), path));
        }
        Ok(())
    }
}

struct CodexIndexEntry {
    modified: SystemTime,
    bytes: u64,
    id: String,
}

static CODEX_INDEX: LazyLock<Mutex<HashMap<PathBuf, CodexIndexEntry>>> =
    LazyLock::new(Mutex::default);

fn codex_id(path: &Path, metadata: &Metadata) -> Result<String> {
    let modified = metadata
        .modified()
        .with_context(|| format!("checking {}", path.display()))?;
    let mut index = CODEX_INDEX
        .lock()
        .map_err(|_| anyhow::anyhow!("Codex rollout index is unavailable"))?;
    if let Some(entry) = index.get(path)
        && entry.modified == modified
        && entry.bytes == metadata.len()
    {
        return Ok(entry.id.clone());
    }
    let read = || -> Result<String> {
        let file = File::open(path)?;
        let mut line = String::new();
        BufReader::new(file).read_line(&mut line)?;
        let record: serde_json::Value = serde_json::from_str(&line)?;
        ensure!(
            record["type"] == "session_meta",
            "first record is not session_meta"
        );
        let payload = &record["payload"];
        payload["id"]
            .as_str()
            .or_else(|| payload["session_id"].as_str())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .context("session_meta has no session ID")
    };
    let id = read().with_context(|| format!("indexing {}", path.display()))?;
    index.insert(
        path.to_path_buf(),
        CodexIndexEntry {
            modified,
            bytes: metadata.len(),
            id: id.clone(),
        },
    );
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{Focus, ProtocolKind};
    use uuid::Uuid;

    fn conversation(platform: &str, session: Option<&str>, focus: Focus) -> Conversation {
        Conversation {
            id: Uuid::new_v4(),
            focus,
            protocol: ProtocolKind::Outline,
            agent_run_id: None,
            agent_session_id: session.map(str::to_owned),
            session_name: None,
            platform: Some(platform.into()),
            model: None,
            effort: None,
            from_state: None,
            to_state: None,
            skill_group: 0,
            reviewer: None,
            review_round: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn codex_index_validates_the_first_record_and_refreshes_changed_files() {
        let root = tod_test_util::scratch_dir("tod-codex-locator");
        let home = root.join("codex");
        let state = Locations {
            claude: None,
            codex: Some(home.clone()),
            supervisor: None,
        };
        let path = home.join("sessions/2026/12/09/rollout-unrelated.jsonl");
        write(
            &path,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"chosen\"}}\n{}",
        );
        let session = conversation("open_ai", Some("chosen"), Focus::Project);
        assert_eq!(locate_in(&root, &session, &state).unwrap().path, path);
        write(
            &path,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"other\"}}\n",
        );
        let missing = locate_in(&root, &session, &state)
            .err()
            .unwrap()
            .to_string();
        assert!(missing.contains("no OpenAi file for session chosen"));
        let other = conversation("open_ai", Some("other"), Focus::Project);
        assert_eq!(locate_in(&root, &other, &state).unwrap().path, path);
        write(&path, "{\"type\":\"wrong-first-record\"}\n");
        let malformed = locate_in(&root, &other, &state).err().unwrap().to_string();
        assert!(malformed.contains("first record is not session_meta"));
    }

    #[test]
    fn claude_uses_the_supervisor_and_retained_copies_and_explains_absence() {
        let root = tod_test_util::scratch_dir("tod-claude-locator");
        let node = Uuid::new_v4();
        let host = root.join("claude/projects");
        let supervisor = root.join("drive");
        let state = Locations {
            claude: Some(host.clone()),
            codex: None,
            supervisor: Some(supervisor.clone()),
        };
        let session = conversation("claude", Some("s1"), Focus::Node(node));
        let no_id = conversation("claude", None, Focus::Node(node));
        assert!(
            locate_in(&root, &no_id, &state)
                .err()
                .unwrap()
                .to_string()
                .contains("no agent session ID")
        );
        let unknown_platform = conversation("unknown", Some("s1"), Focus::Node(node));
        assert!(
            locate_in(&root, &unknown_platform, &state)
                .err()
                .unwrap()
                .to_string()
                .contains("unknown platform")
        );
        let path = host.join("repo/s1.jsonl");
        write(&path, "{}\n");
        assert_eq!(locate_in(&root, &session, &state).unwrap().path, path);
        let retained =
            super::super::session_log::local_dir(&root, &node.to_string()).join("repo__s1.jsonl");
        write(&retained, "{}\n{}\n");
        assert_eq!(locate_in(&root, &session, &state).unwrap().path, retained);
        let mirrored = supervisor.join("repo__s1.jsonl");
        write(&mirrored, "{}\n{}\n{}\n");
        assert_eq!(locate_in(&root, &session, &state).unwrap().path, mirrored);
    }
}
