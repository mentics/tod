//! Reusable prompt versions and the exact size observed at each dispatch.

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tod_agent::AgentLaunchOptions;
use uuid::Uuid;

use crate::outline::uuid_blob::{now_ms, uuid_to_blob};

/// These catalogs are shared across nodes and synced to their replicas.
/// They have no node owner to journal. A version keeps its first sample's
/// part sizes; each actual opening keeps its own sizes on the user turn.
pub const CATALOG_TABLES: &[&str] = &["context_versions", "context_version_parts"];

const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS context_versions (
        hash TEXT PRIMARY KEY NOT NULL,
        created_at INTEGER NOT NULL,
        platform TEXT NOT NULL,
        model TEXT NOT NULL,
        effort TEXT NOT NULL,
        overlay_commit TEXT
    );
    CREATE TABLE IF NOT EXISTS context_version_parts (
        context_version TEXT NOT NULL REFERENCES context_versions(hash) ON DELETE CASCADE,
        ordinal INTEGER NOT NULL,
        kind TEXT NOT NULL,
        name TEXT NOT NULL,
        hash TEXT,
        tokens INTEGER NOT NULL,
        grown_guidance INTEGER NOT NULL,
        PRIMARY KEY (context_version, ordinal)
    );
";

pub(crate) fn ensure_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_TABLES)?;
    for (table, column, definition) in [
        (
            "conversations",
            "context_version",
            "TEXT REFERENCES context_versions(hash)",
        ),
        (
            "conversation_turns",
            "context_version",
            "TEXT REFERENCES context_versions(hash)",
        ),
        ("conversation_turns", "context_manifest", "TEXT"),
        ("conversation_turns", "context_phase", "TEXT"),
        ("conversation_turns", "context_tokens", "INTEGER"),
    ] {
        let exists: bool = conn.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1)"),
            [column],
            |row| row.get(0),
        )?;
        if !exists {
            conn.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN {column} {definition}"
            ))?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub kind: String,
    pub name: String,
    pub hash: Option<String>,
    pub tokens: i64,
    pub grown_guidance: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stamp {
    pub phase: String,
    pub launch: AgentLaunchOptions,
    pub overlay_commit: Option<String>,
    pub parts: Vec<Part>,
    pub tokens: i64,
}

impl Stamp {
    pub fn version(&self) -> Result<String> {
        // Dynamic blocks can appear, disappear or change size between nodes.
        // The ordered reusable parts identify what the process actually changed.
        version_hash(
            crate::platform_storage(self.launch.platform),
            &self.launch.model,
            &self.launch.effort,
            self.overlay_commit.as_deref(),
            &self.parts,
        )
    }
}

fn version_hash(
    platform: &str,
    model: &str,
    effort: &str,
    overlay_commit: Option<&str>,
    parts: &[Part],
) -> Result<String> {
    let identity: Vec<_> = parts
        .iter()
        .filter_map(|part| part.hash.as_deref().map(|hash| (&part.kind, &part.name, hash)))
        .collect();
    let canonical = serde_json::to_vec(&(
        "tod-context-v1", platform, model, effort, overlay_commit, identity,
    ))?;
    Ok(format!("{:x}", Sha256::digest(canonical)))
}

pub(crate) fn verify_catalog_entry(conn: &Connection, version: &str) -> Result<()> {
    let (platform, model, effort, overlay): (String, String, String, Option<String>) = conn
        .query_row(
            "SELECT platform, model, effort, overlay_commit FROM context_versions WHERE hash = ?1",
            [version],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
    let parts = parts(conn, version)?;
    ensure!(
        parts.iter().all(|part| part.tokens >= 0)
            && version_hash(&platform, &model, &effort, overlay.as_deref(), &parts)? == version,
        "context catalog entry {version} does not match its manifest",
    );
    Ok(())
}

/// Record a dispatch and move the conversation's current pointer forward.
/// Called inside the same writer transaction as the Interview command.
pub(crate) fn record(
    conn: &Connection,
    conversation: Uuid,
    seq: i64,
    stamp: &Stamp,
) -> Result<String> {
    ensure!(
        stamp.tokens >= 0 && stamp.parts.iter().all(|part| part.tokens >= 0),
        "negative opening token count"
    );
    let version = stamp.version()?;
    let new = conn.execute(
        "INSERT INTO context_versions (hash, created_at, platform, model, effort, overlay_commit)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (hash) DO NOTHING",
        params![
            version,
            now_ms(),
            crate::platform_storage(stamp.launch.platform),
            stamp.launch.model,
            stamp.launch.effort,
            stamp.overlay_commit
        ],
    )?;
    if new != 0 {
        let mut insert = conn.prepare(
            "INSERT INTO context_version_parts
                 (context_version, ordinal, kind, name, hash, tokens, grown_guidance)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for (index, part) in stamp.parts.iter().enumerate() {
            insert.execute(params![
                version,
                index,
                part.kind,
                part.name,
                part.hash,
                part.tokens,
                part.grown_guidance
            ])?;
        }
    }
    let id = uuid_to_blob(conversation);
    let affected = conn.execute(
        "UPDATE conversation_turns SET context_version = ?3, context_manifest = ?4, context_phase = ?5, context_tokens = ?6
         WHERE conversation_id = ?1 AND seq = ?2 AND role = 'user'",
        params![id, seq, version, serde_json::to_string(&stamp.parts)?, stamp.phase, stamp.tokens],
    )?;
    ensure!(
        affected == 1,
        "user turn {seq} of conversation {conversation} does not exist"
    );
    conn.execute(
        "UPDATE conversations SET context_version = ?2 WHERE id = ?1
         AND NOT EXISTS (SELECT 1 FROM conversation_turns
             WHERE conversation_id = ?1 AND seq > ?3 AND context_version IS NOT NULL)",
        params![id, version, seq],
    )?;
    Ok(version)
}

/// The version of the opening sent on the first stamped turn.
pub fn opening_version(conn: &Connection, conversation: Uuid) -> Result<Option<String>> {
    Ok(conn.query_row(
        "SELECT context_version FROM conversation_turns
         WHERE conversation_id = ?1 AND context_version IS NOT NULL ORDER BY seq LIMIT 1",
        [uuid_to_blob(conversation)], |row| row.get(0),
    ).optional()?)
}

pub fn current(conn: &Connection, conversation: Uuid) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT context_version FROM conversations WHERE id = ?1",
            [uuid_to_blob(conversation)],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

pub fn parts(conn: &Connection, version: &str) -> Result<Vec<Part>> {
    let mut select = conn.prepare(
        "SELECT kind, name, hash, tokens, grown_guidance FROM context_version_parts
         WHERE context_version = ?1 ORDER BY ordinal",
    )?;
    Ok(select
        .query_map([version], |row| {
            Ok(Part {
                kind: row.get(0)?,
                name: row.get(1)?,
                hash: row.get(2)?,
                tokens: row.get(3)?,
                grown_guidance: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
    use tod_agent::AgentPlatform;

    fn stamp(prompt: &str, dynamic_tokens: i64) -> Stamp {
        Stamp {
            phase: "design".into(),
            launch: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
            overlay_commit: None,
            tokens: 5 + dynamic_tokens,
            parts: vec![
                Part {
                    kind: "fragment".into(),
                    name: "surface/design".into(),
                    hash: Some(format!("{:x}", Sha256::digest(prompt))),
                    tokens: 5,
                    grown_guidance: false,
                },
                Part {
                    kind: "dynamic".into(),
                    name: "node".into(),
                    hash: None,
                    tokens: dynamic_tokens,
                    grown_guidance: false,
                },
            ],
        }
    }

    #[test]
    fn two_nodes_share_one_version_and_keep_their_observed_sizes() {
        let root = tod_test_util::scratch_dir("context-versions");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        ensure_schema(&conn).unwrap();
        let repo = ConversationRepo::new(&conn);
        let create = || {
            let id = Uuid::new_v4();
            repo.create_with_id(
                id,
                Focus::Node(Uuid::new_v4()),
                ProtocolKind::Phase,
                None,
                None,
                None,
            )
            .unwrap();
            let seq = repo
                .append_turn(id, TurnRole::User, "Design this.")
                .unwrap()
                .seq;
            (id, seq)
        };
        let (a, seq_a) = create();
        let (b, seq_b) = create();
        assert_eq!(current(&conn, a).unwrap(), None);
        let v1 = record(&conn, a, seq_a, &stamp("Plan the change.", 10)).unwrap();
        let v2 = record(&conn, b, seq_b, &stamp("Plan the change.", 40)).unwrap();
        assert_eq!(v1, v2);
        assert_eq!(parts(&conn, &v1).unwrap()[1].tokens, 10);
        let recorded: i64 = conn.query_row(
            "SELECT context_tokens FROM conversation_turns WHERE conversation_id = ?1 AND seq = ?2",
            params![uuid_to_blob(b), seq_b], |row| row.get(0),
        ).unwrap();
        assert_eq!(recorded, 45);
        let next = repo
            .append_turn(a, TurnRole::User, "Start fresh.")
            .unwrap()
            .seq;
        let v3 = record(&conn, a, next, &stamp("Design the change.", 10)).unwrap();
        assert_ne!(v3, v1);
        assert_eq!(current(&conn, a).unwrap(), Some(v3.clone()));
        assert_eq!(current(&conn, b).unwrap(), Some(v1.clone()));
        assert_eq!(
            record(&conn, a, seq_a, &stamp("Plan the change.", 10)).unwrap(),
            v1
        );
        assert_eq!(current(&conn, a).unwrap(), Some(v3));
    }
}
