//! The brief Resolve blockers shows for a decision (`doc/redesign/supervision.md`,
//! REQ-BLOCKERS-01), built from what is stored, with no model: the question
//! (triage's brief when it escalated), each option with what it changes and
//! the one recommended, what was found (the evidence the asker cited), and the
//! requirements of the task. Diagrams are not part of it yet.

use tod_store::outline::{DisplayTitle as _, repos::NodeRepo};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use tod_store::decisions::Decision;
use tod_store::outline::uuid_to_blob;

/// One option as the user reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionBrief {
    pub label: String,
    /// What picking it changes, when it changes more than the answer.
    pub effect: Option<String>,
    pub recommended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecisionBrief {
    pub question: String,
    pub options: Vec<OptionBrief>,
    /// Who asked: the protocol, in words.
    pub asked_by: Option<String>,
    /// Triage read it before it came to the user.
    pub triaged: bool,
    /// What the asker cited, each in a line.
    pub found: Vec<String>,
    /// The task's requirements and constraints.
    pub requirements: Vec<String>,
    /// What is behind the question, when triage drew it.
    pub diagram: Option<tod_store::brief_diagram::Diagram>,
}

fn one(conn: &Connection, sql: &str, id: uuid::Uuid) -> Result<Option<String>> {
    Ok(conn.query_row(sql, params![uuid_to_blob(id)], |row| row.get::<_, String>(0)).optional()?)
}

/// A cited piece of evidence, in a line.
fn evidence(conn: &Connection, kind: &str, id: uuid::Uuid) -> Result<String> {
    let found = match kind {
        "obligation" => one(conn, "SELECT body FROM node_obligations WHERE id = ?1", id)?.map(|t| format!("Requirement: {t}")),
        "plan_step" => one(conn, "SELECT body FROM node_plan_steps WHERE id = ?1", id)?.map(|t| format!("Plan step: {t}")),
        "finding" => one(conn, "SELECT summary FROM review_findings WHERE id = ?1", id)?.map(|t| format!("Review finding: {t}")),
        "node" => NodeRepo::new(conn).get(id)?.map(|n| format!("Task: {}", n.display_title())),
        _ => None,
    };
    let short: String = id.to_string().chars().take(8).collect();
    Ok(found.unwrap_or_else(|| format!("{} {short}", kind.replace('_', " "))))
}

/// The brief for `decision`.
pub fn decision(conn: &Connection, decision: &Decision) -> Result<DecisionBrief> {
    let recommended = conn
        .query_row(
            "SELECT triage_recommended FROM decisions WHERE id = ?1",
            params![uuid_to_blob(decision.id)],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?
        .flatten();
    let options = decision
        .options
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let number = index as i64 + 1;
            let mut effects = Vec::new();
            for change in decision.moves.iter().filter(|m| m.option == number) {
                effects.push(format!("Sends the task back to {}", change.to.replace('_', " ")));
            }
            for edit in decision.edits.iter().filter(|e| e.option == number) {
                effects.push(format!("Changes a requirement to: {}", edit.body));
            }
            OptionBrief {
                label: label.clone(),
                effect: (!effects.is_empty()).then(|| effects.join("; ")),
                recommended: recommended == Some(number),
            }
        })
        .collect();
    let mut found = Vec::new();
    for cited in &decision.evidence {
        found.push(evidence(conn, &cited.kind, cited.id)?);
    }
    let mut requirements = Vec::new();
    let mut stmt =
        conn.prepare("SELECT kind, body FROM node_obligations WHERE node_id = ?1 ORDER BY kind DESC, ordinal")?;
    for row in stmt.query_map(params![uuid_to_blob(decision.node_id)], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (kind, body) = row?;
        requirements.push(if kind == "constraint" { format!("Constraint: {body}") } else { body });
    }
    let question = match crate::request_brief::of(decision) {
        Some(brief) => brief.markdown(),
        None => decision.question.clone(),
    };
    Ok(DecisionBrief {
        question,
        options,
        asked_by: decision.protocol.as_ref().map(|p| p.replace('_', " ")),
        triaged: decision.asked.is_some(),
        found,
        requirements,
        diagram: tod_store::brief_diagram::get(conn, decision.id)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interview::test_support::fixture;
    use tod_store::decisions::{DecisionRepo, NewDecision, OptionMove};
    use tod_store::interview::InterviewCommand;

    #[test]
    fn options_say_what_they_change_and_requirements_are_listed() {
        let fx = fixture();
        crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "planning").unwrap();
        fx.fleet
            .interview(
                tod_store::interview::ACTOR_AGENT,
                InterviewCommand::AskDecision {
                    node_id: fx.node,
                    conversation_id: None,
                    protocol: Some("phase".into()),
                    decision: NewDecision {
                        question: "Which way?".into(),
                        options: vec!["Keep it".into(), "Redesign".into()],
                        moves: vec![OptionMove { option: 2, to: "design".into(), asked_in: None }],
                        reason: "intent".into(),
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        let brief = fx
            .fleet
            .read(|conn| {
                let found = DecisionRepo::new(conn).list_for_node(fx.node)?.into_iter().next().unwrap();
                decision(conn, &found)
            })
            .unwrap();
        assert_eq!(brief.options[0].effect, None);
        assert_eq!(brief.options[1].effect.as_deref(), Some("Sends the task back to design"));
        assert_eq!(brief.asked_by.as_deref(), Some("phase"));
    }

    #[test]
    fn a_correction_follows_the_answer_and_the_agent_reads_both() {
        let fx = fixture();
        crate::lifecycle::set_lifecycle(&fx.fleet, fx.node, "planning").unwrap();
        fx.fleet
            .interview(
                tod_store::interview::ACTOR_AGENT,
                InterviewCommand::AskDecision {
                    node_id: fx.node,
                    conversation_id: None,
                    protocol: Some("phase".into()),
                    decision: NewDecision {
                        question: "Which store?".into(),
                        options: vec!["SQLite".into(), "Files".into()],
                        reason: "intent".into(),
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        let id = fx.fleet.read(|conn| Ok(DecisionRepo::new(conn).list_for_node(fx.node)?[0].id)).unwrap();
        crate::lifecycle::answer::record_decision_answer(&fx.fleet, id, Some(2), None).unwrap();
        crate::lifecycle::answer::record_decision_answer(
            &fx.fleet,
            id,
            None,
            Some("Correction from the user: keep them in the data root".into()),
        )
        .unwrap();
        let rendered = fx
            .fleet
            .read(|conn| crate::node_context::render_answers_for_test(conn, fx.node, 0))
            .unwrap();
        assert!(rendered.contains("\"Files\""), "{rendered}");
        assert!(rendered.contains("keep them in the data root"), "{rendered}");
    }
}
