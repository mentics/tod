//! `tod-cli tags` — tag definitions (`tod_store::relationships`,
//! `doc/redesign/tags-and-relationships.md`): each tag's description and the
//! obligations it carries, and the one-time conversion of ancestors into tags.

use crate::Invocation;
use crate::args::Args;
use tod_store::interview::{InterviewCommand, short_id};
use tod_store::relationships::{self as store, Op};

pub(crate) const USAGE: &str = "\
tod-cli tags — what a tag means and what it carries

COMMANDS:
    list
    show            <NAME>
    describe        --name <NAME> --description <TEXT>
    from-ancestors  [--apply]

`list` shows every defined tag and its description. `show` shows one tag: its
description, the item whose constraints it holds, the obligations it carries,
and the tasks that carry it. `describe` sets a tag's description, its scope
as an agent reads it; it defines the tag when it is new. Tasks receive
obligations only through their own tags, never from the tasks above them.

`from-ancestors` previews turning each ancestor whose summary or constraints
its descendants used to inherit into a tag that holds them, applied to those
descendants. It changes nothing without --apply, which only the user may run;
running it again converts only what is left.
";

pub fn run(inv: Invocation) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64;
    match command.as_str() {
        "list" => {
            let tags = inv.client().read(store::tags)?;
            if inv.json {
                return Ok(serde_json::to_string(&tags)?);
            }
            if tags.is_empty() {
                return Ok("(no tags defined)".into());
            }
            Ok(tags
                .iter()
                .map(|t| {
                    if t.description.trim().is_empty() {
                        t.name.clone()
                    } else {
                        format!("{}: {}", t.name, t.description.split_whitespace().collect::<Vec<_>>().join(" "))
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "show" => {
            let name = rest.first().cloned().ok_or_else(|| anyhow::anyhow!("show needs <NAME>"))?;
            let (tag, effects, held, carriers) = inv.client().read(|conn| {
                let tag = store::tags(conn)?.into_iter().find(|t| t.name.eq_ignore_ascii_case(&name));
                let effects: Vec<_> =
                    store::tag_effects(conn)?.into_iter().filter(|e| e.tag.eq_ignore_ascii_case(&name)).collect();
                let held = match tag.as_ref().and_then(|t| t.holds) {
                    Some(holder) => {
                        let node = tod_store::outline::repos::NodeRepo::new(conn).get(holder)?;
                        let constraints = tod_store::outline::repos::ObligationRepo::new(conn)
                            .list_for_node(holder)?
                            .into_iter()
                            .filter(|o| o.kind == tod_store::outline::KIND_CONSTRAINT)
                            .collect::<Vec<_>>();
                        Some((holder, node.map(|n| (n.slug, n.title)), constraints))
                    }
                    None => None,
                };
                let nodes = tod_store::outline::repos::NodeRepo::new(conn);
                let carriers = store::nodes_with_tag(conn, &name)?
                    .into_iter()
                    .map(|id| Ok(nodes.get(id)?.map(|n| (n.slug, n.title)).unwrap_or_else(|| (short_id(id), String::new()))))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                Ok((tag, effects, held, carriers))
            })?;
            if tag.is_none() && effects.is_empty() && carriers.is_empty() {
                anyhow::bail!("no tag named {name:?}");
            }
            if inv.json {
                return Ok(serde_json::json!({
                    "name": tag.as_ref().map(|t| t.name.clone()).unwrap_or(name),
                    "description": tag.as_ref().map(|t| t.description.clone()).unwrap_or_default(),
                    "holds": held.as_ref().map(|(id, _, constraints)| serde_json::json!({
                        "node_id": id.to_string(),
                        "constraints": constraints.iter().map(|o| serde_json::json!({"id": o.id.to_string(), "body": o.body})).collect::<Vec<_>>(),
                    })),
                    "effects": effects,
                    "carried_by": carriers.iter().map(|(slug, _)| slug).collect::<Vec<_>>(),
                })
                .to_string());
            }
            let mut out = vec![format!("Tag {}", tag.as_ref().map(|t| t.name.as_str()).unwrap_or(&name))];
            match tag.as_ref().map(|t| t.description.trim()).filter(|d| !d.is_empty()) {
                Some(d) => out.push(format!("Description: {d}")),
                None => out.push("Description: (none)".into()),
            }
            if let Some((_, node, constraints)) = &held {
                let (slug, title) = node.clone().unwrap_or_default();
                out.push(format!("Holds the constraints of {slug} {title}:"));
                out.extend(constraints.iter().map(|o| format!("  [{}] {}", short_id(o.id), o.body)));
            }
            if !effects.is_empty() {
                out.push("Carries:".into());
                out.extend(effects.iter().map(|e| format!("  [{}] {}/{}: {}", e.obligation_id, e.phase, e.kind, e.obligation_text)));
            }
            out.push(format!("Carried by {} task(s):", carriers.len()));
            out.extend(carriers.iter().map(|(slug, title)| format!("  {slug} {title}")));
            Ok(out.join("\n"))
        }
        "describe" => {
            let args = Args::parse(&rest)?;
            let name = args.require("--name")?.to_string();
            let description = args.require("--description")?.to_string();
            let result = inv.client().interview(InterviewCommand::Relationships(Op::DescribeTag {
                tag: name,
                description,
                at: now,
            }))?;
            Ok(if inv.json { serde_json::to_string(&result)? } else { "ok describe".into() })
        }
        "from-ancestors" => {
            let args = Args::parse(&rest)?;
            if !args.has("--apply") {
                let plan = inv.client().read(tod_store::tag_migration::plan)?;
                return Ok(if inv.json {
                    serde_json::to_string(&plan)?
                } else {
                    format!("{}\nPreview only: run with --apply to make these changes.", tod_store::tag_migration::render(&plan))
                });
            }
            tod_core::lifecycle::operator::refuse_agent_session_for(
                "turning ancestors into tags",
                " Only the user applies it; show them the preview.",
                &crate::operator::process_env,
            )?;
            let result = tod_core::interview::client::InterviewClient::new(&inv.data_root, tod_store::interview::ACTOR_USER)
                .interview(InterviewCommand::TagsFromAncestors { at: now })?;
            if inv.json {
                return Ok(result.to_string());
            }
            let applied = &result["applied"];
            Ok(format!(
                "Defined {} tag(s); tagged {} task(s); updated {} lifecycle snapshot(s).",
                applied["tags_defined"], applied["nodes_tagged"], applied["baselines_updated"]
            ))
        }
        other => anyhow::bail!("unknown tags command {other:?}\n\n{USAGE}"),
    }
}
