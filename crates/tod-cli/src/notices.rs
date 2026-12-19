//! `tod-cli notices` — what tod told the user about (`tod_store::machine_settings`:
//! the notices the ZGX app lists), and which tasks are muted. `tod-agentd`
//! makes the notices (`tod_core::notifications`); reading one and muting a
//! task are the user's, refused in an agent session.

use crate::Invocation;
use crate::args::Args;
use crate::operator::Env;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::machine_settings::{self as store, Op};

pub(crate) const USAGE: &str = "\
tod-cli notices — what tod told the user about, and the tasks muted

COMMANDS:
    list     [--all]
    read     <KEY> | --all
    mute     <NODE>
    unmute   <NODE>
    muted

`list` shows the notices still open, newest first, unread ones marked; `--all`
adds the settled ones. `read` marks one notice read by its key (as `list`
prints it), or every unread one with `--all`. `mute` stops every kind of
notice, in the app and on the desktop, for a task (by slug or id); `unmute`
turns them back on; `muted` lists the muted tasks. `list` and `muted` may be
read by an agent; `read`, `mute` and `unmute` are the user's.
";

fn when(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|| ms.to_string())
}

pub fn run(inv: Invocation, env: Env) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    let args = Args::parse(&rest)?;
    let now = chrono::Utc::now().timestamp_millis();
    let write = |what: &str, op: Op| -> anyhow::Result<String> {
        crate::operator::refuse_agent_session(what, env)?;
        let client = tod_core::interview::client::InterviewClient::new(&inv.data_root, ACTOR_USER);
        let result = client.interview(InterviewCommand::MachineSettings(op))?;
        if inv.json {
            return Ok(serde_json::to_string(&result)?);
        }
        Ok("ok".into())
    };
    let node = |what: &str| -> anyhow::Result<uuid::Uuid> {
        let raw = args.positional.first().ok_or_else(|| anyhow::anyhow!("usage: tod-cli notices {command} {what}"))?;
        crate::node::resolve(&inv, raw)
    };
    match command.as_str() {
        "list" => {
            let all = args.has("--all");
            let found: Vec<store::Notice> = inv
                .client()
                .read(|conn| store::notices(conn))?
                .into_iter()
                .filter(|n| all || n.settled_at.is_none())
                .collect();
            if inv.json {
                return Ok(serde_json::to_string(&found)?);
            }
            if found.is_empty() {
                return Ok("no notices".into());
            }
            Ok(found
                .iter()
                .map(|n| {
                    format!(
                        "{} {}  [{}] {}: {}  ({}{})",
                        if n.read_at.is_none() { "*" } else { " " },
                        n.key,
                        n.kind,
                        n.subject,
                        n.wanted,
                        when(n.created_at),
                        if n.settled_at.is_some() { ", settled" } else { "" }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "read" => {
            if args.has("--all") {
                return write("reading notices", Op::ReadNotices { keys: vec![], all: true, at: now });
            }
            let key = args.positional.first().cloned().ok_or_else(|| anyhow::anyhow!("usage: tod-cli notices read <KEY> | --all"))?;
            write("reading a notice", Op::ReadNotices { keys: vec![key], all: false, at: now })
        }
        "mute" => {
            let node = node("<NODE>")?;
            write("muting a task", Op::Mute { node, muted: true, at: now })
        }
        "unmute" => {
            let node = node("<NODE>")?;
            write("unmuting a task", Op::Mute { node, muted: false, at: now })
        }
        "muted" => {
            let nodes = inv.client().read(|conn| store::muted_nodes(conn))?;
            if inv.json {
                return Ok(serde_json::to_string(&nodes)?);
            }
            if nodes.is_empty() {
                return Ok("no muted tasks".into());
            }
            Ok(nodes.iter().map(|n| n.to_string()).collect::<Vec<_>>().join("\n"))
        }
        other => anyhow::bail!("unknown command `{other}`\n\n{}", USAGE.trim_end()),
    }
}
