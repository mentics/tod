use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::Serialize;
use tod_store::improvement_runs::{self as store, Pass, Report, Request, Run, Scope};
use tod_store::outline::repos::NodeRepo;
use uuid::Uuid;

pub fn scope(
    conn: &Connection,
    from: i64,
    to: i64,
    nodes: &[String],
    under: Option<&str>,
    platform: Option<String>,
) -> Result<Scope> {
    ensure!(from < to, "--from must precede --to");
    let repo = NodeRepo::new(conn);
    let resolve = |text: &str| -> Result<Uuid> {
        let row = match text.parse::<Uuid>() {
            Ok(id) => repo.get(id)?,
            Err(_) => repo.get_by_slug(text)?,
        };
        Ok(row.with_context(|| format!("no task named {text}"))?.id)
    };
    let under = under.map(resolve).transpose()?;
    let mut tasks = BTreeSet::new();
    if nodes.is_empty() {
        let mut stmt = conn.prepare(
            "SELECT DISTINCT n.id FROM nodes n JOIN (
                SELECT COALESCE(focus_node_id, focus_id) AS node_id FROM conversations
                 WHERE updated_at >= ?1 AND created_at < ?2 AND (?3 IS NULL OR platform = ?3)
                UNION SELECT node_id FROM node_timeline WHERE at >= ?1 AND at < ?2 AND ?3 IS NULL
                UNION SELECT node_id FROM improvement_lessons WHERE created_at >= ?1 AND created_at < ?2
                    AND (?3 IS NULL OR platform = ?3)
                UNION SELECT node_id FROM node_send_backs WHERE created_at >= ?1 AND created_at < ?2 AND ?3 IS NULL
             ) seen ON n.id = seen.node_id",
        )?;
        for bytes in stmt.query_map(params![from, to, platform], |row| row.get::<_, Vec<u8>>(0))? {
            tasks.insert(Uuid::from_slice(&bytes?)?);
        }
    } else {
        tasks = nodes
            .iter()
            .map(|name| resolve(name))
            .collect::<Result<_>>()?;
    }
    if let Some(root) = under {
        let mut stmt = conn.prepare(
            "WITH RECURSIVE descendants(id) AS (
                SELECT ?1 UNION
                SELECT e.node_id FROM outline_entries e JOIN descendants d ON e.parent_id = d.id
             ) SELECT id FROM descendants",
        )?;
        let subtree = stmt
            .query_map([root.as_bytes().to_vec()], |row| row.get::<_, Vec<u8>>(0))?
            .map(|bytes| Ok(Uuid::from_slice(&bytes?)?))
            .collect::<Result<BTreeSet<_>>>()?;
        tasks.retain(|node| subtree.contains(node));
    }
    let mut costs = tasks
        .into_iter()
        .map(|node| {
            let spend = tod_store::conversation_usage::node_cost(conn, node)?;
            Ok((node, spend.micros))
        })
        .collect::<Result<Vec<_>>>()?;
    costs.sort_by_key(|&(node, micros)| (std::cmp::Reverse(micros), node));
    Ok(Scope {
        from,
        to,
        nodes: costs.into_iter().map(|(node, _)| node).collect(),
        under,
        platform,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct Preview {
    pub request: Request,
    pub units_by_pass: BTreeMap<Pass, usize>,
    pub estimated_model_micros: i64,
    pub prior: Option<Uuid>,
    pub previously_recorded: BTreeMap<Pass, u64>,
}

pub fn preview(conn: &Connection, request: Request) -> Result<Preview> {
    let mut units_by_pass = BTreeMap::new();
    for unit in super::plan(&request) {
        *units_by_pass.entry(unit.pass).or_insert(0) += 1;
    }
    let prior = store::list(conn)?
        .into_iter()
        .find(|run| run.request == request && run.state == "complete");
    let mut previously_recorded = BTreeMap::new();
    if let Some(prior) = &prior {
        for (pass, report) in summarize(conn, prior.id)? {
            previously_recorded.insert(pass, report.known + report.new);
        }
    }
    let readers = [Pass::Attribute, Pass::Transcripts]
        .into_iter()
        .map(|pass| units_by_pass.get(&pass).copied().unwrap_or(0))
        .sum::<usize>();
    // One low-tier reader per planned model checkpoint is an estimate.
    // Actual admission prices the selected route and assembled input.
    let quote = tod_agent::price(
        &tod_agent::TokenCounts {
            cache_write: 8_000,
            output: 32_768,
            ..Default::default()
        },
        Some("haiku"),
    )
    .map_or(0, |cost| cost.micros);
    let estimated_model_micros = if prior.is_some() {
        0
    } else {
        i64::try_from(readers)?
            .saturating_mul(i64::try_from(quote)?)
            .min(request.budget_micros)
    };
    Ok(Preview {
        request,
        units_by_pass,
        estimated_model_micros,
        prior: prior.map(|run| run.id),
        previously_recorded,
    })
}

fn summarize(conn: &Connection, run: Uuid) -> Result<BTreeMap<Pass, Report>> {
    let mut by_pass = BTreeMap::<Pass, Report>::new();
    for checkpoint in store::checkpoints(conn, run)? {
        let Some(report) = checkpoint.report else {
            continue;
        };
        let total = by_pass.entry(checkpoint.unit.pass).or_default();
        total.derived += report.derived;
        total.known += report.known;
        total.new += report.new;
        total.skipped.extend(report.skipped);
        total.notes.extend(report.notes);
    }
    Ok(by_pass)
}

#[derive(Debug, Clone, Serialize)]
pub struct PatternReport {
    pub id: Uuid,
    pub title: String,
    pub status: String,
    pub known_tokens: u64,
    pub cases: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub run: Run,
    pub reports: BTreeMap<Pass, Report>,
    pub actual_over_budget_micros: i64,
    pub patterns: Vec<PatternReport>,
    pub versions: tod_store::improvement_audit::VersionComparison,
    pub audit: Vec<tod_store::improvement_audit::Entry>,
}

pub fn summary(conn: &Connection, run: Uuid) -> Result<Summary> {
    let run = store::get(conn, run)?.context("the mining job does not exist")?;
    let mut patterns = BTreeMap::<Uuid, PatternReport>::new();
    for case in tod_store::lessons::for_backfill(conn, run.id)? {
        let Some(id) = case.pattern_id else { continue };
        let pattern =
            tod_store::patterns::get(conn, id)?.context("a mined pattern has gone away")?;
        let row = patterns.entry(id).or_insert(PatternReport {
            id,
            title: pattern.title,
            status: pattern.status,
            cases: 0,
            known_tokens: 0,
        });
        row.known_tokens = row
            .known_tokens
            .saturating_add(case.attribution.cost_tokens.unwrap_or(0));
        row.cases += 1;
    }
    let mut patterns: Vec<_> = patterns.into_values().collect();
    patterns.sort_by_key(|pattern| {
        (
            std::cmp::Reverse(pattern.known_tokens),
            std::cmp::Reverse(pattern.cases),
            pattern.id,
        )
    });
    Ok(Summary {
        reports: summarize(conn, run.id)?,
        actual_over_budget_micros: tod_store::improvement_spend::actual_over_budget(conn, run.id)?,
        versions: tod_store::improvement_audit::compare_versions(conn, &run)?,
        audit: tod_store::improvement_audit::entries(conn, run.id)?,
        run,
        patterns,
    })
}
