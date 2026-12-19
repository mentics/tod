//! The one place that renders what a node receives through its tags, and
//! the node's own context blocks. Every surface that assembles context for a
//! node (gate checks, phase agents, chats, implementation, verification,
//! review, fix and PR sessions) calls [`render_tag_context`] rather than
//! re-deriving this policy locally.
//!
//! The policy: a node receives obligations only through its own tags
//! (`tod_store::relationships::node_tags`), never through its place in the
//! outline or another tag. Each tag contributes its description (its scope,
//! settled and out of bounds for the node in front of the agent) and the
//! obligations it carries, each naming the tag. The node the session is about
//! gets its own obligations in full; callers fetch those separately (e.g.
//! `FleetStore::list_obligations_for_node`) since whether and how to show them
//! is caller-specific.

use anyhow::Result;
use rusqlite::Connection;
use std::fmt::Write as _;
use tod_store::interview::short_id;
use tod_store::outline::repos::{NodeRepo, PlanStepRepo};
use tod_store::outline::{NodeObligation, PlanStep};
use uuid::Uuid;

/// Render the task's own details and any linked Linear issue for an agent.
/// Reading a task's context works from the last fetched source snapshot.
pub(crate) fn task_details(conn: &Connection, task: Uuid) -> Result<Option<String>> {
    let local = NodeRepo::new(conn).get_extra_content(task, tod_store::outline::EXTRA_CONTENT_DETAILS)?;
    let Some(issue) = tod_store::linear_collection::issue_for_task(conn, task)? else {
        return Ok(local);
    };
    let mut details = local.unwrap_or_default();
    if !details.trim().is_empty() {
        details.push_str("\n\n");
    }
    write!(details, "### Linked Linear issue {}\n\nURL: {}\nLast updated in Linear: {}\n", issue.identifier, issue.url, issue.updated_at)?;
    if let Some(description) = issue.description.filter(|body| !body.trim().is_empty()) {
        write!(details, "\n{description}")?;
    }
    Ok(Some(details))
}

pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn plan_step_line(step: &PlanStep, deps: &[Uuid], obligations: &[Uuid]) -> String {
    let deps = if deps.is_empty() {
        String::new()
    } else {
        format!(
            " deps=[{}]",
            deps.iter()
                .map(|id| short_id(*id))
                .collect::<Vec<_>>()
                .join(",")
        )
    };
    let satisfies = if obligations.is_empty() {
        String::new()
    } else {
        format!(
            " satisfies=[{}]",
            obligations
                .iter()
                .map(|id| short_id(*id))
                .collect::<Vec<_>>()
                .join(",")
        )
    };
    let reason = match &step.reason {
        Some(reason) => format!(" ({})", reason.describe()),
        None => String::new(),
    };
    let note = match &step.note {
        Some(note) => format!(" (note: {})", one_line(note)),
        None => String::new(),
    };
    let phase = if step.phase == tod_store::outline::repos::plan_steps::PHASE_ACTIVE {
        String::new()
    } else {
        format!(" phase={}", step.phase)
    };
    format!(
        "[{}] {}{phase}{deps}{satisfies}: {}{reason}{note}",
        short_id(step.id),
        step.status,
        one_line(&step.body)
    )
}

pub fn obligation_line(o: &NodeObligation) -> String {
    let section = o
        .section
        .as_deref()
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();
    let visual_design = if o.visual_design_path.is_some() {
        " [visual design attached]"
    } else {
        ""
    };
    // Only when it is not the usual: built in `active`.
    let acts_in = if o.acts_in == tod_store::outline::ACTS_IN_ACTIVE {
        String::new()
    } else {
        format!(" acts_in={}", o.acts_in)
    };
    let code_only = o
        .code_only
        .as_deref()
        .map(|reason| format!(" code-only ({reason})"))
        .unwrap_or_default();
    // Only when someone stands behind it: the user's or approved obligations
    // are not an agent's to change (`tod_store::conversation::settled`).
    let authority = if o.user_owned() {
        format!(" ({} by the user: not yours to change)", if o.authority == "approved" { "approved" } else { "written" })
    } else {
        String::new()
    };
    format!(
        "[{}] {}{acts_in}{code_only}{authority}{section}: {}{visual_design}",
        short_id(o.id),
        o.kind,
        one_line(&o.body)
    )
}

/// Renders what `node_id`'s own tags give it: each tag, in the node's order,
/// with its description and the obligations it carries (at or before
/// `max_phase`, when given), each naming the tag. A tag with neither is left
/// out. Nothing comes from the node's ancestors. This never includes anything
/// of `node_id`'s own: callers show that separately.
pub fn render_tag_context(
    conn: &Connection,
    _nodes: &NodeRepo<'_>,
    node_id: Uuid,
    max_phase: Option<&str>,
) -> Result<String> {
    let obligations = tod_store::outline::repos::ObligationRepo::new(conn);
    let mut tags = String::new();
    for tag in tod_store::relationships::node_tags(conn, node_id, max_phase)? {
        if tag.description.trim().is_empty() && tag.obligations.is_empty() {
            continue;
        }
        writeln!(tags, "\n### Tag \"{}\"", tag.tag)?;
        if !tag.description.trim().is_empty() {
            writeln!(tags, "{}", one_line(&tag.description))?;
        }
        if !tag.obligations.is_empty() {
            tags.push_str("\nObligations it carries:\n");
            for carried in &tag.obligations {
                let line = match carried.effect.obligation_ref.map(|id| obligations.get(id)).transpose()?.flatten() {
                    Some(item) => obligation_line(&item),
                    None => format!(
                        "[{}] {}: {}",
                        carried.effect.obligation_id,
                        carried.effect.kind,
                        one_line(&carried.effect.obligation_text)
                    ),
                };
                writeln!(tags, "- {line} (from tag \"{}\")", carried.tag)?;
            }
        }
    }
    if tags.is_empty() {
        return Ok(String::new());
    }
    let mut out = String::new();
    out.push_str("\n## Tags\n\n");
    out.push_str(
        "This node carries the tags below. Each tag's description is its scope, \
         settled and out of bounds here, and the obligations it carries bind \
         this node. Only decide what belongs to *this* node; a gap in a tag's \
         own scope belongs on that tag, not as a question or obligation on \
         this node.\n",
    );
    out.push_str(&tags);
    Ok(out)
}

/// What went wrong on the way here, for the `learn` retrospective: every
/// failure verification recorded (on an obligation or a plan step), every
/// step handed back, every review finding, every gate criterion that did not
/// pass, and how many conversations of each kind the node needed. The current
/// plan and obligations only show where the work ended up — all `verified` —
/// so without this a retrospective reads a hard road as a clean run. Empty
/// when nothing of the kind was recorded.
///
/// Only the **current pass** is shown (`doc/conversation/incoming-changes.md`
/// §9): what happened after the node's latest stored `learn` output, or
/// everything when there is none. An earlier pass is summed up by its own
/// output. The pass opens with the incoming-changes verdict that sent the
/// node back, when one did. The records themselves are all kept; each is
/// filtered by its own timestamp: a verdict or step note by when it was
/// recorded, a review finding by when it was found, a gate evaluation by
/// when it was last evaluated (only the latest per criterion is kept), and
/// conversations by the turns sent in them since.
pub fn render_work_history(conn: &Connection, node_id: Uuid) -> Result<String> {
    use tod_store::conversation::{ConversationRepo, Focus, TurnRole};
    use tod_store::outline::repos::plan_steps::{STATUS_IMPLEMENTED, STATUS_VERIFIED};
    use tod_store::outline::{GateRepo, OUTCOME_PASS};
    use tod_store::review::ReviewRepo;
    use tod_store::verification::VerdictRepo;

    let since = tod_store::learn::LearnRepo::new(conn).current_pass_start(node_id)?;
    let in_pass = |at: i64| since.is_none_or(|since| at > since);

    let mut out = String::new();

    let openers: Vec<_> = tod_store::incoming::IncomingRepo::new(conn)
        .verdicts(node_id)?
        .into_iter()
        .filter(|verdict| verdict.target().is_some() && in_pass(verdict.created_at))
        .collect();
    for verdict in &openers {
        let changes = crate::incoming::verdict_changes(conn, verdict)?;
        let what = if changes.is_empty() {
            "incoming changes affected its ".to_string() + &verdict.affects
        } else {
            lowercase_first(&changes.join("; "))
        };
        let _ = writeln!(
            out,
            "\nThis pass began because {what}. Note: {}",
            one_line(&verdict.note)
        );
    }

    let verdicts: Vec<_> = VerdictRepo::new(conn)
        .history_for_node(node_id)?
        .into_iter()
        .filter(|verdict| !verdict.is_verified() && in_pass(verdict.created_at))
        .collect();
    if !verdicts.is_empty() {
        out.push_str("\n### Obligations that did not verify first time\n\n");
        for verdict in &verdicts {
            let _ = writeln!(
                out,
                "- [{}] {}: {}",
                short_id(verdict.obligation_id),
                verdict.status,
                one_line(&verdict.evidence)
            );
        }
    }

    let steps = PlanStepRepo::new(conn);
    let mut step_lines = String::new();
    for step in steps.list_for_node(node_id)? {
        let notes: Vec<_> = steps
            .list_notes(step.id)?
            .into_iter()
            .filter(|note| {
                note.status != STATUS_IMPLEMENTED
                    && note.status != STATUS_VERIFIED
                    && in_pass(note.created_at)
            })
            .collect();
        if notes.is_empty() {
            continue;
        }
        let _ = writeln!(step_lines, "- [{}] {}", short_id(step.id), one_line(&step.body));
        for note in notes {
            let _ = writeln!(step_lines, "  - {}: {}", note.status, one_line(&note.body));
        }
    }
    if !step_lines.is_empty() {
        out.push_str("\n### Plan steps that failed verification or were handed back\n\n");
        out.push_str(&step_lines);
    }

    let findings: Vec<_> = ReviewRepo::new(conn)
        .list_for_node(node_id)?
        .into_iter()
        .filter(|finding| in_pass(finding.created_at))
        .collect();
    if !findings.is_empty() {
        out.push_str("\n### Code review findings\n\n");
        for finding in &findings {
            let response = finding
                .response
                .as_deref()
                .map(|r| format!(" — {}", one_line(r)))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "- [{}] {} {}: {}{response}",
                short_id(finding.id),
                finding.importance,
                finding.status,
                one_line(&finding.summary)
            );
        }
    }

    let gates = GateRepo::new(conn);
    let mut gate_lines = String::new();
    for evaluation in gates.list_evaluations_for_node(node_id)? {
        if evaluation.outcome == OUTCOME_PASS || !in_pass(evaluation.evaluated_at) {
            continue;
        }
        let label = gates
            .get(evaluation.criterion_id)?
            .map(|c| format!("{} → {}: {}", c.from_state, c.to_state, c.label))
            .unwrap_or_else(|| short_id(evaluation.criterion_id));
        let detail = evaluation
            .detail
            .as_deref()
            .map(|d| format!(" — {}", one_line(d)))
            .unwrap_or_default();
        let _ = writeln!(gate_lines, "- {} ({label}){detail}", evaluation.outcome);
    }
    if !gate_lines.is_empty() {
        out.push_str("\n### Gate criteria that did not pass (latest evaluation of each)\n\n");
        out.push_str(&gate_lines);
    }

    let conversations = ConversationRepo::new(conn);
    let mut runs: Vec<(String, usize, usize)> = Vec::new();
    for summary in conversations.list_for_focus(Focus::Node(node_id))? {
        let turns = conversations.turns(summary.conversation.id)?;
        if !turns.iter().any(|t| in_pass(t.created_at)) {
            continue;
        }
        let sent = turns
            .iter()
            .filter(|t| matches!(t.role, TurnRole::User | TurnRole::Continuation))
            .filter(|t| in_pass(t.created_at))
            .count();
        let kind = summary.conversation.protocol.as_str().to_string();
        match runs.iter_mut().find(|(k, _, _)| *k == kind) {
            Some(run) => {
                run.1 += 1;
                run.2 += sent;
            }
            None => runs.push((kind, 1, sent)),
        }
    }
    if !runs.is_empty() {
        out.push_str("\n### Conversations this node took\n\n");
        for (kind, count, sent) in &runs {
            let _ = writeln!(out, "- {kind}: {count} conversation(s), {sent} turn(s) sent");
        }
    }

    if out.is_empty() {
        return Ok(out);
    }
    Ok(format!(
        "\n## Work history\n\n\
         What this node went through on the way to its current state. The plan \
         and obligations above show only where it ended up; this is the record \
         of what failed, was sent back, or was found in review.\n{out}"
    ))
}

/// `history` (from [`render_work_history`]) with the findings made outside
/// tod added (`crate::outside_findings`). Those arrive from GitHub, so they
/// are read apart from the store and joined here. Empty `outside` leaves
/// `history` as it was.
pub fn with_outside_findings(history: String, outside: &str) -> String {
    if outside.is_empty() {
        return history;
    }
    if history.is_empty() {
        return format!(
            "\n## Work history\n\n\
             What this node went through on the way to its current state, from outside tod.\n{outside}"
        );
    }
    format!("{history}{outside}")
}

/// "Ancestor constraint …" as it reads mid-sentence.
fn lowercase_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The questions the user answered on `node_id` within
/// [`tod_store::decisions::REASK_WINDOW_MS`], with their answers: the agent's
/// next turn carries them so it acts on the answer and never asks it again
/// (`decisions ask` refuses the repeat, too). Empty when there are none. A
/// permission (a standing grant) is left out. A credential request is
/// included: what the user said (an option, or their own words) is no secret,
/// and a fresh session that never saw the answer asked again, or went on
/// believing it was blocked on the credential.
///
/// "Recent" is the earlier of [`tod_store::decisions::REASK_WINDOW_MS`] ago and the
/// time the node entered its current state: a session that starts hours after
/// the answer, in the same stay, still sees it ([`window_start`]).
///
/// `sending` is the message this goes out with: an answer that message already
/// carries ([`message_carries`]) is left out, so the agent is not told it twice.
pub fn render_recent_answers(conn: &Connection, node_id: Uuid, sending: &str) -> Result<String> {
    render_answers_since(conn, node_id, window_start(conn, node_id)?, sending)
}

/// The earlier of the recency window's start and the moment the node entered
/// its current lifecycle state, so an answer given in this stay stays visible
/// to every session of it however long ago it was.
fn window_start(conn: &Connection, node_id: Uuid) -> Result<i64> {
    let window = tod_store::outline::uuid_blob::now_ms() - tod_store::decisions::REASK_WINDOW_MS;
    let entered = tod_store::outline::repos::NodeRepo::new(conn)
        .get_lifecycle_entered_for_nodes(&[node_id])?
        .get(&node_id)
        .map(|(_, entered)| *entered);
    Ok(entered.map_or(window, |entered| entered.min(window)))
}

/// Whether `message` already tells the agent this answer: it is the message
/// [`crate::lifecycle::answer::record_decision_answer`] worked out ("Decision
/// answered: <question>"), or the text recorded for a plan step handed back
/// ([`crate::lifecycle::answer::record_plan_step_handoff_answer`] records the
/// message itself as the answer). Both are recorded before they are sent, so
/// this is the one place that stops the answer from going out twice (in the
/// message and again as "already answered").
fn message_carries(message: &str, question: &str, answer_text: Option<&str>) -> bool {
    let message = message.trim();
    if message.is_empty() {
        return false;
    }
    if answer_text.is_some_and(|t| !t.trim().is_empty() && t.trim() == message) {
        return true;
    }
    message.contains(&format!("Decision answered: {question}"))
}

/// The answers [`render_recent_answers`] would show that were given after
/// `conversation_id` last sent its agent anything (a user turn or a
/// continuation), and within the same window: what a running session has not
/// been told. A session that was told (the answer delivered as a user turn,
/// or carried by an earlier turn) has a later turn than the answer, so an
/// answer reaches it once.
pub fn render_unsent_answers(conn: &Connection, node_id: Uuid, conversation_id: Uuid, sending: &str) -> Result<String> {
    use tod_store::conversation::{ConversationRepo, TurnRole};
    let window = window_start(conn, node_id)?;
    let last_sent = ConversationRepo::new(conn)
        .turns(conversation_id)?
        .iter()
        .rev()
        .find(|t| matches!(t.role, TurnRole::User | TurnRole::Continuation))
        .map_or(0, |t| t.created_at);
    render_answers_since(conn, node_id, window.max(last_sent), sending)
}

#[cfg(test)]
pub(crate) fn render_answers_for_test(conn: &Connection, node_id: Uuid, since: i64) -> Result<String> {
    render_answers_since(conn, node_id, since, "")
}

/// The user's answers on the node given strictly after `since` (ms).
fn render_answers_since(conn: &Connection, node_id: Uuid, since: i64, sending: &str) -> Result<String> {
    use tod_store::decisions::{DECISION_ANSWERED, DecisionRepo};
    let repo = DecisionRepo::new(conn);
    let mut out = String::new();
    for decision in repo.list_for_node(node_id)? {
        if decision.status != DECISION_ANSWERED
            || decision.protocol.as_deref() == Some(crate::permission::PROTOCOL)
        {
            continue;
        }
        let Some(found) = repo.get_with_answers(decision.id)? else { continue };
        let Some(answer) = found
            .answers
            .iter()
            .rev()
            .find(|a| a.answered_at > since && a.actor != tod_store::decisions::SETTLED_BY)
        else {
            continue;
        };
        if message_carries(sending, &decision.question, answer.text.as_deref()) {
            continue;
        }
        // A correction (a later answer in words only) keeps the option first picked.
        let option = answer.option.or_else(|| found.answers.iter().rev().find_map(|a| a.option));
        let picked = option
            .and_then(|o| decision.options.get(usize::try_from(o).ok()?.checked_sub(1)?))
            .map(|label| format!("\"{label}\""));
        let given = match (picked, answer.text.as_deref()) {
            (Some(label), Some(text)) => format!("{label} ({text})"),
            (Some(label), None) => label,
            (None, Some(text)) => format!("\"{text}\""),
            (None, None) => continue,
        };
        if out.is_empty() {
            out.push_str(
                "The user has already answered these on this node. Act on the answers; do not ask them again.\n",
            );
        }
        let _ = writeln!(out, "\n- Question: {}\n  Answer: {given}", decision.question.lines().next().unwrap_or(""));
        if answer.decided_by == tod_store::decisions::DECIDED_BY_TRIAGE {
            let _ = writeln!(
                out,
                "  Decided by triage, which read your request before the user did (the user may still change it): {}",
                one_line(answer.rationale.as_deref().unwrap_or("no rationale recorded"))
            );
        }
        if !decision.blocks.is_empty() {
            let steps: Vec<String> = decision.blocks.iter().map(|id| short_id(*id)).collect();
            let _ = writeln!(out, "  It held up plan steps [{}], which are open again.", steps.join(", "));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::outline::KIND_REQUIREMENT;

    #[test]
    fn accepted_linear_source_is_available_to_agents_without_copying_task_details() {
        use tod_store::fleet::FleetMutation;
        use tod_store::linear::{CollectionIssue, CollectionIssueState};
        use tod_store::outline::EXTRA_CONTENT_DETAILS;

        let fx = crate::interview::test_support::fixture();
        let source = CollectionIssue {
            id: Uuid::new_v4().to_string(),
            identifier: "ENG-123".into(),
            title: "Correct the startup command".into(),
            description: Some("The current command starts a different service.".into()),
            url: "https://linear.app/example/issue/ENG-123".into(),
            updated_at: "2026-11-24T18:22:00Z".into(),
            state: CollectionIssueState { name: "Backlog".into() },
        };
        fx.fleet.enqueue(FleetMutation::CacheAssignedLinearIssues {
            checked_at: 1,
            issues: vec![source.clone()],
        }).unwrap();
        let task = crate::linear_collection::accept(&fx.fleet, &source.id).unwrap();
        assert_eq!(fx.fleet.get_extra_content(task, EXTRA_CONTENT_DETAILS).unwrap(), None);
        let rendered = fx.fleet.read(|conn| task_details(conn, task)).unwrap().unwrap();
        assert!(rendered.contains("Linked Linear issue ENG-123"));
        assert!(rendered.contains(&source.url));
        assert!(rendered.contains(source.description.as_deref().unwrap()));
    }

    /// What the user answered a moment ago reaches the agent's next turn, so
    /// it acts on it instead of asking again; what nobody answered does not.
    #[test]
    fn a_recent_answer_is_in_the_next_turn_and_a_pending_question_is_not() {
        use tod_store::decisions::{DecisionRepo, NewDecision};
        use tod_store::interview::InterviewCommand;
        let fx = crate::interview::test_support::fixture();
        fx.fleet
            .interview(
                "user",
                InterviewCommand::AskDecision {
                    node_id: fx.node,
                    conversation_id: None,
                    protocol: None,
                    decision: NewDecision {
                        question: "Leave PG 18 verification to CI?".into(),
                        options: vec!["Carry on without it".into(), "Wait".into()],
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        let pending = fx
            .fleet
            .read(|conn| Ok(DecisionRepo::new(conn).list_pending_for_node(fx.node)?))
            .unwrap()
            .remove(0);
        let render = || fx.fleet.read(|conn| render_recent_answers(conn, fx.node, "")).unwrap();
        assert_eq!(render(), "");
        fx.fleet
            .interview(
                "user",
                InterviewCommand::AnswerDecision { decision_id: pending.id, option: Some(1), text: None },
            )
            .unwrap();
        let text = render();
        assert!(text.contains("Leave PG 18 verification to CI?"), "{text}");
        assert!(text.contains("\"Carry on without it\""), "{text}");
        assert!(text.contains("do not ask them again"), "{text}");
    }

    /// An answer given earlier in the node's current stay still reaches a
    /// session that starts long after it, a credential request's included; one
    /// from before the stay and older than the window does not.
    #[test]
    fn an_answer_from_this_stay_outlives_the_recent_window() {
        use tod_store::decisions::{DecisionRepo, NewDecision};
        use tod_store::interview::InterviewCommand;
        let fx = crate::interview::test_support::fixture();
        let ask = |question: String, protocol: Option<String>, options: Vec<String>| {
            fx.fleet
                .interview(
                    "user",
                    InterviewCommand::AskDecision {
                        node_id: fx.node,
                        conversation_id: None,
                        protocol,
                        decision: NewDecision { question, options, ..Default::default() },
                    },
                )
                .unwrap();
            fx.fleet
                .read(|conn| Ok(DecisionRepo::new(conn).list_pending_for_node(fx.node)?))
                .unwrap()
                .remove(0)
        };
        let credential = ask(
            crate::environment_request::question("digikey_client_id", "to replay"),
            Some(crate::environment_request::PROTOCOL.into()),
            crate::environment_request::options(),
        );
        fx.fleet
            .interview(
                "user",
                InterviewCommand::AnswerDecision {
                    decision_id: credential.id,
                    option: None,
                    text: Some("none needed, use the skill".into()),
                },
            )
            .unwrap();
        let day = 24 * 60 * 60 * 1000i64;
        let now = tod_store::outline::uuid_blob::now_ms();
        let conn = rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        conn.execute("UPDATE decision_answers SET answered_at = answered_at - ?1", [3 * day]).unwrap();
        // The node entered `verifying` four days ago, before the answer.
        conn.execute(
            "INSERT OR REPLACE INTO node_lifecycle (node_id, state, updated_at) VALUES (?1, 'verifying', ?2)",
            rusqlite::params![tod_store::outline::uuid_blob::uuid_to_blob(fx.node), now - 4 * day],
        )
        .unwrap();
        let text = fx.fleet.read(|conn| render_recent_answers(conn, fx.node, "")).unwrap();
        assert!(text.contains("none needed, use the skill"), "{text}");
        assert!(text.contains("digikey_client_id"), "{text}");

        // The node moved on after the answer: it is out of the stay and the window.
        conn.execute("UPDATE node_lifecycle SET updated_at = ?1", [now]).unwrap();
        let text = fx.fleet.read(|conn| render_recent_answers(conn, fx.node, "")).unwrap();
        assert_eq!(text, "");
    }

    /// A question tod settled itself (withdrawn) was not answered by the user: it never reaches the agent as an answer.
    #[test]
    fn a_settled_without_the_user_question_is_not_shown_as_answered() {
        use tod_store::decisions::{DecisionRepo, NewDecision};
        use tod_store::interview::InterviewCommand;
        let fx = crate::interview::test_support::fixture();
        fx.fleet
            .interview(
                "user",
                InterviewCommand::AskDecision {
                    node_id: fx.node,
                    conversation_id: None,
                    protocol: None,
                    decision: NewDecision {
                        question: "Settled by the app?".into(),
                        options: vec!["a".into()],
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        let pending = fx
            .fleet
            .read(|conn| Ok(DecisionRepo::new(conn).list_pending_for_node(fx.node)?))
            .unwrap()
            .remove(0);
        fx.fleet
            .interview(
                "user",
                InterviewCommand::WithdrawDecision { decision_id: pending.id },
            )
            .unwrap();
        let text = fx.fleet.read(|conn| render_recent_answers(conn, fx.node, "")).unwrap();
        assert_eq!(text, "");
    }

    fn obligation(n: u128, kind: &str, section: Option<&str>) -> NodeObligation {
        NodeObligation {
            id: Uuid::from_u128(n),
            node_id: Uuid::nil(),
            kind: kind.into(),
            ordinal: n as i32,
            section: section.map(Into::into),
            body: format!("body {n}"),
            phase: "requirements".into(),
            acts_in: "active".into(),
            visual_design_path: None,
            code_only: None,
            authority: "agent".into(),
        }
    }

    /// A Spec ancestor's summary reaches its descendants whether or not the
    /// ancestor has obligations; its details never do.
    /// The retrospective has to see what failed along the way, even once
    /// every step ends `verified` — and nothing when nothing did.
    #[test]
    fn work_history_keeps_failures_the_final_state_no_longer_shows() {
        use tod_store::outline::OutlineMutation;
        let fx = crate::interview::test_support::fixture();
        let history = fx
            .fleet
            .read(|conn| render_work_history(conn, fx.node))
            .unwrap();
        assert_eq!(history, "", "a node nothing happened to has no history");

        let step = Uuid::new_v4();
        fx.fleet
            .enqueue_outline(OutlineMutation::CreatePlanStep {
                step_id: Some(step),
                node_id: fx.node,
                after_id: None,
                before: false,
                body: "Sync tickets".into(),
            })
            .unwrap();
        for (status, note) in [
            ("failed", Some("Sync returns no tickets.")),
            ("implemented", None),
            ("verified", None),
        ] {
            fx.fleet
                .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                    step_id: step,
                    status: status.into(),
                    note: note.map(str::to_string),
                    reason: None,
                })
                .unwrap();
        }
        fx.fleet.writer().flush().unwrap();
        let history = fx
            .fleet
            .read(|conn| render_work_history(conn, fx.node))
            .unwrap();
        assert!(history.contains("## Work history"), "{history}");
        assert!(history.contains("failed: Sync returns no tickets."), "{history}");
    }

    /// Each pass's history starts after the previous pass's stored `learn`
    /// output, and opens with the verdict that sent the node back.
    #[test]
    fn work_history_covers_only_the_current_pass() {
        use tod_store::learn::LearnRepo;
        use tod_store::outline::uuid_blob::{now_ms, uuid_to_blob};
        use tod_store::verification::VerdictRepo;
        let dir = tod_test_util::scratch_dir(format!("tod-pass-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = tod_store::fleet::schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        let nodes = NodeRepo::new(&conn);
        nodes.create_with_id(node, "n", "N").unwrap();
        let ob = NodeObligation {
            node_id: node,
            ..obligation(7, KIND_REQUIREMENT, None)
        };
        tod_store::outline::repos::ObligationRepo::new(&conn).insert(&ob).unwrap();
        let tick = || std::thread::sleep(std::time::Duration::from_millis(3));

        // Pass one: a failure, then learn → done.
        VerdictRepo::new(&conn)
            .record(node, ob.id, None, "failed", "Escape did nothing", &tod_store::verification::VerdictHow::default())
            .unwrap();
        nodes.set_lifecycle(node, "learn").unwrap();
        LearnRepo::new(&conn).record_draft(node, "Missed Escape.").unwrap();
        tick();
        nodes.set_lifecycle(node, "done").unwrap();
        tick();
        let history = render_work_history(&conn, node).unwrap();
        assert_eq!(history, "", "pass one is summed up by its output: {history}");

        // An incoming change sends it back; pass two fails differently.
        conn.execute(
            "INSERT INTO incoming_verdicts (node_id, affects, note, action_ids, created_at)
             VALUES (?1, 'plan', 'the confirm dialog had no Escape handling', '[]', ?2)",
            rusqlite::params![uuid_to_blob(node), now_ms()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO incoming_verdicts (node_id, affects, note, action_ids, created_at)
             VALUES (?1, 'none', 'unrelated', '[]', ?2)",
            rusqlite::params![uuid_to_blob(node), now_ms()],
        )
        .unwrap();
        nodes.set_lifecycle(node, "planning").unwrap();
        VerdictRepo::new(&conn)
            .record(node, ob.id, None, "failed", "Enter closed it too", &tod_store::verification::VerdictHow::default())
            .unwrap();
        let history = render_work_history(&conn, node).unwrap();
        assert!(
            history.contains(
                "This pass began because incoming changes affected its plan. Note: the confirm dialog had no Escape handling"
            ),
            "{history}"
        );
        assert!(!history.contains("unrelated"), "a `none` verdict changed nothing: {history}");
        assert!(history.contains("Enter closed it too"), "{history}");
        assert!(!history.contains("Escape did nothing"), "pass one's: {history}");

        // Through learn again: pass two's output closes it, and the opener
        // belongs to the pass it opened.
        nodes.set_lifecycle(node, "learn").unwrap();
        tick();
        nodes.set_lifecycle(node, "done").unwrap();
        let outputs = LearnRepo::new(&conn).outputs(node).unwrap();
        assert_eq!(outputs.iter().map(|o| o.pass).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(render_work_history(&conn, node).unwrap(), "");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_node_receives_its_tags_scope_and_obligations_and_nothing_from_its_parent() {
        use tod_store::interview::InterviewCommand;
        use tod_store::outline::{Capability, CreatePosition, KIND_CONSTRAINT, OutlineMutation};
        use tod_store::relationships::Op;
        let fx = crate::interview::test_support::fixture();
        let child = Uuid::new_v4();
        fx.outline(OutlineMutation::CreateNode {
            node_id: Some(child),
            list_id: fx.fleet.list_outline_lists().unwrap()[0].id,
            parent_id: Some(fx.node),
            anchor_id: None,
            position: CreatePosition::Child,
            title: "Child".into(),
        });
        fx.outline(OutlineMutation::EnableCapabilities { node_id: fx.node, capabilities: vec![Capability::Spec] });
        fx.outline(OutlineMutation::SetExtraContent {
            node_id: fx.node,
            content_type: "summary".into(),
            body: "Covers the parent.".into(),
        });
        fx.outline(OutlineMutation::CreateObligation {
            obligation_id: None,
            node_id: fx.node,
            kind: KIND_CONSTRAINT.into(),
            after_id: None,
            before: false,
            section: None,
            body: "Amounts are integer cents".into(),
            phase: "requirements".into(),
        });
        let context = || {
            fx.fleet
                .read(|conn| render_tag_context(conn, &NodeRepo::new(conn), child, None))
                .unwrap()
        };
        assert_eq!(context(), "", "being under a node brings nothing");

        fx.user(InterviewCommand::Relationships(Op::PutTagEffect {
                    tag: "Keyboard".into(),
                    obligation_id: "CON-KEYBOARD-01".into(),
                    obligation_text: "Operate every component by keyboard".into(),
                    applies_to_kinds: vec![],
                    kind: None,
                    phase: None,
                    at: 0,
                }));
        fx.user(InterviewCommand::Relationships(Op::DescribeTag {
                    tag: "Keyboard".into(),
                    description: "Everything works from the keyboard.".into(),
                    at: 0,
                }));
        fx.outline(OutlineMutation::EnableCapabilities { node_id: child, capabilities: vec![Capability::Tags] });
        fx.fleet.writer().flush().unwrap();
        fx.outline(OutlineMutation::SetNodeTags { node_id: child, tags: vec!["Keyboard".into()] });
        let text = context();
        assert!(text.contains("### Tag \"Keyboard\""), "{text}");
        assert!(text.contains("Everything works from the keyboard."), "{text}");
        assert!(text.contains("Operate every component by keyboard (from tag \"Keyboard\")"), "{text}");
        assert!(text.contains("belongs on that tag"), "{text}");
        assert!(!text.contains("Covers the parent."), "{text}");
    }

}
