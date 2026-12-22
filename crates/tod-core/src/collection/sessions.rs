//! Running agent sessions as collection items (`doc/redesign/status-bar.md`,
//! REQ-STATUS-02). A session is running while something holds a **live**
//! activity lease of kind `chat` or `protocol:*` on its task
//! (`tod_store::activity`: the proof that an agent turn is in progress, never
//! a claim). Each lease is one item of the opt-in type **Agent session**, so a
//! collection lists them only when it names that type, as it does Activity.
//!
//! Fields: the session's name (the row), its model, its cost so far (the
//! conversation's recorded turns at list prices), how long it has run (the
//! item's `at` is the lease start) and its task. The conversation is the
//! latest one focused on the task (a lease does not name it). Machine-local,
//! as the leases are. A session in a cloud sandbox holds its lease there, so
//! it is listed from what the supervisor syncs instead: the node's
//! `conversation_live` row (a turn in flight: its conversation, when it began,
//! what the conversation had spent) while its `cloud_activity` heartbeat is
//! fresh and not idle. Such an item is marked cloud (`Session::cloud`); its id
//! names the node, since a sandbox's lease ids do not reach this machine, and
//! it appears with the turn's first output. Reads only.

use tod_store::outline::DisplayTitle as _;
use std::sync::Arc;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use tod_store::{
    activity::{KIND_CHAT, KIND_PROTOCOL_PREFIX},
    cloud_activity, conversation_live::{self, LiveTurn}, conversation_usage,
    outline::{
        repos::NodeRepo,
        uuid_blob::{blob_to_uuid, uuid_to_blob},
    },
};
use uuid::Uuid;

use super::{
    Item, cost_of, unpriced_of,
    model::{Session, running_text},
    title::plain_title,
};
use crate::self_improvement::detail::{Detail, Line, Link, Section, when};

pub const KIND: &str = "Agent session";

/// The id of the item for lease `lease`.
pub fn id_of(lease: Uuid) -> String {
    format!("agent-session:{lease}")
}

/// The id of the item for the cloud session on `node`.
pub fn cloud_id_of(node: Uuid) -> String {
    format!("agent-session:cloud:{node}")
}

pub fn parse(id: &str) -> Option<Uuid> {
    Uuid::parse_str(id.strip_prefix("agent-session:")?).ok()
}

/// The node of a cloud session's id.
pub fn parse_cloud(id: &str) -> Option<Uuid> {
    Uuid::parse_str(id.strip_prefix("agent-session:cloud:")?).ok()
}

pub fn is_session(id: &str) -> bool {
    parse(id).is_some() || parse_cloud(id).is_some()
}

struct Live {
    lease: Uuid,
    node: Uuid,
    kind: String,
    started: i64,
}

fn live(conn: &Connection, now_ms: i64) -> Result<Vec<Live>> {
    let mut stmt = conn.prepare(
        "SELECT id, node_id, kind, started_at FROM node_activity
         WHERE (kind = ?1 OR kind LIKE ?2) AND heartbeat_at >= ?3 ORDER BY started_at, rowid",
    )?;
    let rows = stmt.query_map(
        params![KIND_CHAT, format!("{KIND_PROTOCOL_PREFIX}%"), now_ms - tod_store::activity::STALE_AFTER_MS],
        |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)),
    )?;
    let mut out = Vec::new();
    for row in rows {
        let (lease, node, kind, started) = row?;
        out.push(Live { lease: blob_to_uuid(&lease)?, node: blob_to_uuid(&node)?, kind, started });
    }
    Ok(out)
}

struct Conversation {
    id: Uuid,
    name: Option<String>,
    platform: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

fn conversation_of(conn: &Connection, node: Uuid) -> Result<Option<Conversation>> {
    let found = conn
        .query_row(
            "SELECT id, session_name, platform, model, effort FROM conversations
             WHERE COALESCE(focus_node_id, focus_id) = ?1 ORDER BY updated_at DESC, rowid DESC LIMIT 1",
            params![uuid_to_blob(node)],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((id, name, platform, model, effort)) = found else { return Ok(None) };
    let present = |text: Option<String>| text.filter(|t| !t.trim().is_empty());
    Ok(Some(Conversation { id: blob_to_uuid(&id)?, name: present(name), platform: present(platform), model: present(model), effort: present(effort) }))
}

/// What kind of work a lease is, as a person says it.
pub(super) fn work_of(kind: &str) -> String {
    match kind.strip_prefix(KIND_PROTOCOL_PREFIX) {
        Some(protocol) => {
            let words = protocol.replace('_', " ");
            let mut chars = words.chars();
            chars.next().map_or_else(|| "Agent session".into(), |c| format!("{}{} session", c.to_uppercase(), chars.as_str()))
        }
        None => "Chat session".into(),
    }
}

fn model_text(conversation: Option<&Conversation>) -> String {
    conversation.and_then(|c| c.model.clone().or_else(|| c.platform.clone())).unwrap_or_default()
}

/// A turn in flight in a node's cloud sandbox whose supervisor is heard from.
struct Cloud {
    node: Uuid,
    turn: LiveTurn,
}

fn cloud_live(conn: &Connection, now_ms: i64) -> Result<Vec<Cloud>> {
    let mut out = Vec::new();
    for turn in conversation_live::list(conn)? {
        let heard = cloud_activity::get(conn, turn.node_id)?.is_some_and(|beat| beat.is_live(now_ms));
        if heard {
            out.push(Cloud { node: turn.node_id, turn });
        }
    }
    Ok(out)
}

/// The conversation a cloud turn runs in, and the kind of work it is.
fn cloud_conversation(conn: &Connection, id: Uuid) -> Result<(Option<Conversation>, String)> {
    let found = conn
        .query_row(
            "SELECT session_name, platform, model, effort, protocol FROM conversations WHERE id = ?1",
            params![uuid_to_blob(id)],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let present = |text: Option<String>| text.filter(|t| !t.trim().is_empty());
    let Some((name, platform, model, effort, protocol)) = found else { return Ok((None, work_of(KIND_CHAT))) };
    let kind = match present(protocol).filter(|p| p != "outline") {
        Some(protocol) => format!("{KIND_PROTOCOL_PREFIX}{protocol}"),
        None => KIND_CHAT.to_string(),
    };
    Ok((Some(Conversation { id, name: present(name), platform: present(platform), model: present(model), effort: present(effort) }), work_of(&kind)))
}

/// The nodes an agent turn is in flight on, wherever it runs.
pub(super) fn working_nodes(conn: &Connection, now_ms: i64) -> Result<std::collections::HashSet<Uuid>> {
    let here = live(conn, now_ms)?.into_iter().map(|lease| lease.node);
    Ok(here.chain(cloud_live(conn, now_ms)?.into_iter().map(|cloud| cloud.node)).collect())
}

fn cloud_spent(turn: &LiveTurn) -> tod_store::conversation_usage::Spent {
    turn.spent.clone()
}

/// The running sessions at `now_ms`, oldest first, those in cloud sandboxes
/// after the ones on this machine.
pub fn items_of(conn: &Connection, now_ms: i64) -> Result<Vec<Item>> {
    let mut out = local_items(conn, now_ms)?;
    let nodes = NodeRepo::new(conn);
    for cloud in cloud_live(conn, now_ms)? {
        // A node's work runs in one place: a lease here wins.
        if out.iter().any(|item| item.session.as_ref().is_some_and(|s| s.task.as_ref() == cloud.node.to_string())) {
            continue;
        }
        let (conversation, work) = cloud_conversation(conn, cloud.turn.conversation_id)?;
        let task_name = nodes.get(cloud.node)?.map(|n| plain_title(&n.display_title())).unwrap_or_else(|| cloud.node.to_string());
        let spent = cloud_spent(&cloud.turn);
        out.push(Item {
            id: cloud_id_of(cloud.node).into(),
            name: conversation.as_ref().and_then(|c| c.name.clone()).unwrap_or_else(|| work.clone()).into(),
            kind: KIND,
            status: "Working",
            phase: "".into(),
            tags: Arc::from([work, "Cloud".to_string()]),
            cost: cost_of(&spent),
            unpriced: unpriced_of(&spent),
            parent: None,
            detail: None,
            at: super::detail::millis(cloud.turn.started_at),
            session: Some(Arc::new(Session {
                model: model_text(conversation.as_ref()),
                task: cloud.node.to_string().into(),
                task_name,
                cloud: true,
            })),
        });
    }
    Ok(out)
}

fn local_items(conn: &Connection, now_ms: i64) -> Result<Vec<Item>> {
    let nodes = NodeRepo::new(conn);
    let mut out = Vec::new();
    for lease in live(conn, now_ms)? {
        let conversation = conversation_of(conn, lease.node)?;
        let task_name = nodes.get(lease.node)?.map(|n| plain_title(&n.display_title())).unwrap_or_else(|| lease.node.to_string());
        let spent = match &conversation {
            Some(c) => Some(conversation_usage::conversation_cost(conn, c.id)?),
            None => None,
        };
        let name = conversation.as_ref().and_then(|c| c.name.clone()).unwrap_or_else(|| work_of(&lease.kind));
        out.push(Item {
            id: id_of(lease.lease).into(),
            name: name.into(),
            kind: KIND,
            status: "Working",
            phase: "".into(),
            tags: Arc::from([work_of(&lease.kind)]),
            cost: spent.as_ref().and_then(cost_of),
            unpriced: spent.as_ref().map_or(0, unpriced_of),
            parent: None,
            detail: None,
            at: super::detail::millis(lease.started),
            session: Some(Arc::new(Session { model: model_text(conversation.as_ref()), task: lease.node.to_string().into(), task_name, cloud: false })),
        });
    }
    Ok(out)
}

/// What the inspector shows for a session item, or `None` when it has ended.
pub fn detail(conn: &Connection, id: &str, now_ms: i64) -> Result<Option<Detail>> {
    if let Some(node) = parse_cloud(id) {
        return cloud_detail(conn, node, now_ms);
    }
    let Some(lease) = parse(id) else { return Ok(None) };
    let Some(found) = live(conn, now_ms)?.into_iter().find(|l| l.lease == lease) else { return Ok(None) };
    let conversation = conversation_of(conn, found.node)?;
    let line = |label: &str, text: String| Line { label: label.into(), text, link: None };
    let started = super::detail::millis(found.started);
    let mut facts = vec![
        line("Work", work_of(&found.kind)),
        line("Model", {
            let model = model_text(conversation.as_ref());
            match conversation.as_ref().and_then(|c| c.effort.clone()) {
                Some(effort) if !model.is_empty() => format!("{model}, {effort} effort"),
                _ if model.is_empty() => "not recorded".to_string(),
                _ => model,
            }
        }),
        line("Started", when(started)),
        line("Running", running_text(started, now_ms)),
    ];
    let cost = match &conversation {
        Some(c) => conversation_usage::conversation_cost(conn, c.id)?.label(),
        None => None,
    };
    facts.push(line("Cost so far", cost.unwrap_or_else(|| "nothing recorded yet".into())));
    let mut sections = vec![Section { heading: "Session".into(), lines: facts }];
    let task = NodeRepo::new(conn).get(found.node)?.map(|n| plain_title(&n.display_title())).unwrap_or_else(|| format!("{} (deleted)", found.node));
    let mut links = vec![Line { label: "Task".into(), text: task, link: Some(Link::Item(found.node.to_string())) }];
    if let Some(c) = &conversation {
        links.push(Line {
            label: "Conversation".into(),
            text: c.name.clone().unwrap_or_else(|| "Open the conversation".into()),
            link: Some(Link::Chat { item: found.node.to_string(), session: Some(c.id.to_string()), turn: None, excerpt: String::new() }),
        });
    }
    sections.push(Section { heading: "Open".into(), lines: links });
    Ok(Some(Detail { sections, actions: Vec::new() }))
}

/// What the inspector shows for a cloud session, or `None` when it has ended
/// (or its supervisor is no longer heard from).
fn cloud_detail(conn: &Connection, node: Uuid, now_ms: i64) -> Result<Option<Detail>> {
    let Some(cloud) = cloud_live(conn, now_ms)?.into_iter().find(|c| c.node == node) else { return Ok(None) };
    let (conversation, work) = cloud_conversation(conn, cloud.turn.conversation_id)?;
    let line = |label: &str, text: String| Line { label: label.into(), text, link: None };
    let started = super::detail::millis(cloud.turn.started_at);
    let model = model_text(conversation.as_ref());
    let model = match conversation.as_ref().and_then(|c| c.effort.clone()) {
        Some(effort) if !model.is_empty() => format!("{model}, {effort} effort"),
        _ if model.is_empty() => "not recorded".to_string(),
        _ => model,
    };
    let facts = vec![
        line("Work", work),
        line("Where", "Cloud sandbox".into()),
        line("Model", model),
        line("Started", when(started)),
        line("Running", running_text(started, now_ms)),
        line("Cost so far", cloud_spent(&cloud.turn).label().unwrap_or_else(|| "nothing recorded yet".into())),
    ];
    let task = NodeRepo::new(conn).get(node)?.map(|n| plain_title(&n.display_title())).unwrap_or_else(|| format!("{node} (deleted)"));
    let mut links = vec![Line { label: "Task".into(), text: task, link: Some(Link::Item(node.to_string())) }];
    if let Some(c) = &conversation {
        links.push(Line {
            label: "Conversation".into(),
            text: c.name.clone().unwrap_or_else(|| "Open the conversation".into()),
            link: Some(Link::Chat { item: node.to_string(), session: Some(c.id.to_string()), turn: None, excerpt: String::new() }),
        });
    }
    Ok(Some(Detail {
        sections: vec![Section { heading: "Session".into(), lines: facts }, Section { heading: "Open".into(), lines: links }],
        actions: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::model::Column;
    use tod_store::{
        activity::ActivityLease,
        fleet::FleetStore,
        outline::{CreatePosition, OutlineMutation},
    };

    fn store() -> (FleetStore, Uuid) {
        let root = tod_test_util::scratch_dir(format!("tod-sessions-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let node = Uuid::new_v4();
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Fix the export".into(),
            })
            .unwrap();
        (fleet, node)
    }

    #[test]
    fn a_live_agent_lease_is_a_session_item_and_a_stale_or_run_lease_is_not() {
        let (fleet, node) = store();
        let agent = ActivityLease::start(&fleet, node, "protocol:implement", "daemon").unwrap();
        let _run = ActivityLease::start(&fleet, node, "run", "daemon").unwrap();
        fleet.writer().flush().unwrap();
        let now = tod_store::outline::now_ms();
        let items = fleet.read(|conn| items_of(conn, now)).unwrap();
        assert_eq!(items.len(), 1, "the autopilot's run is not an agent session");
        let item = &items[0];
        assert_eq!(item.kind, KIND);
        let lease = parse(&item.id).expect("the id names the lease");
        assert!(item.at > 0 && item.at <= now);
        let session = item.session.as_ref().unwrap();
        assert_eq!(session.task_name, "Fix the export");
        assert_eq!(session.task.as_ref(), node.to_string());
        assert!(item.tags.contains(&"Implement session".to_string()));
        assert!(!Column::Task.value(item).is_empty() && Column::Model.value(item).is_empty());
        let shown = fleet.read(|conn| detail(conn, &id_of(lease), now)).unwrap().unwrap();
        let task = shown.sections.iter().flat_map(|s| &s.lines).find(|l| l.label == "Task").unwrap();
        assert_eq!(task.link, Some(Link::Item(node.to_string())));
        assert!(shown.sections[0].lines.iter().any(|l| l.label == "Running"));
        // Long after its last heartbeat it is no longer running.
        let later = now + tod_store::activity::STALE_AFTER_MS + 60_000;
        assert!(fleet.read(|conn| items_of(conn, later)).unwrap().is_empty());
        assert!(fleet.read(|conn| detail(conn, &id_of(lease), later)).unwrap().is_none());
        // Ending the work ends the session.
        agent.end(&fleet).unwrap();
        fleet.writer().flush().unwrap();
        assert!(fleet.read(|conn| items_of(conn, now)).unwrap().is_empty());
    }

    #[test]
    fn a_cloud_session_is_listed_while_its_supervisor_is_heard_and_marked_cloud() {
        use tod_store::{
            cloud_activity, conversation::{Focus, ProtocolKind}, conversation_live,
            interview::InterviewCommand,
        };
        let (fleet, node) = store();
        let conversation = Uuid::new_v4();
        fleet
            .interview(
                "user",
                InterviewCommand::CreateConversation {
                    id: conversation,
                    focus: Focus::Node(node),
                    protocol: ProtocolKind::Implementation,
                    platform: Some("claude".into()),
                    model: Some("sonnet".into()),
                    effort: None,
                },
            )
            .unwrap();
        let now = tod_store::outline::now_ms();
        let spent = tod_store::conversation_usage::Spent { turns: 2, micros: 3_200_000, ..Default::default() };
        let started = now - 5 * 60_000;
        let conn = rusqlite::Connection::open(fleet.paths().db()).unwrap();
        conversation_live::set_turn(&conn, node, conversation, &[], started, &spent, now).unwrap();
        // No heartbeat: the sandbox is not heard from, so nothing is running.
        assert!(fleet.read(|c| items_of(c, now)).unwrap().is_empty());
        cloud_activity::beat(&conn, node, "implementation", now).unwrap();
        let items = fleet.read(|c| items_of(c, now)).unwrap();
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!((item.kind, item.status), (KIND, "Working"));
        assert_eq!(parse_cloud(&item.id), Some(node));
        assert!(is_session(&item.id) && parse(&item.id).is_none());
        let session = item.session.as_ref().unwrap();
        assert!(session.cloud);
        assert_eq!(session.task_name, "Fix the export");
        assert_eq!(Column::Model.value(item), "sonnet · cloud");
        assert_eq!(Column::Cost.value(item), "$3");
        assert_eq!(Column::Running.value(item), "5m");
        assert!(item.tags.contains(&"Cloud".to_string()));
        let shown = fleet.read(|c| detail(c, &item.id, now)).unwrap().unwrap();
        let facts: Vec<_> = shown.sections[0].lines.iter().map(|l| (l.label.as_str(), l.text.as_str())).collect();
        assert!(facts.contains(&("Where", "Cloud sandbox")) && facts.contains(&("Running", "5m")));
        // Idle (the run ended) or stale heartbeats list nothing.
        cloud_activity::idle(&conn, node, now).unwrap();
        assert!(fleet.read(|c| items_of(c, now)).unwrap().is_empty());
        cloud_activity::beat(&conn, node, "implementation", now).unwrap();
        let later = now + cloud_activity::STALE_AFTER_MS + 1;
        assert!(fleet.read(|c| items_of(c, later)).unwrap().is_empty());
        assert!(fleet.read(|c| detail(c, &item.id, later)).unwrap().is_none());
        // The turn ended: the row is gone.
        conversation_live::clear(&conn, node).unwrap();
        assert!(fleet.read(|c| items_of(c, now)).unwrap().is_empty());
    }

    #[test]
    fn running_time_reads_as_a_person_says_it() {
        assert_eq!(running_text(0, 5), "");
        assert_eq!(running_text(1_000, 1_000 + 30_000), "under 1m");
        assert_eq!(running_text(0 + 1, 1 + 12 * 60_000), "12m");
        assert_eq!(running_text(1, 1 + 65 * 60_000), "1h 05m");
        assert_eq!(running_text(1, 1 + (50 * 60) * 60_000), "2d 2h");
    }

    #[test]
    fn ids_round_trip() {
        let lease = Uuid::new_v4();
        assert_eq!(parse(&id_of(lease)), Some(lease));
        assert!(!is_session("edit:x:1"));
    }
}
