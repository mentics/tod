//! The chats a person holds with agents, as any view shows them.
//!
//! A chat is an ordinary conversation in the store
//! ([`tod_store::conversation`]) that [`host::ChatHost`] runs, any number at
//! once, in the resident daemon. A view never talks to an agent: it names a
//! conversation, shows what [`load`] returns for it (the finished turns, with
//! the turn in flight as [`Live`]), and asks the host to send, stop, or answer
//! a permission. [`load`] takes any conversation, so the same view shows a
//! chat, a lifecycle session, or an old transcript.

pub mod host;
pub mod import;

use anyhow::{Context as _, Result};
use rusqlite::Connection;
use std::collections::HashMap;
use tod_agent::agent_launch::{
    default_effort_for, default_model_for, efforts_for, models_for, parse_platform, platform_storage,
};
use tod_agent::{AgentLaunchOptions, AgentPlatform};
use tod_store::chats::{self, Live};
use tod_store::conversation::{Conversation, ConversationRepo, Focus, ProtocolKind, Turn, TurnRole};
use tod_store::decisions::DecisionRepo;
use tod_store::fleet::FleetStore;
use uuid::Uuid;

use crate::conversation::{ConversationConfig, ConversationDriver};

/// What a chat wants the user to know at a glance. When an item has several,
/// the one that needs them most is shown (the order here).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mark {
    /// It finished a turn the user has not seen.
    Unread,
    /// Its agent is taking a turn.
    Working,
    /// Its agent waits for the user to allow something.
    Permission,
}

impl Mark {
    /// What the mark says to someone who cannot see it, and on hover.
    pub fn label(self) -> &'static str {
        match self {
            Mark::Unread => "New reply",
            Mark::Working => "Agent working",
            Mark::Permission => "Needs your permission",
        }
    }

    pub fn of_live(live: &Live) -> Option<Self> {
        match (live.running, &live.permission) {
            (true, Some(_)) => Some(Mark::Permission),
            (true, None) => Some(Mark::Working),
            _ => None,
        }
    }
}

/// The mark of every conversation that has one.
pub fn conversation_marks(conn: &Connection, live: &[Live]) -> Result<HashMap<Uuid, Mark>> {
    let mut marks: HashMap<Uuid, Mark> =
        chats::unread(conn)?.into_iter().map(|(id, _)| (id, Mark::Unread)).collect();
    marks.extend(live.iter().filter_map(|chat| Some((chat.conversation, Mark::of_live(chat)?))));
    Ok(marks)
}

/// The mark of every item with a chat that has one.
pub fn item_marks(conn: &Connection, live: &[Live]) -> Result<HashMap<Uuid, Mark>> {
    let running = |id: Uuid| live.iter().any(|chat| chat.conversation == id && chat.running);
    let unread = chats::unread(conn)?
        .into_iter()
        .filter(|(id, _)| !running(*id))
        .filter_map(|(_, node)| Some((node?, Mark::Unread)));
    let working = live.iter().filter_map(|chat| Some((chat.focus.node_id()?, Mark::of_live(chat)?)));
    let mut marks: HashMap<Uuid, Mark> = HashMap::new();
    for (node, mark) in unread.chain(working) {
        let slot = marks.entry(node).or_insert(mark);
        *slot = mark.max(*slot);
    }
    Ok(marks)
}

/// One conversation in an item's list.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: Uuid,
    pub title: String,
    pub updated_at: i64,
    pub platform: Option<AgentPlatform>,
    pub mark: Option<Mark>,
}

/// The conversations about `node`, or about one `request` on it, latest first.
/// A request's list has its own discussions, then the session that asked and
/// the one triage read it in.
pub fn entries(conn: &Connection, node: Uuid, request: Option<Uuid>, live: &[Live]) -> Result<Vec<Entry>> {
    let repo = ConversationRepo::new(conn);
    let marks = conversation_marks(conn, live)?;
    let conversations = match request {
        None => {
            let mut all = Vec::new();
            for conversation in repo.conversations_for_focus(Focus::Node(node))? {
                let about_request = chats::state(conn, conversation.id)?.is_some_and(|s| s.request.is_some());
                if conversation.protocol == ProtocolKind::Outline && !about_request {
                    all.push(conversation);
                }
            }
            all
        }
        Some(request) => {
            let decision = DecisionRepo::new(conn).get(request)?.context("the request is no longer there")?;
            let mut ids = chats::for_request(conn, request)?;
            for id in [decision.conversation_id, decision.triage_conversation_id].into_iter().flatten() {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            ids.into_iter().filter_map(|id| repo.get(id).transpose()).collect::<Result<_>>()?
        }
    };
    conversations
        .into_iter()
        .map(|conversation| {
            Ok(Entry {
                id: conversation.id,
                title: title_of(conn, &conversation)?,
                updated_at: conversation.updated_at,
                platform: conversation.platform.as_deref().and_then(parse_platform),
                mark: marks.get(&conversation.id).copied(),
            })
        })
        .collect()
}

/// A conversation's title: the first line the user wrote in it, else its
/// session's name.
fn title_of(conn: &Connection, conversation: &Conversation) -> Result<String> {
    use rusqlite::OptionalExtension;
    let first: Option<String> = conn
        .query_row(
            "SELECT body FROM conversation_turns WHERE conversation_id = ?1 AND role = 'user' ORDER BY seq LIMIT 1",
            [tod_store::outline::uuid_blob::uuid_to_blob(conversation.id)],
            |row| row.get(0),
        )
        .optional()?;
    let line = first.as_deref().and_then(|body| body.lines().find(|line| !line.trim().is_empty()));
    Ok(match line {
        Some(line) => line.trim().chars().take(90).collect(),
        None => conversation.session_name.clone().unwrap_or_else(|| "New chat".into()),
    })
}

/// A conversation as a view shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Chat {
    pub id: Uuid,
    pub focus: Focus,
    pub protocol: ProtocolKind,
    pub title: String,
    /// What the user picked for it; `None` runs it on the defaults.
    pub chosen: Option<AgentLaunchOptions>,
    /// What its latest turn ran on, when it has had one.
    pub used: Option<AgentLaunchOptions>,
    pub turns: Vec<Turn>,
    pub live: Option<Live>,
    /// The last failure, when the transcript does not say it already.
    pub error: Option<String>,
}

impl Chat {
    /// Whether the user can send to it: a chat, not one of the sessions the
    /// lifecycle runs, which only its runner continues.
    pub fn writable(&self) -> bool {
        writable(self.protocol)
    }

    /// The newest finished turn, for [`chats::Op::Seen`].
    pub fn last_seq(&self) -> i64 {
        self.turns.last().map_or(0, |turn| turn.seq)
    }
}

pub(crate) fn writable(protocol: ProtocolKind) -> bool {
    matches!(protocol, ProtocolKind::Outline | ProtocolKind::Chat)
}

/// The conversation `id`; `None` before its first message.
pub fn load(conn: &Connection, id: Uuid, live: &[Live]) -> Result<Option<Chat>> {
    let repo = ConversationRepo::new(conn);
    let Some(conversation) = repo.get(id)? else {
        return Ok(None);
    };
    let turns = repo.turns(id)?;
    let mut live = live.iter().find(|chat| chat.conversation == id).cloned();
    if live.is_none() && !writable(conversation.protocol) {
        live = runner_live(conn, &conversation)?;
    }
    let error = live.as_ref().and_then(|chat| chat.error.clone()).filter(|error| {
        !turns.last().is_some_and(|turn| turn.role == TurnRole::Error && turn.body.contains(error.as_str()))
    });
    let used = conversation.platform.as_deref().and_then(parse_platform).map(|platform| AgentLaunchOptions {
        platform,
        model: conversation.model.clone().unwrap_or_default(),
        effort: conversation.effort.clone().unwrap_or_default(),
    });
    Ok(Some(Chat {
        id,
        focus: conversation.focus,
        protocol: conversation.protocol,
        title: title_of(conn, &conversation)?,
        chosen: chats::state(conn, id)?.and_then(|state| state.launch),
        used,
        turns,
        live,
        error,
    }))
}

/// The turn a node's runner has in flight for `conversation`, as the runner
/// records it for every machine (`tod_store::conversation_live`).
fn runner_live(conn: &Connection, conversation: &Conversation) -> Result<Option<Live>> {
    let Some(node) = conversation.focus.node_id() else { return Ok(None) };
    let Some(turn) = tod_store::conversation_live::get(conn, node)? else { return Ok(None) };
    Ok((turn.conversation_id == conversation.id).then(|| Live {
        conversation: conversation.id,
        focus: conversation.focus,
        running: true,
        started_at: turn.updated_at,
        activity: None,
        parts: turn.parts,
        permission: None,
        error: None,
        launch: None,
    }))
}

/// What one provider can be asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    pub platform: AgentPlatform,
    pub models: Vec<String>,
    /// Empty when the provider ties the effort to the model.
    pub efforts: Vec<String>,
    pub default_model: String,
    pub default_effort: String,
}

/// Every provider a chat can run on, in the order set in Settings → Agents
/// (all of them when none is set). Nothing is started to answer this: a
/// provider's models are the ones it listed the last time a session opened on
/// it here, after tod's own names for them.
pub fn providers(conn: &Connection, order: Option<&[AgentPlatform]>) -> Result<Vec<Provider>> {
    const ALL: [AgentPlatform; 4] =
        [AgentPlatform::Claude, AgentPlatform::OpenAi, AgentPlatform::Google, AgentPlatform::Cursor];
    order.unwrap_or(&ALL)
        .iter()
        .map(|&platform| {
            let mut models: Vec<String> = models_for(platform).iter().map(|m| m.to_string()).collect();
            let mut efforts: Vec<String> = efforts_for(platform).iter().map(|e| e.to_string()).collect();
            if let Some((listed, offered)) = chats::models(conn, platform_storage(platform))? {
                for id in listed {
                    let name = if platform == AgentPlatform::Cursor {
                        tod_agent::cursor_model_name(&id).to_string()
                    } else {
                        id
                    };
                    if !models.contains(&name) && !name.starts_with("auto") {
                        models.push(name);
                    }
                }
                if !offered.is_empty() {
                    efforts = offered;
                }
            }
            // Cursor takes no effort over ACP: each model runs at the one set
            // for it in Cursor.
            if platform == AgentPlatform::Cursor {
                efforts.clear();
            }
            Ok(Provider {
                platform,
                models,
                efforts,
                default_model: default_model_for(platform).to_string(),
                default_effort: default_effort_for(platform).to_string(),
            })
        })
        .collect()
}

/// What a chat about `focus` runs on when the user picks nothing.
pub fn default_launch(fleet: &FleetStore, config: ConversationConfig, focus: Focus) -> AgentLaunchOptions {
    ConversationDriver::new(config, focus, ProtocolKind::Outline).launch_options(fleet)
}

#[cfg(test)]
mod tests;
