//! Latest measured opening per phase, platform and protocol.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use rusqlite::Connection;
use serde::Serialize;

use crate::context_versions::Part;

#[derive(Serialize)]
pub struct Opening {
    pub phase: String,
    pub platform: String,
    pub protocol: String,
    pub context_version: Option<String>,
    pub opened_at_ms: i64,
    pub opening_tokens: i64,
    pub grown_guidance_tokens: Option<i64>,
    pub parts: Option<Vec<Part>>,
    pub source: &'static str,
}

type Openings = BTreeMap<(String, String, String), Opening>;

fn normalized_phase(phase: &str) -> &str {
    match phase {
        "implement" | "implementation" => "active",
        "verify" | "verification" => "verifying",
        phase => phase,
    }
}

fn key(row: &Opening) -> (String, String, String) {
    (
        row.phase.clone(),
        row.platform.clone(),
        row.protocol.clone(),
    )
}

/// Prefer a dispatched manifest for each group. Roots from before stamping
/// can still report the size of their recorded opening as a whole.
pub fn report(conn: &Connection, phase: Option<&str>) -> Result<Vec<Opening>> {
    let phase = phase.map(normalized_phase);
    let has_manifest: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversation_turns') WHERE name = 'context_manifest')",
        [],
        |row| row.get(0),
    )?;
    let mut by_phase = BTreeMap::new();
    if has_manifest {
        stamped_openings(conn, phase, &mut by_phase)?;
    }
    archived_openings(conn, phase, &mut by_phase)?;
    Ok(by_phase.into_values().collect())
}

fn stamped_openings(conn: &Connection, phase: Option<&str>, out: &mut Openings) -> Result<()> {
    let mut stmt = conn.prepare(
        "WITH openings AS (
            SELECT CASE t.context_phase
                     WHEN 'implement' THEN 'active' WHEN 'implementation' THEN 'active'
                     WHEN 'verify' THEN 'verifying' WHEN 'verification' THEN 'verifying'
                     ELSE t.context_phase END AS phase,
                   v.platform, c.protocol, t.created_at, t.id
            FROM conversation_turns t
            JOIN conversations c ON c.id = t.conversation_id
            JOIN context_versions v ON v.hash = t.context_version
            WHERE t.context_manifest IS NOT NULL
         ), ranked AS (
            SELECT *, ROW_NUMBER() OVER (PARTITION BY phase, platform, protocol
                                         ORDER BY created_at DESC, id DESC) AS rank
            FROM openings WHERE (?1 IS NULL OR phase = ?1)
         )
         SELECT r.phase, r.platform, r.protocol, r.created_at, t.context_version,
                t.context_tokens, t.context_manifest
         FROM ranked r JOIN conversation_turns t ON t.id = r.id WHERE r.rank = 1",
    )?;
    let mut rows = stmt.query([phase])?;
    while let Some(row) = rows.next()? {
        let manifest: String = row.get(6)?;
        let parts: Vec<Part> =
            serde_json::from_str(&manifest).context("reading stored opening parts")?;
        let opening = Opening {
            phase: row.get(0)?,
            platform: row.get(1)?,
            protocol: row.get(2)?,
            opened_at_ms: row.get(3)?,
            context_version: Some(row.get(4)?),
            opening_tokens: row.get(5)?,
            grown_guidance_tokens: Some(
                parts
                    .iter()
                    .filter(|part| part.grown_guidance)
                    .map(|part| part.tokens)
                    .sum(),
            ),
            parts: Some(parts),
            source: "dispatched manifest",
        };
        out.insert(key(&opening), opening);
    }
    Ok(())
}

fn archived_openings(conn: &Connection, phase: Option<&str>, out: &mut Openings) -> Result<()> {
    let mut stmt = conn.prepare(
        "WITH sessions AS (
            SELECT c.id, c.protocol, COALESCE(NULLIF(c.platform, ''), 'unknown') AS platform,
                   c.created_at, COALESCE(NULLIF(c.from_state, ''), (
                       SELECT t.phase FROM node_timeline t
                       WHERE t.node_id = COALESCE(c.focus_node_id, c.focus_id)
                         AND t.kind = 'phase' AND t.at <= c.created_at
                       ORDER BY t.at DESC LIMIT 1
                   )) AS state, c.reviewer
            FROM conversations c
            WHERE c.agent_session_id IS NOT NULL
               OR EXISTS (SELECT 1 FROM conversation_turns t WHERE t.conversation_id = c.id AND t.role = 'agent')
         ), openings AS (
            SELECT s.id, s.protocol, s.platform, COALESCE(t.created_at, s.created_at) AS opened,
                   CASE
                     WHEN s.protocol = 'implementation' THEN 'active'
                     WHEN s.protocol = 'verification' THEN 'verifying'
                     WHEN s.protocol = 'review' AND s.reviewer = 'risk' THEN 'review_risk'
                     WHEN s.protocol = 'review' AND s.state IN ('pr_draft','pr_review') THEN s.state
                     WHEN s.protocol IN ('phase','evaluate','gate_check','on_entry') THEN COALESCE(s.state,s.protocol)
                     WHEN s.protocol = 'pr' AND s.state IN ('pr_draft','pr_review') THEN s.state
                     ELSE s.protocol END AS phase, t.id AS turn_id
            FROM sessions s
            LEFT JOIN conversation_openings o ON o.conversation_id = s.id
            LEFT JOIN conversation_turns t ON t.id = (
                SELECT u.id FROM conversation_turns u WHERE u.conversation_id = s.id AND u.role = 'user'
                ORDER BY u.seq LIMIT 1
            )
            WHERE NULLIF(t.sent_context, '') IS NOT NULL OR NULLIF(o.context, '') IS NOT NULL
         ), ranked AS (
            SELECT *, ROW_NUMBER() OVER (PARTITION BY phase, platform, protocol
                                         ORDER BY opened DESC, id DESC) AS rank
            FROM openings WHERE (?1 IS NULL OR phase = ?1)
         )
         SELECT r.phase, r.platform, r.protocol, r.opened,
                COALESCE(NULLIF(t.sent_context, ''), o.context),
                CASE WHEN NULLIF(t.sent_context, '') IS NOT NULL
                     THEN 'archived sent context' ELSE 'archived opening' END
         FROM ranked r
         LEFT JOIN conversation_turns t ON t.id = r.turn_id
         LEFT JOIN conversation_openings o ON o.conversation_id = r.id
         WHERE r.rank = 1",
    )?;
    let mut rows = stmt.query([phase])?;
    while let Some(row) = rows.next()? {
        let source = match row.get_ref(5)?.as_str()? {
            "archived sent context" => "archived sent context",
            _ => "archived opening",
        };
        let opening = Opening {
            phase: row.get(0)?,
            platform: row.get(1)?,
            protocol: row.get(2)?,
            opened_at_ms: row.get(3)?,
            context_version: None,
            opening_tokens: tod_agent::estimate_tokens(row.get_ref(4)?.as_str()?),
            grown_guidance_tokens: None,
            parts: None,
            source,
        };
        out.entry(key(&opening)).or_insert(opening);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_versions::{self, Stamp};
    use crate::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
    use tod_agent::{AgentLaunchOptions, AgentPlatform};

    #[test]
    fn reports_archived_totals_and_prefers_a_measured_breakdown() {
        let root = tod_test_util::scratch_dir("opening-context-stats");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let repo = ConversationRepo::new(&conn);
        let id = repo
            .create(
                Focus::Project,
                ProtocolKind::Implementation,
                Some("claude"),
                None,
                None,
            )
            .unwrap()
            .id;
        let turn = repo.append_turn(id, TurnRole::User, "do it").unwrap();
        repo.set_opening_context(id, "abcdefgh").unwrap();
        repo.append_turn(id, TurnRole::Agent, "done").unwrap();
        let archive = report(&conn, Some("implementation")).unwrap();
        assert_eq!(archive.len(), 1);
        assert_eq!(archive[0].opening_tokens, 2);
        assert_eq!(archive[0].source, "archived opening");
        assert!(archive[0].grown_guidance_tokens.is_none());

        let stamp = Stamp {
            phase: "implement".into(),
            launch: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
            overlay_commit: None,
            tokens: 6,
            parts: vec![Part {
                name: "test-skill".into(),
                kind: "skill".into(),
                hash: Some("skill-hash".into()),
                tokens: 4,
                grown_guidance: true,
            }],
        };
        let version = context_versions::record(&conn, id, turn.seq, &stamp).unwrap();
        let observed = report(&conn, Some("active")).unwrap();
        assert_eq!(observed.len(), 1);
        assert_eq!(
            observed[0].context_version.as_deref(),
            Some(version.as_str())
        );
        assert_eq!(observed[0].opening_tokens, 6);
        assert_eq!(observed[0].grown_guidance_tokens, Some(4));
        assert_eq!(observed[0].parts.as_deref(), Some(stamp.parts.as_slice()));
    }
}
