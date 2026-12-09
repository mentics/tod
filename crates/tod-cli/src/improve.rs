use anyhow::{Context, Result};
use tod_store::{
    interview::InterviewCommand,
    patterns::{self, Sort},
};
use uuid::Uuid;

use crate::{Invocation, args::Args};

pub(crate) const USAGE: &str = "\
tod-cli improve — persistent process improvement

COMMANDS:
    patterns [--status <STATUS>] [--target <TARGET>]
    pattern show <PATTERN>
    pattern assign <LESSON> <PATTERN>
    pattern new <LESSON> --target <TARGET> --cause <CAUSE> --title <TITLE>
    pattern merge <FROM> <INTO>
";

pub(crate) fn run(inv: Invocation, env: crate::operator::Env) -> Result<String> {
    if inv.rest.is_empty()
        || inv
            .rest
            .iter()
            .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        return Ok(USAGE.trim_end().into());
    }
    let args = Args::parse(&inv.rest)?;
    let positional: Vec<_> = args.positional.iter().map(String::as_str).collect();
    let op = match positional.as_slice() {
        ["patterns"] => return list(&inv, &args),
        ["pattern", "show", id] => return show(&inv, id.parse()?),
        ["pattern", "assign", lesson, pattern] => Sort::Assign {
            lesson: lesson.parse()?,
            pattern: pattern.parse()?,
        },
        ["pattern", "new", lesson] => Sort::New {
            lesson: lesson.parse()?,
            target: args.require("--target")?.into(),
            cause: args.require("--cause")?.into(),
            title: args.require("--title")?.into(),
        },
        ["pattern", "merge", from, into] => Sort::Merge {
            from: from.parse()?,
            into: into.parse()?,
        },
        _ => anyhow::bail!("{USAGE}"),
    };
    let client = if crate::operator::enabled(env) && env("TOD_INTERVIEW_ACTOR").is_none() {
        tod_core::interview::client::InterviewClient::new(
            &inv.data_root,
            tod_store::interview::ACTOR_USER,
        )
    } else {
        inv.client()
    };
    let result = client.interview(InterviewCommand::SortPattern(op))?;
    if inv.json {
        return Ok(serde_json::to_string(&result)?);
    }
    let pattern: Uuid = serde_json::from_value(result["pattern"].clone())
        .context("the writer returned no pattern")?;
    Ok(format!("pattern {pattern}"))
}

fn list(inv: &Invocation, args: &Args) -> Result<String> {
    let status = args.get("--status").map(str::to_owned);
    let target = args.get("--target").map(str::to_owned);
    let patterns = inv
        .client()
        .read(move |conn| patterns::list(conn, status.as_deref(), target.as_deref()))?;
    if inv.json {
        return Ok(serde_json::to_string(&patterns)?);
    }
    if patterns.is_empty() {
        return Ok("no patterns".into());
    }
    Ok(patterns
        .into_iter()
        .map(|pattern| {
            format!(
                "{}  {}  {}  {}  {}",
                pattern.id, pattern.status, pattern.target, pattern.cause, pattern.title
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

fn show(inv: &Invocation, id: Uuid) -> Result<String> {
    use std::fmt::Write as _;
    let (pattern, history) = inv.client().read(move |conn| patterns::history(conn, id))?;
    if inv.json {
        return Ok(serde_json::to_string(
            &serde_json::json!({ "pattern": pattern, "history": history }),
        )?);
    }
    let mut out = format!(
        "{} · {} ({})\nTarget: {}\nCause: {}",
        pattern.id, pattern.title, pattern.status, pattern.target, pattern.cause
    );
    if !pattern.platforms.is_empty() {
        let _ = write!(out, "\nPlatforms: {}", pattern.platforms.join(", "));
    }
    for evidence in history {
        let case = evidence.lesson;
        let _ = write!(
            out,
            "\n- {}  {}  {}  {}",
            case.id, case.status, case.node_id, case.summary
        );
        for session in evidence.sessions {
            let _ = write!(
                out,
                "\n  - {} on {} (turns {}–{})",
                session.conversation, session.node, session.first_turn, session.last_turn
            );
            if let Some(tokens) = session.cost_tokens {
                let _ = write!(
                    out,
                    ", {tokens} {}tokens",
                    if session.estimated { "estimated " } else { "" }
                );
            }
        }
    }
    Ok(out)
}
