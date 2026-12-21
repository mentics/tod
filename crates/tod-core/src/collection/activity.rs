//! Activity as a collection source (`doc/redesign/undo-and-activity.md`).
//!
//! What the data root recorded about what was done becomes items an ordinary
//! collection query selects, so the same chips search, filter, sort and group
//! it. Four kinds, all opt-in (`model::ACTIVITY_KINDS`):
//!
//! - **Edit**: one row of `conversation_actions`, which records every outline
//!   change with its before and after, an agent's (in a conversation) and a
//!   direct one's (`source` the actor). Tags: who (`User`/`Agent`) and what
//!   it touched. Status `Reversed` once something reversed it.
//! - **Event**: one `node_timeline` entry (a phase change, a gate or command
//!   check, a send-back, a note). Phase is the state the node was in.
//! - **Session**: the conversation an edit belongs to, so **Nest by Part of**
//!   groups a session's edits under it.
//! - **Setting**: a secret set or removed in Settings (field only, never the
//!   value; `tod_store::machine_settings::secret_changes`).
//!
//! The item's id carries its node (`edit:<node>:<action>`), so **Text
//! contains** a node's id selects that item's activity. Only the newest
//! [`LIMIT`] of each source are made, so a data root that has run for months
//! costs what a screenful does. The journal (`journey_changes`) is the raw row
//! feed under these and stays the inspector's merged history, not items.

use tod_store::outline::DisplayTitle as _;
use std::{collections::{BTreeSet, HashMap}, sync::Arc};

use anyhow::{Context as _, Result};
use rusqlite::{Connection, params};
use tod_store::{
    conversation::{ActionActor, ActionKind, ActionRow, ConversationRepo, Entity, EntitySnapshot},
    outline::{repos::NodeRepo, uuid_blob::blob_to_uuid},
};
use uuid::Uuid;

use super::{detail::millis, Item};
use crate::self_improvement::detail::{Action, Detail, Line, Link, Section, when};

pub const KIND_EDIT: &str = "Edit";
pub const KIND_EVENT: &str = "Event";
pub const KIND_SESSION: &str = "Session";
/// A secret changed in Settings: which field, set or removed, never the value.
pub const KIND_SETTING: &str = "Setting";

/// The newest this many of each source are listed.
pub const LIMIT: usize = 1000;

/// What an activity item id names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Id {
    Edit { node: Option<Uuid>, action: i64 },
    Event { node: Uuid, entry: Uuid },
    Session(Uuid),
    Secret(i64),
}

pub fn edit_id(node: Option<Uuid>, action: i64) -> String {
    format!("edit:{}:{action}", node.map_or("-".to_string(), |n| n.to_string()))
}

pub fn parse(id: &str) -> Option<Id> {
    let mut parts = id.split(':');
    match (parts.next()?, parts.next()?, parts.next()) {
        ("edit", node, Some(action)) => Some(Id::Edit { node: Uuid::parse_str(node).ok(), action: action.parse().ok()? }),
        ("event", node, Some(entry)) => Some(Id::Event { node: Uuid::parse_str(node).ok()?, entry: Uuid::parse_str(entry).ok()? }),
        ("secret", change, None) => Some(Id::Secret(change.parse().ok()?)),
        ("session", session, None) => Some(Id::Session(Uuid::parse_str(session).ok()?)),
        _ => None,
    }
}

/// Whether `id` is an activity item.
pub fn is_activity(id: &str) -> bool {
    parse(id).is_some()
}

fn actor_tag(action: &ActionRow) -> &'static str {
    match action.actor {
        ActionActor::Agent => "Agent",
        ActionActor::User => "User",
    }
}

fn entity_label(entity: Entity) -> &'static str {
    match entity {
        Entity::Node => "node",
        Entity::Obligation => "obligation",
        Entity::PlanStep => "plan step",
        Entity::Capabilities => "capabilities",
    }
}

fn short(text: &str, longest: usize) -> String {
    let first = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("");
    if first.chars().count() <= longest {
        return first.to_string();
    }
    let mut out: String = first.chars().take(longest.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn verb(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Create => "Added",
        ActionKind::Edit => "Changed",
        ActionKind::Move => "Moved",
        ActionKind::Delete => "Removed",
        ActionKind::Reverse => "Reversed a change to",
    }
}

/// Whether the user can reverse this edit: it was made in a conversation, is
/// not itself a reversal and nothing has reversed it. (A direct edit has no
/// conversation to reverse it through; the app's own undo covers that.)
pub fn reversible(action: &ActionRow) -> bool {
    action.conversation_id.is_some() && action.kind != ActionKind::Reverse && action.reversed_by.is_none()
}

struct Titles<'a> {
    nodes: NodeRepo<'a>,
    seen: HashMap<Uuid, Option<String>>,
}

impl<'a> Titles<'a> {
    fn new(conn: &'a Connection) -> Self {
        Self { nodes: NodeRepo::new(conn), seen: HashMap::new() }
    }

    fn of(&mut self, node: Uuid) -> Result<Option<String>> {
        if let Some(found) = self.seen.get(&node) {
            return Ok(found.clone());
        }
        let title = self.nodes.get(node)?.map(|n| super::title::plain_title(&n.display_title()));
        self.seen.insert(node, title.clone());
        Ok(title)
    }
}

fn edit_item(action: &ActionRow, titles: &mut Titles<'_>) -> Result<Item> {
    let node = action.node_id.or((action.entity == Entity::Node).then_some(action.entity_id));
    let text = action
        .after
        .as_ref()
        .or(action.before.as_ref())
        .map(EntitySnapshot::text)
        .map(|text| short(&text, 90))
        .unwrap_or_default();
    let on = match (action.entity, node) {
        (Entity::Node, _) | (_, None) => None,
        (_, Some(node)) => titles.of(node)?,
    };
    let mut name = format!("{} {}", verb(action.kind), entity_label(action.entity));
    if !text.is_empty() {
        name.push_str(&format!(": {text}"));
    }
    if let Some(on) = on {
        name.push_str(&format!(" · {on}"));
    }
    let status = if action.reversed_by.is_some() { "Reversed" } else { "Applied" };
    Ok(Item {
        id: edit_id(node, action.id).into(),
        name: name.into(),
        kind: KIND_EDIT,
        status,
        phase: "".into(),
        tags: Arc::from([actor_tag(action).to_string(), entity_label(action.entity).to_string(), if reversible(action) { "Reversible".into() } else { "Not reversible".into() }]),
        cost: None,
        unpriced: 0,
        session: None,
        parent: action.conversation_id.map(|id| format!("session:{id}").into()),
        detail: None,
        at: millis(action.at),
    })
}

/// The Activity items of a data root: the newest edits, the newest timeline
/// events, and the sessions the edits came from. Reads only.
pub fn items_of(conn: &Connection) -> Result<Vec<Item>> {
    let mut titles = Titles::new(conn);
    let mut out = Vec::new();
    let mut sessions = BTreeSet::new();
    for action in ConversationRepo::new(conn).recent_actions(LIMIT)? {
        if let Some(session) = action.conversation_id {
            sessions.insert(session);
        }
        out.push(edit_item(&action, &mut titles)?);
    }
    let mut stmt = conn.prepare(
        "SELECT id, node_id, kind, phase, title, failed, by_user, at FROM node_timeline ORDER BY at DESC, rowid DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![i64::try_from(LIMIT).unwrap_or(i64::MAX)], |r| {
        Ok((
            r.get::<_, Vec<u8>>(0)?,
            r.get::<_, Vec<u8>>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, bool>(5)?,
            r.get::<_, bool>(6)?,
            r.get::<_, i64>(7)?,
        ))
    })?;
    for row in rows {
        let (id, node, kind, phase, title, failed, by_user, at) = row?;
        let (id, node) = (blob_to_uuid(&id)?, blob_to_uuid(&node)?);
        let mut name = super::detail::humanize(&title);
        if let Some(on) = titles.of(node)? {
            name.push_str(&format!(" · {on}"));
        }
        out.push(Item {
            id: format!("event:{node}:{id}").into(),
            name: name.into(),
            kind: KIND_EVENT,
            status: if failed { "Failed" } else { "" },
            phase: phase.into(),
            tags: Arc::from([kind, if by_user { "User".to_string() } else { "App".to_string() }]),
            cost: None,
            unpriced: 0,
            session: None,
            parent: None,
            detail: None,
            at: millis(at),
        });
    }
    for change in tod_store::machine_settings::secret_changes(conn, LIMIT)? {
        out.push(Item {
            id: format!("secret:{}", change.id).into(),
            name: secret_change_name(&change).into(),
            kind: KIND_SETTING,
            status: "",
            phase: "".into(),
            tags: Arc::from(["User".to_string(), "Secret".to_string()]),
            cost: None,
            unpriced: 0,
            session: None,
            parent: None,
            detail: None,
            at: millis(change.at),
        });
    }
    for session in sessions {
        let found: Option<(Option<String>, i64)> = conn
            .query_row(
                "SELECT session_name, created_at FROM conversations WHERE id = ?1",
                params![tod_store::outline::uuid_blob::uuid_to_blob(session)],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map(Some)
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })?;
        let (name, at) = found.unwrap_or((None, 0));
        out.push(Item {
            id: format!("session:{session}").into(),
            name: name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Agent session".to_string()).into(),
            kind: KIND_SESSION,
            status: "",
            phase: "".into(),
            tags: Arc::from([]),
            cost: None,
            unpriced: 0,
            session: None,
            parent: None,
            detail: None,
            at: millis(at),
        });
    }
    Ok(out)
}

/// "Set GitHub token for acme/*" or "Removed Linear": the field, never the value.
pub fn secret_change_name(change: &tod_store::machine_settings::SecretChange) -> String {
    let verb = if change.change == "set" { "Set" } else { "Removed" };
    format!("{verb} secret: {}", change.field)
}

fn state_line(label: &str, snapshot: Option<&EntitySnapshot>) -> Line {
    let text = snapshot.map_or_else(|| "(nothing)".to_string(), EntitySnapshot::text);
    Line { label: label.into(), text, link: None }
}

/// What the inspector shows for an activity item: who, when, on what, the
/// item before and after, and the reversal when one exists.
pub fn detail(conn: &Connection, id: &str) -> Result<Option<Detail>> {
    let Some(parsed) = parse(id) else { return Ok(None) };
    let mut titles = Titles::new(conn);
    let line = |label: &str, text: String| Line { label: label.into(), text, link: None };
    Ok(Some(match parsed {
        Id::Edit { action, .. } => {
            let row = ConversationRepo::new(conn).action(action)?.with_context(|| format!("action {action} is no longer recorded"))?;
            let node = row.node_id.or((row.entity == Entity::Node).then_some(row.entity_id));
            let mut what = vec![
                line("Who", format!("{} ({})", actor_tag(&row), row.source)),
                line("When", when(millis(row.at))),
                line("What", format!("{} {}", verb(row.kind), entity_label(row.entity))),
            ];
            if let Some(node) = node {
                let title = titles.of(node)?.unwrap_or_else(|| format!("{node} (deleted)"));
                what.push(Line { label: "Item".into(), text: title, link: Some(Link::Item(node.to_string())) });
            }
            if let Some(session) = row.conversation_id {
                what.push(line("Session", session.to_string()));
            }
            let mut sections = vec![Section { heading: "Change".into(), lines: what }];
            sections.push(Section {
                heading: "Before and after".into(),
                lines: vec![state_line("Before", row.before.as_ref()), state_line("After", row.after.as_ref())],
            });
            let mut actions = Vec::new();
            if reversible(&row) {
                actions.push(Action::Reverse(row.id));
            } else {
                let why = match (row.kind, row.reversed_by, row.conversation_id) {
                    (ActionKind::Reverse, ..) => "This change is itself a reversal.".to_string(),
                    (_, Some(by), _) => format!("Already reversed, by action {by}."),
                    (_, None, None) => "A direct edit has no conversation to reverse it through; use the app's undo.".to_string(),
                    _ => "Not reversible.".to_string(),
                };
                sections.push(Section { heading: "Reversal".into(), lines: vec![line("Why not", why)] });
            }
            Detail { sections, actions }
        }
        Id::Event { node, entry } => {
            let found = conn
                .query_row(
                    "SELECT kind, phase, title, failed, by_user, detail, at FROM node_timeline WHERE id = ?1",
                    params![tod_store::outline::uuid_blob::uuid_to_blob(entry)],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, bool>(3)?,
                            r.get::<_, bool>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, i64>(6)?,
                        ))
                    },
                )
                .with_context(|| format!("event {entry} is no longer recorded"))?;
            let (kind, phase, title, failed, by_user, text, at) = found;
            let mut lines = vec![
                line("Who", if by_user { "User" } else { "The app" }.to_string()),
                line("When", when(millis(at))),
                line("What", super::detail::humanize(&title)),
                line("Kind", kind),
                line("Phase", super::model::phase_label(&phase)),
            ];
            if failed {
                lines.push(line("Result", "Failed".to_string()));
            }
            let title = titles.of(node)?.unwrap_or_else(|| format!("{node} (deleted)"));
            lines.push(Line { label: "Item".into(), text: title, link: Some(Link::Item(node.to_string())) });
            let mut sections = vec![Section { heading: "Event".into(), lines }];
            let text = text.trim();
            if !text.is_empty() && !text.starts_with('[') && !text.starts_with('{') {
                sections.push(Section { heading: "Detail".into(), lines: vec![line("Note", short(text, 400))] });
            }
            Detail { sections, actions: Vec::new() }
        }
        Id::Secret(id) => {
            let change = tod_store::machine_settings::secret_change(conn, id)?.with_context(|| format!("secret change {id} is no longer recorded"))?;
            let lines = vec![
                line("Who", "User".to_string()),
                line("When", when(millis(change.at))),
                line("What", secret_change_name(&change)),
                line("Value", "Never recorded".to_string()),
            ];
            let why = line("Why not", "A secret is never read back, so a change to one cannot be undone. Set it again, or remove it.".to_string());
            Detail { sections: vec![Section { heading: "Secret".into(), lines }, Section { heading: "Reversal".into(), lines: vec![why] }], actions: Vec::new() }
        }
        Id::Session(session) => {
            let lines = vec![line("Session", session.to_string())];
            Detail { sections: vec![Section { heading: "Session".into(), lines }], actions: Vec::new() }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        let node = Uuid::new_v4();
        assert_eq!(parse(&edit_id(Some(node), 7)), Some(Id::Edit { node: Some(node), action: 7 }));
        assert_eq!(parse(&edit_id(None, 3)), Some(Id::Edit { node: None, action: 3 }));
        assert_eq!(parse("secret:12"), Some(Id::Secret(12)));
        assert_eq!(parse("lesson:x"), None);
    }
}
