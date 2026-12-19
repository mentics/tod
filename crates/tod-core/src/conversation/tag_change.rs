//! The tag-change check (`doc/redesign/tags-and-relationships.md`, "tag
//! changes reach tagged items at once"; `tod_store::tag_checks`): one small,
//! fast session (Haiku at low effort unless the lifecycle config key
//! `tag_change` says otherwise) about one task past `planning` whose tag
//! changed since it last checked.
//!
//! It is given only what the change is (the tag's before and after, one line
//! per difference), the task's state, and its own obligations and plan steps
//! as they stand. It ends the turn with one verb of `tod-cli tagcheck answer`:
//! no action, re-verify listed obligations, or send the task back to a named
//! phase with a reason. It changes nothing else; nothing in its reply is read.
//!
//! One turn, run by the daemon (`crate::tag_change::pass`), never by the node's
//! own autopilot and never on the UI thread.

use crate::context_manifest::OpeningContext;
use super::implement::{IMPLEMENT_CONVERSATION_ENV, IMPLEMENT_NODE_ENV, node_id};
use super::protocol::{Protocol, ProtocolEnv, scratch_dir};
use crate::dynamic::DynamicContext;
use anyhow::{Context, Result};
use tod_store::conversation::ProtocolKind;
use tod_store::fleet::{FleetStore, Workdir};
use uuid::Uuid;

pub struct TagChangeProtocol;

/// What the session is told to start with.
pub const STARTER: &str = "Check what the tag change below means for this task.";

/// The change and the task as the session sees them.
pub fn render(fleet: &FleetStore, node: Uuid) -> Result<String> {
    fleet.read(|conn| {
        let changes = tod_store::tag_checks::pending(conn, node)?;
        anyhow::ensure!(!changes.is_empty(), "no tag of node {node} has changed since it last checked");
        let outline = tod_store::outline::repos::NodeRepo::new(conn);
        let task = outline.get(node)?.with_context(|| format!("node {node} not found"))?;
        let state = outline.get_lifecycle(node)?.unwrap_or_default();
        let mut out = format!("Task: {} ({})\nState: {state}\n\nWhat changed in its tags since it last checked:\n", task.title, task.slug);
        for change in &changes {
            out.push_str(&format!("- {change}\n"));
        }
        out.push_str("\nIts own obligations and where verification stands:\n");
        let standings = tod_store::verification::VerdictRepo::new(conn).standings(node)?;
        if standings.is_empty() {
            out.push_str("- (none)\n");
        }
        for s in standings {
            let verdict = if s.is_verified() {
                "verified"
            } else if s.is_failed() {
                "failed"
            } else {
                "no verdict yet"
            };
            out.push_str(&format!(
                "- [{}] {} ({verdict}; acts in {}): {}\n",
                tod_store::interview::short_id(s.obligation.id),
                s.obligation.kind,
                s.obligation.acts_in,
                s.obligation.body.trim()
            ));
        }
        out.push_str("\nIts plan steps:\n");
        let steps = tod_store::outline::repos::PlanStepRepo::new(conn).list_for_node(node)?;
        if steps.is_empty() {
            out.push_str("- (none)\n");
        }
        for step in steps {
            out.push_str(&format!("- [{}] {} ({}): {}\n", tod_store::interview::short_id(step.id), step.phase, step.status, step.body.trim()));
        }
        Ok(out)
    })
}

impl Protocol for TagChangeProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::TagChange
    }

    fn surface(&self) -> &'static str {
        crate::session_name::TAG_CHANGE_SURFACE
    }

    fn starter(&self) -> Option<&'static str> {
        Some(STARTER)
    }

    /// An empty directory: everything it is given is in its context.
    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir> {
        scratch_dir(env.data_root, "tag-change").map(Workdir::Host)
    }

    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        let mut vars = vec![(IMPLEMENT_CONVERSATION_ENV.to_string(), env.conversation_id.to_string())];
        if let Ok(node) = node_id(env) {
            vars.push((IMPLEMENT_NODE_ENV.to_string(), node.to_string()));
        }
        vars
    }

    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        let text = render(env.fleet, node_id(env)?)?;
        let ctx = DynamicContext { data_root: Some(env.data_root), tag_change: &text, ..Default::default() };
        crate::context_recipes::build_message(env.media, &crate::context_recipes::TAG_CHANGE, None, &ctx, "")
    }

    fn resume_snapshot(&self, env: &ProtocolEnv<'_>, _budget_tokens: i64, _before_seq: Option<i64>) -> Result<OpeningContext> {
        self.opening(env)
    }
}

/// Plays the checker for `--agent mock`: it answers no action, unless a
/// changed line carries `tod-mock: send_back <state>` or
/// `tod-mock: reverify <obligation uuid>...` (a tag description written so),
/// which a test uses to steer it. A mock answer is the real verb's write.
pub fn mock_turn(access: &impl super::mock::Access, node_id: Uuid, conversation_id: Uuid) -> Result<String> {
    let changes = access.read(|conn| tod_store::tag_checks::pending(conn, node_id))?;
    let steer = changes.iter().find_map(|line| {
        line.split_once("tod-mock:").map(|(_, rest)| rest.trim().trim_end_matches('"').trim().to_string())
    });
    let (answer, to, obligations) = match steer.as_deref() {
        Some(rest) if rest.starts_with("send_back ") => (tod_store::tag_checks::SEND_BACK, Some(rest["send_back ".len()..].trim().to_string()), Vec::new()),
        Some(rest) if rest.starts_with("reverify ") => {
            let ids = rest["reverify ".len()..]
                .split_whitespace()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect();
            (tod_store::tag_checks::REVERIFY, None, ids)
        }
        _ => (tod_store::tag_checks::NO_ACTION, None, Vec::new()),
    };
    access.interview(tod_store::interview::InterviewCommand::TagCheck(tod_store::tag_checks::Op::Answer {
        conversation: conversation_id,
        answer: answer.to_string(),
        to,
        reason: "mock agent".to_string(),
        obligations,
    }))?;
    Ok(String::new())
}
