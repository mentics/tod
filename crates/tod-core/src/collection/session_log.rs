//! Agent sessions as Activity items: every conversation an agent held, about
//! a task or not, running or over, so its transcript can be opened from the
//! same collection its edits and the task's phase changes are in
//! (`doc/redesign/undo-and-activity.md`). [`super::sessions`] is only those
//! running now. Reads only.

use std::{collections::{BTreeSet, HashSet}, sync::Arc};

use anyhow::{Context as _, Result};
use rusqlite::{Connection, OptionalExtension, Row, params};
use tod_store::{
    conversation::{ConversationRepo, ProtocolKind, TurnRole},
    conversation_usage,
    outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob},
    review::Reviewer,
};
use uuid::Uuid;

use super::{Item, activity::{KIND_SESSION, LIMIT, Titles}, detail::millis, model::phase_label};
use crate::{
    chat::writable,
    self_improvement::detail::{Detail, Line, Link, Section, when},
};

pub fn id_of(node: Option<Uuid>, conversation: Uuid) -> String {
    format!("session:{}:{conversation}", node.map_or_else(|| "-".to_string(), |node| node.to_string()))
}

/// A conversation as the list needs it, read for hundreds at once.
struct Found {
    id: Uuid,
    node: Option<Uuid>,
    protocol: String,
    phase: Option<String>,
    group: i64,
    risk: bool,
    created_at: i64,
    updated_at: i64,
    last: Option<String>,
    asked: Option<String>,
}

const SELECT: &str = "SELECT c.id, COALESCE(c.focus_node_id, CASE WHEN c.focus_kind = 'node' THEN c.focus_id END), c.protocol,
        c.from_state, c.skill_group, c.reviewer, c.created_at, c.updated_at,
        (SELECT role FROM conversation_turns t WHERE t.conversation_id = c.id ORDER BY t.seq DESC LIMIT 1),
        (SELECT substr(body, 1, 400) FROM conversation_turns t WHERE t.conversation_id = c.id AND t.role = 'user' ORDER BY t.seq LIMIT 1)
    FROM conversations c";

fn found(row: &Row<'_>) -> rusqlite::Result<Found> {
    Ok(Found {
        id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
        node: row.get::<_, Option<Vec<u8>>>(1)?.map(|id| blob_to_uuid_sql(&id)).transpose()?,
        protocol: row.get(2)?,
        phase: row.get(3)?,
        group: row.get(4)?,
        risk: row.get::<_, Option<String>>(5)?.as_deref() == Some(Reviewer::Risk.as_str()),
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        last: row.get(8)?,
        asked: row.get(9)?,
    })
}

impl Found {
    fn protocol(&self) -> Result<ProtocolKind> {
        ProtocolKind::parse(&self.protocol).with_context(|| format!("conversation {}", self.id))
    }

    /// "Review session", as the running ones are named.
    fn work(&self, protocol: ProtocolKind) -> String {
        if writable(protocol) {
            return "Chat".into();
        }
        super::sessions::work_of(&format!("{}{}", tod_store::activity::KIND_PROTOCOL_PREFIX, self.protocol))
    }

    fn name(&self, protocol: ProtocolKind, on: Option<&str>) -> String {
        let asked = self.asked.as_deref().filter(|_| writable(protocol)).map(|text| super::activity::short(text, 90));
        let mut name = self.work(protocol);
        if let Some(asked) = asked.filter(|asked| !asked.is_empty()) {
            name.push_str(&format!(": {asked}"));
        }
        if self.risk {
            name.push_str(" (risk)");
        }
        if self.group > 0 {
            name.push_str(&format!(" · skills {}", self.group + 1));
        }
        if let Some(on) = on {
            name.push_str(&format!(" · {on}"));
        }
        name
    }

    /// `working` is whether an agent turn is in flight on the node.
    fn status(&self, protocol: ProtocolKind, working: bool) -> Result<&'static str> {
        Ok(match self.last.as_deref().map(TurnRole::parse).transpose()? {
            Some(TurnRole::Error) => "Failed",
            Some(TurnRole::User | TurnRole::Continuation | TurnRole::Rotation) if working => "Working",
            // Its turn was cut off: no reply came and nothing works on it.
            Some(TurnRole::User | TurnRole::Continuation | TurnRole::Rotation) => "Stopped",
            // A chat has no end.
            _ if writable(protocol) => "",
            _ => "Finished",
        })
    }
}

/// The newest sessions, and those of `edited` that are older.
fn read(conn: &Connection, edited: &BTreeSet<Uuid>) -> Result<Vec<Found>> {
    let mut newest = conn.prepare(&format!("{SELECT} ORDER BY c.updated_at DESC, c.rowid DESC LIMIT ?1"))?;
    let mut all = newest
        .query_map(params![i64::try_from(LIMIT).unwrap_or(i64::MAX)], found)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let have: HashSet<Uuid> = all.iter().map(|session| session.id).collect();
    let mut one = conn.prepare(&format!("{SELECT} WHERE c.id = ?1"))?;
    for id in edited.iter().filter(|id| !have.contains(id)) {
        all.extend(one.query_row(params![uuid_to_blob(*id)], found).optional()?);
    }
    Ok(all)
}

pub(super) fn items(conn: &Connection, edited: &BTreeSet<Uuid>, titles: &mut Titles<'_>, now_ms: i64) -> Result<Vec<Item>> {
    let working = super::sessions::working_nodes(conn, now_ms)?;
    read(conn, edited)?
        .into_iter()
        .map(|session| {
            let protocol = session.protocol()?;
            let on = session.node.map(|node| titles.of(node)).transpose()?.flatten();
            Ok(Item {
                id: id_of(session.node, session.id).into(),
                name: session.name(protocol, on.as_deref()).into(),
                kind: KIND_SESSION,
                status: session.status(protocol, session.node.is_some_and(|node| working.contains(&node)))?,
                phase: session.phase.clone().unwrap_or_default().into(),
                tags: Arc::from(["Agent".to_string(), session.work(protocol)]),
                cost: None,
                unpriced: 0,
                session: None,
                parent: None,
                detail: None,
                at: millis(session.created_at),
            })
        })
        .collect()
}

/// The transcript of `conversation`, for the inspector to link to. `None` for
/// one about no task: the conversation panel opens conversations by task.
pub(super) fn transcript(node: Option<Uuid>, conversation: Uuid) -> Line {
    match node {
        Some(node) => Line {
            label: "Transcript".into(),
            text: "Read it in the conversation panel".into(),
            link: Some(Link::Chat { item: node.to_string(), session: Some(conversation.to_string()), turn: None, excerpt: String::new() }),
        },
        None => Line {
            label: "Transcript".into(),
            text: "It is about no task, and the conversation panel opens conversations by task.".into(),
            link: None,
        },
    }
}

pub(super) fn detail(conn: &Connection, id: Uuid, titles: &mut Titles<'_>, now_ms: i64) -> Result<Detail> {
    let session = conn
        .query_row(&format!("{SELECT} WHERE c.id = ?1"), params![uuid_to_blob(id)], found)
        .optional()?
        .with_context(|| format!("session {id} is no longer recorded"))?;
    let repo = ConversationRepo::new(conn);
    let conversation = repo.get(id)?.with_context(|| format!("session {id} is no longer recorded"))?;
    let protocol = session.protocol()?;
    let line = |label: &str, text: String| Line { label: label.into(), text, link: None };
    let working = session.node.map(|node| super::sessions::working_nodes(conn, now_ms).map(|all| all.contains(&node))).transpose()?;
    let mut lines = vec![line("Work", session.name(protocol, None))];
    let status = session.status(protocol, working.unwrap_or(false))?;
    if !status.is_empty() {
        lines.push(line("Status", status.into()));
    }
    if let Some(phase) = session.phase.as_deref() {
        lines.push(line("Phase", phase_label(phase)));
    }
    let ran_on = [&conversation.platform, &conversation.model, &conversation.effort];
    let ran_on: Vec<&str> = ran_on.into_iter().flatten().map(String::as_str).filter(|part| !part.trim().is_empty()).collect();
    if !ran_on.is_empty() {
        lines.push(line("Agent", ran_on.join(" · ")));
    }
    lines.push(line("Started", when(millis(session.created_at))));
    lines.push(line("Last message", when(millis(session.updated_at))));
    lines.push(line("Messages", repo.turns(id)?.len().to_string()));
    if let Some(cost) = conversation_usage::conversation_cost(conn, id)?.label() {
        lines.push(line("Cost", cost));
    }
    if let Some(node) = session.node {
        let title = titles.of(node)?.unwrap_or_else(|| format!("{node} (deleted)"));
        lines.push(Line { label: "Task".into(), text: title, link: Some(Link::Item(node.to_string())) });
    }
    lines.push(transcript(session.node, id));
    Ok(Detail { sections: vec![Section { heading: "Session".into(), lines }], actions: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::{
        activity::ActivityLease,
        conversation::Focus,
        fleet::FleetStore,
        interview::InterviewCommand,
        outline::{CreatePosition, OutlineMutation},
    };

    fn hold(fleet: &FleetStore, focus: Focus, protocol: ProtocolKind, turns: &[(TurnRole, &str)]) -> Uuid {
        let id = Uuid::new_v4();
        let create = InterviewCommand::CreateConversation {
            id,
            focus,
            protocol,
            platform: Some("claude".into()),
            model: Some("sonnet".into()),
            effort: None,
        };
        fleet.interview("user", create).unwrap();
        let conn = Connection::open(fleet.paths().db()).unwrap();
        for (role, body) in turns {
            ConversationRepo::new(&conn).append_turn(id, *role, body).unwrap();
        }
        id
    }

    #[test]
    fn every_session_is_listed_with_how_it_stands_and_links_to_its_transcript() {
        let root = tod_test_util::scratch_dir(format!("tod-session-log-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let (list_id, node) = (fleet.list_outline_lists().unwrap()[0].id, Uuid::new_v4());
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

        let on = Focus::Node(node);
        let done = hold(&fleet, on, ProtocolKind::Implementation, &[(TurnRole::User, "Go"), (TurnRole::Agent, "Done")]);
        let failed = hold(&fleet, on, ProtocolKind::Verification, &[(TurnRole::User, "Go"), (TurnRole::Error, "No agent")]);
        let asked = hold(&fleet, on, ProtocolKind::Review, &[(TurnRole::User, "Go")]);
        let chat = hold(&fleet, on, ProtocolKind::Outline, &[(TurnRole::User, "Why is it slow?\nTell me"), (TurnRole::Agent, "It waits")]);
        let list = || {
            let items = fleet.read(super::super::activity::items_of).unwrap();
            items.into_iter().filter(|item| item.kind == KIND_SESSION).map(|item| (item.id.to_string(), item)).collect::<std::collections::HashMap<_, _>>()
        };
        let items = list();
        assert_eq!(items.len(), 4);
        let of = |id: Uuid| {
            let item = &items[&id_of(Some(node), id)];
            (item.name.as_ref(), item.status)
        };
        assert_eq!(of(done), ("Implementation session · Fix the export", "Finished"));
        assert_eq!(of(failed).1, "Failed");
        assert_eq!(of(asked), ("Review session · Fix the export", "Stopped"), "no reply came, and nothing works on it");
        assert_eq!(of(chat), ("Chat: Why is it slow? · Fix the export", ""));

        let _lease = ActivityLease::start(&fleet, node, "protocol:review", "daemon").unwrap();
        fleet.writer().flush().unwrap();
        assert_eq!(list()[&id_of(Some(node), asked)].status, "Working");

        let detail = fleet.read(|conn| super::super::activity::detail(conn, &id_of(Some(node), asked))).unwrap().unwrap();
        let link = detail.sections[0].lines.iter().find(|line| line.label == "Transcript").and_then(|line| line.link.clone());
        assert_eq!(link, Some(Link::Chat { item: node.to_string(), session: Some(asked.to_string()), turn: None, excerpt: String::new() }));
    }
}
