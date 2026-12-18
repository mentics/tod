//! The diagram of a request's brief (`doc/redesign/supervision.md`,
//! REQ-BLOCKERS-01): what is behind the question, as parts with real values
//! and links between them, the failing part marked. Triage writes it when it
//! escalates a request (`tod-cli triage escalate --diagram`); Resolve blockers
//! draws it. Kept on the request (`decisions.brief_diagram`, schema v159), so it
//! syncs with it and goes stale with it: once answered, no one draws it.

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::uuid_blob::uuid_to_blob;

/// The states a part may be in.
pub const STATES: [&str; 5] = ["ok", "failing", "changed", "affected", "unchanged"];
/// Most parts a diagram may have: more is not a diagram anyone reads in a minute.
pub const MAX_PARTS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub id: String,
    pub label: String,
    /// A real value it holds, as "timeout = 30s".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub state: String,
    /// Why it matters to the question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// Where it is, as `path:line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagram {
    pub parts: Vec<Part>,
    #[serde(default)]
    pub links: Vec<Link>,
}

impl Diagram {
    /// Read and check a diagram written as JSON.
    pub fn parse(json: &str) -> Result<Self> {
        let diagram: Diagram = serde_json::from_str(json).map_err(|e| {
            anyhow::anyhow!(
                "the diagram is not valid JSON of the form {{\"parts\": [{{\"id\", \"label\", \"state\", \"value\"?, \"why\"?, \"code\"?}}], \"links\": [{{\"from\", \"to\", \"label\"?}}]}}: {e}"
            )
        })?;
        diagram.check()?;
        Ok(diagram)
    }

    pub fn check(&self) -> Result<()> {
        if self.parts.len() < 2 {
            bail!("a diagram needs at least two parts");
        }
        if self.parts.len() > MAX_PARTS {
            bail!("a diagram has at most {MAX_PARTS} parts, not {}: keep the ones the question turns on", self.parts.len());
        }
        let mut seen = std::collections::BTreeSet::new();
        for part in &self.parts {
            if part.id.trim().is_empty() || part.label.trim().is_empty() {
                bail!("every part needs an id and a label");
            }
            if !seen.insert(part.id.as_str()) {
                bail!("part id `{}` is used twice", part.id);
            }
            if !STATES.contains(&part.state.as_str()) {
                bail!("part `{}` has state `{}`; use one of {}", part.id, part.state, STATES.join(", "));
            }
        }
        for link in &self.links {
            for end in [&link.from, &link.to] {
                if !seen.contains(end.as_str()) {
                    bail!("a link names part `{end}`, which the diagram does not have");
                }
            }
        }
        Ok(())
    }
}

/// Schema v159: the column. A no-op when it is there.
pub fn ensure_column(conn: &Connection) -> Result<()> {
    let has: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('decisions') WHERE name = 'brief_diagram'",
        [],
        |row| row.get(0),
    )?;
    if !has {
        conn.execute_batch("ALTER TABLE decisions ADD COLUMN brief_diagram TEXT;")?;
    }
    Ok(())
}

/// The request's diagram, if one was written.
pub fn get(conn: &Connection, decision: Uuid) -> Result<Option<Diagram>> {
    let has: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('decisions') WHERE name = 'brief_diagram'",
        [],
        |row| row.get(0),
    )?;
    if !has {
        return Ok(None);
    }
    let json: Option<String> = conn
        .query_row("SELECT brief_diagram FROM decisions WHERE id = ?1", params![uuid_to_blob(decision)], |row| row.get(0))
        .optional()?
        .flatten();
    json.map(|json| serde_json::from_str(&json).map_err(|e| anyhow::anyhow!("decision {decision}'s diagram cannot be read: {e}")))
        .transpose()
}

/// Write the diagram, checked. The caller checks who may.
pub fn set(conn: &Connection, decision: Uuid, diagram: &Diagram) -> Result<()> {
    diagram.check()?;
    let changed = conn.execute(
        "UPDATE decisions SET brief_diagram = ?2 WHERE id = ?1",
        params![uuid_to_blob(decision), serde_json::to_string(diagram)?],
    )?;
    if changed == 0 {
        bail!("decision {decision} not found");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_diagram_is_checked() {
        assert!(Diagram::parse("{}").is_err());
        let two = r#"{"parts":[{"id":"a","label":"Retry","state":"failing","value":"3 tries"},{"id":"b","label":"API","state":"ok"}],"links":[{"from":"a","to":"b","label":"calls"}]}"#;
        let diagram = Diagram::parse(two).unwrap();
        assert_eq!(diagram.parts[0].value.as_deref(), Some("3 tries"));
        assert!(Diagram::parse(&two.replace("\"to\":\"b\"", "\"to\":\"c\"")).is_err(), "a link to a missing part");
        assert!(Diagram::parse(&two.replace("failing", "broken")).is_err(), "an unknown state");
    }
}
