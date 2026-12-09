//! Usage diagnostics exposed only in the operator tier.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use tod_core::session_usage_stats::{self, Range};
use tod_store::fleet::{FleetPaths, schema};
use tod_store::measures::burn::{self, UNITS_PER_MILLION};

use crate::{Invocation, args::Args};

pub fn usage(inv: &Invocation, tail: &[String]) -> Result<String> {
    let args = Args::parse(tail)?;
    let projects = args.get("--projects").map(Path::new);
    let read_time = |flag| -> Result<Option<DateTime<Utc>>> {
        args.get(flag)
            .map(|raw| {
                raw.parse()
                    .with_context(|| format!("{flag}: expected an RFC 3339 timestamp"))
            })
            .transpose()
    };
    let range = Range {
        since: read_time("--since")?,
        until: read_time("--until")?,
    };
    let by_hour = args.has("--by-hour");
    let top = args
        .get("--top")
        .map(str::parse)
        .transpose()?
        .unwrap_or(if projects.is_some() { 15 } else { 12 });
    let paths = if let Some(projects) = projects {
        ensure!(
            args.positional.is_empty(),
            "give either transcript files or --projects"
        );
        ensure!(
            range.since.is_some(),
            "--projects needs a --since timestamp"
        );
        session_usage_stats::project_session_files(projects)?
    } else {
        ensure!(
            !args.positional.is_empty(),
            "give the path to each manager transcript, or use --projects"
        );
        args.positional.iter().map(PathBuf::from).collect()
    };
    let report = session_usage_stats::compute(&paths, projects.is_some(), range, top)?;
    if inv.json {
        return Ok(serde_json::to_string(&report)?);
    }
    let mut out = format!(
        "TOTAL cost {:.1}M input-token equivalents, {} messages (Opus {:.1}M)\n",
        millions(report.total.units),
        report.total.messages,
        millions(report.total.opus_units),
    );
    for (group, row) in ranked(&report.by_group, |row| row.units) {
        writeln!(
            out,
            "  {group}: {} messages in {} files | input {} | write {} | read {} | output {} | {:.1}M",
            row.messages,
            row.files,
            row.counts.input,
            row.counts.cache_write,
            row.counts.cache_read,
            row.counts.output,
            millions(row.units)
        )?;
    }
    write_groups(
        &mut out,
        "By model",
        &report.by_model,
        |row| row.units,
        usize::MAX,
    )?;
    out.push_str("Top sessions and agents\n");
    for session in report.sessions {
        writeln!(
            out,
            "  {:.1}M | {} messages | {} | {}",
            millions(session.usage.units),
            session.usage.messages,
            session.group,
            session.label
        )?;
    }
    if by_hour {
        for (hour, groups) in report.by_hour {
            write_groups(&mut out, &hour, &groups, |units| *units, usize::MAX)?;
        }
    }
    for problem in report.problems {
        writeln!(out, "  Source problem: {problem}")?;
    }
    Ok(out)
}

pub fn burn(inv: &Invocation, tail: &[String]) -> Result<String> {
    let args = Args::parse(tail)?;
    ensure!(args.positional.is_empty(), "stats burn takes options only");
    let hours: f64 = args
        .get("--hours")
        .map(str::parse)
        .transpose()?
        .unwrap_or(6.0);
    let stop_m: f64 = args
        .get("--stop-m")
        .map(str::parse)
        .transpose()?
        .unwrap_or(10.0);
    ensure!(
        hours.is_finite() && hours > 0.0,
        "--hours must be a finite positive number"
    );
    ensure!(
        stop_m.is_finite() && stop_m >= 0.0,
        "--stop-m must be a finite nonnegative number"
    );
    let nodes: Vec<_> = args
        .get("--nodes")
        .map(|list| list.split(',').collect())
        .unwrap_or_default();
    let filter = burn::Filter {
        since_ms: tod_store::outline::uuid_blob::now_ms()
            .saturating_sub((hours * 3_600_000.0) as i64),
        node_slugs: &nodes,
        stop_units: (stop_m * UNITS_PER_MILLION) as u64,
        stop_reviews: args
            .get("--stop-reviews")
            .map(str::parse)
            .transpose()?
            .unwrap_or(6),
        top: args.get("--top").map(str::parse).transpose()?.unwrap_or(12),
    };
    let paths = FleetPaths::new(&inv.data_root)?;
    let conn = schema::open_read_connection(paths.db())?;
    let result = burn::compute(&conn, filter)?;
    if inv.json {
        return Ok(serde_json::to_string(&result)?);
    }
    let mut out = format!("Running now: {} node(s)\n", result.running.len());
    if !result.running.is_empty() {
        writeln!(out, "  {}", result.running.join(", "))?;
    }
    writeln!(
        out,
        "Window {hours:.1}h: {:.1}M total input-token equivalents",
        millions(result.units)
    )?;
    write_groups(
        &mut out,
        "By model",
        &result.by_model,
        |units| *units,
        usize::MAX,
    )?;
    write_groups(
        &mut out,
        "By protocol/model",
        &result.by_protocol_model,
        |units| *units,
        6,
    )?;
    for node in result.nodes {
        let warning = if node.burn { "BURN " } else { "" };
        writeln!(
            out,
            "  {warning}{} | {:.1}M total | {:.1}M review | {} review sessions | {} turns",
            node.node,
            millions(node.units),
            millions(node.review_units),
            node.review_sessions,
            node.turns
        )?;
    }
    Ok(out)
}

fn millions(units: u64) -> f64 {
    units as f64 / UNITS_PER_MILLION
}

fn ranked<T>(
    map: &std::collections::BTreeMap<String, T>,
    units: impl Fn(&T) -> u64,
) -> Vec<(&String, &T)> {
    let mut rows: Vec<_> = map.iter().collect();
    rows.sort_by_key(|(_, item)| std::cmp::Reverse(units(item)));
    rows
}

fn write_groups<T>(
    out: &mut String,
    heading: &str,
    map: &std::collections::BTreeMap<String, T>,
    units: impl Fn(&T) -> u64,
    limit: usize,
) -> Result<()> {
    writeln!(out, "{heading}")?;
    for (label, group) in ranked(map, &units).into_iter().take(limit) {
        writeln!(out, "  {label}: {:.1}M", millions(units(group)))?;
    }
    Ok(())
}
