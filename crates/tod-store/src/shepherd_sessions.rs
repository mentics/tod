//! Machine-local transcript registrations. Source paths and polling positions
//! are local to the daemon. Profiles use the existing session profile store.

use std::path::PathBuf;

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    conversation::{ConversationRepo, Focus, ProtocolKind},
    outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob},
};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS shepherd_sessions (
        conversation_id BLOB PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        path TEXT NOT NULL UNIQUE,
        owner TEXT NOT NULL,
        role TEXT NOT NULL,
        platform TEXT NOT NULL,
        registered_at INTEGER NOT NULL,
        seen_at INTEGER NOT NULL DEFAULT 0,
        fingerprint TEXT,
        problem TEXT
    );
";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Register {
    pub path: PathBuf,
    pub owner: String,
    pub role: String,
    pub platform: String,
    pub node: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct Registered {
    pub conversation: Uuid,
    pub path: PathBuf,
    pub owner: String,
    pub role: String,
    pub platform: String,
    pub registered_at: i64,
    pub fingerprint: Option<String>,
}

impl Registered {
    pub fn target(&self) -> &'static str {
        match self.role.as_str() {
            "cli" => ".claude/agents/shepherd/cli-shepherd.md",
            "ui" => ".claude/agents/shepherd/ui-shepherd.md",
            _ => ".claude/skills/shepherd-manager/SKILL.md",
        }
    }
}

pub(crate) fn register(conn: &Connection, input: &Register) -> Result<Uuid> {
    ensure!(
        matches!(input.role.as_str(), "manager" | "cli" | "ui"),
        "unknown shepherd role"
    );
    ensure!(
        matches!(input.platform.as_str(), "claude" | "open_ai"),
        "unsupported shepherd platform"
    );
    ensure!(
        !input.owner.trim().is_empty() && input.owner.len() <= 120,
        "invalid shepherd owner"
    );
    ensure!(
        input.path.is_absolute() && input.path.extension().is_some_and(|ext| ext == "jsonl"),
        "shepherd registration requires an absolute JSONL path"
    );
    let path = input
        .path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("the transcript path is not UTF-8"))?;
    if let Some((id, owner, role, platform)) = conn
        .query_row(
            "SELECT conversation_id, owner, role, platform FROM shepherd_sessions WHERE path = ?1",
            [path],
            |row| {
                Ok((
                    blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?
    {
        ensure!(
            owner == input.owner && role == input.role && platform == input.platform,
            "this transcript already belongs to another shepherd registration"
        );
        return Ok(id);
    }
    let repo = ConversationRepo::new(conn);
    // This observes a running external session. It does not start a tod
    // conversation or launch an agent by a new protocol.
    let focus = input.node.map_or(Focus::Project, Focus::Node);
    let conversation = repo.create(focus, ProtocolKind::Chat, Some(&input.platform), None, None)?;
    conn.execute(
        "INSERT INTO shepherd_sessions (conversation_id, path, owner, role, platform, registered_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![uuid_to_blob(conversation.id), path, input.owner, input.role, input.platform, crate::outline::now_ms()],
    )?;
    Ok(conversation.id)
}

pub fn get(conn: &Connection, conversation: Uuid) -> Result<Option<Registered>> {
    Ok(conn.query_row(
        "SELECT path, owner, role, platform, registered_at, fingerprint FROM shepherd_sessions WHERE conversation_id = ?1",
        [uuid_to_blob(conversation)],
        |row| Ok(Registered { conversation, path: PathBuf::from(row.get::<_, String>(0)?),
            owner: row.get(1)?, role: row.get(2)?, platform: row.get(3)?,
            registered_at: row.get(4)?, fingerprint: row.get(5)? }),
    ).optional()?)
}

pub fn due(conn: &Connection, now: i64) -> Result<Vec<Registered>> {
    let mut statement = conn.prepare(
        "SELECT conversation_id, path, owner, role, platform, registered_at, fingerprint
         FROM shepherd_sessions WHERE seen_at <= ?1 AND registered_at >= ?2 ORDER BY seen_at LIMIT 32",
    )?;
    Ok(statement
        .query_map(
            params![
                now.saturating_sub(15_000),
                now.saturating_sub(7 * 86_400_000)
            ],
            |row| {
                Ok(Registered {
                    conversation: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                    path: PathBuf::from(row.get::<_, String>(1)?),
                    owner: row.get(2)?,
                    role: row.get(3)?,
                    platform: row.get(4)?,
                    registered_at: row.get(5)?,
                    fingerprint: row.get(6)?,
                })
            },
        )?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn observe(
    conn: &Connection,
    id: Uuid,
    at: i64,
    fingerprint: Option<&str>,
    problem: Option<&str>,
    observation: Option<&crate::session_profiles::Observation>,
) -> Result<()> {
    if let Some(observation) = observation {
        ensure!(
            observation.conversation == id,
            "the shepherd profile belongs to another session"
        );
        let repo = ConversationRepo::new(conn);
        let saved = repo
            .get(id)?
            .ok_or_else(|| anyhow::anyhow!("the shepherd conversation disappeared"))?;
        if saved.agent_session_id != observation.session {
            repo.set_agent_session(
                id,
                observation.session.as_deref(),
                Some("Shepherd transcript"),
            )?;
        }
        crate::session_profiles::record(conn, observation)?;
    }
    let changed = conn.execute(
        "UPDATE shepherd_sessions SET seen_at = ?2, fingerprint = COALESCE(?3, fingerprint), problem = ?4
         WHERE conversation_id = ?1 AND seen_at <= ?2",
        params![uuid_to_blob(id), at, fingerprint, problem],
    )?;
    ensure!(
        changed == 1,
        "the shepherd transcript registration is missing or newer"
    );
    Ok(())
}

pub(crate) fn ensure_measures(conn: &Connection) -> Result<()> {
    for column in ["tokens", "idle_ms"] {
        let exists = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('shepherd_sessions') WHERE name = ?1)",
            [column],
            |row| row.get::<_, bool>(0),
        )?;
        if !exists {
            conn.execute_batch(&format!(
                "ALTER TABLE shepherd_sessions ADD COLUMN {column} INTEGER"
            ))?;
        }
    }
    Ok(())
}

pub(crate) fn record_measures(
    conn: &Connection,
    id: Uuid,
    tokens: Option<u64>,
    idle_ms: Option<u64>,
) -> Result<()> {
    conn.execute(
        "UPDATE shepherd_sessions SET tokens = ?2, idle_ms = ?3 WHERE conversation_id = ?1",
        params![uuid_to_blob(id), tokens, idle_ms],
    )?;
    Ok(())
}

pub fn peer_measures(
    conn: &Connection,
    registered: &Registered,
) -> Result<Vec<(Option<u64>, Option<u64>)>> {
    if registered.role == "manager" {
        return Ok(Vec::new());
    }
    let Some(run) = registered.path.parent() else {
        return Ok(Vec::new());
    };
    let mut statement = conn.prepare("SELECT path, tokens, idle_ms FROM shepherd_sessions
        WHERE conversation_id != ?1 AND role != 'manager' AND (tokens IS NOT NULL OR idle_ms IS NOT NULL)")?;
    let mut rows = statement.query([uuid_to_blob(registered.conversation)])?;
    let mut measures = Vec::new();
    while let Some(row) = rows.next()? {
        if PathBuf::from(row.get::<_, String>(0)?).parent() == Some(run) {
            measures.push((row.get(1)?, row.get(2)?));
        }
    }
    Ok(measures)
}
