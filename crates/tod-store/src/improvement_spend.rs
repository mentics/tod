//! The primary daemon's mining reservations. These are machine-local: node
//! replicas do not start or charge mining readers.

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::improvement_runs;
use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};

pub(crate) const CREATE_TABLE: &str = "
    CREATE TABLE IF NOT EXISTS improvement_model_attempts (
        id BLOB PRIMARY KEY NOT NULL,
        run_id BLOB NOT NULL REFERENCES improvement_runs(id) ON DELETE CASCADE,
        node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
        source_key TEXT NOT NULL,
        observed_at INTEGER NOT NULL,
        era TEXT NOT NULL,
        reserve_micros INTEGER NOT NULL CHECK(reserve_micros > 0),
        actual_micros INTEGER CHECK(actual_micros >= 0),
        finished_at INTEGER,
        error TEXT,
        UNIQUE (run_id, source_key)
    );
";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reserve {
    pub run: Uuid,
    pub node: Uuid,
    pub reader: Uuid,
    pub source_key: String,
    pub observed_at: i64,
    pub era: String,
    pub micros: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settled {
    pub reader: Uuid,
    pub actual_micros: Option<i64>,
    pub error: Option<String>,
}

pub(crate) fn reserve(conn: &Connection, request: &Reserve) -> Result<bool> {
    ensure!(
        request.micros > 0,
        "a model attempt needs a positive reservation"
    );
    let run = improvement_runs::get(conn, request.run)?.context("the mining job has gone away")?;
    let scope = &run.request.scope;
    ensure!(
        scope.nodes.contains(&request.node)
            && (scope.from..scope.to).contains(&request.observed_at),
        "the model attempt is outside the mining job's scope"
    );
    if run.state != "running"
        || request.micros > run.request.budget_micros.saturating_sub(run.spent_micros)
    {
        return Ok(false);
    }
    let added = conn.execute(
        "INSERT INTO improvement_model_attempts
         (id, run_id, node_id, source_key, observed_at, era, reserve_micros) VALUES (?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT DO NOTHING",
        params![uuid_to_blob(request.reader), uuid_to_blob(request.run), uuid_to_blob(request.node),
            request.source_key, request.observed_at, request.era, request.micros],
    )?;
    if added == 1 {
        conn.execute("UPDATE improvement_runs SET spent_micros = spent_micros + ?2, updated_at = ?3 WHERE id = ?1",
            params![uuid_to_blob(request.run), request.micros, now_ms()])?;
    }
    Ok(added == 1)
}

pub(crate) fn settle(conn: &Connection, actual: &Settled) -> Result<()> {
    ensure!(
        actual.actual_micros.is_none_or(|spent| spent >= 0),
        "model spending cannot be negative"
    );
    let (run, reserved, finished): (Vec<u8>, i64, Option<i64>) = conn.query_row(
        "SELECT run_id, reserve_micros, finished_at FROM improvement_model_attempts WHERE id = ?1",
        [uuid_to_blob(actual.reader)], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).context("there is no mining reservation for this reader")?;
    if finished.is_some() {
        return Ok(());
    }
    let at = now_ms();
    conn.execute("UPDATE improvement_model_attempts SET actual_micros = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
        params![uuid_to_blob(actual.reader), actual.actual_micros, actual.error, at])?;
    if let Some(spent) = actual.actual_micros {
        // Preserve the actual provider charge on the attempt even if it
        // exceeded its reserve. In that case the job cannot start another
        // reader once it runs out of unreserved funds.
        conn.execute(
            "UPDATE improvement_runs SET spent_micros = MIN(budget_micros, spent_micros - ?2 + ?3),
            updated_at = ?4 WHERE id = ?1",
            params![run, reserved, spent, at],
        )?;
    }
    Ok(())
}

pub(crate) fn provenance(conn: &Connection, reader: Uuid) -> Result<Option<(Uuid, i64, String)>> {
    Ok(conn
        .query_row(
            "SELECT run_id, observed_at, era FROM improvement_model_attempts WHERE id = ?1",
            [uuid_to_blob(reader)],
            |row| {
                Ok((
                    blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?,
                    row.get(1)?,
                    row.get(2)?,
                ))
            },
        )
        .optional()?)
}

pub fn reader_scope(conn: &Connection, reader: Uuid) -> Result<Option<improvement_runs::Scope>> {
    let Some((run, _, _)) = provenance(conn, reader)? else {
        return Ok(None);
    };
    Ok(Some(
        improvement_runs::get(conn, run)?
            .context("the reader's mining job is gone")?
            .request
            .scope,
    ))
}

pub fn actual_over_budget(conn: &Connection, run: Uuid) -> Result<i64> {
    let total: i64 = conn.query_row(
        "SELECT COALESCE(SUM(COALESCE(actual_micros, reserve_micros)), 0)
         FROM improvement_model_attempts WHERE run_id = ?1",
        [uuid_to_blob(run)],
        |row| row.get(0),
    )?;
    let run = improvement_runs::get(conn, run)?.context("the mining job has gone away")?;
    Ok(total.saturating_sub(run.request.budget_micros).max(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::improvement_runs::{ImportPaths, Kind, Op, Pass, Request, Scope, Unit};

    #[test]
    fn outstanding_reservations_survive_restart_and_exact_spend_is_retained() {
        let root = tod_test_util::scratch_dir("tod-mining-spend");
        let path = root.join("tod.db");
        let mut conn = crate::fleet::schema::open_writer_connection(&path).unwrap();
        let node = Uuid::new_v4();
        crate::outline::repos::NodeRepo::new(&conn)
            .create_with_id(node, "case", "Case")
            .unwrap();
        let request = Request {
            kind: Kind::Mine,
            scope: Scope {
                from: 1,
                to: 5,
                nodes: vec![node],
                under: None,
                platform: None,
            },
            passes: vec![Pass::Attribute],
            miner_version: 1,
            budget_micros: 100,
            then_review: false,
            imports: ImportPaths::default(),
        };
        let job = improvement_runs::execute(
            &conn,
            &Op::Start {
                request,
                units: vec![Unit {
                    pass: Pass::Attribute,
                    node: Some(node),
                }],
            },
        )
        .unwrap();
        let run = serde_json::from_value(job["id"].clone()).unwrap();
        improvement_runs::execute(&conn, &Op::Begin { run }).unwrap();
        let first = Reserve {
            run,
            node,
            reader: Uuid::new_v4(),
            source_key: "round1".into(),
            observed_at: 2,
            era: "era".into(),
            micros: 90,
        };
        assert!(reserve(&conn, &first).unwrap());
        drop(conn);
        conn = crate::fleet::schema::open_writer_connection(&path).unwrap();
        let next = Reserve {
            reader: Uuid::new_v4(),
            source_key: "round2".into(),
            micros: 40,
            ..first.clone()
        };
        assert!(!reserve(&conn, &next).unwrap());
        settle(
            &conn,
            &Settled {
                reader: first.reader,
                actual_micros: Some(70),
                error: None,
            },
        )
        .unwrap();
        assert!(!reserve(&conn, &next).unwrap());
        let next = Reserve { micros: 30, ..next };
        assert!(reserve(&conn, &next).unwrap());
        settle(
            &conn,
            &Settled {
                reader: next.reader,
                actual_micros: Some(31),
                error: Some("provider exceeded its reserve".into()),
            },
        )
        .unwrap();
        assert_eq!(actual_over_budget(&conn, run).unwrap(), 1);
        assert_eq!(
            improvement_runs::get(&conn, run)
                .unwrap()
                .unwrap()
                .spent_micros,
            100
        );
    }
}
