//! **This is confusing** on a request (`doc/lifecycle/triage.md`): the words
//! the user highlighted go into the triage session that read the request, to
//! explain them and put the brief right; on a request no session read, the flag
//! is a lesson in the user's name.

use anyhow::{Context, Result, bail};
use tod_store::{
    decisions::{DECISION_PENDING, DecisionRepo},
    fleet::FleetStore,
    interview::{ACTOR_USER, InterviewCommand},
    lessons::Op,
};
use uuid::Uuid;

/// What flagging a request came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Flagged {
    /// Say `message` in the conversation that read the request.
    Ask { node: Uuid, request: Uuid, conversation: Uuid, message: String },
    /// Recorded as a lesson.
    Noted,
}

pub const NOTED: &str = "Noted: this request was confusing. It goes into the process review.";

/// Flag the words `text` of request `id` as confusing.
pub fn flag(fleet: &FleetStore, id: Uuid, text: &str) -> Result<Flagged> {
    let text = text.trim();
    if text.is_empty() {
        bail!("highlight the words that are confusing first");
    }
    let decision = fleet.read(|conn| Ok(DecisionRepo::new(conn).get(id)?))?.context("the request is no longer there")?;
    // Once it is answered the session only reflects on it, for the runner.
    if let Some(conversation) = decision.triage_conversation_id.filter(|_| decision.status == DECISION_PENDING) {
        let message = format!(
            "I highlighted this in the request and it is confusing: \"{text}\". Say what it means in plain words, and fix the brief if it should have said it better."
        );
        return Ok(Flagged::Ask { node: decision.node_id, request: id, conversation, message });
    }
    fleet.interview(ACTOR_USER, InterviewCommand::Lessons(Op::FlagRequest { decision: id, remark: text.into() }))?;
    Ok(Flagged::Noted)
}
