use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::{Connection, OpenFlags, params};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tod_store::fleet::FleetStore;
use tod_store::github::{NodePr, NodePrRepo, parse_pr_link};
use tod_store::improvement_cases::{
    self, Evidence as ReplayEvidence, Finding as ReplayFinding, Pin,
};
use tod_store::improvement_import::{Artifact, Content, Entry, Import};
use tod_store::improvement_runs::{Run, Scope};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::outside_findings::{Finding, THREAD};
use uuid::Uuid;

use super::CompletedUnit;
use crate::era::Eras;

pub fn import(fleet: &FleetStore, run: &Run) -> Result<CompletedUnit> {
    let scope = &run.request.scope;
    let paths = &run.request.imports;
    let eras = Eras::load()?;
    let (links, tasks) = fleet.read(|conn| {
        let mut links = HashMap::new();
        let mut tasks = HashMap::new();
        let prs = NodePrRepo::new(conn);
        for node in &scope.nodes {
            let links_for_node = prs
                .links(*node)?
                .iter()
                .filter_map(|link| parse_pr_link(link))
                .collect::<Vec<_>>();
            if !links_for_node.is_empty() {
                links.insert(*node, links_for_node);
            }
            let repo = tod_store::outline::repos::NodeRepo::new(conn);
            if let Some(row) = repo.get(*node)? {
                tasks.insert(row.slug, *node);
            }
            tasks.insert(node.to_string(), *node);
        }
        Ok((links, tasks))
    })?;
    let mut pending = Pending {
        eras: &eras,
        scope,
        rows: Vec::new(),
        skipped: Vec::new(),
    };
    if scope.platform.is_some() {
        pending.skipped.push(
            "legacy import sources have no execution platform; omitted for this platform filter"
                .into(),
        );
    } else {
        if let Some(path) = &paths.greptile {
            let state = match &paths.greptile_state {
                Some(path) => match std::fs::read_to_string(path)
                    .with_context(|| format!("reading Greptile state {}", path.display()))
                    .and_then(|text| Ok(serde_json::from_str(&text)?))
                {
                    Ok(saved) => saved,
                    Err(error) => {
                        pending
                            .skipped
                            .push(format!("Greptile verdicts and analyses: {error:#}"));
                        Value::Null
                    }
                },
                None => {
                    pending
                        .skipped
                        .push("Greptile verdicts and analyses: no state.json path supplied".into());
                    Value::Null
                }
            };
            if let Err(error) = read_greptile(path, &state, &links, &mut pending) {
                pending.skipped.push(format!("Greptile: {error:#}"));
            }
        } else {
            pending
                .skipped
                .push("Greptile findings: no database path supplied".into());
        }
        if let Some(path) = &paths.gaps {
            if let Err(error) = read_gaps(path, &tasks, &mut pending) {
                pending.skipped.push(format!("shepherd gaps: {error:#}"));
            }
        } else {
            pending
                .skipped
                .push("shepherd gaps: no ledger database path supplied".into());
        }
        if let Some(path) = &paths.reviews {
            match paths.reviews_node {
                Some(node) if scope.nodes.contains(&node) => {
                    if let Err(error) = read_reviews(path, node, &mut pending) {
                        pending
                            .skipped
                            .push(format!("shepherd open findings: {error:#}"));
                    }
                }
                _ => pending
                    .skipped
                    .push("shepherd open findings: no in-scope owner task supplied".into()),
            }
        } else {
            pending
                .skipped
                .push("shepherd open findings: no reviews.md path supplied".into());
        }
    }
    for path in &paths.prose_logs {
        pending
            .skipped
            .push(format!("{}: unparsed prose log", path.display()));
    }
    if paths.prose_logs.is_empty() {
        pending
            .skipped
            .push("the legacy prose logs were not read".into());
    }
    let report = fleet.interview(
        ACTOR_USER,
        InterviewCommand::RecordImprovementImport(Import {
            run: run.id,
            entries: pending.rows,
            skipped: pending.skipped,
        }),
    )?;
    Ok(CompletedUnit {
        report: serde_json::from_value(report)?,
        spent_micros: 0,
    })
}

struct Pending<'a> {
    eras: &'a Eras,
    scope: &'a Scope,
    rows: Vec<Entry>,
    skipped: Vec<String>,
}

impl Pending<'_> {
    fn record(&mut self, node: Uuid, at: i64, key: String, content: Content) {
        if !(self.scope.from..self.scope.to).contains(&at) {
            return;
        }
        if let Some(era) = self.eras.at(at) {
            self.rows.push(Entry {
                node,
                at,
                era: era.into(),
                key,
                content,
            });
        } else {
            self.skipped
                .push(format!("{key}: no tod era includes {at}"));
        }
    }
}

fn external_db(path: &Path) -> Result<Connection> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {} read-only", path.display()))
}

#[derive(Deserialize)]
struct Greptile {
    body: String,
    raw_body: Option<String>,
    path: Option<String>,
    line: Option<i64>,
    original_line: Option<i64>,
    original_commit: Option<String>,
    diff_key: Option<String>,
    #[serde(default)]
    outcome: Value,
    #[serde(default)]
    resolution: Value,
}

fn read_greptile(
    path: &Path,
    state: &Value,
    links: &HashMap<Uuid, Vec<NodePr>>,
    out: &mut Pending<'_>,
) -> Result<()> {
    let conn = external_db(path)?;
    let has_prs: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'prs' AND type = 'table')",
        [],
        |row| row.get(0),
    )?;
    let mut stmt = conn.prepare("SELECT id, pr_key, created_at, status, data FROM findings
        WHERE created_at IS NULL OR (julianday(created_at) >= julianday(?1) AND julianday(created_at) < julianday(?2))
        ORDER BY created_at, id")?;
    let from = DateTime::<Utc>::from_timestamp_millis(out.scope.from)
        .context("invalid Greptile start time")?
        .to_rfc3339();
    let to = DateTime::<Utc>::from_timestamp_millis(out.scope.to)
        .context("invalid Greptile end time")?
        .to_rfc3339();
    let records = stmt.query_map(params![from, to], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, String>(4)?,
        ))
    })?;
    for record in records {
        let (id, key, at, status, raw) = record?;
        let Some(pr) = parse_pr_link(&key) else {
            out.skipped
                .push(format!("Greptile {id}: invalid pull request {key}"));
            continue;
        };
        let matching: Vec<_> = links
            .iter()
            .filter_map(|(&node, prs)| {
                prs.iter()
                    .find(|link| link.same_as(&pr))
                    .map(|link| (node, link))
            })
            .collect();
        if matching.is_empty() {
            continue;
        }
        let Some(at) = at.as_deref().and_then(timestamp) else {
            out.skipped
                .push(format!("Greptile {id}: missing finding time"));
            continue;
        };
        let data: Greptile = match serde_json::from_str(&raw) {
            Ok(data) => data,
            Err(error) => {
                out.skipped
                    .push(format!("Greptile {id}: invalid finding data: {error}"));
                continue;
            }
        };
        let archived = state
            .get("findings")
            .and_then(|findings| findings.get(id.to_string()));
        let mut saved = artifacts(id, archived, out);
        if !data.resolution.is_null() {
            let resolution = serde_json::json!({ "status": status, "resolution": data.resolution });
            saved.push(artifact("resolution", at, resolution)?);
        }
        let replay = if status.as_deref() == Some("fixed")
            && matches!(
                data.resolution["confidence"].as_str(),
                Some("medium" | "high")
            ) {
            match fixed_case(path, &pr, &data) {
                Ok(case) => Some(case),
                Err(error) => {
                    out.skipped
                        .push(format!("Greptile {id} replay evidence: {error:#}"));
                    None
                }
            }
        } else {
            None
        };
        let evidence = Finding {
            github_id: format!("greptile:{id}"),
            kind: THREAD.into(),
            author: Some("greptile".into()),
            author_kind: Some("Bot".into()),
            path: data.path,
            line: data.original_line.or(data.line),
            body: data.raw_body.unwrap_or(data.body),
            created_at: Some(at),
            resolved: data.outcome["is_resolved"].as_bool(),
            source_problem: None,
        };
        for (node, link) in matching {
            out.record(
                node,
                at,
                format!("greptile:{id}"),
                Content::Outside {
                    pr: link.url.clone(),
                    finding: evidence.clone(),
                    artifacts: saved.clone(),
                    replay: replay.clone(),
                },
            );
        }
    }
    if has_prs {
        read_clean_prs(&conn, links, out)?;
    }
    Ok(())
}

fn fixed_case(db: &Path, pr: &NodePr, data: &Greptile) -> Result<ReplayEvidence> {
    let key = data
        .diff_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .context("missing archived diff key")?;
    let digest = sha1::Sha1::digest(key.as_bytes());
    let diff = db
        .parent()
        .context("archived db has no parent directory")?
        .join("cache/diffs")
        .join(format!("{digest:x}.json"));
    let diff: Value = serde_json::from_slice(
        &std::fs::read(&diff).with_context(|| format!("reading {}", diff.display()))?,
    )?;
    let base = diff["merge_base"]
        .as_str()
        .context("archived diff has no merge base")?;
    let head = data
        .original_commit
        .as_deref()
        .context("finding has no reviewed commit")?;
    let path = data.path.as_ref().context("finding has no path")?;
    let evidence = ReplayEvidence {
        repositories: BTreeMap::from([(
            String::new(),
            Pin {
                repository: format!("{}/{}", pr.owner, pr.repo),
                base: base.into(),
                head: head.into(),
            },
        )]),
        platform: None,
        brief: format!("Review {}", pr.url),
        expected: vec![ReplayFinding {
            path: path.clone(),
            line: data.original_line.or(data.line),
            summary: data.body.clone(),
        }],
    };
    evidence.validate()?;
    Ok(evidence)
}

fn read_clean_prs(
    conn: &Connection,
    links: &HashMap<Uuid, Vec<NodePr>>,
    out: &mut Pending<'_>,
) -> Result<()> {
    let mut statement = conn.prepare(
        "SELECT key, merged_at, info FROM prs p WHERE reviewed = 1
         AND julianday(merged_at) >= julianday(?1) AND julianday(merged_at) < julianday(?2)
         AND NOT EXISTS (SELECT 1 FROM findings f WHERE f.pr_key = p.key)
         ORDER BY merged_at, key",
    )?;
    let from =
        DateTime::<Utc>::from_timestamp_millis(out.scope.from).context("invalid import start")?;
    let to = DateTime::<Utc>::from_timestamp_millis(out.scope.to).context("invalid import end")?;
    let mut rows = statement.query(params![from.to_rfc3339(), to.to_rfc3339()])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let at: Option<String> = row.get(1)?;
        let (Some(pr), Some(at)) = (parse_pr_link(&key), at.as_deref().and_then(timestamp)) else {
            continue;
        };
        if !(out.scope.from..out.scope.to).contains(&at) {
            continue;
        }
        let matching = links
            .iter()
            .filter(|(_, prs)| prs.iter().any(|link| link.same_as(&pr)))
            .map(|(node, _)| *node)
            .collect::<Vec<_>>();
        if matching.is_empty() {
            continue;
        }
        let info: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let (Some(base), Some(head)) = (info["base_oid"].as_str(), info["head_oid"].as_str())
        else {
            out.skipped
                .push(format!("clean PR {key}: missing source revisions"));
            continue;
        };
        let reviewed_head = info["greptile_reviews"].as_array().is_some_and(|reviews| {
            reviews
                .iter()
                .any(|review| review["commit"].as_str() == Some(head))
        });
        if !reviewed_head
            || !improvement_cases::full_commit(base)
            || !improvement_cases::full_commit(head)
        {
            out.skipped
                .push(format!("clean PR {key}: no exact reviewed head and base"));
            continue;
        }
        let evidence = ReplayEvidence {
            repositories: BTreeMap::from([(
                String::new(),
                Pin {
                    repository: format!("{}/{}", pr.owner, pr.repo),
                    base: base.into(),
                    head: head.into(),
                },
            )]),
            platform: None,
            brief: info["title"].as_str().unwrap_or("Review the task").into(),
            expected: Vec::new(),
        };
        for node in matching {
            out.record(
                node,
                at,
                format!("greptile-clean:{key}"),
                Content::Replay {
                    evidence: evidence.clone(),
                },
            );
        }
    }
    Ok(())
}

fn artifacts(id: i64, value: Option<&Value>, out: &mut Pending<'_>) -> Vec<Artifact> {
    let mut artifacts = Vec::new();
    let Some(value) = value else { return artifacts };
    for (field, kind) in [("validations", "verdict"), ("analyses", "analysis")] {
        let Some(records) = value[field].as_array() else {
            continue;
        };
        for record in records {
            let Some(at) = record.get("at").and_then(Value::as_str).and_then(timestamp) else {
                out.skipped
                    .push(format!("Greptile {id}: {kind} has no valid date"));
                continue;
            };
            if (out.scope.from..out.scope.to).contains(&at) {
                match artifact(kind, at, record.clone()) {
                    Ok(entry) => artifacts.push(entry),
                    Err(error) => out.skipped.push(format!("Greptile {id}: {error:#}")),
                }
            }
        }
    }
    artifacts
}

fn artifact(kind: &str, at: i64, data: Value) -> Result<Artifact> {
    let digest = Sha256::digest(serde_json::to_vec(&(kind, at, &data))?);
    Ok(Artifact {
        key: format!("{kind}:{digest:x}"),
        kind: kind.into(),
        data,
        at,
    })
}

fn read_gaps(path: &Path, tasks: &HashMap<String, Uuid>, out: &mut Pending<'_>) -> Result<()> {
    let conn = external_db(path)?;
    let mut stmt = conn.prepare(
        "SELECT g.id, g.signature, g.summary, g.created_at, n.node_id
         FROM gaps g LEFT JOIN gap_nodes n ON n.gap_id = g.id
         WHERE g.status IN ('open','fixing','verified')
           AND (g.created_at IS NULL OR (g.created_at >= ?1 AND g.created_at < ?2)) ORDER BY g.id",
    )?;
    let rows = stmt.query_map(
        params![out.scope.from as f64 / 1000.0, out.scope.to as f64 / 1000.0],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<f64>>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        },
    )?;
    for row in rows {
        let (id, signature, summary, at, node) = row?;
        let Some(node) = node else {
            out.skipped
                .push(format!("shepherd gap {id}: no linked task"));
            continue;
        };
        let Some(&node) = tasks.get(&node) else {
            continue;
        };
        let Some(at) = at
            .filter(|value| value.is_finite())
            .map(|value| (value * 1000.0).round() as i64)
        else {
            out.skipped
                .push(format!("shepherd gap {id}: no creation time"));
            continue;
        };
        let summary = summary
            .filter(|text| !text.trim().is_empty())
            .unwrap_or(signature);
        out.record(
            node,
            at,
            format!("shepherd-gap:{id}:{node}"),
            Content::OpenFinding {
                target: "tod code".into(),
                summary,
            },
        );
    }
    Ok(())
}

fn read_reviews(path: &Path, node: Uuid, out: &mut Pending<'_>) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let open = text
        .lines()
        .skip_while(|line| line.trim() != "## Open findings")
        .skip(1)
        .take_while(|line| !line.starts_with("## "));
    let mut entries = Vec::<String>::new();
    for line in open {
        if let Some(body) = line.strip_prefix("- ") {
            entries.push(body.trim().to_string());
        } else if line.starts_with("  ")
            && let Some(entry) = entries.last_mut()
        {
            entry.push(' ');
            entry.push_str(line.trim());
        }
    }
    for entry in entries {
        let date = entry
            .strip_prefix('(')
            .and_then(|prefix| prefix.get(..10))
            .and_then(date_midnight);
        let Some(at) = date else {
            out.skipped
                .push("shepherd open finding has no dated heading".into());
            continue;
        };
        let id = Sha256::digest(entry.as_bytes());
        out.record(
            node,
            at,
            format!("shepherd-review:{id:x}:{node}"),
            Content::OpenFinding {
                target: "shepherd procedure".into(),
                summary: entry,
            },
        );
    }
    Ok(())
}

fn date_midnight(value: &str) -> Option<i64> {
    Some(
        NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .ok()?
            .and_hms_opt(0, 0, 0)?
            .and_utc()
            .timestamp_millis(),
    )
}

fn timestamp(value: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|time| time.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::improvement_runs::{self, ImportPaths, Kind, Pass, Request};
    use tod_store::outline::repos::NodeRepo;

    #[test]
    fn replay_uses_the_original_commit_and_archived_merge_base() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-replay-archived-diff");
        let db = root.join("greptile.db");
        let pr = NodePr::new("co", "tool", 4);
        let head = "a".repeat(40);
        let base = "b".repeat(40);
        let diff_key = format!("co/tool@{}...{head}", "c".repeat(40));
        let digest = sha1::Sha1::digest(diff_key.as_bytes());
        let cache = root.join("cache/diffs");
        std::fs::create_dir_all(&cache)?;
        std::fs::write(
            cache.join(format!("{digest:x}.json")),
            serde_json::to_vec(&serde_json::json!({"merge_base": base}))?,
        )?;
        let data: Greptile = serde_json::from_value(serde_json::json!({
            "body": "Check the result", "path": "src/input.rs", "original_line": 7,
            "original_commit": head, "diff_key": diff_key,
        }))?;
        let case = fixed_case(&db, &pr, &data)?;
        assert_eq!(case.repositories[""].base, base);
        assert_eq!(case.repositories[""].head, head);
        assert_eq!(case.expected[0].line, Some(7));
        Ok(())
    }

    #[test]
    fn imports_scoped_external_evidence_and_keeps_archived_verdicts_once() {
        let root = tod_test_util::scratch_dir("tod-mining-import");
        let node = Uuid::new_v4();
        let from = date_midnight("2026-12-01").unwrap();
        let to = date_midnight("2026-12-04").unwrap();
        let pr = NodePr::new("co", "tool", 4);
        {
            let conn =
                tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
            NodeRepo::new(&conn)
                .create_with_id(node, "import-task", "Import task")
                .unwrap();
            NodePrRepo::new(&conn).add(node, &pr).unwrap();
        }
        let greptile = root.join("greptile.db");
        {
            let conn = Connection::open(&greptile).unwrap();
            conn.execute_batch("CREATE TABLE findings (id INTEGER, pr_key TEXT, created_at TEXT, status TEXT, data TEXT);").unwrap();
            let data = serde_json::json!({"body":"Check these inputs","path":"src/input.rs",
                "line":7,"outcome":{"is_resolved":true},"resolution":{"status":"fixed"}});
            conn.execute(
                "INSERT INTO findings VALUES (9, 'co/tool#4', '2026-12-02T10:00:00Z', 'fixed', ?1)",
                [data.to_string()],
            )
            .unwrap();
            conn.execute("INSERT INTO findings VALUES (10, 'co/other#5', '2026-12-02T10:00:00Z', 'fixed', 'untouched')", []).unwrap();
        }
        let state = root.join("state.json");
        std::fs::write(&state, r#"{"findings":{"9":{"validations":[{"at":"2026-12-03T10:00:00Z","verdict":"missed","surface":"old"}]}}}"#).unwrap();
        let gaps = root.join("ledger.db");
        {
            let conn = Connection::open(&gaps).unwrap();
            conn.execute_batch("CREATE TABLE gaps (id INTEGER, signature TEXT, summary TEXT, status TEXT, created_at REAL);
                CREATE TABLE gap_nodes (gap_id INTEGER, node_id TEXT);").unwrap();
            conn.execute(
                "INSERT INTO gaps VALUES (2, 'timeout', 'A named gap', 'open', ?1)",
                [from as f64 / 1000.0],
            )
            .unwrap();
            conn.execute("INSERT INTO gap_nodes VALUES (2, ?1)", [node.to_string()])
                .unwrap();
        }
        let reviews = root.join("reviews.md");
        std::fs::write(&reviews, "# Reviews\n## Open findings\n- (2026-12-02) Verify the task state.\n  Keep its evidence.\n## Transcripts reviewed\n- Not a finding\n").unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        let request = Request {
            kind: Kind::Mine,
            scope: Scope {
                from,
                to,
                nodes: vec![node],
                under: None,
                platform: None,
            },
            passes: vec![Pass::Import],
            miner_version: 0,
            budget_micros: 0,
            then_review: false,
            imports: ImportPaths {
                greptile: Some(greptile),
                greptile_state: Some(state),
                gaps: Some(gaps),
                reviews: Some(reviews),
                reviews_node: Some(node),
                prose_logs: vec![root.join("history.md")],
            },
        };
        let run = || {
            let job = super::super::start(&fleet, request.clone()).unwrap();
            assert!(super::super::run_next(&fleet, |run, _| import(&fleet, run)).unwrap());
            fleet
                .read(|conn| {
                    Ok(improvement_runs::checkpoints(conn, job)?
                        .remove(0)
                        .report
                        .unwrap())
                })
                .unwrap()
        };
        let first = run();
        assert_eq!((first.derived, first.new), (5, 5), "{first:?}");
        assert_eq!(first.skipped.len(), 1);
        assert!(first.skipped[0].contains("unparsed prose log"));
        let again = run();
        assert_eq!((again.known, again.new), (5, 0), "{again:?}");
        let text = fleet
            .read(|conn| {
                Ok(conn.query_row(
                    "SELECT data FROM improvement_import_artifacts WHERE kind = 'verdict'",
                    [],
                    |row| row.get::<_, String>(0),
                )?)
            })
            .unwrap();
        assert!(text.contains("missed"), "{text}");
    }
}
