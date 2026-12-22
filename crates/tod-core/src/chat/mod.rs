//! The chats a person holds with agents, as any view shows them.
//!
//! A chat is an ordinary conversation in the store
//! ([`tod_store::conversation`]) that [`host::ChatHost`] runs, any number at
//! once, in the resident daemon. A view never talks to an agent: it names a
//! conversation, shows what [`load`] returns for it (the finished turns, with
//! the turn in flight as [`Live`]), and asks the host to send, stop, or answer
//! a permission. [`load`] takes any conversation, so the same view shows a
//! chat, a lifecycle session, or an old transcript.

pub mod changes;
pub mod images;
pub mod runner;
pub mod host;
pub mod import;

use anyhow::{Context as _, Result};
use rusqlite::Connection;
use std::collections::HashMap;
use std::path::Path;
use tod_agent::agent_launch::{
    default_effort_for, default_model_for, efforts_for, models_for, parse_platform, platform_storage,
};
use tod_agent::{AgentLaunchOptions, AgentPlatform};
use tod_store::chats::{self, Live};
use tod_store::conversation::{Conversation, ConversationRepo, Focus, ProtocolKind, Turn, TurnRole};
use tod_store::decisions::DecisionRepo;
use tod_store::outline::DisplayTitle as _;
use tod_store::fleet::FleetStore;
use uuid::Uuid;

use crate::conversation::{ConversationConfig, ConversationDriver};

/// What a chat wants the user to know at a glance. When an item has several,
/// the one that needs them most is shown (the order here).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mark {
    /// It has a conversation, all of it seen.
    Seen,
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
            Mark::Seen => "Has a conversation",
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

/// The mark of every conversation that wants attention.
pub fn conversation_marks(conn: &Connection, live: &[Live]) -> Result<HashMap<Uuid, Mark>> {
    let mut marks: HashMap<Uuid, Mark> =
        chats::unread(conn)?.into_iter().map(|(id, _)| (id, Mark::Unread)).collect();
    marks.extend(live.iter().filter_map(|chat| Some((chat.conversation, Mark::of_live(chat)?))));
    Ok(marks)
}

/// The mark of every item with a chat.
pub fn item_marks(conn: &Connection, live: &[Live]) -> Result<HashMap<Uuid, Mark>> {
    let held = conn
        .prepare("SELECT DISTINCT focus_id FROM conversations WHERE protocol = ?1 AND focus_kind = 'node' AND focus_id IS NOT NULL")?
        .query_map([ProtocolKind::Outline.as_str()], |row| tod_store::outline::uuid_blob::blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let held = held.into_iter().map(|node| (node, Mark::Seen));
    // A lifecycle session is not a chat: the item's own status says it runs.
    let live: Vec<&Live> = live.iter().filter(|chat| !chat.runner).collect();
    let running = |id: Uuid| live.iter().any(|chat| chat.conversation == id && chat.running);
    let unread = chats::unread(conn)?
        .into_iter()
        .filter(|(id, _)| !running(*id))
        .filter_map(|(_, node)| Some((node?, Mark::Unread)));
    let working = live.iter().filter_map(|chat| Some((chat.focus.node_id()?, Mark::of_live(chat)?)));
    let mut marks: HashMap<Uuid, Mark> = HashMap::new();
    for (node, mark) in held.chain(unread).chain(working) {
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
    /// The messages waiting for the reply to end, the next one first.
    pub queue: Vec<chats::Queued>,
    /// What it changed in the outline.
    pub changes: Vec<changes::Change>,
    /// The last failure, when the transcript does not say it already.
    pub error: Option<String>,
    /// Whether the user can send to it ([`takes_messages`]).
    pub writable: bool,
}

impl Chat {
    /// Take what the conversation is doing now. A turn whose reply is already
    /// among the finished ones is over, whatever `live` still says of it, so
    /// the reply never shows twice.
    pub fn set_live(&mut self, live: Option<Live>) {
        self.live = live.filter(|live| {
            !live.running
                || !self.turns.last().is_some_and(|turn| {
                    matches!(turn.role, TurnRole::Agent | TurnRole::Error) && turn.created_at >= live.started_at
                })
        });
    }

    /// The newest finished turn, for [`chats::Op::Seen`].
    pub fn last_seq(&self) -> i64 {
        self.turns.last().map_or(0, |turn| turn.seq)
    }
}

pub(crate) fn writable(protocol: ProtocolKind) -> bool {
    matches!(protocol, ProtocolKind::Outline | ProtocolKind::Chat)
}

/// Whether the user can send to `conversation`: a chat, or the session that
/// read a request which now waits for them (`doc/lifecycle/triage.md`). Any
/// other session of the lifecycle's only its runner continues.
pub(crate) fn takes_messages(conn: &Connection, conversation: &Conversation) -> Result<bool> {
    Ok(writable(conversation.protocol)
        || conversation.protocol == ProtocolKind::Triage
            && DecisionRepo::new(conn)
                .for_triage_conversation(conversation.id)?
                .is_some_and(|request| request.status == tod_store::decisions::DECISION_PENDING))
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
    let mut chat = Chat {
        id,
        focus: conversation.focus,
        protocol: conversation.protocol,
        title: title_of(conn, &conversation)?,
        chosen: chats::state(conn, id)?.and_then(|state| state.launch),
        used,
        turns,
        live: None,
        queue: chats::queue(conn, id)?,
        changes: changes::list(conn, id)?,
        error,
        writable: takes_messages(conn, &conversation)?,
    };
    chat.set_live(live);
    Ok(Some(chat))
}

/// Whether the task's runner has a turn in flight in `session`, a triage
/// session: here (its activity lease), or in the task's sandbox.
pub(crate) fn runner_is_replying(conn: &Connection, session: &Conversation, now_ms: i64) -> Result<bool> {
    use tod_store::{activity, cloud_activity};
    let Some(node) = session.focus.node_id() else { return Ok(false) };
    let kind = format!("{}{}", activity::KIND_PROTOCOL_PREFIX, session.protocol.as_str());
    let here = activity::ActivityRepo::new(conn).list_for_nodes(&[node])?.iter().any(|lease| lease.kind == kind && lease.is_live(now_ms));
    let there = || Ok::<_, anyhow::Error>(runner_live(conn, session)?.is_some() && cloud_activity::get(conn, node)?.is_some_and(|beat| beat.is_live(now_ms)));
    Ok(here || there()?)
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
        queued: None,
        runner: true,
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

/// What a view shows beside one conversation: the item or request it is about,
/// the other conversations about it, and what a message would run on.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub title: String,
    /// The request's question, for a conversation about one.
    pub question: Option<String>,
    pub entries: Vec<Entry>,
    /// The conversation shown: the one asked for, else the latest.
    pub id: Option<Uuid>,
    /// `None` when it has no message yet.
    pub chat: Option<Chat>,
    pub default_launch: AgentLaunchOptions,
}

/// Everything a view needs to show `conversation` about `node`, or about one
/// `request` on it. Reads only; run it off the UI thread.
pub fn page(
    fleet: &FleetStore,
    data_root: &Path,
    node: Uuid,
    request: Option<Uuid>,
    conversation: Option<Uuid>,
    live: &[Live],
) -> Result<Page> {
    let config = ConversationConfig::for_data_root(data_root).map_err(anyhow::Error::msg)?;
    let default_launch = default_launch(fleet, config, Focus::Node(node));
    Ok(fleet.read(|conn| {
        let title = crate::conversation::context::focus_selection(conn, Focus::Node(node))?.display_title();
        let question = match request {
            None => None,
            Some(id) => Some(DecisionRepo::new(conn).get(id)?.context("the request is no longer there")?.question),
        };
        let entries = entries(conn, node, request, live)?;
        let id = conversation.or_else(|| entries.first().map(|entry| entry.id));
        let chat = id.map(|id| load(conn, id, live)).transpose()?.flatten();
        Ok(Page { title, question, entries, id, chat, default_launch })
    })?)
}

/// What every view of the chats shares: the items' marks, and what a chat can
/// run on.
#[derive(Debug, Clone, PartialEq)]
pub struct Overview {
    pub marks: HashMap<Uuid, Mark>,
    pub providers: Vec<Provider>,
}

pub fn overview(fleet: &FleetStore, data_root: &Path, live: &[Live]) -> Result<Overview> {
    let settings = tod_store::TodPaths::at(data_root).settings_path();
    let order = tod_store::TodSettings::load_for_fleet(&settings, data_root)?.agent_provider_order;
    Ok(fleet.read(|conn| {
        Ok(Overview { marks: item_marks(conn, live)?, providers: providers(conn, order.as_deref())? })
    })?)
}

/// What a chat about `focus` runs on when the user picks nothing.
pub fn default_launch(fleet: &FleetStore, config: ConversationConfig, focus: Focus) -> AgentLaunchOptions {
    ConversationDriver::new(config, focus, ProtocolKind::Outline).launch_options(fleet)
}

#[cfg(test)]
mod tests;
