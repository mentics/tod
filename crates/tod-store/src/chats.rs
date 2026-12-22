//! The chats a person holds with agents: what tod keeps about each one beside
//! its conversation row and turns ([`crate::conversation`]), and the shapes
//! the app and the daemon that hosts them (`tod_core::chat::host`) exchange.
//!
//! `chat_state` has a row for a conversation from the first message sent to
//! it through the host. It is this machine's own bookkeeping (what the user
//! picked and has read here), so it is neither synced nor journaled; the
//! messages themselves are, with the conversation. `chat_queue` holds the
//! messages sent while the agent was still replying, until each is sent; it is
//! this machine's too, since only the daemon here can send them.

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tod_agent::{AgentLaunchOptions, PermissionRequest, ReplyPart};
use uuid::Uuid;

use crate::conversation::{ConversationRepo, Focus, ProtocolKind, TurnAttachment, TurnRole};
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

pub const CREATE_TABLES: &str = "
    CREATE TABLE IF NOT EXISTS chat_state (
        conversation_id BLOB PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        request_id  BLOB,
        launch      TEXT,
        seen_seq    INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS idx_chat_state_request ON chat_state(request_id);
    CREATE TABLE IF NOT EXISTS chat_queue (
        id BLOB PRIMARY KEY NOT NULL,
        conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        position    INTEGER NOT NULL,
        message     TEXT NOT NULL,
        queued_at   INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_chat_queue_conversation ON chat_queue(conversation_id, position);
    CREATE TABLE IF NOT EXISTS chat_models (
        platform    TEXT PRIMARY KEY NOT NULL,
        models      TEXT NOT NULL,
        efforts     TEXT NOT NULL,
        updated_at  INTEGER NOT NULL
    );
";

/// One message to a chat. The caller names the conversation, so any number of
/// new ones can be started on the same item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Send {
    pub conversation: Uuid,
    pub focus: Focus,
    pub text: String,
    /// The images it carries, kept under the data root already
    /// (`tod_core::chat::images::attach`). A message may be images alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<TurnAttachment>,
    /// What the user picked for this conversation; `None` runs it on the
    /// settings and the node's Agent capability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<AgentLaunchOptions>,
    /// The request (a `decisions` id) a new conversation is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<Uuid>,
}

/// A message waiting for the conversation's reply to end.
#[derive(Debug, Clone, PartialEq)]
pub struct Queued {
    pub id: Uuid,
    pub send: Send,
    /// When it was queued (ms).
    pub at: i64,
}

/// What the user does with a conversation's queued message `item`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum QueueOp {
    /// Send it now, stopping the reply in flight.
    SendNow { item: Uuid },
    /// Make it number `to` (from 1).
    Move { item: Uuid, to: usize },
    Remove { item: Uuid },
    /// Keep it from being sent while `by` edits it. The hold ends by itself
    /// unless it is asked for again (`tod_core::chat::host::EDIT_HOLD`).
    Edit { item: Uuid, by: Uuid },
    /// End the edit, with its new words and images.
    Save {
        item: Uuid,
        by: Uuid,
        text: String,
        #[serde(default)]
        attachments: Vec<TurnAttachment>,
    },
    /// End the edit, leaving it as it was.
    Release { item: Uuid, by: Uuid },
}

/// What a hosted chat is doing now. The finished turns are in the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    pub conversation: Uuid,
    pub focus: Focus,
    pub running: bool,
    /// When the turn in flight began (ms).
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub activity: Option<String>,
    /// The reply so far, part by part.
    #[serde(default)]
    pub parts: Vec<ReplyPart>,
    #[serde(default)]
    pub permission: Option<PermissionRequest>,
    /// The last turn's failure, until the next message.
    #[serde(default)]
    pub error: Option<String>,
    /// What the turn was started on.
    #[serde(default)]
    pub launch: Option<AgentLaunchOptions>,
    /// The queued message the turn is for; it leaves the queue once it is in
    /// the transcript.
    #[serde(default)]
    pub queued: Option<Uuid>,
    /// It is a lifecycle session's turn, which the node's runner started, not
    /// a chat's: shown while it runs, never marked as a chat.
    #[serde(default)]
    pub runner: bool,
}

/// What `chat_state` holds for one conversation.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    pub request: Option<Uuid>,
    pub launch: Option<AgentLaunchOptions>,
    pub seen_seq: i64,
}

/// A conversation kept outside the database until now, as [`Op::Import`]
/// takes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Imported {
    pub id: Uuid,
    pub focus: Focus,
    #[serde(default)]
    pub request: Option<Uuid>,
    #[serde(default)]
    pub platform: Option<String>,
    pub updated_at: i64,
    /// Role, text and time (ms) of each turn, in order.
    pub turns: Vec<(TurnRole, String, i64)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// A message is about to go to the conversation: keep what it runs on and
    /// what it is about. The user has read all there is so far, unless it was
    /// `queued`.
    Sent {
        conversation: Uuid,
        #[serde(default)]
        queued: bool,
        #[serde(default)]
        launch: Option<AgentLaunchOptions>,
        #[serde(default)]
        request: Option<Uuid>,
    },
    /// The user has seen the conversation up to turn `seq`.
    Seen { conversation: Uuid, seq: i64 },
    /// The host stopped without finishing these turns: every chat of its own
    /// still waiting on an agent gets an error turn saying `body`.
    CloseInterrupted { body: String },
    /// Put a message at the end of its conversation's queue.
    Enqueue { id: Uuid, send: Send, at: i64 },
    /// Change a queued message's words and images.
    Requeue {
        id: Uuid,
        text: String,
        #[serde(default)]
        attachments: Vec<TurnAttachment>,
    },
    /// Take a message out of the queue.
    Unqueue { id: Uuid },
    /// The order of a conversation's queued messages.
    OrderQueue { ids: Vec<Uuid> },
    /// What `platform` offered when a session last opened on this machine.
    Models { platform: String, models: Vec<String>, efforts: Vec<String>, at: i64 },
    /// Bring in a conversation kept outside the database. One already here is
    /// left as it is (`false`).
    Import(Imported),
}

pub fn run_op(conn: &Connection, actor: &str, op: &Op) -> Result<serde_json::Value> {
    if crate::conversation::actor_conversation(actor).is_some()
        || crate::conversation::agent_actor_conversation(actor).is_some()
    {
        bail!("a chat's choices and read marks are the user's; an agent session cannot change them");
    }
    match op {
        Op::Sent { conversation, queued, launch, request } => {
            conn.execute(
                "INSERT INTO chat_state (conversation_id, request_id, launch, seen_seq)
                 VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(seq), 0) FROM conversation_turns WHERE conversation_id = ?1))
                 ON CONFLICT(conversation_id) DO UPDATE SET
                    request_id = COALESCE(chat_state.request_id, excluded.request_id),
                    launch = excluded.launch,
                    seen_seq = CASE WHEN ?4 THEN chat_state.seen_seq ELSE excluded.seen_seq END",
                params![
                    uuid_to_blob(*conversation),
                    request.map(uuid_to_blob),
                    launch.as_ref().map(serde_json::to_string).transpose()?,
                    queued,
                ],
            )?;
            Ok(serde_json::Value::Null)
        }
        Op::Seen { conversation, seq } => {
            conn.execute(
                "UPDATE chat_state SET seen_seq = MAX(seen_seq, ?2) WHERE conversation_id = ?1",
                params![uuid_to_blob(*conversation), seq],
            )?;
            Ok(serde_json::Value::Null)
        }
        Op::CloseInterrupted { body } => {
            let ids = conn
                .prepare(
                    "SELECT t.conversation_id FROM conversation_turns t
                     JOIN chat_state s ON s.conversation_id = t.conversation_id
                     WHERE t.role IN ('user', 'continuation')
                       AND t.seq = (SELECT MAX(seq) FROM conversation_turns WHERE conversation_id = t.conversation_id)",
                )?
                .query_map([], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let repo = ConversationRepo::new(conn);
            for id in &ids {
                repo.append_turn(*id, TurnRole::Error, body)?;
            }
            Ok(serde_json::json!(ids))
        }
        Op::Enqueue { id, send, at } => {
            conn.execute(
                "INSERT INTO chat_queue (id, conversation_id, position, message, queued_at)
                 VALUES (?1, ?2, (SELECT COALESCE(MAX(position), 0) + 1 FROM chat_queue WHERE conversation_id = ?2), ?3, ?4)",
                params![uuid_to_blob(*id), uuid_to_blob(send.conversation), serde_json::to_string(send)?, at],
            )?;
            Ok(serde_json::Value::Null)
        }
        Op::Requeue { id, text, attachments } => {
            let message: Option<String> = conn
                .query_row("SELECT message FROM chat_queue WHERE id = ?1", params![uuid_to_blob(*id)], |row| row.get(0))
                .optional()?;
            let Some(message) = message else { bail!("that message is no longer queued") };
            let send = Send { text: text.clone(), attachments: attachments.clone(), ..serde_json::from_str(&message)? };
            conn.execute(
                "UPDATE chat_queue SET message = ?2 WHERE id = ?1",
                params![uuid_to_blob(*id), serde_json::to_string(&send)?],
            )?;
            Ok(serde_json::Value::Null)
        }
        Op::Unqueue { id } => {
            if conn.execute("DELETE FROM chat_queue WHERE id = ?1", params![uuid_to_blob(*id)])? == 0 {
                bail!("that message is no longer queued");
            }
            Ok(serde_json::Value::Null)
        }
        Op::OrderQueue { ids } => {
            for (ix, id) in ids.iter().enumerate() {
                conn.execute(
                    "UPDATE chat_queue SET position = ?2 WHERE id = ?1",
                    params![uuid_to_blob(*id), ix as i64 + 1],
                )?;
            }
            Ok(serde_json::Value::Null)
        }
        Op::Models { platform, models, efforts, at } => {
            conn.execute(
                "INSERT INTO chat_models (platform, models, efforts, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(platform) DO UPDATE SET models = excluded.models,
                    efforts = excluded.efforts, updated_at = excluded.updated_at",
                params![platform, serde_json::to_string(models)?, serde_json::to_string(efforts)?, at],
            )?;
            Ok(serde_json::Value::Null)
        }
        Op::Import(chat) => Ok(serde_json::Value::Bool(import(conn, chat)?)),
    }
}

fn import(conn: &Connection, chat: &Imported) -> Result<bool> {
    let repo = ConversationRepo::new(conn);
    if repo.get(chat.id)?.is_some() {
        return Ok(false);
    }
    repo.create_with_id(chat.id, chat.focus, ProtocolKind::Outline, chat.platform.as_deref(), None, None)?;
    let id = uuid_to_blob(chat.id);
    for (ix, (role, body, at)) in chat.turns.iter().enumerate() {
        conn.execute(
            "INSERT INTO conversation_turns (id, conversation_id, seq, role, body, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![uuid_to_blob(Uuid::new_v4()), id, ix as i64 + 1, role.as_str(), body, at],
        )?;
    }
    let created = chat.turns.first().map_or(chat.updated_at, |turn| turn.2);
    conn.execute(
        "UPDATE conversations SET created_at = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, created, chat.updated_at],
    )?;
    conn.execute(
        "INSERT INTO chat_state (conversation_id, request_id, seen_seq) VALUES (?1, ?2, ?3)",
        params![id, chat.request.map(uuid_to_blob), chat.turns.len() as i64],
    )?;
    Ok(true)
}

fn launch_of(text: Option<String>) -> Result<Option<AgentLaunchOptions>> {
    Ok(text.map(|text| serde_json::from_str(&text)).transpose()?)
}

pub fn state(conn: &Connection, conversation: Uuid) -> Result<Option<State>> {
    let row = conn
        .query_row(
            "SELECT request_id, launch, seen_seq FROM chat_state WHERE conversation_id = ?1",
            params![uuid_to_blob(conversation)],
            |row| {
                Ok((
                    row.get::<_, Option<Vec<u8>>>(0)?.map(|b| blob_to_uuid_sql(&b)).transpose()?,
                    row.get::<_, Option<String>>(1)?,
                    row.get(2)?,
                ))
            },
        )
        .optional()?;
    row.map(|(request, launch, seen_seq)| Ok(State { request, launch: launch_of(launch)?, seen_seq })).transpose()
}

/// The messages waiting in `conversation`, the next one first.
pub fn queue(conn: &Connection, conversation: Uuid) -> Result<Vec<Queued>> {
    conn.prepare("SELECT id, message, queued_at FROM chat_queue WHERE conversation_id = ?1 ORDER BY position")?
        .query_map(params![uuid_to_blob(conversation)], |row| {
            Ok((blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?, row.get::<_, String>(1)?, row.get(2)?))
        })?
        .map(|row| {
            let (id, message, at) = row?;
            Ok(Queued { id, send: serde_json::from_str(&message)?, at })
        })
        .collect()
}

/// Every conversation with messages waiting.
pub fn queued_conversations(conn: &Connection) -> Result<Vec<Uuid>> {
    Ok(conn
        .prepare("SELECT DISTINCT conversation_id FROM chat_queue")?
        .query_map([], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Whether the conversation's last turn failed or was stopped. Its queue then
/// waits for the user instead of going on.
pub fn ended_badly(conn: &Connection, conversation: Uuid) -> Result<bool> {
    let last: Option<String> = conn
        .query_row(
            "SELECT role FROM conversation_turns WHERE conversation_id = ?1 ORDER BY seq DESC LIMIT 1",
            params![uuid_to_blob(conversation)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(last.as_deref() == Some(TurnRole::Error.as_str()))
}

/// Every chat with a finished turn the user has not seen, with its focus node
/// (`None` for a chat about the whole project).
pub fn unread(conn: &Connection) -> Result<Vec<(Uuid, Option<Uuid>)>> {
    Ok(conn
        .prepare(
            "SELECT c.id, CASE c.focus_kind WHEN 'node' THEN c.focus_id ELSE c.focus_node_id END
             FROM chat_state s JOIN conversations c ON c.id = s.conversation_id
             WHERE EXISTS (SELECT 1 FROM conversation_turns t WHERE t.conversation_id = s.conversation_id
                           AND t.role IN ('agent', 'error') AND t.seq > s.seen_seq)",
        )?
        .query_map([], |row| {
            Ok((
                blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                row.get::<_, Option<Vec<u8>>>(1)?.map(|b| blob_to_uuid_sql(&b)).transpose()?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

/// The conversations started about request `request`, latest first.
pub fn for_request(conn: &Connection, request: Uuid) -> Result<Vec<Uuid>> {
    Ok(conn
        .prepare(
            "SELECT c.id FROM chat_state s JOIN conversations c ON c.id = s.conversation_id
             WHERE s.request_id = ?1 ORDER BY c.updated_at DESC",
        )?
        .query_map(params![uuid_to_blob(request)], |row| blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?
        .collect::<rusqlite::Result<_>>()?)
}

/// The models and efforts `platform` offered when a session last opened here;
/// `None` until one has.
pub fn models(conn: &Connection, platform: &str) -> Result<Option<(Vec<String>, Vec<String>)>> {
    let row = conn
        .query_row("SELECT models, efforts FROM chat_models WHERE platform = ?1", params![platform], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .optional()?;
    row.map(|(models, efforts)| Ok((serde_json::from_str(&models)?, serde_json::from_str(&efforts)?))).transpose()
}
