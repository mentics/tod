//! What the chat page (`chat/ui/panel.luau`) is given to draw: core's
//! conversation as the page's own shapes. Nothing here acts or keeps state.

use std::path::Path;

use serde_json::{Value as Json, json};
use tod_agent::{AgentPlatform, ReplyPart};
use tod_core::chat::{Chat, Provider};
use tod_store::{
    chats::{Live, Queued, Send},
    conversation::{Turn, TurnAttachment, TurnRole},
};
use uuid::Uuid;
use zgx_script::Value;

/// The page's id of an agent.
pub(super) fn harness(platform: AgentPlatform) -> &'static str {
    match platform {
        AgentPlatform::Claude => "claude-code",
        AgentPlatform::OpenAi => "codex",
        AgentPlatform::Google => "antigravity",
        AgentPlatform::Cursor => "cursor",
    }
}

/// The page's mark for it (`ds/mark.luau`).
fn mark(platform: AgentPlatform) -> &'static str {
    match platform {
        AgentPlatform::Claude => "claude",
        AgentPlatform::OpenAi => "openai",
        AgentPlatform::Google => "antigravity",
        AgentPlatform::Cursor => "cursor",
    }
}

/// A message on its way: shown until the store has it.
#[derive(Clone, PartialEq)]
pub(super) struct Sending {
    /// The page's id for the message, kept for the turn it becomes.
    pub id: String,
    pub text: String,
    pub attachments: Vec<TurnAttachment>,
    pub at: i64,
}

pub(super) fn value(json: Json) -> Value {
    Value::from_json(&json.to_string()).unwrap_or(Value::Nil)
}

pub(super) fn args(v: &Value) -> Json {
    serde_json::from_str(&v.to_json()).unwrap_or(Json::Null)
}

/// The queued message a request of the page's names.
pub(super) fn item(request: &Json) -> Result<Uuid, String> {
    request["item"].as_str().and_then(|id| id.parse().ok()).ok_or_else(|| "The queued message is missing.".into())
}

fn clock(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%b %-d, %-I:%M %p")
                .to_string()
        })
        .unwrap_or_default()
}

/// A tool call's row. Core keeps its title and status; the title's own first
/// word says what it does when it is one the page has an icon for.
fn tool(id: &str, title: &str, status: &str) -> Json {
    let (verb, rest) = title.split_once(' ').unwrap_or((title, ""));
    let (kind, verb, target) = match verb.trim_end_matches(':') {
        "Read" => ("read", "Read", rest),
        "Edit" | "Write" | "Update" => ("edit", "Edit", rest),
        "Delete" => ("edit", "Delete", rest),
        "Grep" | "Search" | "Find" | "Glob" => ("search", "Search", rest),
        "Fetch" | "WebFetch" => ("web", "Fetch", rest),
        "Run" | "Bash" => ("exec", "Run", rest),
        _ => ("exec", "Tool", title),
    };
    json!({
        "id": id,
        "kind": kind,
        "verb": verb,
        "target": if target.is_empty() { title } else { target },
        "failed": status == "failed",
        "live": matches!(status, "pending" | "in_progress"),
    })
}

fn blocks(id: &str, parts: &[ReplyPart], streaming: bool) -> Vec<Json> {
    let mut out: Vec<Json> = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let id = format!("{id}-{index}");
        let live = streaming && index + 1 == parts.len();
        match part {
            ReplyPart::Text { text } => out.push(json!({ "id": id, "kind": "text", "text": super::opening::linked(text) })),
            ReplyPart::Thought { text } => out.push(json!({
                "id": id, "kind": "tools", "live": live,
                "tools": [{ "id": format!("{id}t"), "kind": "thought", "verb": "Thinking", "prose": true, "call": text, "live": live }],
            })),
            ReplyPart::Tool { id: call, title, status } => {
                let row = tool(call, title, status);
                // Calls made one after another are one group.
                let previous = index.checked_sub(1).and_then(|i| parts.get(i));
                if matches!(previous, Some(ReplyPart::Tool { .. }))
                    && let Some(group) = out.last_mut()
                    && let Some(tools) = group["tools"].as_array_mut()
                {
                    tools.push(row);
                    group["live"] = live.into();
                } else {
                    out.push(json!({ "id": id, "kind": "tools", "live": live, "tools": [row] }));
                }
            }
        }
    }
    out
}

fn reply(
    id: &str,
    text: &str,
    parts: &[ReplyPart],
    started: i64,
    model: &str,
    ended: Option<i64>,
) -> Json {
    let mut blocks = blocks(id, parts, ended.is_none());
    if ended.is_some()
        && !text.is_empty()
        && !parts
            .iter()
            .any(|part| matches!(part, ReplyPart::Text { .. }))
    {
        blocks.push(json!({ "id": format!("{id}-answer"), "kind": "text", "text": super::opening::linked(text) }));
    }
    let mut row = json!({
        "id": id,
        "role": "assistant",
        "text": text,
        "model": model,
        "streaming": ended.is_none(),
        "started": started as f64 / 1000.,
        "blocks": blocks,
    });
    if let Some(ended) = ended {
        row["at"] = clock(ended).into();
        row["copy"] = text.into();
        row["worked"] = ((ended - started).max(0) as f64 / 1000.).into();
    }
    row
}

/// The images of a message, as the page's chips and thumbnails: each a file
/// under `root`.
pub(super) fn attachments(root: &Path, kept: &[TurnAttachment]) -> Json {
    kept.iter()
        .enumerate()
        .map(|(index, kept)| {
            let path = kept.path(root).display().to_string();
            json!({ "kind": "image", "name": format!("Image {}", index + 1), "src": format!("{}{path}", super::pictures::PREFIX), "path": path })
        })
        .collect()
}

/// The attachments of a request of the page's.
pub(super) fn attached(root: &Path, request: &Json) -> Result<Vec<TurnAttachment>, String> {
    let list = request["attachments"].as_array().map_or(&[][..], Vec::as_slice);
    list.iter()
        .map(|item| {
            let path = item["path"].as_str().ok_or("An attachment has no file.")?;
            TurnAttachment::from_path(root, Path::new(path)).map_err(|error| format!("{error:#}."))
        })
        .collect()
}

fn user(id: &str, text: &str, attachments: Json, at: i64, waiting: bool) -> Json {
    let mut row = json!({ "id": id, "role": "user", "text": text, "at": clock(at), "copy": text, "attachments": attachments });
    if waiting {
        row["waiting"] = "working".into();
        row["since"] = (at as f64 / 1000.).into();
    }
    row
}

/// The transcript: the finished turns, the message on its way, and the reply
/// being written. `alias` is the page's own id for a turn it sent.
pub(super) fn messages(
    root: &Path,
    chat: Option<&Chat>,
    live: Option<&Live>,
    sending: Option<&Sending>,
    alias: impl Fn(i64) -> Option<String>,
) -> Json {
    let running = live.is_some_and(|live| live.running);
    let parts: &[ReplyPart] = live.map_or(&[], |live| &live.parts);
    let turns: &[Turn] = chat.map_or(&[], |chat| &chat.turns);
    let model = chat
        .and_then(|chat| chat.used.as_ref())
        .map(|launch| launch.model.clone())
        .unwrap_or_default();
    let mut rows = Vec::new();
    let mut asked = None;
    for (index, turn) in turns.iter().enumerate() {
        let id = alias(turn.seq).unwrap_or_else(|| format!("turn-{}", turn.seq));
        let last = index + 1 == turns.len();
        match turn.role {
            TurnRole::User | TurnRole::Continuation => {
                asked = Some(turn.created_at);
                rows.push(user(
                    &id,
                    &turn.body,
                    attachments(root, &turn.attachments),
                    turn.created_at,
                    last && running && parts.is_empty() && sending.is_none(),
                ));
            }
            TurnRole::Agent => {
                let text = if turn.body.is_empty() && turn.parts.is_empty() {
                    "Done, no notes."
                } else {
                    &turn.body
                };
                let started = asked.take().unwrap_or(turn.created_at);
                rows.push(reply(
                    &id,
                    text,
                    &turn.parts,
                    started,
                    if last { &model } else { "" },
                    Some(turn.created_at),
                ));
            }
            TurnRole::Error => {
                rows.push(reply(
                    &id,
                    &format!("**{}**", turn.body.trim()),
                    &[],
                    turn.created_at,
                    "",
                    Some(turn.created_at),
                ));
            }
            TurnRole::Rotation => {
                rows.push(reply(
                    &id,
                    "*Started a fresh agent session*",
                    &[],
                    turn.created_at,
                    "",
                    Some(turn.created_at),
                ));
            }
        }
    }
    if let Some(sending) = sending {
        rows.push(user(
            &sending.id,
            &sending.text,
            attachments(root, &sending.attachments),
            sending.at,
            running && parts.is_empty(),
        ));
    }
    if let Some(live) = live.filter(|live| live.running && !live.parts.is_empty()) {
        // The id the finished turn will have, so the row stays the same one.
        let id = format!("turn-{}", turns.last().map_or(0, |turn| turn.seq) + 1);
        let model = live
            .launch
            .as_ref()
            .map_or("", |launch| launch.model.as_str());
        rows.push(reply(&id, "", &live.parts, live.started_at, model, None));
    }
    Json::Array(rows)
}

fn queued_text(send: &Send) -> String {
    let images = match send.attachments.len() {
        0 => return send.text.clone(),
        1 => "1 image".to_string(),
        n => format!("{n} images"),
    };
    if send.text.is_empty() { images } else { format!("{} · {images}", send.text) }
}

/// The messages waiting, without `sending`, which is on its way: the
/// transcript shows that one. `editing` is the one this panel edits.
pub(super) fn queue(queue: &[Queued], sending: Option<Uuid>, editing: Option<Uuid>) -> Json {
    queue
        .iter()
        .filter(|queued| Some(queued.id) != sending)
        .map(|queued| {
            json!({
                "id": queued.id,
                "text": queued_text(&queued.send),
                "at": queued.at as f64 / 1000.,
                "editing": Some(queued.id) == editing,
            })
        })
        .collect()
}

/// The session as the page reads it.
pub(super) fn session(
    id: Uuid,
    title: &str,
    launch: &tod_agent::AgentLaunchOptions,
    live: Option<&Live>,
    notice: Option<&str>,
    queue: Json,
) -> Json {
    let mut session = json!({
        "id": id,
        "state": "ready",
        "title": title,
        "project": "p",
        "device": "mac",
        "harness": harness(launch.platform),
        "agent": harness(launch.platform),
        "model": format!("{}/{}", harness(launch.platform), launch.model),
        "effort": launch.effort,
        "model_label": launch.model,
        "running": live.is_some_and(|live| live.running),
        "queue": queue,
        "tasks": [],
        "todos": [],
    });
    if let Some(ask) = live.and_then(|live| live.permission.as_ref()) {
        session["ask"] = json!({
            "request": ask.run,
            "kind": "approval",
            "approval": { "title": ask.title },
        });
    }
    if let Some(notice) = notice {
        session["notice"] = json!({ "text": notice, "kind": "error" });
    }
    session
}

/// The agents, for the marks and names the page draws. The picker is the
/// panel's own, above the page.
pub(super) fn catalog(providers: &[Provider]) -> Json {
    json!({
        "state": "ready",
        "complete": true,
        "harnesses": providers.iter().map(|provider| json!({
            "id": harness(provider.platform), "label": provider.platform.label(), "mark": mark(provider.platform), "auto": true,
        })).collect::<Vec<_>>(),
        "models": providers.iter().flat_map(|provider| provider.models.iter().map(|model| json!({
            "value": format!("{}/{model}", harness(provider.platform)),
            "label": model,
            "harness": harness(provider.platform),
            "default": *model == provider.default_model,
        }))).collect::<Vec<_>>(),
    })
}

/// The option an answer picks: the page offers once, always and deny.
pub(super) fn option(ask: &tod_agent::PermissionRequest, decision: &str) -> Result<String, String> {
    let wanted: &[&str] = match decision {
        "once" => &["allow_once", "allow_always"],
        "always" => &["allow_always", "allow_once"],
        "deny" => &["reject_once", "reject_always"],
        other => return Err(format!("{other} is not an answer this panel handles")),
    };
    wanted
        .iter()
        .find_map(|kind| ask.options.iter().find(|option| option.kind == *kind))
        .map(|option| option.id.clone())
        .ok_or_else(|| {
            let offered = ask
                .options
                .iter()
                .map(|option| option.label.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            format!("The agent did not offer that answer. It offered: {offered}.")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_part(id: &str, title: &str) -> ReplyPart {
        ReplyPart::Tool {
            id: id.into(),
            title: title.into(),
            status: "completed".into(),
        }
    }

    fn live(parts: Vec<ReplyPart>) -> Live {
        Live {
            conversation: Uuid::nil(),
            focus: tod_store::conversation::Focus::Node(Uuid::nil()),
            running: true,
            started_at: 1000,
            activity: None,
            parts,
            permission: None,
            error: None,
            launch: None,
            queued: None,
            runner: false,
        }
    }

    #[test]
    fn a_message_on_its_way_shows_before_the_store_has_it() {
        let sending = Sending {
            id: "m1".into(),
            text: "hello".into(),
            attachments: vec![TurnAttachment { file: "conversation-attachments/c/a.png".into(), mime_type: "image/png".into() }],
            at: 1000,
        };
        let rows = messages(Path::new("/r"), None, Some(&live(Vec::new())), Some(&sending), |_| None);
        assert_eq!(rows[0]["id"], "m1");
        assert_eq!(rows[0]["waiting"], "working");
        assert_eq!(rows[0]["attachments"][0]["src"], "host:/r/conversation-attachments/c/a.png");
        assert_eq!(rows.as_array().unwrap().len(), 1);
    }

    #[test]
    fn the_queue_leaves_out_the_message_on_its_way() {
        let queued = |text: &str| Queued {
            id: Uuid::new_v4(),
            send: tod_store::chats::Send {
                conversation: Uuid::nil(),
                focus: tod_store::conversation::Focus::Node(Uuid::nil()),
                text: text.into(),
                launch: None,
                request: None,
                attachments: Vec::new(),
            },
            at: 2000,
        };
        let all = [queued("one"), queued("two")];
        let rows = queue(&all, Some(all[0].id), Some(all[1].id));
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!((rows[0]["text"].as_str(), rows[0]["editing"].as_bool()), (Some("two"), Some(true)));
    }

    #[test]
    fn a_reply_in_flight_groups_tool_calls_made_together() {
        let parts = vec![
            tool_part("a", "Read x.rs"),
            tool_part("b", "`cargo check`"),
            ReplyPart::Text { text: "ok".into() },
        ];
        let rows = messages(Path::new("/r"), None, Some(&live(parts)), None, |_| None);
        let blocks = rows[0]["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["tools"].as_array().unwrap().len(), 2);
        assert_eq!(blocks[0]["tools"][0]["target"], "x.rs");
        assert_eq!(rows[0]["streaming"], true);
    }

    #[test]
    fn an_answer_not_offered_is_refused_by_name() {
        let ask = tod_agent::PermissionRequest {
            run: tod_agent::RunId::new(),
            title: "Run it".into(),
            options: vec![tod_agent::PermissionOption {
                id: "y".into(),
                label: "Allow".into(),
                kind: "allow_once".into(),
            }],
        };
        assert_eq!(option(&ask, "always").unwrap(), "y");
        assert!(option(&ask, "deny").unwrap_err().contains("Allow"));
    }
}
