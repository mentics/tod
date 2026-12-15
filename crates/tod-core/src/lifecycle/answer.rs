//! Answering a request, as the task panel and `tod-cli decisions answer` do:
//! the answer is recorded (a move the picked option stands for made first),
//! and the message the asking conversation is told is worked out here, so the
//! app delivers it and the CLI, which has no conversation to hand it to, does not.

use anyhow::Context;
use tod_store::decisions::{Decision, DecisionRepo};
use tod_store::fleet::FleetStore;
use tod_store::interview::ACTOR_USER;
use uuid::Uuid;

/// Wake the cloud supervisor after an answer has been recorded. Keeping this
/// separate from recording lets a surface deliver to an in-process session and
/// report a wake failure without suggesting the already-saved answer failed.
pub fn wake_after_decision(fleet: &FleetStore, decision_id: Uuid) -> anyhow::Result<Option<String>> {
    let decision = fleet
        .read(|conn| DecisionRepo::new(conn).get(decision_id))?
        .with_context(|| format!("decision {decision_id} not found after answering"))?;
    crate::cloud_sync::wake_after_answer(fleet, fleet.paths().root(), &decision.node_id.to_string())
}

/// Whether the runner of `conversation_id`'s node goes on with a recorded
/// answer by itself, so nothing may be sent to the conversation that asked:
/// the next session the runner starts reads the answer from the store
/// (`node_context::render_recent_answers`). Sending it too would put two
/// agents on the node at once. An evaluator told the answer that way rejected
/// the same unchanged work beside the runner's own evaluator, and the second
/// rejection stopped the run as stuck (ENG-3830).
///
/// True for a node in the cloud (its supervisor owns every agent there), and,
/// for a lifecycle conversation, while the node's run is at work or waits on
/// a request. A paused, stopped or never started run does not go on by
/// itself, and a conversation the app drives (freeform,
/// visual design, incoming changes) is never the runner's.
pub fn runner_takes_answer(fleet: &FleetStore, conversation_id: Uuid) -> anyhow::Result<bool> {
    use tod_store::conversation::{ConversationRepo, ProtocolKind};
    use tod_store::run_state::Phase;
    let Some(conversation) = fleet.read(|conn| ConversationRepo::new(conn).get(conversation_id))? else {
        return Ok(false);
    };
    let Some(node) = conversation.focus.node_id() else {
        return Ok(false);
    };
    if crate::cloud_sync::cloud_node(fleet, &node.to_string()).is_some_and(|cloud| cloud.lost_at.is_none()) {
        return Ok(true);
    }
    // Conversations the app itself drives, not the node's runner.
    if matches!(
        conversation.protocol,
        ProtocolKind::Outline | ProtocolKind::Chat | ProtocolKind::VisualDesign | ProtocolKind::Incoming
    ) {
        return Ok(false);
    }
    let run = fleet.read(|conn| tod_store::run_state::get(conn, node))?;
    Ok(run.is_some_and(|run| match run.phase {
        Phase::Starting | Phase::Working => true,
        Phase::Waiting => run.reason_kind == crate::run_state::kind::REQUEST,
        Phase::Stopped | Phase::Done => false,
    }))
}

/// "option 2 (\"per invoice\")", "\"do it Tuesday\"", or "option 1" when
/// there is no free text and the option's own label is empty.
pub fn describe_answer(decision: &Decision, option: Option<i64>, text: Option<&str>) -> String {
    let picked = option.and_then(|o| {
        usize::try_from(o)
            .ok()
            .and_then(|ix| decision.options.get(ix.checked_sub(1)?))
    });
    match (picked, text) {
        (Some(label), Some(text)) if !text.is_empty() => format!("\"{label}\" ({text})"),
        (Some(label), _) => format!("\"{label}\""),
        (None, Some(text)) if !text.is_empty() => format!("\"{text}\""),
        _ => "(no answer recorded)".to_string(),
    }
}

/// Records the user's answer to `decision_id` and says what to tell the
/// asking conversation: its id and the message, or `None` when nothing
/// is to be delivered (a permission, or a decision with no
/// conversation). Blocks on the store: run it off the UI thread.
pub fn record_decision_answer(
    fleet: &FleetStore,
    decision_id: Uuid,
    option: Option<usize>,
    text: Option<String>,
) -> anyhow::Result<Option<(Uuid, String)>> {
    record_decision_answer_as(fleet, decision_id, option, text, ACTOR_USER)
}

/// [`record_decision_answer`] recorded as `actor` (`user`, or `shepherd:<id>`).
pub fn record_decision_answer_as(
    fleet: &FleetStore,
    decision_id: Uuid,
    option: Option<usize>,
    text: Option<String>,
    actor: &str,
) -> anyhow::Result<Option<(Uuid, String)>> {
    let before = fleet
        .read(|conn| DecisionRepo::new(conn).get_with_answers(decision_id))?
        .with_context(|| format!("decision {decision_id} not found"))?;
    let option_index = option.map(|o| o as i64);

    // An option that sends the node back moves it first (and fails the
    // answer, recording nothing, when it cannot): `crate::lifecycle::send_back`.
    let answered = super::send_back::answer_decision_as(fleet, decision_id, option_index, text.clone(), actor)?;

    let after = fleet
        .read(|conn| DecisionRepo::new(conn).get_with_answers(decision_id))?
        .with_context(|| format!("decision {decision_id} vanished after answering"))?;

    // A permission is a standing grant, not a message: the runner that
    // stopped for it reopens the step once nothing is waiting, and the
    // agent's next ask is answered from the saved answer
    // (`crate::permission`).
    if after.decision.protocol.as_deref() == Some(crate::permission::PROTOCOL) {
        return Ok(None);
    }
    let Some(conversation_id) = after.decision.conversation_id else {
        return Ok(None);
    };

    let chosen = describe_answer(&after.decision, option_index, text.as_deref());
    // A credential request: the agent is told whether it is now set,
    // never anything of its value (`crate::environment_request`).
    let credential = crate::environment_request::is_request(&after.decision)
        .then(|| crate::environment_request::parse_question(&after.decision.question))
        .flatten()
        .map(|(name, _)| match text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            // The user's own words reach the agent as they wrote them; only
            // an option stands for "provided" or "cannot provide".
            Some(words) if option_index.is_none() => {
                crate::environment_request::text_answer_message(&name, words)
            }
            _ => crate::environment_request::answer_message(
                &name,
                crate::environment_request::was_provided(&after.decision, option_index),
            ),
        });
    let moved = answered.moved_to.as_ref().map(|to| {
        format!(
            "\n\nThe app has already moved the task back to `{to}` and reopened its \
             implementation steps, as the user chose. Do nothing more in this session."
        )
    });
    let edited = if answered.edited.is_empty() {
        None
    } else {
        Some(format!(
            "\n\nThe app has already edited obligation(s) {} to what the option you were offered said, \
             as the user's own edit. Do not edit or ask about them again; verify against the new text.",
            answered.edited.join(", ")
        ))
    };
    let message = match credential {
        Some(message) => message,
        None => match before.answers.last() {
        Some(prev) => {
            let previous =
                describe_answer(&after.decision, prev.option, prev.text.as_deref());
            format!(
                "Decision answered: {}\n\nThe user answered {chosen}.\n\nThe user changed \
                 their answer from {previous} to {chosen}: review what you did based on \
                 {previous} and adjust.",
                after.decision.question
            )
        }
        None => format!(
            "Decision answered: {}\n\nThe user answered {chosen}.",
            after.decision.question
        ),
        },
    };

    // The plan steps this answer opened again, so the agent takes them up
    // with the answer rather than waiting for a retry.
    let released = if after.decision.blocks.is_empty() {
        String::new()
    } else {
        format!(
            "\n\nThis answer also opened the plan steps it held up ([{}]) again: they are ready, carry on \
             with them using this answer. Do not ask this again.",
            after
                .decision
                .blocks
                .iter()
                .map(|id| tod_store::interview::short_id(*id))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Ok(Some((conversation_id, format!("{message}{released}{}{}", moved.unwrap_or_default(), edited.unwrap_or_default()))))
}

/// Records the user's answer to a plan step the agent handed back (Keep,
/// Choose, Retry) as an answered decision on the step's node, and returns
/// the message that tells the agent. A request answered through
/// [`record_decision_answer`] is recorded; this answer is the same kind of
/// fact and is recorded the same way, so
/// [`crate::node_context::render_recent_answers`] carries it into the next
/// session wherever the node runs (a cloud node's supervisor reads the same
/// store), and a session that is resumed is told once
/// (`ConversationDriver`'s unsent answers). Without it the answer lived only
/// in the message sent to the old conversation, and a run that started a new
/// session handed the same step back again. Blocks on the store: run it off
/// the UI thread, before the message is sent (a message sent first would be
/// older than the answer). The turn that delivers `message` does not repeat
/// the answer as "already answered" (`node_context::message_carries`).
pub fn record_plan_step_handoff_answer(
    fleet: &FleetStore,
    step: &tod_store::outline::PlanStep,
    answer: &crate::conversation::implement::HandoffAnswer,
) -> anyhow::Result<String> {
    use tod_store::decisions::NewDecision;
    use tod_store::interview::InterviewCommand;
    let message = crate::conversation::implement::handoff_answer_message(step, answer);
    let id = tod_store::interview::short_id(step.id);
    let body = step.body.lines().next().unwrap_or("");
    let why = step.reason.as_ref().map_or("handed back", |r| r.label());
    let decision = fleet.interview(
        ACTOR_USER,
        InterviewCommand::AskDecision {
            node_id: step.node_id,
            conversation_id: None,
            protocol: None,
            decision: NewDecision {
                question: format!("Plan step [{id}] \"{body}\" was handed back ({why}). How should it go on?"),
                ..Default::default()
            },
        },
    )?;
    let decision_id = decision["id"]
        .as_str()
        .and_then(|raw| Uuid::parse_str(raw).ok())
        .context("the recorded plan step question has no id")?;
    fleet.interview(
        ACTOR_USER,
        InterviewCommand::AnswerDecision { decision_id, option: None, text: Some(message.clone()) },
    )?;
    Ok(message)
}

