use anyhow::{Context, Result};
use tod_store::{interview::InterviewCommand, patterns::Sort};
use uuid::Uuid;

use crate::{Invocation, args::Args};

pub(crate) const USAGE: &str = "\
tod-cli improve — persistent process improvement

COMMANDS:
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
