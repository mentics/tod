//! What an inspector shows about one item beyond its fields: its own
//! changes over time and its agent cost. History comes from what the store
//! already records: the journal (`journey_changes`: every change to the item's
//! rows), the node timeline (`tod_store::node_timeline`: phase changes and
//! gate checks) and its agent sessions. Nothing is invented: an item with no
//! recorded turns has no cost.

use tod_store::outline::DisplayTitle as _;
use std::collections::BTreeSet;

use anyhow::Result;
use rusqlite::{Connection, params};
use tod_store::{
    conversation_usage,
    node_timeline::TimelineRepo,
    outline::repos::obligations::ObligationRepo,
    outline::uuid_blob::uuid_to_blob,
};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Line {
    pub at_ms: i64,
    pub text: String,
    pub failed: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Detail {
    /// What the item's agent sessions cost at list prices (`$1.23`, `$1.23 + 3 unpriced`
    /// when some turns could not be priced, `3 unpriced turns` when none could); `None` when no session of it
    /// recorded a turn.
    pub cost: Option<String>,
    /// Per model, the turns with no known price and their tokens (`37 turns
    /// on gpt-6.2-sol (1.2M tokens) with no known price`); empty when every
    /// turn was priced.
    pub unpriced: Vec<String>,
    /// Newest first.
    pub activity: Vec<Line>,
    /// The node's own obligations, whatever state it is in: `(id, text)`, the
    /// id being the kind and place (`requirement-2`).
    pub obligations: Vec<(String, String)>,
    /// The transition a relationship holds the item at, and why
    /// (`tod_core::relationship_hold`); `None` when nothing holds it.
    pub held: Option<Held>,
    /// What the item's tags changed since it last checked them, and what the
    /// last check answered (`tod_store::tag_checks`); `None` for an item with
    /// neither.
    pub tag_check: Option<TagCheck>,
    /// The item's description; `None` when it has none.
    pub description: Option<String>,
}

/// A held transition in words, for the inspector.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Held {
    /// `Design to Planning`.
    pub transition: String,
    /// The rule of the relationship type that holds it.
    pub rule: String,
    /// One sentence per link that holds.
    pub reasons: Vec<String>,
}

/// A tagged task's standing with its tags' changes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TagCheck {
    /// What changed since the task last checked, one line each; empty when it
    /// is up to date.
    pub pending: Vec<String>,
    /// The latest check, whatever it answered.
    pub last: Option<TagChecked>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagChecked {
    pub at_ms: i64,
    /// The answer in a few words.
    pub headline: String,
    pub reason: String,
    /// The check failed or its send-back was stopped: it needs a look.
    pub failed: bool,
}

/// The most lines shown.
pub const LIMIT: usize = 12;

pub fn load(conn: &Connection, node: Uuid) -> Result<Detail> {
    let mut lines = Vec::new();
    for entry in TimelineRepo::new(conn).list(node)? {
        lines.push(Line { at_ms: entry.at, text: entry.title, failed: entry.failed });
    }
    // A phase change is in the timeline (`proposed → active`) and in the
    // journal (`Moved from proposed to active`): show it once, as the timeline
    // has it.
    let timeline: Vec<(String, i64)> = lines.iter().map(|l| (l.text.clone(), millis(l.at_ms))).collect();
    lines.extend(journal(conn, node)?.into_iter().filter(|line| {
        let Some((from, to)) = line.text.strip_prefix("Moved from ").and_then(|rest| rest.split_once(" to ")) else {
            return true;
        };
        let arrow = format!("{from} → {to}");
        !timeline.iter().any(|(text, at)| *text == arrow && (at - millis(line.at_ms)).abs() < 60_000)
    }));
    let mut stmt = conn.prepare(
        "SELECT session_name, created_at FROM conversations WHERE COALESCE(focus_node_id, focus_id) = ?1",
    )?;
    let sessions = stmt.query_map(params![uuid_to_blob(node)], |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, i64>(1)?))
    })?;
    for session in sessions {
        let (name, at_ms) = session?;
        let text = match name.filter(|name| !name.trim().is_empty()) {
            Some(name) => format!("Agent session started: {name}"),
            None => "Agent session started".to_string(),
        };
        lines.push(Line { at_ms, text, failed: false });
    }
    let mut lines = ordered(lines);
    lines.truncate(LIMIT);
    let spent = conversation_usage::node_cost(conn, node)?;
    let obligations = ObligationRepo::new(conn)
        .list_for_node(node)?
        .into_iter()
        .enumerate()
        .map(|(n, o)| (format!("{}-{}", o.kind, n + 1), o.body))
        .collect();
    let held = crate::relationship_hold::held_transition(conn, node)?.map(|held| {
        let name = |state: &str| tod_store::settings::lifecycle_display_name(state);
        Held {
            transition: format!("{} to {}", name(&held.from), name(&held.to)),
            rule: crate::relationship_hold::BLOCKS_RULE.to_string(),
            reasons: held.holds.iter().map(crate::relationship_hold::Hold::why).collect(),
        }
    });
    let pending = tod_store::tag_checks::pending(conn, node)?;
    let last = tod_store::tag_checks::latest(conn, node)?.map(|(at_ms, checked)| TagChecked {
        at_ms,
        headline: checked.headline(),
        failed: matches!(checked.answer.as_str(), tod_store::tag_checks::FAILED | tod_store::tag_checks::STOPPED),
        reason: checked.reason,
    });
    let tag_check = (!pending.is_empty() || last.is_some()).then_some(TagCheck { pending, last });
    let description = tod_store::outline::repos::NodeRepo::new(conn)
        .get_extra_content(node, tod_store::outline::EXTRA_CONTENT_DETAILS)?
        .filter(|body| !body.trim().is_empty());
    Ok(Detail { description, cost: spent.label(), unpriced: spent.unpriced_lines(), activity: lines, obligations, held, tag_check })
}

/// Milliseconds since the epoch, whichever unit a source recorded: seconds and
/// microseconds are brought to milliseconds, so sources sort against each other.
pub fn millis(at: i64) -> i64 {
    match at {
        0..100_000_000_000 => at * 1000,
        100_000_000_000_000.. => at / 1000,
        _ => at,
    }
}

/// `lines` from every source, in one unit, newest first (ties keep their
/// order), the same change recorded twice within a minute shown once, and the
/// words people read ("PR", not "Pr") humanized.
pub fn ordered(mut lines: Vec<Line>) -> Vec<Line> {
    for line in &mut lines {
        line.at_ms = millis(line.at_ms);
        line.text = humanize(&line.text);
    }
    lines.sort_by(|a, b| b.at_ms.cmp(&a.at_ms));
    let mut out: Vec<Line> = Vec::new();
    for line in lines {
        if out.iter().any(|kept| kept.text == line.text && (kept.at_ms - line.at_ms).abs() < 60_000) {
            continue;
        }
        out.push(line);
    }
    out
}

/// Acronyms in capitals and lifecycle state names as words: `Pr agent
/// finished` reads `PR agent finished`, `pr_draft` reads `PR draft`.
pub fn humanize(text: &str) -> String {
    const ACRONYMS: [&str; 6] = ["pr", "ci", "qa", "api", "url", "ui"];
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        let lower = word.to_lowercase();
        match lower.as_str() {
            "pr_draft" | "pr_review" => {
                out.push_str("PR ");
                out.push_str(&lower[3..]);
            }
            other if ACRONYMS.contains(&other) => out.push_str(&other.to_uppercase()),
            _ => out.push_str(word),
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(at_ms: i64, text: &str) -> Line {
        Line { at_ms, text: text.into(), failed: false }
    }

    #[test]
    fn every_source_sorts_together_newest_first() {
        let ordered = ordered(vec![
            line(1_700_000_100_000, "journal"),
            line(1_700_000_200, "seconds"),
            line(1_700_000_000_000_000, "micros"),
            line(1_700_000_300_000, "timeline"),
        ]);
        let texts: Vec<_> = ordered.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["timeline", "seconds", "journal", "micros"]);
    }

    #[test]
    fn labels_say_pr_not_pr() {
        assert_eq!(humanize("Pr agent finished"), "PR agent finished");
        assert_eq!(humanize("Moved from active to pr_draft"), "Moved from active to PR draft");
        assert_eq!(humanize("Sprint review"), "Sprint review");
    }
}

/// The item's own changes, from the journal.
fn journal(conn: &Connection, node: Uuid) -> Result<Vec<Line>> {
    let mut stmt = conn.prepare(
        "SELECT tbl, row_id, op, old_state, new_state, at FROM journey_changes
         WHERE node_id = ?1 AND tbl IN
           ('nodes','node_lifecycle','node_tags','node_obligations','node_fields','outline_entries','item_links','node_plan_steps')
         ORDER BY id DESC LIMIT 300",
    )?;
    let rows = stmt.query_map(params![uuid_to_blob(node)], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for row in rows {
        let (table, row_id, op, old, new, at) = row?;
        let Ok(at_ms) = at.parse::<i64>() else { continue };
        let text = match (table.as_str(), op.as_str()) {
            ("nodes", "insert") => "Created".to_string(),
            ("nodes", "update") => "Edited".to_string(),
            ("node_lifecycle", "update") => match (old, new) {
                (Some(old), Some(new)) if old != new => format!("Moved from {old} to {new}"),
                _ => continue,
            },
            ("node_lifecycle", "insert") => match new {
                Some(new) => format!("Entered the lifecycle at {new}"),
                None => continue,
            },
            ("node_tags", "update" | "insert") => "Tags changed".to_string(),
            ("node_fields", "update" | "insert") => "Fields changed".to_string(),
            ("outline_entries", "update") => "Moved in the outline".to_string(),
            ("node_obligations", "insert") => "Obligation added".to_string(),
            ("node_obligations", "update") => "Obligation changed".to_string(),
            ("node_obligations", "delete") => "Obligation removed".to_string(),
            ("node_plan_steps", "insert" | "update" | "delete") => "Plan changed".to_string(),
            ("item_links", "insert") => link_text(conn, node, &row_id, true)?,
            ("item_links", "delete") => "Link removed".to_string(),
            _ => continue,
        };
        // A burst of the same change (a plan edited step by step) is one line.
        if !seen.insert((text.clone(), at_ms / 60_000)) {
            continue;
        }
        out.push(Line { at_ms, text, failed: false });
    }
    Ok(out)
}

/// `Linked: Exercised by Query bar`, read from the link while it exists.
fn link_text(conn: &Connection, node: Uuid, row_id: &str, _added: bool) -> Result<String> {
    let found: Option<(String, String, Vec<u8>, Vec<u8>)> = conn
        .query_row(
            "SELECT t.name, t.reverse_name, l.from_node, l.to_node FROM item_links l
             JOIN relationship_types t ON t.id = l.type_id WHERE hex(l.id) = ?1",
            params![row_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })?;
    let Some((name, reverse, from, to)) = found else { return Ok("Linked".to_string()) };
    let mine = uuid_to_blob(node);
    let (label, other) = if from == mine { (name, to) } else { (reverse, from) };
    let other = tod_store::outline::repos::NodeRepo::new(conn).get(tod_store::outline::uuid_blob::blob_to_uuid(&other)?)?;
    Ok(match other {
        Some(other) => format!("Linked: {label} {}", other.display_title()),
        None => format!("Linked: {label}"),
    })
}
