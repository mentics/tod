//! Read the saved text sent to agent conversations on a node.

use crate::{Invocation, content};
use anyhow::{Result, anyhow, ensure};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write;
use tod_core::pr_draft_review::{HEADS_KEY, REPO_HEADS_KEY};
use tod_store::conversation::{Conversation, ConversationRepo, Focus, ProtocolKind};
use tod_store::fleet::{FleetPaths, schema};
use tod_store::outline::repos::NodeRepo;
use tod_store::review::{Reviewer, round};
use tod_store::settings::VALID_LIFECYCLE_STATES;
use uuid::Uuid;

pub(crate) const USAGE: &str = "\
tod-cli context — saved context sent to a node's agents

COMMANDS:
    show --node <SLUG_OR_UUID> [--phase <PHASE>]

Reads recorded text without launching an agent or rebuilding its prompt.
Without --phase, shows the most recently updated conversation with context
(both recorded reviewers if it is a review round). With --phase, limits that
selection to a lifecycle state such as active, verifying, or review. For
pr_draft, shows the latest PR worker and the latest review round with saved
context in that phase. Recorded review heads are included when available.
";

#[derive(Serialize)]
struct SavedContext {
    node: Uuid,
    phase: Option<String>,
    sessions: Vec<Session>,
}

#[derive(Serialize)]
struct Session {
    conversation_id: Uuid,
    agent_session_id: Option<String>,
    protocol: ProtocolKind,
    phase: Option<String>,
    reviewer: Option<Reviewer>,
    review_round: Option<Uuid>,
    created_at: i64,
    updated_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pr_heads: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_heads: Option<BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    opening_context: Option<String>,
    turns: Vec<SavedTurn>,
}

#[derive(Serialize)]
struct SavedTurn {
    seq: i64,
    created_at: i64,
    body: String,
    sent_context: Option<String>,
}

pub(crate) fn run(inv: Invocation) -> Result<String> {
    let Some((command, args)) = content::split(&inv, USAGE)? else {
        return Ok(USAGE.trim_end().to_string());
    };
    if command != "show" {
        return Err(content::unknown(&command, USAGE));
    }
    ensure!(
        args.positional.is_empty(),
        "context show does not take positional arguments"
    );
    let raw_node = args.require("--node")?;
    let phase = args.get("--phase");
    if let Some(phase) = phase {
        ensure!(
            VALID_LIFECYCLE_STATES.contains(&phase),
            "unknown lifecycle phase `{phase}`"
        );
    }

    // Unlike a general CLI read, this also stays read-only on an old store:
    // retrieving historical context has no reason to migrate a database.
    let paths = FleetPaths::new(&inv.data_root)?;
    let conn = schema::open_read_connection(paths.db())?;
    let snapshot = conn.unchecked_transaction()?;
    let nodes = NodeRepo::new(&snapshot);
    let node = match Uuid::parse_str(raw_node) {
        Ok(id) => nodes.get(id)?,
        Err(_) => nodes.get_by_slug(raw_node)?,
    }
    .ok_or_else(|| anyhow!("node `{raw_node}` not found"))?;
    let result = read_saved_context(&ConversationRepo::new(&snapshot), node.id, phase)?;
    if inv.json {
        Ok(serde_json::to_string(&result)?)
    } else {
        Ok(render(&result))
    }
}

fn recorded_phase(conversation: &Conversation) -> Option<&str> {
    conversation
        .from_state
        .as_deref()
        .or(match conversation.protocol {
            ProtocolKind::Implementation => Some("active"),
            ProtocolKind::Verification => Some("verifying"),
            ProtocolKind::Review => Some("review"),
            _ => None,
        })
}

fn read_saved_context(
    repo: &ConversationRepo<'_>,
    node: Uuid,
    phase: Option<&str>,
) -> Result<SavedContext> {
    let candidates: Vec<_> = repo
        .conversations_for_focus(Focus::Node(node))?
        .into_iter()
        .filter(|conversation| {
            phase.is_none_or(|phase| recorded_phase(conversation) == Some(phase))
        })
        .collect();

    let mut sessions = Vec::new();
    if phase == Some("pr_draft") {
        for worker in candidates.iter().filter(|c| c.protocol == ProtocolKind::Pr) {
            if let Some(session) = read_session(repo, worker)? {
                sessions.push(session);
                break;
            }
        }
        sessions.extend(latest_sessions(
            repo,
            candidates
                .iter()
                .filter(|c| c.protocol == ProtocolKind::Review && !c.is_risk_reviewer()),
        )?);
    } else {
        sessions = latest_sessions(repo, candidates.iter())?;
    }
    Ok(SavedContext {
        node,
        phase: phase.map(str::to_owned),
        sessions,
    })
}

fn latest_sessions<'a>(
    repo: &ConversationRepo<'_>,
    candidates: impl Iterator<Item = &'a Conversation>,
) -> Result<Vec<Session>> {
    let mut visited_rounds = HashSet::new();
    for conversation in candidates {
        if conversation.protocol == ProtocolKind::Review {
            let lead = round::lead_of(conversation);
            if !visited_rounds.insert(lead) {
                continue;
            }
            let mut sessions = Vec::new();
            if let Some(main) = repo.get(lead)? {
                sessions.extend(read_session(repo, &main)?);
            }
            for partner in repo.review_partners(lead)? {
                sessions.extend(read_session(repo, &partner)?);
            }
            if !sessions.is_empty() {
                return Ok(sessions);
            }
        } else if let Some(session) = read_session(repo, conversation)? {
            return Ok(vec![session]);
        }
    }
    Ok(Vec::new())
}

fn read_session(
    repo: &ConversationRepo<'_>,
    conversation: &Conversation,
) -> Result<Option<Session>> {
    let id = conversation.id;
    let turns = repo.context_turns(id)?;
    let opening_context = if turns
        .first()
        .and_then(|turn| turn.sent_context.as_deref())
        .is_some_and(has_text)
    {
        None
    } else {
        repo.opening_context(id)?
            .filter(|opening| has_text(opening))
    };
    let turns: Vec<_> = turns
        .into_iter()
        .enumerate()
        .filter_map(|(index, turn)| {
            let sent_context = turn.sent_context.filter(|context| has_text(context));
            (sent_context.is_some() || (index == 0 && opening_context.is_some())).then_some(
                SavedTurn {
                    seq: turn.seq,
                    created_at: turn.created_at,
                    body: turn.body,
                    sent_context,
                },
            )
        })
        .collect();
    if turns.is_empty() && opening_context.is_none() {
        return Ok(None);
    }
    let report = repo.latest_report(id)?;
    let heads = |key| {
        report
            .as_ref()
            .and_then(|report| report.get(key))
            .and_then(|heads| serde_json::from_value(heads.clone()).ok())
    };
    Ok(Some(Session {
        conversation_id: id,
        agent_session_id: conversation.agent_session_id.clone(),
        protocol: conversation.protocol,
        phase: recorded_phase(conversation).map(str::to_owned),
        reviewer: conversation.reviewer,
        review_round: (conversation.protocol == ProtocolKind::Review)
            .then(|| round::lead_of(conversation)),
        created_at: conversation.created_at,
        updated_at: conversation.updated_at,
        pr_heads: heads(HEADS_KEY),
        repo_heads: heads(REPO_HEADS_KEY),
        opening_context,
        turns,
    }))
}

fn has_text(text: &str) -> bool {
    !text.trim().is_empty()
}

fn render(result: &SavedContext) -> String {
    let scope = result
        .phase
        .as_deref()
        .map_or_else(String::new, |phase| format!(" ({phase})"));
    let mut out = format!("# Saved agent context for {}{scope}", result.node);
    if result.sessions.is_empty() {
        out.push_str("\n\nNo recorded agent context found.");
    }
    for session in &result.sessions {
        let reviewer = session.reviewer.map_or("", |reviewer| reviewer.as_str());
        let role = [session.protocol.as_str(), reviewer].join(" ");
        let time = chrono::DateTime::from_timestamp_millis(session.updated_at)
            .map_or_else(|| session.updated_at.to_string(), |time| time.to_rfc3339());
        let _ = write!(
            out,
            "\n\n## {} · {}\n\nConversation: {}\nPhase: {}\nUpdated: {time}",
            role.trim_end(),
            session
                .agent_session_id
                .as_deref()
                .unwrap_or("no provider session recorded"),
            session.conversation_id,
            session.phase.as_deref().unwrap_or("not recorded"),
        );
        for (label, heads) in [
            ("PR", &session.pr_heads),
            ("Repository", &session.repo_heads),
        ] {
            if let Some(heads) = heads {
                let _ = write!(out, "\n\nRecorded {label} heads:");
                for (name, head) in heads {
                    let _ = write!(out, "\n- {name}: {head}");
                }
            }
        }
        if let Some(opening) = &session.opening_context {
            let _ = write!(out, "\n\n### Saved opening (fallback)\n\n{opening}");
        }
        for turn in &session.turns {
            if let Some(context) = &turn.sent_context {
                let _ = write!(out, "\n\n### Turn {} · Sent context\n\n{context}", turn.seq);
            }
            let _ = write!(
                out,
                "\n\n### Turn {} · User message\n\n{}",
                turn.seq, turn.body
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::path::Path;
    use tod_store::conversation::TurnRole;

    fn data_root() -> (tempfile::TempDir, Uuid) {
        let root = tempfile::tempdir().unwrap();
        let paths = FleetPaths::new(root.path()).unwrap();
        let conn = schema::open_writer_connection(paths.db()).unwrap();
        let id = Uuid::new_v4();
        NodeRepo::new(&conn)
            .create_with_id(id, "node", "Node")
            .unwrap();
        (root, id)
    }

    fn create(repo: &ConversationRepo<'_>, node: Uuid, protocol: ProtocolKind) -> Uuid {
        repo.create(Focus::Node(node), protocol, None, None, None)
            .unwrap()
            .id
    }

    fn sent(repo: &ConversationRepo<'_>, id: Uuid, message: &str, context: &str) {
        repo.append_turn_with_parts_and_context(
            id,
            TurnRole::User,
            message,
            &[],
            Some(context),
            &[],
        )
        .unwrap();
    }

    fn cli(root: &Path, args: &[&str]) -> String {
        let mut command = vec!["--data-root".to_string(), root.display().to_string()];
        command.extend(args.iter().map(|arg| arg.to_string()));
        crate::run(&command).unwrap()
    }

    #[test]
    fn draft_shows_the_worker_and_one_review_round_with_saved_context() {
        let (root, node) = data_root();
        let worker;
        let main;
        let risk;
        {
            let paths = FleetPaths::new(root.path()).unwrap();
            let conn = schema::open_writer_connection(paths.db()).unwrap();
            let repo = ConversationRepo::new(&conn);
            worker = create(&repo, node, ProtocolKind::Pr);
            repo.set_transition(worker, "pr_draft", "pr_review")
                .unwrap();
            repo.set_agent_session(worker, Some("provider-session"), None)
                .unwrap();
            repo.set_opening_context(worker, "older opening").unwrap();
            sent(&repo, worker, "first request", "rendered opening");
            repo.append_turn(worker, TurnRole::Agent, "omit agent reply")
                .unwrap();
            repo.append_turn(worker, TurnRole::User, "omit standalone text")
                .unwrap();
            sent(&repo, worker, "later request", "rendered delta");

            let older = create(&repo, node, ProtocolKind::Review);
            repo.set_transition(older, "pr_draft", "pr_review").unwrap();
            sent(&repo, older, "earlier review", "earlier review context");
            main = create(&repo, node, ProtocolKind::Review);
            repo.set_transition(main, "pr_draft", "pr_review").unwrap();
            repo.set_reviewer(main, Reviewer::Main, None).unwrap();
            sent(&repo, main, "main review", "main context");
            repo.record_report(
                main,
                &json!({"review":"done","pr_heads":{"repo#1":"current-sha"}}),
            )
            .unwrap();
            risk = create(&repo, node, ProtocolKind::Review);
            repo.set_transition(risk, "pr_draft", "pr_review").unwrap();
            repo.set_reviewer(risk, Reviewer::Risk, Some(main)).unwrap();
            repo.append_turn(risk, TurnRole::User, "risk review")
                .unwrap();
            repo.set_opening_context(risk, "fallback opening").unwrap();

            let unstarted = create(&repo, node, ProtocolKind::Review);
            repo.set_transition(unstarted, "pr_draft", "pr_review")
                .unwrap();
            repo.set_reviewer(unstarted, Reviewer::Main, None).unwrap();
            let handoff = create(&repo, node, ProtocolKind::Pr);
            repo.set_transition(handoff, "pr_review", "approved")
                .unwrap();
            sent(&repo, handoff, "human review", "different phase");

            // Establish a stable recency order even when writes share a clock tick.
            for (index, id) in [worker, older, main, risk, unstarted, handoff]
                .into_iter()
                .enumerate()
            {
                conn.execute(
                    "UPDATE conversations SET updated_at = ?1 WHERE id = ?2",
                    (index as i64, id.as_bytes().as_slice()),
                )
                .unwrap();
            }
        }
        let text = cli(
            root.path(),
            &[
                "--json",
                "context",
                "show",
                "--node",
                &node.to_string(),
                "--phase",
                "pr_draft",
            ],
        );
        let result: Value = serde_json::from_str(&text).unwrap();
        let sessions = result["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 3);
        assert_eq!(sessions[0]["conversation_id"], worker.to_string());
        assert_eq!(sessions[0]["agent_session_id"], "provider-session");
        assert!(sessions[0].get("opening_context").is_none());
        let turns = sessions[0]["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0]["sent_context"], "rendered opening");
        assert_eq!(turns[1]["seq"], 4);
        assert_eq!(turns[1]["body"], "later request");
        assert_eq!(turns[1]["sent_context"], "rendered delta");
        assert_eq!(sessions[1]["conversation_id"], main.to_string());
        assert_eq!(sessions[1]["review_round"], main.to_string());
        assert_eq!(sessions[1]["pr_heads"]["repo#1"], "current-sha");
        assert_eq!(sessions[2]["conversation_id"], risk.to_string());
        assert_eq!(sessions[2]["review_round"], main.to_string());
        assert_eq!(sessions[2]["opening_context"], "fallback opening");
        assert_eq!(sessions[2]["turns"][0]["body"], "risk review");
        assert!(sessions[2]["turns"][0]["sent_context"].is_null());

        let text = cli(root.path(), &["context", "show", "--node", "node"]);
        assert!(text.contains("different phase"));
        assert!(!text.contains("rendered opening"));
    }

    #[test]
    fn missing_context_is_an_empty_result() {
        let (root, node) = data_root();
        let text = cli(
            root.path(),
            &["--json", "context", "show", "--node", &node.to_string()],
        );
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap()["sessions"],
            json!([])
        );
    }
}
