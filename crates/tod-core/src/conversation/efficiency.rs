//! One bounded, read-only pass over a previously completed session.
use std::fmt::Write as _;

use anyhow::{Context, Result, ensure};
use tod_agent::{Session, SessionEventKind as Event};
use tod_store::conversation::{ConversationRepo, ProtocolKind};
use tod_store::efficiency_reads::{self, Assignment, Waste};
use tod_store::fleet::{FleetStore, Workdir, session_files};
use uuid::Uuid;

use super::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV};
use super::protocol::{Protocol, ProtocolEnv, scratch_dir};
use crate::context_manifest::OpeningContext;
use crate::dynamic::DynamicContext;

pub struct EfficiencyProtocol;
pub const STARTER: &str = "Read the assigned session and record any stretches of avoidable work.";

impl Protocol for EfficiencyProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Efficiency
    }

    fn surface(&self) -> &'static str {
        "efficiency"
    }

    fn starter(&self) -> Option<&'static str> {
        Some(STARTER)
    }

    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir> {
        scratch_dir(
            env.data_root,
            &format!("efficiency/{}", env.conversation_id),
        )
        .map(Workdir::Host)
    }

    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        let mut vars = vec![
            (
                tod_store::interview::ACTOR_ENV.into(),
                tod_store::conversation::actor_for(env.conversation_id),
            ),
            (
                IMPLEMENT_CONVERSATION_ENV.into(),
                env.conversation_id.to_string(),
            ),
        ];
        if let Some(node) = env.focus.node_id() {
            vars.push((IMPLEMENT_NODE_ENV.into(), node.to_string()));
        }
        vars
    }

    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        let assignment = env
            .fleet
            .read(|conn| efficiency_reads::get(conn, env.conversation_id))?
            .context("the efficiency reader has no assigned transcript")?;
        let session = read_assigned(env.fleet, &assignment)?;
        let tokens = turn_tokens(&session);
        ensure!(
            tokens == assignment.turn_tokens,
            "the assigned transcript changed after its turn costs were saved"
        );
        let evidence = render(&session, assignment.source);
        let context = DynamicContext {
            data_root: Some(env.data_root),
            efficiency_transcript: &evidence,
            ..Default::default()
        };
        crate::context_recipes::build_message(
            env.media,
            &crate::context_recipes::EFFICIENCY,
            None,
            &context,
            "",
        )
    }

    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        _budget_tokens: i64,
        _before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        self.opening(env)
    }
}

/// Prepare an assignment from the selected conversation's current provider
/// segment. The reader and the writer agree on the numbered turn ranges.
pub fn prepare(
    fleet: &FleetStore,
    source: Uuid,
    node: Uuid,
    ended_at: i64,
) -> Result<(Assignment, u64)> {
    prepare_window(fleet, source, node, ended_at, None)
}

pub(crate) fn prepare_window(
    fleet: &FleetStore,
    source: Uuid,
    node: Uuid,
    ended_at: i64,
    range: Option<std::ops::Range<i64>>,
) -> Result<(Assignment, u64)> {
    let conversation = fleet
        .read(|conn| ConversationRepo::new(conn).get(source))?
        .context("the source session disappeared")?;
    let source_session = conversation
        .agent_session_id
        .clone()
        .context("the source session has no provider ID")?;
    let source_platform = conversation
        .platform
        .clone()
        .context("the source session has no platform")?;
    let mut session = if let Some(registered) = fleet.read(|conn| tod_store::shepherd_sessions::get(conn, conversation.id))? {
        crate::shepherd_sessions::read(&registered)?.session
    } else {
        session_files::locate(fleet.paths().root(), &conversation)?.read()?.session
    };
    if let Some(range) = range {
        trim_window(&mut session, range);
    }
    let turn_tokens = turn_tokens(&session);
    ensure!(
        !turn_tokens.is_empty(),
        "the source session has no user turns in its log"
    );
    let estimate = tod_agent::estimate_tokens(&render(&session, source)) as u64;
    Ok((
        Assignment {
            reader: Uuid::new_v4(),
            node,
            source,
            source_session,
            source_platform,
            observed_at: ended_at,
            turn_tokens,
        },
        estimate,
    ))
}

pub fn read_assigned(fleet: &FleetStore, assignment: &Assignment) -> Result<Session> {
    let mut conversation = fleet
        .read(|conn| ConversationRepo::new(conn).get(assignment.source))?
        .context("the source session disappeared")?;
    conversation.agent_session_id = Some(assignment.source_session.clone());
    conversation.platform = Some(assignment.source_platform.clone());
    let mut session = if let Some(registered) = fleet.read(|conn| tod_store::shepherd_sessions::get(conn, conversation.id))? {
        crate::shepherd_sessions::read(&registered)?.session
    } else {
        session_files::locate(fleet.paths().root(), &conversation)?.read()?.session
    };
    if let Some(scope) = fleet.read(|conn| tod_store::improvement_spend::reader_scope(conn, assignment.reader))? {
        trim_window(&mut session, scope.from..scope.to);
    }
    Ok(session)
}

fn trim_window(session: &mut Session, range: std::ops::Range<i64>) {
    session.events.retain(|event| event.timestamp.is_some_and(|at| range.contains(&at.timestamp_millis())));
}

fn turn_tokens(session: &Session) -> Vec<Option<u64>> {
    let mut turns = Vec::new();
    for event in &session.events {
        match &event.kind {
            Event::Prompt(_) => turns.push(None),
            Event::Usage { counts, .. } => {
                if let Some(total) = turns.last_mut() {
                    let count = counts.prompt().saturating_add(counts.output);
                    *total = Some(total.unwrap_or(0u64).saturating_add(count));
                }
            }
            _ => {}
        }
    }
    turns
}

fn excerpt(text: &str, limit: usize) -> String {
    let end = text
        .char_indices()
        .nth(limit)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len());
    let mut out = text[..end].trim().to_owned();
    if end < text.len() {
        out.push_str(" …");
    }
    out
}

pub fn render(session: &Session, source: Uuid) -> String {
    let mut out = format!("## Source conversation {source}\n\n");
    let mut turn = 0;
    entries(&mut out, session, &mut turn, true);
    out
}

fn entries(out: &mut String, session: &Session, turn: &mut usize, main: bool) {
    for event in &session.events {
        match &event.kind {
            Event::Prompt(prompt) if main => {
                *turn += 1;
                let _ = writeln!(
                    out,
                    "\n### Turn {turn}\n\nRequest: {}",
                    excerpt(prompt, 1_200)
                );
            }
            Event::Text(reply) => {
                let _ = writeln!(out, "Agent: {}", excerpt(reply, 600));
            }
            Event::ToolCall(call) => {
                let _ = writeln!(
                    out,
                    "Tool {} ({}): {}",
                    call.name,
                    call.id,
                    excerpt(call.target.as_deref().unwrap_or(&call.title), 240)
                );
                for child in &call.subagents {
                    out.push_str("Subagent in this turn:\n");
                    entries(out, child, turn, false);
                }
            }
            Event::ToolResult(result) => {
                let status = match result.ok {
                    Some(true) => "succeeded",
                    Some(false) => "failed",
                    None => "status unknown",
                };
                let _ = writeln!(
                    out,
                    "Result {}: {status}, {} bytes. {}",
                    result.call_id,
                    result.bytes,
                    result.preview.as_deref().unwrap_or("")
                );
            }
            Event::Compaction => out.push_str("Session compacted.\n"),
            _ => {}
        }
    }
}

pub fn mock_turn(access: &impl super::mock::Access, reader: Uuid) -> Result<String> {
    let assignment = access
        .read(|conn| efficiency_reads::get(conn, reader))?
        .context("missing mock efficiency assignment")?;
    access.interview(tod_store::interview::InterviewCommand::Lessons(
        tod_store::lessons::Op::Waste(Waste {
            source: assignment.source,
            kind: "stumble".into(),
            first_turn: 1,
            last_turn: 1,
            prevented_by: "Give the checked command in the opening.".into(),
            target: "usual actions".into(),
        }),
    ))?;
    Ok(String::new())
}
