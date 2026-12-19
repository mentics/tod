//! `tod-cli tagcheck` — what the tag-change check records about the one task
//! it reads (`tod_store::tag_checks`, `tod_core::conversation::tag_change`).
//! It works only from the check session started for that task: the store
//! checks it.

use crate::Invocation;
use crate::args::Args;
use tod_core::conversation::implement::IMPLEMENT_CONVERSATION_ENV;
use tod_store::interview::{InterviewCommand, InterviewRepo};
use tod_store::tag_checks::{NO_ACTION, Op, REVERIFY, SEND_BACK};

pub(crate) const USAGE: &str = "\
tod-cli tagcheck — answer what a changed tag means for the task this session reads

COMMANDS:
    answer  --as <no-action|reverify|send-back> --reason <TEXT> [--obligation <ID>]... [--to <STATE>]

`answer` ends the check with one of three answers. `no-action`: the change
does not touch what the task did. `reverify`: the verdicts of the obligations
named with --obligation (repeatable) are reopened, as the task goes back to
verifying. `send-back`: the task goes back to the phase named with --to, before
`pr_review`. Every answer needs a reason in terms of what the task did, and is
recorded in the task's Activity.
";

pub fn run(inv: Invocation) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    if command != "answer" {
        anyhow::bail!("unknown tagcheck command `{command}` (expected answer)");
    }
    let args = Args::parse(&rest)?;
    let conversation = crate::review::env_uuid(IMPLEMENT_CONVERSATION_ENV)?
        .ok_or_else(|| anyhow::anyhow!("`tagcheck` is for the tag check session of a task: there is no conversation here"))?;
    let answer = match args.require("--as")?.trim() {
        "no-action" => NO_ACTION,
        "reverify" => REVERIFY,
        "send-back" => SEND_BACK,
        other => anyhow::bail!("--as is no-action, reverify or send-back (got `{other}`)"),
    };
    let client = inv.client();
    let obligations = args
        .get_all("--obligation")
        .iter()
        .map(|raw| client.read(|conn| InterviewRepo::new(conn).resolve_obligation_id(raw)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let result = client.interview(InterviewCommand::TagCheck(Op::Answer {
        conversation,
        answer: answer.to_string(),
        to: args.get("--to").map(|t| t.trim().to_string()),
        reason: args.require("--reason")?.trim().to_string(),
        obligations,
    }))?;
    if inv.json {
        return Ok(serde_json::to_string(&result)?);
    }
    match result["outcome"].as_str() {
        Some("stopped") => anyhow::bail!("not sent back: the loop guard stopped it, and the user was asked. End your turn"),
        Some(NO_ACTION) => Ok("ok no action recorded; end your turn".into()),
        _ => Ok(format!("ok recorded: {answer}; end your turn")),
    }
}
