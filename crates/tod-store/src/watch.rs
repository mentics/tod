//! Stamped phase executions used as the watch's denominators.

use anyhow::Result;
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

#[derive(Debug, Clone)]
pub struct Opening {
    pub node: Uuid,
    pub platform: String,
    pub version: String,
    pub at: i64,
    pub version_at: i64,
    pub overlay: Option<String>,
    pub tokens: i64,
}

pub fn phase_key(phase: &str) -> &str {
    match phase {
        "active" | "implementation" => "implement",
        "verifying" | "verification" => "verify",
        "risk_review" => "review_risk",
        phase => phase,
    }
}

pub fn openings(
    conn: &Connection,
    phase: &str,
    except: Uuid,
    from: i64,
    through: i64,
) -> Result<Vec<Opening>> {
    let mut statement = conn.prepare(
        "SELECT n.id, v.platform, v.hash, t.created_at, v.created_at, v.overlay_commit, t.context_tokens
         FROM conversation_turns t
         JOIN conversations c ON c.id = t.conversation_id
         JOIN nodes n ON n.id = COALESCE(c.focus_node_id, c.focus_id)
         JOIN context_versions v ON v.hash = t.context_version
         WHERE t.role = 'user' AND t.context_manifest IS NOT NULL AND t.context_tokens IS NOT NULL
           AND CASE t.context_phase
               WHEN 'active' THEN 'implement' WHEN 'implementation' THEN 'implement'
               WHEN 'verification' THEN 'verify' WHEN 'verifying' THEN 'verify'
               WHEN 'risk_review' THEN 'review_risk' ELSE t.context_phase END = ?1
           AND n.id != ?2 AND t.created_at BETWEEN ?3 AND ?4
           AND (SELECT next.role FROM conversation_turns next
                WHERE next.conversation_id = t.conversation_id AND next.seq > t.seq
                  AND next.role IN ('user', 'agent') AND next.created_at <= ?4
                ORDER BY next.seq LIMIT 1) = 'agent'
         ORDER BY t.created_at, t.id",
    )?;
    Ok(statement
        .query_map(params![phase, uuid_to_blob(except), from, through], |row| {
            Ok(Opening {
                node: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                platform: row.get(1)?,
                version: row.get(2)?,
                at: row.get(3)?,
                version_at: row.get(4)?,
                overlay: row.get(5)?,
                tokens: row.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Confirmed,
    NoEffect,
    Regressed,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Cohort {
    pub nodes: usize,
    pub cases: usize,
    pub opening_tokens: i64,
    pub versions: BTreeSet<String>,
    pub first_version: String,
    pub through: i64,
}

impl Cohort {
    pub fn rate(&self) -> f64 {
        self.cases as f64 / self.nodes as f64
    }
    pub fn mean_tokens(&self) -> f64 {
        self.opening_tokens as f64 / self.nodes as f64
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Observation {
    pub platform: String,
    pub phase: String,
    pub verdict: Verdict,
    pub before: Cohort,
    pub after: Cohort,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::NoEffect => "no_effect",
            Self::Regressed => "regressed",
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Record {
    pub merged_at: i64,
    pub required: BTreeSet<String>,
    pub platforms: BTreeMap<String, Observation>,
}

impl Record {
    pub fn overall(&self) -> Option<Verdict> {
        if self
            .platforms
            .values()
            .any(|item| item.verdict == Verdict::Regressed)
        {
            return Some(Verdict::Regressed);
        }
        if self.required.is_empty()
            || !self
                .required
                .iter()
                .all(|platform| self.platforms.contains_key(platform))
        {
            return None;
        }
        if self
            .required
            .iter()
            .all(|platform| self.platforms[platform].verdict == Verdict::Confirmed)
        {
            Some(Verdict::Confirmed)
        } else {
            Some(Verdict::NoEffect)
        }
    }
}

pub(crate) fn ensure_schema(conn: &Connection) -> Result<()> {
    let exists = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('improvement_changes') WHERE name = 'watch')",
        [], |row| row.get::<_, bool>(0),
    )?;
    if !exists {
        conn.execute_batch("ALTER TABLE improvement_changes ADD COLUMN watch TEXT")?;
    }
    Ok(())
}

pub(crate) fn record(
    conn: &Connection,
    id: Uuid,
    merged_at: i64,
    required: BTreeSet<String>,
    observations: Vec<Observation>,
) -> Result<()> {
    use anyhow::Context;
    let change =
        crate::improvement_changes::get(conn, id)?.context("the watched change disappeared")?;
    if change.verdict.is_some() {
        return Ok(());
    }
    let mut saved = record_for_change(conn, id)?.unwrap_or_default();
    saved.merged_at = merged_at;
    saved.required.extend(required);
    for observation in observations {
        saved
            .platforms
            .entry(observation.platform.clone())
            .or_insert(observation);
    }
    let Some(first) = saved
        .platforms
        .values()
        .min_by_key(|item| item.after.through)
    else {
        return Ok(());
    };
    let overall = saved.overall();
    conn.execute(
        "UPDATE improvement_changes SET watch = ?2, verdict = ?3, context_version_after = ?4 WHERE id = ?1",
        params![uuid_to_blob(id), serde_json::to_string(&saved)?, overall.map(Verdict::as_str), first.after.first_version],
    )?;
    if let Some(verdict) = overall {
        crate::improvement_changes::apply_watch_effects(
            conn,
            &change,
            verdict.as_str(),
            crate::outline::now_ms(),
        )?;
    }
    Ok(())
}

pub fn record_for_change(conn: &Connection, id: Uuid) -> Result<Option<Record>> {
    use rusqlite::OptionalExtension;
    let json = conn
        .query_row(
            "SELECT watch FROM improvement_changes WHERE id = ?1",
            [uuid_to_blob(id)],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    json.map(|json| serde_json::from_str(&json).map_err(Into::into))
        .transpose()
}

pub(crate) fn reopen(
    conn: &Connection,
    case: &crate::lessons::Lesson,
    pattern: Uuid,
) -> Result<()> {
    let (Some(platform), Some(phase), Some(version)) = (
        case.attribution.platform.as_deref(),
        case.attribution.origin_phase.as_deref(),
        case.attribution.context_version.as_deref(),
    ) else {
        return Ok(());
    };
    if case.attribution.backfill || case.status == crate::lessons::STATUS_DECLINED {
        return Ok(());
    }
    let mut statement = conn.prepare(
        "SELECT id, watch, target FROM improvement_changes
         WHERE pattern_id = ?1 AND verdict = 'confirmed' AND watch IS NOT NULL",
    )?;
    let mut rows = statement.query([uuid_to_blob(pattern)])?;
    while let Some(row) = rows.next()? {
        let saved: Record = serde_json::from_str(&row.get::<_, String>(1)?)?;
        let Some(observation) = saved.platforms.get(platform) else {
            continue;
        };
        if phase_key(phase) != observation.phase || case.created_at <= observation.after.through {
            continue;
        }
        let target: String = row.get(2)?;
        let exposed = if target.starts_with("project ") {
            observation.after.versions.contains(version)
        } else {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM context_versions WHERE hash = ?1 AND created_at >= ?2)",
                params![version, saved.merged_at], |row| row.get::<_, bool>(0),
            )?
        };
        if exposed {
            conn.execute(
                "UPDATE improvement_changes SET verdict = 'no_effect' WHERE id = ?1",
                [row.get::<_, Vec<u8>>(0)?],
            )?;
            conn.execute(
                "UPDATE improvement_patterns SET status = 'open', updated_at = ?2
                          WHERE id = ?1 AND status = 'resolved'",
                params![uuid_to_blob(pattern), crate::outline::now_ms()],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outline::repos::NodeRepo;
    use crate::{
        improvement_changes::{self, Mechanism, NewChange},
        lessons, patterns,
    };

    fn observation(platform: &str, verdict: Verdict) -> Observation {
        let cohort = Cohort {
            nodes: 10,
            cases: 2,
            opening_tokens: 100,
            through: 20,
            first_version: "v2".into(),
            versions: BTreeSet::from(["v2".into()]),
        };
        Observation {
            platform: platform.into(),
            phase: "review".into(),
            verdict,
            before: cohort.clone(),
            after: cohort,
        }
    }

    #[test]
    fn persists_partial_watch_and_records_one_urgent_revert() -> Result<()> {
        let root = tod_test_util::scratch_dir("watch-verdicts");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        let run = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(run, "review", "Review")?;
        NodeRepo::new(&conn).set_lifecycle(run, "review")?;
        let pattern = patterns::create(&conn, "src/input.rs", "unchecked", "Check input")?;
        let change = improvement_changes::record(
            &conn,
            &NewChange {
                run,
                pattern,
                target: "src/input.rs".into(),
                evidence: vec![Uuid::new_v4()],
                mechanism: Mechanism::Check,
                stronger_ruled_out: "The check runs first".into(),
                expects: "Fewer invalid cases".into(),
                contradicts: None,
                reconciled: None,
                commit: "abcd".into(),
            },
        )?;
        assert!(improvement_changes::awaiting_watch(&conn)?.is_empty());
        NodeRepo::new(&conn).set_lifecycle_by(run, "merged", true, Some("fixture merge"))?;
        assert_eq!(improvement_changes::awaiting_watch(&conn)?[0].0.id, change);
        let required = BTreeSet::from(["claude".into(), "open_ai".into()]);
        record(
            &conn,
            change,
            10,
            required.clone(),
            vec![observation("claude", Verdict::Confirmed)],
        )?;
        assert_eq!(
            improvement_changes::get(&conn, change)?.unwrap().verdict,
            None
        );
        assert_eq!(
            record_for_change(&conn, change)?.unwrap().platforms.len(),
            1
        );
        assert_eq!(
            patterns::get(&conn, pattern)?.unwrap().status,
            patterns::OPEN
        );
        for _ in 0..2 {
            record(
                &conn,
                change,
                10,
                required.clone(),
                vec![observation("open_ai", Verdict::Regressed)],
            )?;
        }
        assert_eq!(
            improvement_changes::get(&conn, change)?
                .unwrap()
                .verdict
                .as_deref(),
            Some("regressed")
        );
        let lesson = lessons::by_event(&conn, &format!("watch:revert:{change}"))?.unwrap();
        assert!(lesson.attribution.urgent && lesson.summary.contains(&change.to_string()));
        Ok(())
    }

    #[test]
    fn waits_for_an_agent_response_to_the_stamped_opening() -> Result<()> {
        use crate::context_versions::{self, Stamp};
        use crate::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
        use tod_agent::{AgentLaunchOptions, AgentPlatform};
        let root = tod_test_util::scratch_dir("watch-dispatched");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        let node = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(node, "source", "Source")?;
        let repo = ConversationRepo::new(&conn);
        let conversation = repo.create(
            Focus::Node(node),
            ProtocolKind::Implementation,
            Some("claude"),
            None,
            None,
        )?;
        let turn = repo.append_turn(conversation.id, TurnRole::User, "run")?;
        let stamp = Stamp {
            phase: "active".into(),
            launch: AgentLaunchOptions::for_platform(AgentPlatform::Claude),
            overlay_commit: None,
            tokens: 10,
            parts: Vec::new(),
        };
        let version = context_versions::record(&conn, conversation.id, turn.seq, &stamp)?;
        assert!(openings(&conn, "implement", Uuid::nil(), 0, i64::MAX)?.is_empty());
        repo.append_turn(conversation.id, TurnRole::Agent, "done")?;
        let observed = openings(&conn, "implement", Uuid::nil(), 0, i64::MAX)?;
        assert_eq!(observed.len(), 1);
        assert_eq!(
            (observed[0].node, observed[0].version.as_str()),
            (node, version.as_str())
        );
        Ok(())
    }
}
