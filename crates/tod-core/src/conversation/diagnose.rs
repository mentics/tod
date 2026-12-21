//! The Shepherd's diagnosis (`crate::shepherd`, `doc/redesign/supervision.md`,
//! REQ-SHEPHERD-01): one read-only session about why a task stalled again
//! after the Shepherd moved it, run before the task is handed to the user, so
//! the request carries a cause and a suggestion, not only "it stalled".
//!
//! The daemon owes it (`tod_store::shepherd::Op::Diagnose`) and starts the
//! task's run; the run's first step is this session
//! (`Autopilot::diagnosis_step`), which records what it found with
//! `tod-cli shepherd diagnosis`, and the run ends. It never works the task.

use super::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV, node_id};
use super::protocol::{Protocol, ProtocolEnv, scratch_dir};
use crate::context_manifest::OpeningContext;
use crate::dynamic::DynamicContext;
use anyhow::Result;
use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole, agent_actor_for};
use tod_store::fleet::Workdir;
use tod_store::interview::ACTOR_ENV;
use uuid::Uuid;

pub struct DiagnoseProtocol;

pub const STARTER: &str = "Find why this task stalled, and record it.";

/// How many Activity entries and errors the session is given.
const ACTIVITY: usize = 15;
const ERRORS: usize = 5;

/// What the session is given: the task, why it stalled, what the Shepherd
/// did, its recent Activity, and the latest errors of its sessions.
pub fn render(conn: &rusqlite::Connection, node: Uuid) -> Result<String> {
    let title: String = conn
        .query_row(
            "SELECT title FROM nodes WHERE id = ?1",
            [tod_store::outline::uuid_to_blob(node)],
            |row| row.get(0),
        )
        .unwrap_or_default();
    let mut out = format!("- Task: {title} ({node})\n");
    if let Some(task) = tod_store::shepherd::task(conn, node)? {
        out.push_str(&format!("- Why it stalled: {}\n- Tries by the Shepherd: {}\n", task.why, task.attempts));
    }
    out.push_str("\nThe Shepherd's steps:\n");
    for step in tod_store::shepherd::steps(conn, node)? {
        out.push_str(&format!("- {}: {}\n", at(step.at), step.text));
    }
    out.push_str("\nRecent Activity (newest last):\n");
    let timeline = tod_store::node_timeline::TimelineRepo::new(conn).list(node)?;
    for entry in timeline.iter().rev().take(ACTIVITY).rev() {
        let detail: String = entry.detail.chars().take(600).collect();
        out.push_str(&format!(
            "- {} [{}]{} {}\n  {}\n",
            at(entry.at),
            entry.phase,
            if entry.failed { " FAILED" } else { "" },
            entry.title,
            detail.replace('\n', "\n  ")
        ));
    }
    out.push_str("\nLatest errors of its sessions:\n");
    let repo = ConversationRepo::new(conn);
    let mut errors = Vec::new();
    for summary in repo.list_for_focus(Focus::Node(node))? {
        let kind = summary.conversation.protocol.as_str().to_string();
        for turn in repo.turns(summary.conversation.id)? {
            if turn.role == TurnRole::Error {
                errors.push((summary.conversation.updated_at, kind.clone(), turn.body));
            }
        }
    }
    errors.sort_by_key(|(at, ..)| *at);
    if errors.is_empty() {
        out.push_str("- none\n");
    }
    for (when, kind, body) in errors.iter().rev().take(ERRORS).rev() {
        let body: String = body.chars().take(1200).collect();
        out.push_str(&format!("- {} ({kind} session):\n```\n{body}\n```\n", at(*when)));
    }
    Ok(out)
}

fn at(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

impl Protocol for DiagnoseProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Diagnose
    }

    fn surface(&self) -> &'static str {
        crate::session_name::DIAGNOSIS_SURFACE
    }

    fn starter(&self) -> Option<&'static str> {
        Some(STARTER)
    }

    /// An empty directory: what it needs is in its context or read with
    /// `tod-cli`, and a checkout that cannot be made may be the cause.
    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir> {
        scratch_dir(env.data_root, "diagnosis").map(Workdir::Host)
    }

    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        let mut vars = vec![
            (IMPLEMENT_CONVERSATION_ENV.to_string(), env.conversation_id.to_string()),
            // The store takes a diagnosis only from this session's own actor.
            (ACTOR_ENV.to_string(), agent_actor_for(env.conversation_id)),
        ];
        if let Ok(node) = node_id(env) {
            vars.push((IMPLEMENT_NODE_ENV.to_string(), node.to_string()));
        }
        vars
    }

    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        let node = node_id(env)?;
        let text = env.fleet.read(|conn| render(conn, node))?;
        let ctx = DynamicContext { data_root: Some(env.data_root), stall: &text, ..Default::default() };
        crate::context_recipes::build_message(env.media, &crate::context_recipes::DIAGNOSIS, None, &ctx, "")
    }

    fn resume_snapshot(&self, env: &ProtocolEnv<'_>, _budget_tokens: i64, _before_seq: Option<i64>) -> Result<OpeningContext> {
        self.opening(env)
    }
}

/// Plays the diagnosis for `--agent mock`: it records nothing, so the run
/// records that the session found nothing.
pub fn mock_turn(_access: &impl super::mock::Access, _node_id: Uuid, _conversation_id: Uuid) -> Result<String> {
    Ok(String::new())
}
