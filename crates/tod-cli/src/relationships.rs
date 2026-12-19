//! `tod-cli relationships` — typed links between items
//! (`tod_store::relationships`, `doc/redesign/tags-and-relationships.md`).
//! Agents use the same types and links people do; a link records who made it.

use crate::Invocation;
use crate::args::Args;
use tod_store::interview::InterviewCommand;
use tod_store::relationships::{self as store, Effect, Op};
use uuid::Uuid;

pub(crate) const USAGE: &str = "\
tod-cli relationships — typed links between items, readable from both ends

COMMANDS:
    types
    list      --node <NODE>
    define    --name <TEXT> --reverse <TEXT> [--blocks]
    link      --node <NODE> --as <LABEL> --to <NODE>[,<NODE>...]
    unlink    --id <LINK_ID>

`types` lists the relationship types: a name and the reverse label the other
end reads (`Exercised by` / `Exercises`; a symmetric type has the same label
twice). `list` shows an item's links, each as that item reads it. `define`
makes a type; --blocks makes its `from` end wait until its targets are done.
`link` links --node to each --to by a type, named by either of its labels
(`--as Exercises` links the other way round). `unlink` removes a link.
";

pub fn run(inv: Invocation) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    let args = Args::parse(&rest)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64;
    match command.as_str() {
        "types" => {
            let types = inv.client().read(store::types)?;
            if inv.json {
                return Ok(serde_json::to_string(&types)?);
            }
            Ok(types
                .iter()
                .map(|t| format!("{} / {}{}", t.name, t.reverse_name, if t.effect == Effect::Blocks { " (blocks)" } else { "" }))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "list" => {
            let node = crate::node::required(&inv, &args)?;
            let links = inv.client().read(|conn| tod_core::collection::links::Links::load(conn))?;
            let edges = links.edges(&node.to_string());
            if inv.json {
                return Ok(serde_json::to_string(
                    &edges.iter().map(|e| serde_json::json!({"id": e.link.as_ref(), "label": e.label.as_ref(), "other": e.other.as_ref()})).collect::<Vec<_>>(),
                )?);
            }
            if edges.is_empty() {
                return Ok("(no links)".into());
            }
            Ok(edges.iter().map(|e| format!("{} {} [{}]", e.label, e.other, e.link)).collect::<Vec<_>>().join("\n"))
        }
        "define" => {
            let op = Op::DefineType {
                id: tod_store::relationships::type_id(args.require("--name")?),
                name: args.require("--name")?.to_string(),
                reverse_name: args.require("--reverse")?.to_string(),
                effect: if args.has("--blocks") { Effect::Blocks } else { Effect::None },
                from_kinds: Vec::new(),
                to_kinds: Vec::new(),
                at: now,
            };
            let result = inv.client().interview(InterviewCommand::Relationships(op))?;
            Ok(if inv.json { serde_json::to_string(&result)? } else { "ok define".into() })
        }
        "link" => {
            let node = crate::node::required(&inv, &args)?;
            let label = args.require("--as")?.to_string();
            let targets = args
                .require("--to")?
                .split(',')
                .map(|raw| crate::node::resolve(&inv, raw.trim()))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let types = inv.client().read(store::types)?;
            let Some(kind) = types
                .iter()
                .find(|t| t.name.eq_ignore_ascii_case(&label) || t.reverse_name.eq_ignore_ascii_case(&label))
            else {
                anyhow::bail!("{label} is not a relationship type; `relationships types` lists them, `relationships define` adds one");
            };
            let client = inv.client();
            if kind.name.eq_ignore_ascii_case(&label) {
                client.interview(InterviewCommand::Relationships(Op::Link { type_id: kind.id, from: node, to: targets, at: now }))?;
            } else {
                for target in targets {
                    client.interview(InterviewCommand::Relationships(Op::Link {
                        type_id: kind.id,
                        from: target,
                        to: vec![node],
                        at: now,
                    }))?;
                }
            }
            Ok("ok link".into())
        }
        "unlink" => {
            let id = Uuid::parse_str(args.require("--id")?)?;
            inv.client().interview(InterviewCommand::Relationships(Op::Unlink { id }))?;
            Ok("ok unlink".into())
        }
        other => anyhow::bail!("unknown command `{other}`\n\n{}", USAGE.trim_end()),
    }
}
