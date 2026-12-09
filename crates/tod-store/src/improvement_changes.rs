//! Evidence and measured effects of a process-review change.

use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::outline::{
    now_ms,
    uuid_blob::{blob_to_uuid_sql, uuid_to_blob},
};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS improvement_changes (
        id BLOB PRIMARY KEY NOT NULL,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        pattern_id BLOB NOT NULL REFERENCES improvement_patterns(id),
        target TEXT NOT NULL,
        evidence TEXT NOT NULL,
        mechanism TEXT NOT NULL CHECK (mechanism IN ('check','context','trigger','rule','consolidation','code')),
        stronger_ruled_out TEXT NOT NULL,
        expects TEXT NOT NULL,
        contradicts BLOB REFERENCES improvement_changes(id) ON DELETE SET NULL,
        reconciled TEXT,
        commit_sha TEXT NOT NULL,
        tokens_delta INTEGER,
        rules_delta INTEGER,
        context_version_after TEXT,
        verdict TEXT,
        created_at INTEGER NOT NULL,
        UNIQUE (node_id, pattern_id, target, commit_sha)
    );
    CREATE INDEX IF NOT EXISTS idx_improvement_changes_target
        ON improvement_changes(target, created_at, id);
    CREATE INDEX IF NOT EXISTS idx_improvement_changes_run_commit
        ON improvement_changes(node_id, commit_sha);
";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mechanism {
    Check,
    Context,
    Trigger,
    Rule,
    Consolidation,
    Code,
}

impl Mechanism {
    pub fn name(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Context => "context",
            Self::Trigger => "trigger",
            Self::Rule => "rule",
            Self::Consolidation => "consolidation",
            Self::Code => "code",
        }
    }
}

impl std::str::FromStr for Mechanism {
    type Err = anyhow::Error;

    fn from_str(name: &str) -> Result<Self> {
        match name {
            "check" => Ok(Self::Check),
            "context" => Ok(Self::Context),
            "trigger" => Ok(Self::Trigger),
            "rule" => Ok(Self::Rule),
            "consolidation" => Ok(Self::Consolidation),
            "code" => Ok(Self::Code),
            _ => anyhow::bail!("unknown improvement mechanism `{name}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewChange {
    pub run: Uuid,
    pub pattern: Uuid,
    pub target: String,
    pub evidence: Vec<Uuid>,
    pub mechanism: Mechanism,
    pub stronger_ruled_out: String,
    pub expects: String,
    pub contradicts: Option<Uuid>,
    pub reconciled: Option<String>,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub id: Uuid,
    #[serde(flatten)]
    pub draft: NewChange,
    pub tokens_delta: Option<i64>,
    pub rules_delta: Option<i64>,
    pub context_version_after: Option<String>,
    pub verdict: Option<String>,
    pub created_at: i64,
}

pub fn record(conn: &Connection, draft: &NewChange) -> Result<Uuid> {
    ensure!(
        !draft.evidence.is_empty(),
        "an improvement change needs evidence"
    );
    for (value, name) in [
        (&draft.target, "target"),
        (&draft.stronger_ruled_out, "reason for the mechanism"),
        (&draft.expects, "expected effect"),
        (&draft.commit, "commit"),
    ] {
        ensure!(
            !value.trim().is_empty(),
            "an improvement change needs a {name}"
        );
    }
    ensure!(
        match (draft.contradicts, draft.reconciled.as_deref()) {
            (None, None) => true,
            (Some(_), Some(text)) => !text.trim().is_empty(),
            _ => false,
        },
        "a contradiction and its reconciliation must be recorded together"
    );
    let id = Uuid::new_v4();
    let inserted = conn.execute(
        "INSERT INTO improvement_changes
           (id, node_id, pattern_id, target, evidence, mechanism, stronger_ruled_out,
            expects, contradicts, reconciled, commit_sha, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(node_id, pattern_id, target, commit_sha) DO NOTHING",
        params![
            uuid_to_blob(id),
            uuid_to_blob(draft.run),
            uuid_to_blob(draft.pattern),
            draft.target,
            serde_json::to_string(&draft.evidence)?,
            draft.mechanism.name(),
            draft.stronger_ruled_out,
            draft.expects,
            draft.contradicts.map(uuid_to_blob),
            draft.reconciled,
            draft.commit,
            now_ms()
        ],
    )?;
    if inserted == 1 {
        return Ok(id);
    }
    let existing = for_run(conn, draft.run)?
        .into_iter()
        .find(|entry| {
            entry.draft.pattern == draft.pattern
                && entry.draft.target == draft.target
                && entry.draft.commit == draft.commit
        })
        .ok_or_else(|| anyhow::anyhow!("the conflicting improvement change is unavailable"))?;
    ensure!(
        existing.draft == *draft,
        "this commit already has different evidence for the target and pattern"
    );
    Ok(existing.id)
}

const COLUMNS: &str =
    "id, node_id, pattern_id, target, evidence, mechanism, stronger_ruled_out, expects,
     contradicts, reconciled, commit_sha, tokens_delta, rules_delta, context_version_after,
     verdict, created_at";

fn decode(row: &Row<'_>) -> rusqlite::Result<Change> {
    use rusqlite::types::Type;
    let evidence: String = row.get(4)?;
    let mechanism: String = row.get(5)?;
    Ok(Change {
        id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
        draft: NewChange {
            run: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
            pattern: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(2)?)?,
            target: row.get(3)?,
            evidence: serde_json::from_str(&evidence).map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(4, Type::Text, Box::new(err))
            })?,
            mechanism: mechanism.parse::<Mechanism>().map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(5, Type::Text, err.into())
            })?,
            stronger_ruled_out: row.get(6)?,
            expects: row.get(7)?,
            contradicts: row
                .get::<_, Option<Vec<u8>>>(8)?
                .as_deref()
                .map(blob_to_uuid_sql)
                .transpose()?,
            reconciled: row.get(9)?,
            commit: row.get(10)?,
        },
        tokens_delta: row.get(11)?,
        rules_delta: row.get(12)?,
        context_version_after: row.get(13)?,
        verdict: row.get(14)?,
        created_at: row.get(15)?,
    })
}

pub fn get(conn: &Connection, id: Uuid) -> Result<Option<Change>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM improvement_changes WHERE id = ?1"),
            [uuid_to_blob(id)],
            decode,
        )
        .optional()?)
}

pub fn for_run(conn: &Connection, run: Uuid) -> Result<Vec<Change>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM improvement_changes WHERE node_id = ?1 ORDER BY created_at, id"
    ))?;
    Ok(stmt
        .query_map([uuid_to_blob(run)], decode)?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn for_target(conn: &Connection, target: &str) -> Result<Vec<Change>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM improvement_changes WHERE target = ?1 ORDER BY created_at, id"
    ))?;
    Ok(stmt
        .query_map([target], decode)?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::schema;
    use crate::outline::repos::NodeRepo;

    #[test]
    fn ledger_round_trips_and_journals_to_its_run() {
        let root = tod_test_util::scratch_dir("tod-change-ledger");
        let db = root.join("tod.db");
        let run = Uuid::new_v4();
        let other = Uuid::new_v4();
        let conn = schema::open_writer_connection(&db).unwrap();
        let nodes = NodeRepo::new(&conn);
        nodes.create_with_id(run, "review", "Review").unwrap();
        nodes.create_with_id(other, "other", "Other").unwrap();
        let pattern =
            crate::patterns::create(&conn, "src/input.rs", "unchecked", "Check input").unwrap();
        let mut draft = NewChange {
            run,
            pattern,
            target: "src/input.rs".into(),
            evidence: vec![Uuid::new_v4()],
            mechanism: Mechanism::Check,
            stronger_ruled_out: "The check runs at the boundary.".into(),
            expects: "Fewer reopened findings.".into(),
            contradicts: None,
            reconciled: None,
            commit: "abcd".into(),
        };
        let first = record(&conn, &draft).unwrap();
        assert_eq!(record(&conn, &draft).unwrap(), first);
        draft.expects = "Fewer review turns.".into();
        assert!(record(&conn, &draft).is_err());
        draft.commit = "abce".into();
        draft.contradicts = Some(first);
        assert!(record(&conn, &draft).is_err());
        draft.reconciled = Some("Empty optional headers still pass.".into());
        let second = record(&conn, &draft).unwrap();
        let saved = get(&conn, second).unwrap().unwrap();
        assert_eq!(saved.draft, draft);
        assert!(saved.tokens_delta.is_none() && saved.verdict.is_none());
        assert_eq!(for_target(&conn, "src/input.rs").unwrap().len(), 2);
        let changes = crate::journey_changes::changes_after(&conn, 0).unwrap();
        assert_eq!(
            changes
                .iter()
                .filter(|change| change.table == "improvement_changes" && change.node_id == run)
                .count(),
            2
        );
        drop(conn);

        let slice = root.join("review.db");
        crate::sync::slice::snapshot_slice(&db, run, &slice).unwrap();
        let conn = schema::open_read_connection(&slice).unwrap();
        assert_eq!(for_run(&conn, run).unwrap().len(), 2);
        assert!(crate::patterns::get(&conn, pattern).unwrap().is_some());
        let slice = root.join("other.db");
        crate::sync::slice::snapshot_slice(&db, other, &slice).unwrap();
        let conn = schema::open_read_connection(&slice).unwrap();
        assert!(get(&conn, first).unwrap().is_none());
    }
}
