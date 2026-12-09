//! Summaries of the transcript segments observed for a conversation.
//! Project conversations have no node, like their own conversation rows;
//! only node-scoped summaries enter a node journey.
use std::collections::BTreeMap;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tod_agent::TokenCounts;
use uuid::Uuid;

use crate::conversation::ConversationRepo;
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS session_profiles (
        id BLOB PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        node_id BLOB REFERENCES nodes(id) ON DELETE CASCADE,
        ended_at INTEGER NOT NULL,
        profiled_at INTEGER NOT NULL,
        segments TEXT NOT NULL,
        profile TEXT,
        problems TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_session_profiles_ended ON session_profiles(ended_at, id);
    CREATE INDEX IF NOT EXISTS idx_session_profiles_node ON session_profiles(node_id, ended_at);
";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub turns: u64,
    pub tokens: Option<TokenCounts>,
    pub calls: u64,
    pub failed_calls: u64,
    pub calls_without_status: u64,
    pub retried_calls: u64,
    pub repeated_reads: u64,
    pub searches_before_first_edit: u64,
    pub reads_before_first_edit: u64,
    pub help_lookups: u64,
    pub time_to_first_write_ms: Option<u64>,
    pub turns_after_last_change: Option<u64>,
    pub revert_commands: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub conversation: Uuid,
    pub session: Option<String>,
    pub ended_at: i64,
    pub profiled_at: i64,
    pub profile: Option<Profile>,
    pub problems: Vec<String>,
    #[serde(default)]
    pub lookups: Vec<crate::efficiency::Lookup>,
}

#[derive(Debug, Clone)]
pub struct RecordedProfile {
    pub conversation: Uuid,
    pub node: Option<Uuid>,
    pub ended_at: i64,
    pub profiled_at: i64,
    pub profile: Option<Profile>,
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Segment {
    ended_at: i64,
    profiled_at: i64,
    profile: Profile,
}

pub(crate) fn record(conn: &Connection, observation: &Observation) -> Result<()> {
    let conversation = ConversationRepo::new(conn)
        .get(observation.conversation)?
        .context("cannot profile a missing conversation")?;
    let id = uuid_to_blob(conversation.id);
    let prior = conn
        .query_row(
            "SELECT segments, ended_at, profiled_at, problems FROM session_profiles WHERE id = ?1",
            [&id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    let mut segments: BTreeMap<String, Segment> = match &prior {
        Some((saved, ..)) => serde_json::from_str(saved)?,
        None => BTreeMap::new(),
    };
    if let (Some(session), Some(profile)) = (&observation.session, &observation.profile) {
        let replace = segments.get(session).is_none_or(|segment| {
            (observation.ended_at, observation.profiled_at)
                >= (segment.ended_at, segment.profiled_at)
        });
        if replace {
            crate::efficiency::record_lookups(
                conn,
                conversation.focus.node_id(),
                observation,
                session,
            )?;
            segments.insert(
                session.clone(),
                Segment {
                    ended_at: observation.ended_at,
                    profiled_at: observation.profiled_at,
                    profile: profile.clone(),
                },
            );
        }
    }
    let aggregate = aggregate(&segments);
    let profiled_at = observation.profiled_at;
    let ended_at = observation.ended_at;
    let problems = serde_json::to_string(&observation.problems)?;
    let (ended_at, profiled_at, problems) = match prior {
        Some((_, older_end, older_profile, older_problems))
            if (ended_at, profiled_at) < (older_end, older_profile) =>
        {
            (older_end, older_profile, older_problems)
        }
        _ => (ended_at, profiled_at, problems),
    };
    conn.execute(
        "INSERT INTO session_profiles (id, node_id, ended_at, profiled_at, segments, profile, problems)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(id) DO UPDATE SET ended_at = excluded.ended_at, profiled_at = excluded.profiled_at,
             segments = excluded.segments, profile = excluded.profile, problems = excluded.problems",
        params![id, conversation.focus.node_id().map(uuid_to_blob), ended_at, profiled_at,
            serde_json::to_string(&segments)?, aggregate.map(|p| serde_json::to_string(&p)).transpose()?, problems],
    )?;
    Ok(())
}

fn aggregate(segments: &BTreeMap<String, Segment>) -> Option<Profile> {
    if segments.is_empty() {
        return None;
    }
    let mut ordered: Vec<_> = segments.values().collect();
    ordered.sort_by_key(|segment| (segment.ended_at, segment.profiled_at));
    let mut total = Profile::default();
    let mut first = true;
    let mut all_usage = true;
    for (index, segment) in ordered.into_iter().enumerate() {
        let field = &segment.profile;
        if let Some(tokens) = &field.tokens {
            total
                .tokens
                .get_or_insert_with(TokenCounts::default)
                .add(tokens);
        } else {
            all_usage = false;
        }
        total.turns += field.turns;
        total.calls += field.calls;
        total.failed_calls += field.failed_calls;
        total.calls_without_status += field.calls_without_status;
        total.retried_calls += field.retried_calls;
        total.repeated_reads += field.repeated_reads;
        total.help_lookups += field.help_lookups;
        total.revert_commands += field.revert_commands;
        if first {
            total.searches_before_first_edit += field.searches_before_first_edit;
            total.reads_before_first_edit += field.reads_before_first_edit;
            // The time between rotated provider sessions is unknown. Keep
            // a timed first write only when the first segment has it.
            total.time_to_first_write_ms = field.time_to_first_write_ms.filter(|_| index == 0);
            first = field.turns_after_last_change.is_none();
        }
        if let Some(after) = field.turns_after_last_change {
            total.turns_after_last_change = Some(after);
        } else if let Some(after) = &mut total.turns_after_last_change {
            *after += field.turns;
        }
    }
    if !all_usage {
        total.tokens = None;
    }
    Some(total)
}

pub fn get(conn: &Connection, conversation: Uuid) -> Result<Option<RecordedProfile>> {
    let saved = conn.query_row(
        "SELECT node_id, ended_at, profiled_at, profile, problems FROM session_profiles WHERE id = ?1",
        [uuid_to_blob(conversation)], |row| {
            let node = row.get::<_, Option<Vec<u8>>>(0)?.as_deref().map(blob_to_uuid_sql).transpose()?;
            Ok((node, row.get(1)?, row.get(2)?, row.get::<_, Option<String>>(3)?, row.get::<_, String>(4)?))
        },
    ).optional()?;
    let Some((node, ended_at, profiled_at, profile, problems)) = saved else {
        return Ok(None);
    };
    Ok(Some(RecordedProfile {
        conversation,
        node,
        ended_at,
        profiled_at,
        profile: profile.as_deref().map(serde_json::from_str).transpose()?,
        problems: serde_json::from_str(&problems)?,
    }))
}

pub struct WindowProfile {
    pub conversation: Uuid,
    pub node: Option<Uuid>,
    pub protocol: String,
    pub profile: Option<Profile>,
    pub problems: Vec<String>,
}

pub fn within(conn: &Connection, since: i64, before: i64) -> Result<Vec<WindowProfile>> {
    let mut stmt = conn.prepare(
        "SELECT p.id, p.node_id, c.protocol, p.profile, p.problems
         FROM session_profiles p JOIN conversations c ON c.id = p.id
         WHERE p.ended_at >= ?1 AND p.ended_at < ?2 ORDER BY p.ended_at, p.id",
    )?;
    let mut rows = stmt.query(params![since, before])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let id: Vec<u8> = row.get(0)?;
        let node: Option<Vec<u8>> = row.get(1)?;
        let profile: Option<String> = row.get(3)?;
        let problems: String = row.get(4)?;
        found.push(WindowProfile {
            conversation: blob_to_uuid_sql(&id)?,
            node: node.as_deref().map(blob_to_uuid_sql).transpose()?,
            protocol: row.get(2)?,
            profile: profile.as_deref().map(serde_json::from_str).transpose()?,
            problems: serde_json::from_str(&problems)?,
        });
    }
    Ok(found)
}

/// Revisit only conversations already observed while the driver was live.
pub fn observed_for_node(
    conn: &Connection,
    node: Uuid,
    session: Option<&str>,
) -> Result<Vec<(Uuid, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT p.id, p.ended_at FROM session_profiles p JOIN conversations c ON c.id = p.id
         WHERE p.node_id = ?1 AND (?2 IS NULL OR c.agent_session_id = ?2) ORDER BY p.ended_at DESC",
    )?;
    let rows = stmt
        .query_map(params![uuid_to_blob(node), session], |row| {
            Ok((blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{Focus, ProtocolKind};
    use crate::outline::repos::NodeRepo;

    #[test]
    fn refreshing_a_rotation_segment_replaces_it_without_losing_other_segments() {
        let root = tod_test_util::scratch_dir("tod-session-profile");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn)
            .create_with_id(node, "profile-task", "Profile task")
            .unwrap();
        let repo = ConversationRepo::new(&conn);
        let conversation = repo
            .create(Focus::Node(node), ProtocolKind::Review, None, None, None)
            .unwrap()
            .id;
        let write = |session: &str, ended_at, profiled_at, turns| {
            record(
                &conn,
                &Observation {
                    conversation,
                    session: Some(session.into()),
                    ended_at,
                    profiled_at,
                    profile: Some(Profile {
                        turns,
                        tokens: Some(TokenCounts {
                            input: turns,
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    problems: Vec::new(),
                    lookups: Vec::new(),
                },
            )
            .unwrap()
        };
        write("first", 10, 11, 2);
        write("second", 20, 21, 2);
        write("first", 10, 22, 4);
        write("second", 20, 19, 1);
        let saved = get(&conn, conversation).unwrap().unwrap();
        assert_eq!(saved.node, Some(node));
        assert_eq!(saved.ended_at, 20);
        let profile = saved.profile.unwrap();
        assert_eq!(profile.turns, 6);
        assert_eq!(profile.tokens.unwrap().input, 6);
        let rows: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM journey_changes WHERE tbl = 'session_profiles'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 4);
    }
}
