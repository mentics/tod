//! The transcript and turn-cost assignments given to efficiency readers.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::conversation::{ConversationRepo, Focus, ProtocolKind};
use crate::efficiency::{self, Case};
use crate::lessons::{self, Attribution, NewLesson};
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS efficiency_reads (
        id BLOB PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        source_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        source_session TEXT NOT NULL,
        source_platform TEXT NOT NULL,
        observed_at INTEGER NOT NULL,
        turn_tokens TEXT NOT NULL,
        UNIQUE(source_id, source_session, observed_at)
    );
";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignment {
    pub reader: Uuid,
    pub node: Uuid,
    pub source: Uuid,
    pub source_session: String,
    pub source_platform: String,
    pub observed_at: i64,
    pub turn_tokens: Vec<Option<u64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waste {
    pub source: Uuid,
    pub kind: String,
    pub first_turn: i64,
    pub last_turn: i64,
    pub prevented_by: String,
    pub target: String,
}

pub(crate) fn create(conn: &Connection, assignment: &Assignment) -> Result<()> {
    let repo = ConversationRepo::new(conn);
    let source = repo
        .get(assignment.source)?
        .context("the efficiency source conversation is gone")?;
    ensure!(
        source.focus.node_id() == Some(assignment.node),
        "the efficiency source is on another task"
    );
    ensure!(
        !matches!(
            source.protocol,
            ProtocolKind::Attribution | ProtocolKind::Efficiency
        ),
        "this protocol is never read"
    );
    ensure!(
        source.agent_session_id.as_deref() == Some(&assignment.source_session)
            && source.platform.as_deref() == Some(&assignment.source_platform),
        "the source session rotated before it could be assigned"
    );
    ensure!(
        !assignment.turn_tokens.is_empty(),
        "the source transcript has no numbered turns"
    );
    repo.create_with_id(
        assignment.reader,
        Focus::Node(assignment.node),
        ProtocolKind::Efficiency,
        None,
        None,
        None,
    )?;
    conn.execute(
        "INSERT INTO efficiency_reads (id, node_id, source_id, source_session, source_platform, observed_at, turn_tokens)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![uuid_to_blob(assignment.reader), uuid_to_blob(assignment.node), uuid_to_blob(assignment.source),
            assignment.source_session, assignment.source_platform, assignment.observed_at, serde_json::to_string(&assignment.turn_tokens)?],
    )?;
    Ok(())
}

pub fn get(conn: &Connection, reader: Uuid) -> Result<Option<Assignment>> {
    let row = conn.query_row(
        "SELECT node_id, source_id, source_session, source_platform, observed_at, turn_tokens FROM efficiency_reads WHERE id = ?1",
        [uuid_to_blob(reader)], |row| Ok((
            blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?, blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
            row.get(2)?, row.get(3)?, row.get(4)?, row.get::<_, String>(5)?
        )),
    ).optional()?;
    let Some((node, source, source_session, source_platform, observed_at, turn_tokens)) = row
    else {
        return Ok(None);
    };
    Ok(Some(Assignment {
        reader,
        node,
        source,
        source_session,
        source_platform,
        observed_at,
        turn_tokens: serde_json::from_str(&turn_tokens)?,
    }))
}

pub(crate) fn record(
    conn: &Connection,
    reader: &crate::conversation::Conversation,
    waste: &Waste,
) -> Result<Uuid> {
    ensure!(
        reader.protocol == ProtocolKind::Efficiency,
        "only the assigned efficiency session records waste"
    );
    let assignment =
        get(conn, reader.id)?.context("the efficiency conversation has no assigned transcript")?;
    ensure!(
        assignment.source == waste.source,
        "that conversation is outside this read's assignment"
    );
    ensure!(
        efficiency::KINDS.contains(&waste.kind.as_str()),
        "unknown efficiency lesson kind: {}",
        waste.kind
    );
    ensure!(
        !waste.prevented_by.trim().is_empty() && !waste.target.trim().is_empty(),
        "say what would have prevented the waste and where it belongs"
    );
    ensure!(
        waste.first_turn > 0 && waste.last_turn >= waste.first_turn,
        "turns must be a positive inclusive range"
    );
    let first = usize::try_from(waste.first_turn - 1)?;
    let last = usize::try_from(waste.last_turn - 1)?;
    let range = assignment
        .turn_tokens
        .get(first..=last)
        .context("a named turn is outside the assigned transcript")?;
    let cost = range
        .iter()
        .try_fold(0u64, |total, count| count.map(|n| total.saturating_add(n)));
    let event = format!(
        "efficiency:read:{}:{}:{}-{}:{}",
        waste.source, assignment.source_session, waste.first_turn, waste.last_turn, waste.kind
    );
    if let Some(lesson) = lessons::by_event(conn, &event)? {
        return Ok(lesson.id);
    }
    let shepherd = crate::shepherd_sessions::get(conn, waste.source)?;
    let (source, target) = shepherd.as_ref().map_or(
        (lessons::SOURCE_EFFICIENCY, waste.target.as_str()),
        |registered| (lessons::SOURCE_SHEPHERD, registered.target()),
    );
    let lesson = lessons::record_once(
        conn,
        &NewLesson {
            node_id: assignment.node,
            conversation_id: Some(waste.source),
            source: source.into(),
            category: lessons::CATEGORY_APP_SHOULD_HANDLE.into(),
            target: target.into(),
            summary: waste.prevented_by.clone(),
            attribution: Attribution {
                cause: Some(waste.kind.clone()),
                platform: Some(assignment.source_platform),
                cost_tokens: cost,
                cost_turns: Some(range.len() as u64),
                ..Default::default()
            },
            ..Default::default()
        },
        &event,
    )?
    .context("could not create the efficiency lesson")?;
    if let Some((run, at, era)) = crate::improvement_spend::provenance(conn, reader.id)? {
        crate::backfill::stamp_new(conn, lesson.id, at, &era, run)?;
    }
    efficiency::put_case(
        conn,
        lesson.id,
        &Case {
            node: assignment.node,
            conversation: waste.source,
            first_turn: waste.first_turn,
            last_turn: waste.last_turn,
            calls: None,
            cost_tokens: cost,
            estimated: false,
        },
    )?;
    Ok(lesson.id)
}

/// The reviewing daemon's schedule and admission ledger. Sync carries the
/// node's assignments and lessons; this machine-local table governs the
/// local provider spending, so it is outside sync and node journeys.
pub(crate) const CREATE_PASSES: &str = "
    CREATE TABLE IF NOT EXISTS efficiency_passes (
        day INTEGER PRIMARY KEY,
        completed INTEGER NOT NULL,
        report TEXT NOT NULL
    );
";

pub const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pass {
    pub day: i64,
    pub completed: bool,
    pub budget_micros: u64,
    pub charged_micros: u64,
    /// Reader turns this pass whose model has no known price: counted with
    /// their tokens by model, never priced (the budget reserves for them).
    #[serde(default)]
    pub unpriced_turns: u64,
    #[serde(default)]
    pub unpriced: std::collections::BTreeMap<String, crate::conversation_usage::UnpricedModel>,
    pub read: Vec<Uuid>,
    pub unread: Vec<(Uuid, String)>,
}

impl Pass {
    pub fn considered(&self, conversation: Uuid) -> bool {
        self.read.contains(&conversation) || self.unread.iter().any(|(id, _)| *id == conversation)
    }

    pub fn reserve(&mut self, conversation: Uuid, amount: u64) -> bool {
        if self.considered(conversation) {
            return false;
        }
        if self.charged_micros.saturating_add(amount) > self.budget_micros {
            self.unread
                .push((conversation, "daily budget exhausted".into()));
            return false;
        }
        self.charged_micros += amount;
        self.unread.push((
            conversation,
            "the reader started without recording a result".into(),
        ));
        true
    }
}

pub(crate) fn save_pass(conn: &Connection, report: &Pass) -> Result<()> {
    conn.execute(
        "INSERT INTO efficiency_passes(day, completed, report) VALUES (?1, ?2, ?3)
         ON CONFLICT(day) DO UPDATE SET completed = excluded.completed, report = excluded.report
         WHERE efficiency_passes.completed = 0",
        params![report.day, report.completed, serde_json::to_string(report)?],
    )?;
    Ok(())
}

pub fn pass(conn: &Connection, day: i64) -> Result<Option<Pass>> {
    let report: Option<String> = conn
        .query_row(
            "SELECT report FROM efficiency_passes WHERE day = ?1",
            [day],
            |row| row.get(0),
        )
        .optional()?;
    Ok(report
        .map(|report| serde_json::from_str(&report))
        .transpose()?)
}

/// The oldest closed observation day with new work. The archive only
/// contains observations from the live driver; this never scans prior logs.
pub fn due_day(conn: &Connection, today: i64) -> Result<Option<i64>> {
    Ok(conn.query_row(
        "SELECT MIN((ended_at / ?1) * ?1) FROM session_profiles
         WHERE ended_at < ?2 AND ended_at >= COALESCE(
             (SELECT MAX(day) + ?1 FROM efficiency_passes WHERE completed = 1), 0
         )",
        params![DAY_MS, today],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pass_stops_reserving_work_after_its_daily_budget() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let mut pass = Pass {
            budget_micros: 10,
            ..Default::default()
        };
        assert!(pass.reserve(first, 8));
        assert!(!pass.reserve(first, 1));
        assert!(!pass.reserve(second, 4));
        assert_eq!(pass.charged_micros, 8);
        assert_eq!(pass.unread[1], (second, "daily budget exhausted".into()));
    }
}
