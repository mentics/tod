//! The requests that hold an agent up and are not answered by picking an
//! option of an ordinary decision: a credential it asked for
//! ([`crate::environment_request`]) and a plan step it handed back
//! ([`crate::attention`]). Each function answers one completely, or says why
//! it did not; a front end only asks and shows what came back.
//!
//! Everything here blocks on the store, and saving a credential on the network
//! too (the task's sandbox): never call it on a UI thread. A credential's value
//! goes to the credential store and nowhere else: not into an error, a log or
//! an answer.
//!
//! An answer is recorded, which is what the task's runner goes on from
//! (`tod-agentd` resumes a run whose request was answered; the next session
//! reads the answer, `node_context::render_recent_answers`). A task in the
//! cloud also has to be woken: [`wake`], apart, since it can take minutes.

use std::path::Path;

use anyhow::{Context, Result, bail};
use rusqlite::Connection;
use tod_store::CredentialStore;
use tod_store::conversation::{Conversation, ConversationRepo, Focus, ProtocolKind};
use tod_store::decisions::{DECISION_PENDING, Decision, DecisionRepo};
use tod_store::environment::Entry;
use tod_store::fleet::FleetStore;
use tod_store::interview::{ACTOR_USER, InterviewCommand, short_id};
use tod_store::outline::OutlineMutation;
use tod_store::outline::repos::plan_steps::{HandoffReason, PlanStep, STATUS_IN_PROGRESS};
use tod_store::outline::repos::{ObligationRepo, PlanStepRepo};
use uuid::Uuid;

use crate::attention::{self, AttentionKind};
use crate::cloud_sync::lost::{self, Refresh};
use crate::conversation::implement::HandoffAnswer;
use crate::environment_request::{self, RequestInfo};
use crate::lifecycle::answer::{record_decision_answer, record_plan_step_handoff_answer};

/// What the user is shown of a requested credential: never its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    pub name: String,
    pub why: String,
    pub description: Option<String>,
    /// The only hosts the value is sent to.
    pub hosts: Vec<String>,
    /// A value is stored already; saving replaces it.
    pub already_set: bool,
    /// The entry says how to try a value ([`test_credential`]).
    pub can_test: bool,
}

/// How an attempt to answer a credential request ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Answered. The warning is what went wrong beside it.
    Answered { warning: Option<String> },
    /// The value is stored, but giving it to the task's sandbox means deleting
    /// the sandbox, which could lose the work named here. Not answered yet:
    /// [`recreate_sandbox`] or [`keep_sandbox`].
    NeedsConfirmation(String),
    /// Retried, and no value is stored: still waiting.
    StillUnset(String),
}

/// `entry` names a URL to try its value on and the hosts it may go to.
pub fn can_test(entry: &Entry) -> bool {
    entry.test_url.as_deref().is_some_and(|url| !url.trim().is_empty()) && !entry.hosts.is_empty()
}

/// The credential request `id`, while it waits for the user.
fn waiting_request(fleet: &FleetStore, id: Uuid) -> Result<Decision> {
    let decision = fleet
        .read(|conn| DecisionRepo::new(conn).get(id))?
        .with_context(|| format!("request {id} not found"))?;
    if !environment_request::is_request(&decision) {
        bail!("request {id} does not ask for a credential");
    }
    if decision.status != DECISION_PENDING {
        bail!("this request is no longer waiting for an answer");
    }
    Ok(decision)
}

fn info(fleet: &FleetStore, root: &Path, decision: &Decision) -> Result<RequestInfo> {
    let store = CredentialStore::from_data_root(root);
    fleet
        .read(|conn| environment_request::info(conn, &store, decision))?
        .context("the request does not name a credential")
}

/// What to show for the credential request `id`.
pub fn credential(fleet: &FleetStore, root: &Path, id: Uuid) -> Result<Credential> {
    let info = info(fleet, root, &waiting_request(fleet, id)?)?;
    let entry = info.entry.as_ref();
    Ok(Credential {
        description: entry.and_then(|e| e.description()).map(str::to_string),
        hosts: entry.map(|e| e.hosts.clone()).unwrap_or_default(),
        can_test: entry.is_some_and(can_test),
        already_set: info.already_set,
        name: info.name,
        why: info.why,
    })
}

/// Try `value` on the entry's test URL, storing nothing: whether it worked,
/// and what to tell the user.
pub fn test_credential(fleet: &FleetStore, root: &Path, id: Uuid, value: &str) -> Result<(bool, String)> {
    if value.trim().is_empty() {
        bail!("enter the value to test it");
    }
    let entry = info(fleet, root, &waiting_request(fleet, id)?)?
        .entry
        .filter(can_test)
        .context("this credential does not say how to test it")?;
    let outcome = tod_store::environment_presets::test_call(&entry, value);
    Ok((outcome.ok, outcome.message))
}

/// Store `value`, give it to the task's sandbox, and tell the agent.
pub fn save_credential(fleet: &FleetStore, root: &Path, id: Uuid, value: &str) -> Result<Outcome> {
    let info = info(fleet, root, &waiting_request(fleet, id)?)?;
    environment_request::provide(root, &info, value)?;
    give(fleet, id, info.node, false)
}

/// Check again whether the value is stored (the user set it in the task's
/// environment); when it is, go on as [`save_credential`] does.
pub fn retry_credential(fleet: &FleetStore, root: &Path, id: Uuid) -> Result<Outcome> {
    let info = info(fleet, root, &waiting_request(fleet, id)?)?;
    if !info.already_set {
        return Ok(Outcome::StillUnset(environment_request::still_unset_message(&info.name)));
    }
    give(fleet, id, info.node, false)
}

/// After [`Outcome::NeedsConfirmation`]: delete the sandbox and make it again
/// with the credential, losing what only it holds.
pub fn recreate_sandbox(fleet: &FleetStore, id: Uuid) -> Result<Outcome> {
    let node = waiting_request(fleet, id)?.node_id;
    give(fleet, id, node, true)
}

/// After [`Outcome::NeedsConfirmation`]: tell the agent, and leave the sandbox
/// without the credential.
pub fn keep_sandbox(fleet: &FleetStore, id: Uuid) -> Result<Outcome> {
    waiting_request(fleet, id)?;
    record_decision_answer(fleet, id, Some(1), None)?;
    Ok(Outcome::Answered { warning: None })
}

/// The user cannot provide it.
pub fn decline_credential(fleet: &FleetStore, id: Uuid) -> Result<Outcome> {
    waiting_request(fleet, id)?;
    record_decision_answer(fleet, id, Some(2), None)?;
    Ok(Outcome::Answered { warning: None })
}

/// The value is stored: bring the sandbox up to date, then answer. A sandbox
/// that could not be is a warning, since the credential is set all the same
/// and the agent should hear so.
fn give(fleet: &FleetStore, id: Uuid, node: Uuid, force: bool) -> Result<Outcome> {
    let warning = match lost::refresh_credentials(fleet, &node.to_string(), force) {
        Ok(Refresh::NeedsConfirmation(why)) => return Ok(Outcome::NeedsConfirmation(why)),
        Ok(Refresh::NotNeeded | Refresh::Updated(_) | Refresh::Recreated(_)) => None,
        Err(err) => Some(format!(
            "The credential is saved and the agent was told, but the task's sandbox could not be given it: {err:#}"
        )),
    };
    record_decision_answer(fleet, id, Some(1), None).context("the credential is saved, but the agent was not told")?;
    Ok(Outcome::Answered { warning })
}

/// Wake `node`'s supervisor after an answer, when it runs in the cloud. Can
/// take minutes.
pub fn wake(fleet: &FleetStore, node: Uuid) -> Result<()> {
    crate::cloud_sync::wake_after_answer(fleet, fleet.paths().root(), &node.to_string()).map(|_| ())
}

/// One answer the user can give a plan step that was handed back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    /// What it does, when the label does not say.
    pub effect: Option<String>,
    pub answer: HandoffAnswer,
}

/// A plan step the agent handed back to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    pub step: Uuid,
    pub node: Uuid,
    /// What the step is, then why it was handed back, as Markdown.
    pub question: String,
    pub choices: Vec<Choice>,
}

/// The answers `step` takes, by the reason it was handed back for.
pub fn choices(step: &PlanStep) -> Vec<Choice> {
    match &step.reason {
        Some(HandoffReason::Decision { options }) if !options.is_empty() => options
            .iter()
            .enumerate()
            .map(|(index, option)| Choice { label: option.clone(), effect: None, answer: HandoffAnswer::Choose(index) })
            .collect(),
        Some(HandoffReason::Conflict { obligations }) if !obligations.is_empty() => obligations
            .iter()
            .map(|id| Choice {
                label: format!("Keep {}", short_id(*id)),
                effect: Some("It stays as written; the agent changes what disagrees with it.".into()),
                answer: HandoffAnswer::Keep(*id),
            })
            .collect(),
        _ => vec![Choice {
            label: "Retry".into(),
            effect: Some("What the step needed is in place now; the agent carries on with it.".into()),
            answer: HandoffAnswer::Retry,
        }],
    }
}

/// The plan steps `nodes` handed back, longest-waiting first per node. A step
/// a pending request holds up is part of that request, and not here.
pub fn handoffs(conn: &Connection, nodes: &[Uuid]) -> Result<Vec<Handoff>> {
    let waiting = attention::for_nodes(conn, nodes)?;
    let mut out = Vec::new();
    for item in nodes.iter().filter_map(|node| waiting.get(node)).flat_map(|w| &w.items) {
        if item.kind != AttentionKind::PlanStep {
            continue;
        }
        let step = PlanStepRepo::new(conn).get(item.id)?.with_context(|| format!("plan step {} not found", item.id))?;
        out.push(Handoff { step: step.id, node: step.node_id, question: question(conn, &step)?, choices: choices(&step) });
    }
    Ok(out)
}

fn question(conn: &Connection, step: &PlanStep) -> Result<String> {
    let mut parts = vec![step.body.trim().to_string()];
    match &step.reason {
        Some(HandoffReason::Conflict { obligations }) if !obligations.is_empty() => {
            let mut lines = vec!["These requirements cannot all hold. Which one stays as written?".to_string(), String::new()];
            for id in obligations {
                let body = ObligationRepo::new(conn)
                    .get(*id)?
                    .map_or_else(|| "(it no longer exists)".to_string(), |o| o.body.split_whitespace().collect::<Vec<_>>().join(" "));
                lines.push(format!("- `{}` {body}", short_id(*id)));
            }
            parts.push(lines.join("\n"));
        }
        Some(HandoffReason::Access { needs, tried }) => {
            for (label, text) in [("It needs", needs), ("The agent tried", tried)] {
                if !text.trim().is_empty() {
                    parts.push(format!("{label}: {}", text.trim()));
                }
            }
        }
        _ => {}
    }
    parts.extend(step.note.as_deref().map(str::trim).filter(|note| !note.is_empty()).map(str::to_string));
    Ok(parts.join("\n\n"))
}

/// Answer the handed-back step `step_id` with the choice labelled `label`:
/// recorded for the next session to read, and the step opened again. Refused
/// when the step no longer waits, or no longer offers that choice.
pub fn answer_handoff(fleet: &FleetStore, step_id: Uuid, label: &str) -> Result<()> {
    let step = fleet
        .read(|conn| PlanStepRepo::new(conn).get(step_id))?
        .with_context(|| format!("plan step {step_id} not found"))?;
    if !matches!(step.status.as_str(), "partial" | "blocked") {
        bail!("this plan step is no longer waiting for an answer");
    }
    let choice = choices(&step)
        .into_iter()
        .find(|choice| choice.label == label)
        .with_context(|| format!("the plan step changed since it was shown and no longer offers \"{label}\""))?;
    record_plan_step_handoff_answer(fleet, &step, &choice.answer)?;
    reopen_step(fleet, &step).context("the answer is recorded, but the plan step could not be opened again")
}

/// Put a step the agent handed back to `in_progress`, recorded under the
/// conversation that handed it back when there is one.
pub fn reopen_step(fleet: &FleetStore, step: &PlanStep) -> Result<()> {
    let mutation = OutlineMutation::UpdatePlanStepStatus {
        step_id: step.id,
        status: STATUS_IN_PROGRESS.to_string(),
        note: None,
        reason: None,
    };
    match fleet.read(|conn| latest_handoff_conversation(conn, Focus::Node(step.node_id)))? {
        Some(conversation) => {
            fleet.interview(
                ACTOR_USER,
                InterviewCommand::ConversationEdit { conversation_id: conversation.id, mutation },
            )?;
        }
        None => {
            fleet.enqueue_outline(mutation)?;
            fleet.writer().flush()?;
        }
    }
    Ok(())
}

/// The conversation that most recently handed a plan step back on `focus`:
/// whichever of its implementation/verification conversations was updated
/// last (there is at most one of each per focus, `Protocol::cwd`, so "most
/// recent" picks the one whose agent produced the handoff).
pub fn latest_handoff_conversation(conn: &Connection, focus: Focus) -> Result<Option<Conversation>> {
    let repo = ConversationRepo::new(conn);
    let implement = repo.latest_for_focus_with_protocol(focus, ProtocolKind::Implementation)?;
    let verify = repo.latest_for_focus_with_protocol(focus, ProtocolKind::Verification)?;
    Ok(verify.into_iter().chain(implement).max_by_key(|c| c.updated_at))
}

#[cfg(test)]
mod tests;
