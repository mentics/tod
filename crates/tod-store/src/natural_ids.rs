//! Ids derived from a row's natural key, so the same data made on two
//! machines is one row when they sync (`doc/cloud-sandboxes/sync.md`, the
//! audit table).
//!
//! A synced table with a unique constraint on content (a node's extra content
//! per type, a replay case per event) would otherwise take a random id on each
//! machine, and the second copy would collide with the first on arrival. Each
//! id here is a function of the key, stable and name-free, in the pattern of
//! `relationships::link_id`; [`migrate_163`] gives the rows that exist the
//! same ids, and the change log carries the rewrite to every other copy.
//!
//! Rows with no natural identity (nodes, obligations, plan steps, findings,
//! conversations, decisions, ...) are never given one: two look-alike tasks
//! stay two. The tables left alone, and why, are in [`AUDIT`].

use anyhow::Result;
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use crate::relationships::derived_id;

fn int(i: i64) -> Vec<u8> {
    i.to_be_bytes().to_vec()
}

/// A list's id, from its slug (the slug compares case-insensitively).
pub fn list_id(slug: &str) -> Uuid {
    derived_id(b"tod:list", &[slug.trim().to_lowercase().as_bytes()])
}

/// A node's content of one type (`summary`, ...): one row per node and type.
pub fn extra_content_id(node: Uuid, content_type: &str) -> Uuid {
    derived_id(b"tod:node_extra_content", &[node.as_bytes(), content_type.as_bytes()])
}

pub fn media_asset_id(relative_path: &str) -> Uuid {
    derived_id(b"tod:media_asset", &[relative_path.as_bytes()])
}

pub fn improvement_change_id(node: Uuid, pattern: Uuid, target: &str, commit: &str) -> Uuid {
    derived_id(
        b"tod:improvement_change",
        &[node.as_bytes(), pattern.as_bytes(), target.as_bytes(), commit.as_bytes()],
    )
}

pub fn improvement_case_id(node: Uuid, event_key: &str) -> Uuid {
    derived_id(b"tod:improvement_case", &[node.as_bytes(), event_key.as_bytes()])
}

/// A lesson's id from the source event it records (`event_key`, never empty
/// here: a lesson with no event has no natural identity).
pub fn lesson_id(event_key: &str) -> Uuid {
    derived_id(b"tod:improvement_lesson", &[event_key.as_bytes()])
}

/// A miss as the table's unique index reads it: a missing round is 0 and a
/// missing reviewer or lens is empty.
pub fn lesson_miss_id(
    lesson: Uuid,
    phase: &str,
    round: Option<i64>,
    reviewer: Option<&str>,
    lens: Option<&str>,
    cause: &str,
) -> Uuid {
    derived_id(
        b"tod:lesson_miss",
        &[
            lesson.as_bytes(),
            phase.as_bytes(),
            &int(round.unwrap_or(0)),
            reviewer.unwrap_or("").as_bytes(),
            lens.unwrap_or("").as_bytes(),
            cause.as_bytes(),
        ],
    )
}

pub fn import_artifact_id(outside_id: &str, artifact_key: &str) -> Uuid {
    derived_id(b"tod:import_artifact", &[outside_id.as_bytes(), artifact_key.as_bytes()])
}

pub fn audit_event_id(run: Uuid, event_key: &str) -> Uuid {
    derived_id(b"tod:audit_event", &[run.as_bytes(), event_key.as_bytes()])
}

pub fn review_turn_head_id(conversation: Uuid, seq: i64, edge: &str) -> Uuid {
    derived_id(b"tod:review_turn_head", &[conversation.as_bytes(), &int(seq), edge.as_bytes()])
}

pub fn review_stay_id(node: Uuid, phase: &str, start_at: i64) -> Uuid {
    derived_id(b"tod:review_stay", &[node.as_bytes(), phase.as_bytes(), &int(start_at)])
}

pub fn session_lookup_id(conversation: Uuid, session: &str, kind: &str, lookup_key: &str) -> Uuid {
    derived_id(
        b"tod:session_lookup",
        &[conversation.as_bytes(), session.as_bytes(), kind.as_bytes(), lookup_key.as_bytes()],
    )
}

pub fn efficiency_case_id(lesson: Uuid, conversation: Uuid, first_turn: i64, last_turn: i64) -> Uuid {
    derived_id(
        b"tod:efficiency_case",
        &[lesson.as_bytes(), conversation.as_bytes(), &int(first_turn), &int(last_turn)],
    )
}

/// How a synced table's unique constraints are resolved when two machines
/// make the same data. The table the doc prints is this list; a test fails on
/// a unique constraint of a synced table that is not named in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// The id is a function of the natural key: one row on both machines.
    DerivedId,
    /// The primary key is itself the natural key.
    PrimaryKey,
    /// Distinct rows that only compete for a position or a name (an ordinal,
    /// a slug): both stay, the receiver moves its own to a free one.
    Relocated,
    /// A uniqueness rule over rows that are not the same thing: the same
    /// winner is picked on every machine (the smaller key) and the other is
    /// dropped, never rejected.
    SmallerKeyWins,
    /// Keyed by ids only one machine ever makes: no collision is possible
    /// unless the same row arrives twice, which is an update.
    SingleWriter,
}

/// One synced table with a constraint beyond its primary key: its columns,
/// and the rule. `None` for the columns means an expression or partial index.
pub struct Audited {
    pub table: &'static str,
    pub natural_key: &'static str,
    pub resolution: Resolution,
}

/// Every unique constraint of a synced table that is not its primary key.
pub const AUDIT: &[Audited] = &[
    Audited { table: "lists", natural_key: "lower(slug)", resolution: Resolution::DerivedId },
    Audited { table: "nodes", natural_key: "lower(slug)", resolution: Resolution::Relocated },
    Audited { table: "node_obligations", natural_key: "node_id, kind, ordinal", resolution: Resolution::Relocated },
    Audited { table: "node_extra_content", natural_key: "node_id, content_type", resolution: Resolution::DerivedId },
    Audited { table: "media_assets", natural_key: "relative_path", resolution: Resolution::DerivedId },
    Audited { table: "node_plan_steps", natural_key: "node_id, ordinal", resolution: Resolution::Relocated },
    Audited { table: "review_findings", natural_key: "node_id, seq", resolution: Resolution::Relocated },
    Audited { table: "conversation_turns", natural_key: "conversation_id, seq", resolution: Resolution::SingleWriter },
    Audited { table: "improvement_patterns", natural_key: "target, cause", resolution: Resolution::DerivedId },
    Audited {
        table: "improvement_changes",
        natural_key: "node_id, pattern_id, target, commit_sha",
        resolution: Resolution::DerivedId,
    },
    Audited { table: "improvement_cases", natural_key: "node_id, event_key", resolution: Resolution::DerivedId },
    Audited {
        table: "improvement_lessons",
        natural_key: "event_key where event_key <> ''",
        resolution: Resolution::DerivedId,
    },
    Audited { table: "urgent_lesson_requests", natural_key: "decision_id", resolution: Resolution::PrimaryKey },
    Audited {
        table: "lesson_misses",
        natural_key: "lesson_id, phase, coalesce(round, 0), coalesce(reviewer, ''), coalesce(lens, ''), cause",
        resolution: Resolution::DerivedId,
    },
    Audited {
        table: "improvement_import_artifacts",
        natural_key: "outside_id, artifact_key",
        resolution: Resolution::DerivedId,
    },
    Audited { table: "improvement_audit_events", natural_key: "run_id, event_key", resolution: Resolution::DerivedId },
    Audited {
        table: "overlay_reviews",
        natural_key: "project, repository where applied_commit is null",
        resolution: Resolution::SmallerKeyWins,
    },
    Audited {
        table: "review_turn_heads",
        natural_key: "conversation_id, seq, edge",
        resolution: Resolution::DerivedId,
    },
    Audited { table: "review_stays", natural_key: "node_id, phase, start_at", resolution: Resolution::DerivedId },
    Audited {
        table: "session_lookups",
        natural_key: "conversation_id, session, kind, lookup_key",
        resolution: Resolution::DerivedId,
    },
    Audited {
        table: "efficiency_cases",
        natural_key: "lesson_id, conversation_id, first_turn, last_turn",
        resolution: Resolution::DerivedId,
    },
    Audited {
        table: "efficiency_reads",
        natural_key: "source_id, source_session, observed_at",
        resolution: Resolution::SingleWriter,
    },
    Audited { table: "tag_effects", natural_key: "tag (nocase), obligation_id", resolution: Resolution::DerivedId },
    Audited { table: "tags", natural_key: "name (nocase)", resolution: Resolution::DerivedId },
    Audited { table: "item_links", natural_key: "type_id, from_node, to_node", resolution: Resolution::DerivedId },
];

fn exists(conn: &Connection, table: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |r| r.get(0),
    )?)
}

fn uuid_of(bytes: &[u8]) -> Result<Uuid> {
    Ok(blob_to_uuid_sql(bytes)?)
}

/// Gives each `(old id, wanted id)` its wanted id, and repoints `children`
/// (table, column) at it. Foreign keys are off for the rewrite: a parent's key
/// and its children move together.
fn rekey(conn: &Connection, table: &str, rows: Vec<(Vec<u8>, Uuid)>, children: &[(&str, &str)]) -> Result<usize> {
    let mut changed = 0;
    for (old, wanted) in rows {
        let wanted = uuid_to_blob(wanted);
        if wanted == old {
            continue;
        }
        conn.execute(&format!("UPDATE {table} SET id = ?1 WHERE id = ?2"), params![wanted, old])?;
        for (child, column) in children {
            conn.execute(&format!("UPDATE {child} SET {column} = ?1 WHERE {column} = ?2"), params![wanted, old])?;
        }
        changed += 1;
    }
    Ok(changed)
}

/// Schema step 163: every row of a table that [`AUDIT`] marks `DerivedId`
/// takes the id its natural key gives (the tables already keyed that way
/// stay: patterns, links, tag effects). Lessons are left as they are: their
/// ids are quoted in review-run selections and attribution batches, which
/// would go stale; a lesson made from now on takes its id from its event, and
/// an older one is settled by [`crate::sync`]'s smaller-key rule.
///
/// A rewrite is a change like any other: the sync log carries the old key's
/// delete and the new key's insert (and the children's updates) to every
/// copy.
pub fn migrate_163(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let result = rekey_all(conn);
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    result
}

fn rekey_all(conn: &Connection) -> Result<()> {
    fn select(
        conn: &Connection,
        table: &str,
        sql: &str,
        map: impl Fn(&rusqlite::Row<'_>) -> Result<(Vec<u8>, Uuid)>,
    ) -> Result<Vec<(Vec<u8>, Uuid)>> {
        if !exists(conn, table)? {
            return Ok(Vec::new());
        }
        let mut stmt = conn.prepare(sql)?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(map(row)?);
        }
        Ok(out)
    }
    let rows = select(conn, "lists", "SELECT id, slug FROM lists", |r| {
        Ok((r.get(0)?, list_id(&r.get::<_, String>(1)?)))
    })?;
    rekey(conn, "lists", rows, &[("outline_entries", "list_id")])?;

    let rows = select(conn, "media_assets", "SELECT id, relative_path FROM media_assets", |r| {
        Ok((r.get(0)?, media_asset_id(&r.get::<_, String>(1)?)))
    })?;
    rekey(conn, "media_assets", rows, &[("node_media_links", "media_id")])?;

    let rows = select(
        conn,
        "node_extra_content",
        "SELECT id, node_id, content_type FROM node_extra_content",
        |r| Ok((r.get(0)?, extra_content_id(uuid_of(&r.get::<_, Vec<u8>>(1)?)?, &r.get::<_, String>(2)?))),
    )?;
    rekey(conn, "node_extra_content", rows, &[])?;

    let rows = select(
        conn,
        "improvement_changes",
        "SELECT id, node_id, pattern_id, target, commit_sha FROM improvement_changes",
        |r| {
            Ok((
                r.get(0)?,
                improvement_change_id(
                    uuid_of(&r.get::<_, Vec<u8>>(1)?)?,
                    uuid_of(&r.get::<_, Vec<u8>>(2)?)?,
                    &r.get::<_, String>(3)?,
                    &r.get::<_, String>(4)?,
                ),
            ))
        },
    )?;
    rekey(conn, "improvement_changes", rows, &[("improvement_changes", "contradicts")])?;

    let rows = select(
        conn,
        "improvement_cases",
        "SELECT id, node_id, event_key FROM improvement_cases",
        |r| Ok((r.get(0)?, improvement_case_id(uuid_of(&r.get::<_, Vec<u8>>(1)?)?, &r.get::<_, String>(2)?))),
    )?;
    rekey(conn, "improvement_cases", rows, &[])?;

    let rows = select(
        conn,
        "lesson_misses",
        "SELECT id, lesson_id, phase, round, reviewer, lens, cause FROM lesson_misses",
        |r| {
            Ok((
                r.get(0)?,
                lesson_miss_id(
                    uuid_of(&r.get::<_, Vec<u8>>(1)?)?,
                    &r.get::<_, String>(2)?,
                    r.get(3)?,
                    r.get::<_, Option<String>>(4)?.as_deref(),
                    r.get::<_, Option<String>>(5)?.as_deref(),
                    &r.get::<_, String>(6)?,
                ),
            ))
        },
    )?;
    rekey(conn, "lesson_misses", rows, &[])?;

    let rows = select(
        conn,
        "improvement_import_artifacts",
        "SELECT id, outside_id, artifact_key FROM improvement_import_artifacts",
        |r| Ok((r.get(0)?, import_artifact_id(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?))),
    )?;
    rekey(conn, "improvement_import_artifacts", rows, &[])?;

    let rows = select(
        conn,
        "improvement_audit_events",
        "SELECT id, run_id, event_key FROM improvement_audit_events",
        |r| Ok((r.get(0)?, audit_event_id(uuid_of(&r.get::<_, Vec<u8>>(1)?)?, &r.get::<_, String>(2)?))),
    )?;
    rekey(conn, "improvement_audit_events", rows, &[])?;

    let rows = select(
        conn,
        "review_turn_heads",
        "SELECT id, conversation_id, seq, edge FROM review_turn_heads",
        |r| {
            Ok((
                r.get(0)?,
                review_turn_head_id(uuid_of(&r.get::<_, Vec<u8>>(1)?)?, r.get(2)?, &r.get::<_, String>(3)?),
            ))
        },
    )?;
    rekey(conn, "review_turn_heads", rows, &[])?;

    let rows = select(
        conn,
        "review_stays",
        "SELECT id, node_id, phase, start_at FROM review_stays",
        |r| {
            Ok((
                r.get(0)?,
                review_stay_id(uuid_of(&r.get::<_, Vec<u8>>(1)?)?, &r.get::<_, String>(2)?, r.get(3)?),
            ))
        },
    )?;
    rekey(conn, "review_stays", rows, &[])?;

    let rows = select(
        conn,
        "session_lookups",
        "SELECT id, conversation_id, session, kind, lookup_key FROM session_lookups",
        |r| {
            Ok((
                r.get(0)?,
                session_lookup_id(
                    uuid_of(&r.get::<_, Vec<u8>>(1)?)?,
                    &r.get::<_, String>(2)?,
                    &r.get::<_, String>(3)?,
                    &r.get::<_, String>(4)?,
                ),
            ))
        },
    )?;
    rekey(conn, "session_lookups", rows, &[])?;

    let rows = select(
        conn,
        "efficiency_cases",
        "SELECT id, lesson_id, conversation_id, first_turn, last_turn FROM efficiency_cases",
        |r| {
            Ok((
                r.get(0)?,
                efficiency_case_id(
                    uuid_of(&r.get::<_, Vec<u8>>(1)?)?,
                    uuid_of(&r.get::<_, Vec<u8>>(2)?)?,
                    r.get(3)?,
                    r.get(4)?,
                ),
            ))
        },
    )?;
    rekey(conn, "efficiency_cases", rows, &[])?;
    Ok(())
}
