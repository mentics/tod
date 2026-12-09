//! Lifecycle measures from stored outcomes and the context stamped at dispatch.

pub mod burn;

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::Serialize;
use tod_agent::TokenCounts;
use uuid::Uuid;

use crate::outline::uuid_blob::blob_to_uuid_sql;
use crate::review::{self, ReviewFinding, ReviewRepo};

#[derive(Debug, Default, Clone, Copy)]
pub struct Filter<'a> {
    pub node_slug: Option<&'a str>,
    /// Inclusive start and exclusive end of the observation window.
    pub since_ms: Option<i64>,
    pub before_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Dimensions {
    pub phase: String,
    pub platform: Option<String>,
    pub context_version: Option<String>,
}

impl Dimensions {
    fn new(phase: String, platform: Option<String>, context_version: Option<String>) -> Self {
        let normalized = match phase.as_str() {
            "implementation" | "implement" => "active".into(),
            "verification" | "verify" => "verifying".into(),
            _ => phase,
        };
        Self {
            phase: normalized,
            platform,
            context_version,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct Totals {
    pub first_passes: u64,
    pub first_pass_clean: u64,
    pub later_round_findings: u64,
    pub rejected_findings: u64,
    pub send_backs: BTreeMap<String, u64>,
    /// Recorded assistant turns, whether or not the provider supplied usage.
    pub turns: u64,
    pub usage_turns: u64,
    pub tokens: TokenCounts,
}

impl Totals {
    pub fn clean_rate(&self) -> Option<f64> {
        (self.first_passes > 0).then(|| self.first_pass_clean as f64 / self.first_passes as f64)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub dimensions: Dimensions,
    #[serde(flatten)]
    pub totals: Totals,
    pub first_pass_clean_rate: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutsideMeasures {
    pub pull_requests: u64,
    pub findings: u64,
    pub missing_time: u64,
    pub findings_per_pr: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub rows: Vec<Row>,
    pub outside: Option<OutsideMeasures>,
    pub unavailable: Vec<&'static str>,
}

/// One lead review and its partners, within the stay that started it.
pub struct ReviewRound {
    pub node_slug: String,
    pub lead: Uuid,
    pub stay_at: Option<i64>,
    pub number: i64,
    pub dimensions: Dimensions,
    pub done: bool,
    pub findings: Vec<ReviewFinding>,
}

pub fn review_rounds(conn: &Connection, filter: Filter<'_>) -> Result<Vec<ReviewRound>> {
    // Find the stay before applying the report's lower date bound so a
    // round cannot become a first pass just because earlier rounds are hidden.
    let mut stmt = conn.prepare(
        "WITH leads AS (
            SELECT c.id, n.id AS node_id, n.slug, c.created_at, c.platform,
                   COALESCE(NULLIF(c.from_state, ''), 'review') AS phase,
                   (SELECT MAX(t.at) FROM node_timeline t
                    WHERE t.node_id = n.id AND t.kind = 'phase'
                      AND t.phase = COALESCE(NULLIF(c.from_state, ''), 'review')
                      AND t.at <= c.created_at) AS stay,
                   (SELECT t.context_version FROM conversation_turns t
                    WHERE t.conversation_id = c.id AND t.role = 'user'
                    ORDER BY t.seq LIMIT 1) AS version
            FROM conversations c JOIN nodes n ON n.id = COALESCE(c.focus_node_id, c.focus_id)
            WHERE c.protocol = 'review' AND c.skill_group = 0
              AND COALESCE(c.reviewer, '') != 'risk'
              AND (?1 IS NULL OR n.slug = ?1) AND (?3 IS NULL OR c.created_at < ?3)
         ), ranked AS (
            SELECT *, ROW_NUMBER() OVER (PARTITION BY node_id, phase, stay ORDER BY created_at, id) AS round
            FROM leads
         )
         SELECT r.id, r.node_id, r.slug, r.phase, r.stay, r.round, COALESCE(v.platform, r.platform), r.version
         FROM ranked r LEFT JOIN context_versions v ON v.hash = r.version
         WHERE (?2 IS NULL OR r.created_at >= ?2)
         ORDER BY r.slug, r.created_at, r.id",
    )?;
    let mut rows = stmt.query(params![filter.node_slug, filter.since_ms, filter.before_ms])?;
    let mut found = Vec::new();
    let mut previous = None;
    let mut by_conversation = BTreeMap::<Uuid, Vec<ReviewFinding>>::new();
    while let Some(row) = rows.next()? {
        let lead = blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?;
        let node = blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?;
        if previous != Some(node) {
            by_conversation.clear();
            previous = Some(node);
            for finding in ReviewRepo::new(conn).list_for_node(node)? {
                if let Some(id) = finding.conversation_id {
                    by_conversation.entry(id).or_default().push(finding);
                }
            }
        }
        let findings = review::round::conversations(conn, lead)?
            .into_iter()
            .filter_map(|id| by_conversation.remove(&id))
            .flatten()
            .collect();
        found.push(ReviewRound {
            node_slug: row.get(2)?,
            lead,
            dimensions: Dimensions::new(row.get(3)?, row.get(6)?, row.get(7)?),
            stay_at: row.get(4)?,
            number: row.get(5)?,
            done: review::round::done(conn, lead)?,
            findings,
        });
    }
    Ok(found)
}

pub struct SendBack {
    pub dimensions: Dimensions,
    pub target: String,
    pub names_obligations: bool,
}

pub fn send_backs(conn: &Connection, filter: Filter<'_>) -> Result<Vec<SendBack>> {
    let mut stmt = conn.prepare(
        "SELECT b.from_state, COALESCE(v.platform, c.platform), t.context_version, b.to_state, b.obligations
         FROM node_send_backs b
         JOIN nodes n ON n.id = b.node_id
         LEFT JOIN conversations c ON c.id = b.conversation_id
         LEFT JOIN conversation_turns t ON t.id = (
             SELECT u.id FROM conversation_turns u WHERE u.conversation_id = c.id
               AND u.seq <= b.turn_seq AND u.context_version IS NOT NULL
             ORDER BY u.seq DESC LIMIT 1
         )
         LEFT JOIN context_versions v ON v.hash = t.context_version
         WHERE b.outcome = 'moved'
           AND (?1 IS NULL OR n.slug = ?1)
           AND (?2 IS NULL OR b.created_at >= ?2) AND (?3 IS NULL OR b.created_at < ?3)",
    )?;
    let mut rows = stmt.query(params![filter.node_slug, filter.since_ms, filter.before_ms])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let obligations: String = row.get(4)?;
        let obligations: Vec<Uuid> =
            serde_json::from_str(&obligations).context("send-back obligation IDs")?;
        out.push(SendBack {
            dimensions: Dimensions::new(row.get(0)?, row.get(1)?, row.get(2)?),
            target: row.get(3)?,
            names_obligations: !obligations.is_empty(),
        });
    }
    Ok(out)
}

pub fn compute(conn: &Connection, filter: Filter<'_>) -> Result<Report> {
    if let (Some(start), Some(end)) = (filter.since_ms, filter.before_ms) {
        ensure!(
            start < end,
            "the start of the measures range must precede its end"
        );
    }
    let mut totals = BTreeMap::<Dimensions, Totals>::new();
    for round in review_rounds(conn, filter)? {
        let group = totals.entry(round.dimensions).or_default();
        if round.number == 1 && round.done {
            group.first_passes += 1;
            if !round.findings.iter().any(ReviewFinding::stands) {
                group.first_pass_clean += 1;
            }
        }
        for finding in round.findings {
            if finding.status == review::FINDING_REJECTED {
                group.rejected_findings += 1;
            } else if round.number > 1 && !finding.dismissed() {
                group.later_round_findings += 1;
            }
        }
    }
    for send_back in send_backs(conn, filter)? {
        *totals
            .entry(send_back.dimensions)
            .or_default()
            .send_backs
            .entry(send_back.target)
            .or_default() += 1;
    }
    add_turns(conn, filter, &mut totals)?;
    add_usage(conn, filter, &mut totals)?;
    let outside = outside_measures(conn, filter)?;
    let mut unavailable = vec![
        "Later-round findings are unsplit until attribution records their origins.",
        "Older review records without a phase-entry event form one stay per phase and node.",
    ];
    if outside.is_none() {
        unavailable.push("No outside-finding scans succeeded during this range.");
    }
    Ok(Report {
        rows: totals
            .into_iter()
            .map(|(dimensions, totals)| Row {
                dimensions,
                first_pass_clean_rate: totals.clean_rate(),
                totals,
            })
            .collect(),
        outside,
        unavailable,
    })
}

fn outside_measures(conn: &Connection, filter: Filter<'_>) -> Result<Option<OutsideMeasures>> {
    let (pull_requests, findings, missing_time): (u64, u64, u64) = conn.query_row(
        "WITH checked AS (
            SELECT DISTINCT c.pr
            FROM outside_finding_checks c JOIN nodes n ON n.id = c.node_id
            WHERE c.error IS NULL AND (?1 IS NULL OR n.slug = ?1)
              AND (?2 IS NULL OR c.checked_at >= ?2) AND (?3 IS NULL OR c.checked_at < ?3)
         ), observed AS (
            SELECT DISTINCT f.pr, f.github_id, f.created_at
            FROM outside_findings f JOIN nodes n ON n.id = f.node_id JOIN checked c ON c.pr = f.pr
            WHERE (?1 IS NULL OR n.slug = ?1)
         )
         SELECT (SELECT COUNT(*) FROM checked),
                (SELECT COUNT(*) FROM observed
                 WHERE created_at IS NOT NULL AND (?2 IS NULL OR created_at >= ?2)
                   AND (?3 IS NULL OR created_at < ?3)),
                (SELECT COUNT(*) FROM observed WHERE created_at IS NULL)",
        params![filter.node_slug, filter.since_ms, filter.before_ms],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok((pull_requests > 0).then(|| OutsideMeasures {
        pull_requests,
        findings,
        missing_time,
        findings_per_pr: findings as f64 / pull_requests as f64,
    }))
}

fn add_turns(
    conn: &Connection,
    filter: Filter<'_>,
    totals: &mut BTreeMap<Dimensions, Totals>,
) -> Result<()> {
    let sql = "
        SELECT COALESCE(o.context_phase, c.from_state, c.protocol), COALESCE(v.platform, c.platform),
               o.context_version, COUNT(*)
        FROM conversation_turns t JOIN conversations c ON c.id = t.conversation_id
        LEFT JOIN nodes n ON n.id = COALESCE(c.focus_node_id, c.focus_id)
        LEFT JOIN conversation_turns o ON o.id = (
            SELECT u.id FROM conversation_turns u WHERE u.conversation_id = c.id
              AND u.seq <= t.seq AND u.context_version IS NOT NULL
            ORDER BY u.seq DESC LIMIT 1
        )
        LEFT JOIN context_versions v ON v.hash = o.context_version
        WHERE t.role = 'agent' AND (?1 IS NULL OR n.slug = ?1)
          AND (?2 IS NULL OR t.created_at >= ?2) AND (?3 IS NULL OR t.created_at < ?3)
        GROUP BY 1, 2, 3";
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params![filter.node_slug, filter.since_ms, filter.before_ms])?;
    while let Some(row) = rows.next()? {
        let dimensions = Dimensions::new(row.get(0)?, row.get(1)?, row.get(2)?);
        totals.entry(dimensions).or_default().turns += row.get::<_, u64>(3)?;
    }
    Ok(())
}

fn add_usage(
    conn: &Connection,
    filter: Filter<'_>,
    totals: &mut BTreeMap<Dimensions, Totals>,
) -> Result<()> {
    let sql = "
        SELECT COALESCE(o.context_phase, u.phase, c.from_state, c.protocol), COALESCE(v.platform, c.platform),
               o.context_version, COUNT(*), SUM(u.requests), SUM(u.input), SUM(u.cache_read),
               SUM(u.cache_write), SUM(u.output)
        FROM conversation_usage u JOIN conversations c ON c.id = u.conversation_id
        LEFT JOIN nodes n ON n.id = COALESCE(c.focus_node_id, c.focus_id)
        LEFT JOIN conversation_turns o ON o.id = (
            SELECT t.id FROM conversation_turns t WHERE t.conversation_id = c.id
              AND t.created_at <= u.at_ms AND t.context_version IS NOT NULL
            ORDER BY t.seq DESC LIMIT 1
        )
        LEFT JOIN context_versions v ON v.hash = o.context_version
        WHERE (?1 IS NULL OR n.slug = ?1)
          AND (?2 IS NULL OR u.at_ms >= ?2) AND (?3 IS NULL OR u.at_ms < ?3)
        GROUP BY 1, 2, 3";
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params![filter.node_slug, filter.since_ms, filter.before_ms])?;
    while let Some(row) = rows.next()? {
        let dimensions = Dimensions::new(row.get(0)?, row.get(1)?, row.get(2)?);
        let measures = totals.entry(dimensions).or_default();
        measures.usage_turns += row.get::<_, u64>(3)?;
        measures.tokens.add(&TokenCounts {
            requests: row.get(4)?,
            input: row.get(5)?,
            cache_read: row.get(6)?,
            cache_write: row.get(7)?,
            output: row.get(8)?,
            ..TokenCounts::default()
        });
    }
    Ok(())
}

pub use crate::conversation_usage::conversation_totals as conversation_usage;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_versions::{self, Part, Stamp};
    use crate::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
    use crate::outline::repos::NodeRepo;
    use crate::outline::uuid_blob::uuid_to_blob;
    use tod_agent::{AgentLaunchOptions, AgentPlatform};

    #[test]
    fn measures_match_two_rounds_and_keep_platforms_and_context_versions_separate() {
        let root = tod_test_util::scratch_dir("lifecycle-measures");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        let node_blob = uuid_to_blob(node);
        NodeRepo::new(&conn)
            .create_with_id(node, "measures", "Measures")
            .unwrap();
        let repo = ConversationRepo::new(&conn);
        let review = |platform, at| {
            let conversation = repo
                .create(
                    Focus::Node(node),
                    ProtocolKind::Review,
                    Some(crate::platform_storage(platform)),
                    None,
                    None,
                )
                .unwrap();
            let id = conversation.id;
            let blob = uuid_to_blob(id);
            let seq = repo.append_turn(id, TurnRole::User, "Review.").unwrap().seq;
            repo.record_report(id, &review::done_report()).unwrap();
            repo.append_turn(id, TurnRole::Agent, "Done.").unwrap();
            conn.execute(
                "UPDATE conversations SET created_at = ?2 WHERE id = ?1",
                params![blob, at],
            )
            .unwrap();
            conn.execute(
                "UPDATE conversation_turns SET created_at = ?2 + seq WHERE conversation_id = ?1",
                params![blob, at],
            )
            .unwrap();
            let stamp = Stamp {
                phase: "review".into(),
                launch: AgentLaunchOptions::for_platform(platform),
                overlay_commit: None,
                tokens: 10,
                parts: vec![Part {
                    kind: "fragment".into(),
                    name: "review".into(),
                    hash: Some("fixed".into()),
                    tokens: 10,
                    grown_guidance: false,
                }],
            };
            let version = context_versions::record(&conn, id, seq, &stamp).unwrap();
            (id, version)
        };
        let (_, claude) = review(AgentPlatform::Claude, 20i64);
        let (second, codex) = review(AgentPlatform::OpenAi, 30i64);
        let second_blob = uuid_to_blob(second);
        for (seq, status) in [(1, "fixed"), (2, "rejected")] {
            conn.execute(
                "INSERT INTO review_findings (id, node_id, conversation_id, seq, summary, status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'finding', ?5, 32, 32)",
                params![uuid_to_blob(Uuid::new_v4()), node_blob, second_blob, seq, status],
            ).unwrap();
        }
        conn.execute(
            "INSERT INTO node_send_backs (id, node_id, conversation_id, protocol, turn_seq, from_state, to_state, reason, outcome, created_at)
             VALUES (?1, ?2, ?3, 'review', 2, 'review', 'design', 'Wrong approach', 'moved', 33)",
            params![uuid_to_blob(Uuid::new_v4()), node_blob, second_blob],
        ).unwrap();
        crate::conversation_usage::record(
            &conn,
            &crate::conversation_usage::TurnUsage {
                conversation_id: second,
                at_ms: 32,
                phase: Some("review".into()),
                model: None,
                counts: TokenCounts {
                    input: 4,
                    cache_read: 12,
                    output: 3,
                    ..Default::default()
                },
            },
        )
        .unwrap();

        let all = compute(&conn, Filter::default()).unwrap();
        let first = all
            .rows
            .iter()
            .find(|row| row.dimensions.context_version.as_deref() == Some(claude.as_str()))
            .unwrap();
        assert_eq!(first.first_pass_clean_rate, Some(1.0));
        assert_eq!(first.totals.first_passes, 1);
        assert_eq!(first.totals.usage_turns, 0);
        let recent = compute(
            &conn,
            Filter {
                since_ms: Some(25),
                before_ms: Some(40),
                node_slug: Some("measures"),
            },
        )
        .unwrap();
        let [row] = recent.rows.as_slice() else {
            panic!("{:?}", recent.rows)
        };
        assert_eq!(
            row.dimensions.context_version.as_deref(),
            Some(codex.as_str())
        );
        assert_eq!(row.first_pass_clean_rate, None);
        assert_eq!(row.totals.later_round_findings, 1);
        assert_eq!(row.totals.rejected_findings, 1);
        assert_eq!(row.totals.send_backs["design"], 1);
        assert_eq!(row.totals.turns, 1);
        assert_eq!(row.totals.tokens.prompt() + row.totals.tokens.output, 19);
    }
}
