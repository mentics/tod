//! `tod-cli shepherd` — the Shepherd's state (`tod_store::shepherd`): read it,
//! turn it on or off, pause and resume it, and steer its tasks. `tod-agentd`
//! runs it (`tod_core::shepherd`); writes here are the user's, refused in an
//! agent session.

use crate::Invocation;
use crate::args::Args;
use crate::operator::Env;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::shepherd::{self as store, Op};

pub(crate) const USAGE: &str = "\
tod-cli shepherd — the Shepherd, which gets stalled tasks moving again

COMMANDS:
    status
    show       <NODE>
    enable
    disable
    pause
    resume
    limits     [--slots <N>] [--day-limit <DOLLARS>]
    source     <COLLECTION> | --all
    next       <NODE>
    not-next   <NODE>
    leave      <NODE>
    give-back  <NODE>
    diagnosis  <NODE> --cause <TEXT> [--suggest <TEXT>] [--app | --unknown]

The Shepherd is off until it is enabled; then the daemon (tod-agentd) runs it
until it is paused or disabled. `status` lists whether it is on and the tasks
it holds by group, the run's totals and the problems in tod holding tasks; `show` a
task's steps. `limits` sets how many tasks it moves at once (1-12, default 3)
and what a task may spend in a day before it comes to you (1-1000 dollars,
default 40). `source` takes tasks only from a saved collection (by id: the
app's collections, listed when none is given), or from every stalled task
with `--all`. `next` moves a task Up next to the front and `not-next` undoes it,
`leave` leaves a task to you (the Shepherd never touches it), and `give-back`
returns it. `diagnosis` is the Shepherd's diagnosis session's: why the task
stalled again: with `--app` the task waits for a new build of tod, with `--unknown` (no
cause found) it is diagnosed once more, else it is handed to you. Every other command but `status` and
`show` is the user's.
";

pub fn run(inv: Invocation, env: Env) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    let args = Args::parse(&rest)?;
    let now = chrono::Utc::now().timestamp_millis();
    let node = |args: &Args| -> anyhow::Result<uuid::Uuid> {
        let Some(raw) = args.positional.first() else {
            anyhow::bail!("usage: tod-cli shepherd {command} <NODE>");
        };
        crate::node::resolve(&inv, raw)
    };
    match command.as_str() {
        "status" => status(&inv),
        "show" => {
            let id = node(&args)?;
            let (task, steps) = inv.client().read(move |conn| Ok((store::task(conn, id)?, store::steps(conn, id)?)))?;
            if inv.json {
                return Ok(serde_json::to_string(&serde_json::json!({ "task": task, "steps": steps }))?);
            }
            let Some(task) = task else { return Ok(format!("the Shepherd does not hold {id}")) };
            let mut out = format!("{} · {} · {}\n", task.group, task.why, task.step);
            for step in steps {
                out.push_str(&format!("  {} {}\n", step.at, step.text));
            }
            Ok(out.trim_end().to_string())
        }
        "diagnosis" => {
            let op = Op::Diagnosed {
                node: node(&args)?,
                cause: args.require("--cause")?.to_string(),
                suggest: args.get("--suggest").unwrap_or_default().to_string(),
                tod: args.has("--app"),
                unknown: args.has("--unknown"),
                at: now,
            };
            let result = inv.client().interview(InterviewCommand::Shepherd(op))?;
            if inv.json {
                return Ok(serde_json::to_string(&result)?);
            }
            Ok("ok diagnosis".into())
        }
        verb => {
            let op = match verb {
                "enable" => Op::Enable { on: true, at: now },
                "disable" => Op::Enable { on: false, at: now },
                "pause" => Op::Pause { paused: true, at: now },
                "resume" => Op::Pause { paused: false, at: now },
                "next" => Op::DoNext { node: node(&args)?, at: now },
                "not-next" => Op::NotNext { node: node(&args)?, at: now },
                "limits" => {
                    let current = inv.client().read(|conn| store::state(conn))?;
                    let number = |flag: &str, default: i64| -> anyhow::Result<i64> {
                        match args.get(&format!("--{flag}")) {
                            None => Ok(default),
                            Some(raw) => raw.parse().map_err(|_| anyhow::anyhow!("--{flag} takes a whole number, not `{raw}`")),
                        }
                    };
                    Op::Limits {
                        slots: number("slots", current.slots)?,
                        day_limit_usd: number("day-limit", current.day_limit_usd)?,
                        at: now,
                    }
                }
                "source" => match (args.positional.first(), args.has("--all")) {
                    (Some(id), false) => Op::Source { collection: Some(id.clone()), at: now },
                    (None, true) => Op::Source { collection: None, at: now },
                    _ => {
                        let saved = inv.client().read(|conn| tod_store::saved_views::collections(conn))?;
                        let ids: Vec<String> = saved.iter().map(|c| format!("{} ({})", c.id, c.name)).collect();
                        anyhow::bail!(
                            "usage: tod-cli shepherd source <COLLECTION> | --all\nsaved collections: {}",
                            if ids.is_empty() { "none".to_string() } else { ids.join(", ") }
                        );
                    }
                },
                "leave" => Op::Leave { node: node(&args)?, at: now },
                "give-back" => Op::GiveBack { node: node(&args)?, at: now },
                other => anyhow::bail!("unknown command `{other}`\n\n{}", USAGE.trim_end()),
            };
            crate::operator::refuse_agent_session("steering the Shepherd", env)?;
            let client = tod_core::interview::client::InterviewClient::new(&inv.data_root, ACTOR_USER);
            let result = client.interview(InterviewCommand::Shepherd(op))?;
            if inv.json {
                return Ok(serde_json::to_string(&result)?);
            }
            Ok(format!("ok {verb}"))
        }
    }
}

fn status(inv: &Invocation) -> anyhow::Result<String> {
    let (state, tasks, totals, fixes, source) = inv.client().read(|conn| {
        Ok((
            store::state(conn)?,
            store::tasks(conn)?,
            tod_core::shepherd::totals(conn)?,
            tod_core::shepherd::fixes(conn)?,
            store::source(conn)?,
        ))
    })?;
    if inv.json {
        return Ok(serde_json::to_string(
            &serde_json::json!({ "state": state, "tasks": tasks, "totals": totals, "fixes": fixes, "source": source }),
        )?);
    }
    let mut out = match (state.enabled, state.paused) {
        (false, _) => "Shepherd: off".to_string(),
        (true, true) => "Shepherd: paused".to_string(),
        (true, false) => "Shepherd: running".to_string(),
    };
    out.push_str(&format!(
        " · {} at once · ${} a day per task · {} moved · ${:.2} spent",
        state.slots,
        state.day_limit_usd,
        totals.moved,
        totals.micros as f64 / 1e6
    ));
    out.push_str(&match source {
        Some(id) => format!(" · takes tasks from {id}"),
        None => " · takes every stalled task".to_string(),
    });
    for task in tasks {
        out.push_str(&format!("\n  {} {} · {}", task.group, task.node_id, task.step));
    }
    let fixes: Vec<_> = fixes.into_iter().filter(|fix| !fix.held.is_empty()).collect();
    if !fixes.is_empty() {
        out.push_str("\nProblems in tod:");
        for fix in fixes {
            out.push_str(&format!("\n  {} · {} · {} task(s)", fix.stage(), fix.summary, fix.held.len()));
        }
    }
    Ok(out)
}
