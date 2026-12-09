//! The operator's windowed spend and review-session thresholds.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;
use tod_agent::TokenCounts;

/// Weighted units in twentieths of an input token. Historical usage without
/// a cache write duration uses the five-minute rate.
pub fn equivalent_units(counts: &TokenCounts) -> u64 {
    let one_hour = counts.cache_write_1h.min(counts.cache_write);
    counts.input * 20
        + (counts.cache_write - one_hour) * 25
        + one_hour * 40
        + counts.cache_read * 2
        + counts.output * 100
}

pub const UNITS_PER_MILLION: f64 = 20_000_000.0;

#[derive(Serialize)]
pub struct NodeSpend {
    pub node: String,
    pub units: u64,
    pub review_units: u64,
    pub review_sessions: usize,
    pub turns: u64,
    pub burn: bool,
}

#[derive(Default, Serialize)]
pub struct Burn {
    pub running: Vec<String>,
    pub units: u64,
    pub by_model: BTreeMap<String, u64>,
    pub by_protocol_model: BTreeMap<String, u64>,
    pub nodes: Vec<NodeSpend>,
}

pub struct Filter<'a> {
    pub since_ms: i64,
    pub node_slugs: &'a [&'a str],
    pub stop_units: u64,
    pub stop_reviews: usize,
    pub top: usize,
}

#[derive(Default)]
struct NodeTotal {
    units: u64,
    review_units: u64,
    reviews: BTreeSet<Vec<u8>>,
    turns: u64,
}

pub fn compute(conn: &Connection, f: Filter<'_>) -> Result<Burn> {
    let mut stmt = conn.prepare(
        "SELECT n.slug, c.id, c.protocol, COALESCE(u.model, c.model, '?'),
                COUNT(*), SUM(u.input), SUM(u.cache_read), SUM(u.cache_write), SUM(u.output)
         FROM conversation_usage u JOIN conversations c ON c.id = u.conversation_id
         LEFT JOIN nodes n ON n.id = COALESCE(c.focus_node_id, c.focus_id)
         WHERE u.at_ms >= ?1 GROUP BY 1,2,3,4",
    )?;
    let mut rows = stmt.query(params![f.since_ms])?;
    let mut totals = BTreeMap::<String, NodeTotal>::new();
    let mut out = Burn::default();
    while let Some(row) = rows.next()? {
        let slug: Option<String> = row.get(0)?;
        let node = slug.as_deref().unwrap_or("?");
        if !f.node_slugs.is_empty() && !f.node_slugs.contains(&node) {
            continue;
        }
        let protocol: String = row.get(2)?;
        let model: String = row.get(3)?;
        let model = model_family(&model);
        let units = equivalent_units(&TokenCounts {
            input: row.get(5)?,
            cache_read: row.get(6)?,
            cache_write: row.get(7)?,
            output: row.get(8)?,
            ..TokenCounts::default()
        });
        out.units += units;
        *out.by_model.entry(model.into()).or_default() += units;
        *out.by_protocol_model
            .entry(format!("{protocol}/{model}"))
            .or_default() += units;

        let total = totals.entry(node.into()).or_default();
        total.units += units;
        total.turns += row.get::<_, u64>(4)?;
        if protocol == "review" {
            total.review_units += units;
            total.reviews.insert(row.get(1)?);
        }
    }
    out.nodes = totals
        .into_iter()
        .map(|(node, total)| NodeSpend {
            node,
            units: total.units,
            review_units: total.review_units,
            review_sessions: total.reviews.len(),
            turns: total.turns,
            burn: total.units >= f.stop_units || total.reviews.len() >= f.stop_reviews,
        })
        .collect();
    out.nodes.sort_by_key(|node| std::cmp::Reverse(node.units));
    out.nodes.truncate(f.top);
    let mut running = conn.prepare(
        "SELECT n.slug FROM run_state r JOIN nodes n ON n.id = r.node_id
         WHERE r.phase IN ('starting','working') ORDER BY r.since",
    )?;
    out.running = running
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

fn model_family(model: &str) -> &str {
    ["opus", "sonnet", "haiku"]
        .into_iter()
        .find(|family| model.contains(family))
        .or_else(|| model.split_whitespace().next())
        .unwrap_or("?")
}
