use anyhow::{Context, Result, ensure};
use std::fmt::Write as _;
use std::path::PathBuf;
use tod_core::miner::{self, MINER_VERSION};
use tod_store::improvement_runs::{self as store, ImportPaths, Kind, Op, Pass, Request};
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use uuid::Uuid;

use crate::{Invocation, args::Args, operator};

pub(crate) fn run(inv: Invocation, env: operator::Env) -> Result<String> {
    operator::refuse_agent_session("mining history", env)?;
    let args = Args::parse(&inv.rest[1..])?;
    let positions: Vec<_> = args.positional.iter().map(String::as_str).collect();
    let writer = || tod_core::interview::client::InterviewClient::new(&inv.data_root, ACTOR_USER);
    match positions.as_slice() {
        [] => {}
        ["status"] => return list(&inv),
        ["status", run] => return status(&inv, run.parse()?),
        ["stop", run] => {
            let run = run.parse()?;
            writer().interview(InterviewCommand::ImprovementRun(Op::Stop { run }))?;
            return status(&inv, run);
        }
        ["resume", run] => {
            let run = run.parse()?;
            writer().interview(InterviewCommand::ImprovementRun(Op::Resume { run }))?;
            return status(&inv, run);
        }
        _ => anyhow::bail!("use improve mine --help for mining commands"),
    }

    let dry = args.has("--dry-run");
    let from = date(args.require("--from")?)?;
    let to = date(args.require("--to")?)?;
    let nodes = args
        .get_all("--node")
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let under = args.get("--under");
    let platform = args
        .get("--platform")
        .map(|name| {
            ensure!(
                matches!(name, "claude" | "codex"),
                "--platform requires claude or codex"
            );
            Ok(tod_store::platform_storage(
                tod_store::parse_platform(name).context("the requested platform is unavailable")?,
            )
            .to_string())
        })
        .transpose()?;
    let passes = match args.get("--passes") {
        Some(raw) => raw
            .split(',')
            .map(|name| {
                Pass::ALL
                    .into_iter()
                    .find(|pass| pass.label() == name.trim())
                    .with_context(|| format!("unknown mining pass {name:?}"))
            })
            .collect::<Result<Vec<_>>>()?,
        None => Pass::ALL.to_vec(),
    };
    let passes: Vec<_> = Pass::ALL
        .into_iter()
        .filter(|pass| passes.contains(pass))
        .collect();
    let budget_micros = args.get("--budget").map(dollars).transpose()?.unwrap_or(0);
    let then_review = match args.get("--then") {
        Some("review") => true,
        None => false,
        _ => anyhow::bail!("--then requires review"),
    };
    let path = |flag| args.get(flag).map(std::path::absolute).transpose();
    let imports = ImportPaths {
        greptile: path("--greptile-db")?,
        greptile_state: path("--greptile-state")?,
        gaps: path("--gaps-db")?,
        reviews: path("--reviews-file")?,
        reviews_node: args.get("--reviews-node").map(str::parse).transpose()?,
        prose_logs: args
            .get_all("--prose-log")
            .into_iter()
            .map(std::path::absolute)
            .collect::<std::io::Result<Vec<PathBuf>>>()?,
    };
    let scope =
        writer().read_existing(|conn| miner::scope(conn, from, to, &nodes, under, platform))?;
    if let Some(node) = imports.reviews_node {
        ensure!(
            scope.nodes.contains(&node),
            "--reviews-node must name a task in the mining scope"
        );
    }
    let request = Request {
        kind: Kind::Mine,
        scope,
        passes,
        miner_version: MINER_VERSION,
        budget_micros,
        then_review,
        imports,
    };
    if dry {
        let preview = writer().read_existing(|conn| miner::preview(conn, request))?;
        if inv.json {
            return Ok(serde_json::to_string(&preview)?);
        }
        let mut out = format!(
            "Mining preview for {} task(s)\n",
            preview.request.scope.nodes.len()
        );
        for (pass, units) in preview.units_by_pass {
            let _ = writeln!(out, "- {}: {units} unit(s)", pass.label());
        }
        let _ = writeln!(
            out,
            "Estimated model spend up to {}",
            display_dollars(preview.estimated_model_micros)
        );
        if let Some(run) = preview.prior {
            let _ = writeln!(
                out,
                "Completed matching run {run}. Evidence already recorded:"
            );
            for (pass, known) in preview.previously_recorded {
                let _ = writeln!(out, "- {}: {known} known", pass.label());
            }
        }
        return Ok(out.trim_end().into());
    }
    let units = miner::plan(&request);
    let out = writer().interview(InterviewCommand::ImprovementRun(Op::Start {
        request,
        units,
    }))?;
    if inv.json {
        return Ok(serde_json::to_string(&out)?);
    }
    let id: Uuid = serde_json::from_value(out["id"].clone())
        .context("the writer did not return a mining job")?;
    Ok(format!("mining job {id}"))
}

fn list(inv: &Invocation) -> Result<String> {
    let runs = inv.client().read_existing(store::list)?;
    if inv.json {
        return Ok(serde_json::to_string(&runs)?);
    }
    Ok(runs
        .iter()
        .map(|run| {
            format!(
                "{}  {}  {} task(s)  {} accounted",
                run.id,
                run.state,
                run.request.scope.nodes.len(),
                display_dollars(run.spent_micros)
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

fn status(inv: &Invocation, id: Uuid) -> Result<String> {
    let report = inv
        .client()
        .read_existing(|conn| miner::summary(conn, id))?;
    if inv.json {
        return Ok(serde_json::to_string(&report)?);
    }
    let mut out = format!(
        "Audit count: {}\nMining job {} ({}) · {} of {} accounted\n",
        report.run.audit_count,
        report.run.id,
        report.run.state,
        display_dollars(report.run.spent_micros),
        display_dollars(report.run.request.budget_micros)
    );
    if let Some(error) = &report.run.error {
        let _ = writeln!(out, "{error}");
    }
    if report.actual_over_budget_micros > 0 {
        let _ = writeln!(
            out,
            "Provider overrun {}",
            display_dollars(report.actual_over_budget_micros)
        );
    }
    if let Some(prior) = &report.versions.prior {
        let _ = writeln!(
            out,
            "Compared with mining job {} (miner v{})",
            prior.id, prior.miner_version
        );
        let _ = writeln!(
            out,
            "New evidence with the same miner: {}",
            report.versions.new_same_version
        );
        let _ = writeln!(
            out,
            "New evidence with a newer miner: {}",
            report.versions.newer_version
        );
    } else {
        let _ = writeln!(
            out,
            "No comparable earlier job. Newly derived audit observations: {}",
            report.versions.new_without_prior
        );
    }
    for task in &report.versions.mechanical_defects {
        let _ = writeln!(
            out,
            "Miner defect: mechanical evidence differs at the same version on task {task}"
        );
    }
    let mut comparable = 0usize;
    let mut unstable = 0usize;
    for entry in report.audit {
        if entry.comparable() {
            comparable += 1;
        }
        if entry.class == tod_store::improvement_audit::Class::Unstable {
            unstable += 1;
        }
        if entry.class.is_finding() {
            let _ = writeln!(
                out,
                "  {} · {} · {}",
                entry.class.label(),
                entry.pass,
                entry.key
            );
        }
    }
    if comparable > 0 {
        let rate = 100.0 * unstable as f64 / comparable as f64;
        let _ = writeln!(
            out,
            "Instability: {unstable}/{comparable} comparable observations ({rate:.1}%)"
        );
    }
    for (pass, result) in report.reports {
        let _ = writeln!(
            out,
            "{}: {} derived, {} known, {} new",
            pass.label(),
            result.derived,
            result.known,
            result.new
        );
        for reason in result.skipped {
            let _ = writeln!(out, "  unread: {reason}");
        }
        for note in result.notes {
            let _ = writeln!(out, "  {note}");
        }
    }
    for pattern in report.patterns {
        let _ = writeln!(
            out,
            "Pattern {} · {} · {} · {} case(s), {} known tokens",
            pattern.id, pattern.title, pattern.status, pattern.cases, pattern.known_tokens
        );
    }
    if let Some(nodes) = report.run.review_nodes {
        for node in nodes {
            let _ = writeln!(out, "Process review {node}");
        }
    }
    Ok(out.trim_end().into())
}

fn date(raw: &str) -> Result<i64> {
    if let Ok(date) = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Ok(date
            .and_time(chrono::NaiveTime::MIN)
            .and_utc()
            .timestamp_millis());
    }
    Ok(chrono::DateTime::parse_from_rfc3339(raw)
        .with_context(|| format!("invalid date {raw}: use YYYY-MM-DD or RFC3339"))?
        .timestamp_millis())
}

fn dollars(raw: &str) -> Result<i64> {
    let (whole, fractional) = raw.split_once('.').unwrap_or((raw, ""));
    ensure!(
        !whole.is_empty()
            && whole.bytes().all(|byte| byte.is_ascii_digit())
            && fractional.len() <= 6
            && fractional.bytes().all(|byte| byte.is_ascii_digit()),
        "--budget needs a nonnegative dollar amount with at most six decimal places"
    );
    let whole: i64 = whole.parse()?;
    let fractional: i64 = format!("{fractional:0<6}").parse()?;
    whole
        .checked_mul(1_000_000)
        .and_then(|micros| micros.checked_add(fractional))
        .context("the mining budget is too large")
}

fn display_dollars(micros: i64) -> String {
    format!("${}.{:06}", micros / 1_000_000, micros % 1_000_000)
}
