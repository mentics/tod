use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;
use uuid::Uuid;

use super::{Class, entries};
use crate::improvement_runs::{self as runs, Pass, Request, Run};

#[derive(Debug, Clone, Serialize)]
pub struct PriorJob {
    pub id: Uuid,
    pub miner_version: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct VersionComparison {
    pub prior: Option<PriorJob>,
    pub new_without_prior: usize,
    pub new_same_version: usize,
    pub newer_version: usize,
    pub mechanical_defects: Vec<Uuid>,
}

pub fn compare_versions(conn: &Connection, run: &Run) -> Result<VersionComparison> {
    let current = entries(conn, run.id)?;
    let new = current
        .iter()
        .filter(|entry| matches!(entry.class, Class::New | Class::CaptureGap));
    let compatible: Vec<_> = runs::list(conn)?
        .into_iter()
        .filter(|prior| {
            (prior.created_at, prior.id) < (run.created_at, run.id)
                && prior.state == "complete"
                && prior.request.miner_version <= run.request.miner_version
                && comparable(&prior.request, &run.request)
        })
        .collect();
    let Some(prior) = compatible
        .iter()
        .find(|prior| prior.request.miner_version == run.request.miner_version)
        .or_else(|| compatible.first())
    else {
        return Ok(VersionComparison {
            new_without_prior: new.count(),
            ..Default::default()
        });
    };
    let same_version = prior.request.miner_version == run.request.miner_version;
    let previous = entries(conn, prior.id)?;
    let keys: BTreeSet<_> = previous.iter().map(|entry| entry.key.as_str()).collect();
    let new_count = new
        .filter(|entry| !keys.contains(entry.key.as_str()))
        .count();
    let mut comparison = VersionComparison {
        prior: Some(PriorJob {
            id: prior.id,
            miner_version: prior.request.miner_version,
        }),
        ..Default::default()
    };
    if same_version {
        comparison.new_same_version = new_count;
        let before = signatures(conn, prior.id)?;
        comparison.mechanical_defects = signatures(conn, run.id)?
            .into_iter()
            .filter(|(node, signature)| before.get(node).is_some_and(|old| old != signature))
            .map(|(node, _)| node)
            .collect();
    } else {
        comparison.newer_version = new_count;
    }
    Ok(comparison)
}

fn comparable(a: &Request, b: &Request) -> bool {
    a.kind == b.kind
        && a.scope.from == b.scope.from
        && a.scope.to == b.scope.to
        && a.scope.platform == b.scope.platform
        && a.scope.under == b.scope.under
        && a.scope.nodes.iter().collect::<BTreeSet<_>>() == b.scope.nodes.iter().collect()
        && a.passes.iter().collect::<BTreeSet<_>>() == b.passes.iter().collect()
        && a.imports == b.imports
}

fn signatures(conn: &Connection, run: Uuid) -> Result<BTreeMap<Uuid, String>> {
    Ok(runs::checkpoints(conn, run)?
        .into_iter()
        .filter(|unit| unit.unit.pass == Pass::Mechanical)
        .filter_map(|unit| Some((unit.unit.node?, unit.report?.mechanical_signature?)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::improvement_audit::{Attribution, record};
    use crate::improvement_runs::{ImportPaths, Kind, Op, Report, Scope, Unit};
    use crate::outline::uuid_blob::uuid_to_blob;

    #[test]
    fn distinguishes_same_miner_mechanical_drift_from_a_new_miner() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-audit-versions");
        let conn = crate::fleet::schema::open_writer_connection(&root.join("tod.db"))?;
        let node = Uuid::new_v4();
        crate::outline::repos::NodeRepo::new(&conn).create_with_id(node, "case", "Case")?;
        let complete = |version, date, fingerprint: &str, key: &str| -> Result<Run> {
            let payload = runs::execute(
                &conn,
                &Op::Start {
                    request: Request {
                        kind: Kind::Mine,
                        scope: Scope {
                            from: 10,
                            to: 100,
                            nodes: vec![node],
                            under: None,
                            platform: None,
                        },
                        passes: vec![Pass::Mechanical],
                        miner_version: version,
                        budget_micros: 0,
                        then_review: false,
                        imports: ImportPaths::default(),
                    },
                    units: vec![Unit {
                        pass: Pass::Mechanical,
                        node: Some(node),
                    }],
                },
            )?;
            let run: Uuid = serde_json::from_value(payload["id"].clone())?;
            runs::execute(&conn, &Op::Begin { run })?;
            record(
                &conn,
                run,
                node,
                key,
                "review",
                Pass::Mechanical,
                20,
                None,
                Attribution::default(),
            )?;
            let unit = runs::pending(&conn, run)?.unwrap().id;
            runs::execute(
                &conn,
                &Op::Finish {
                    run,
                    unit,
                    report: Report {
                        mechanical_signature: Some(fingerprint.into()),
                        ..Default::default()
                    },
                    spent_micros: 0,
                },
            )?;
            conn.execute(
                "UPDATE improvement_runs SET created_at = ?2 WHERE id = ?1",
                rusqlite::params![uuid_to_blob(run), date],
            )?;
            Ok(runs::get(&conn, run)?.unwrap())
        };
        let original = complete(7, 100_i64, "alpha", "finding:old")?;
        let same = complete(7, 200_i64, "beta", "finding:changed")?;
        let newer = complete(8, 300_i64, "gamma", "finding:new")?;
        assert_eq!(compare_versions(&conn, &original)?.new_without_prior, 1);
        let same = compare_versions(&conn, &same)?;
        assert_eq!(same.new_same_version, 1);
        assert_eq!(same.mechanical_defects, vec![node]);
        let newer = compare_versions(&conn, &newer)?;
        assert_eq!(newer.newer_version, 1);
        assert!(newer.mechanical_defects.is_empty());
        Ok(())
    }
}
