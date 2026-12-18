//! `tod-cli collections` and `tod-cli views` — the app's saved collections and
//! views (`tod_store::saved_views`). An agent may read them; writing them is
//! the user's, refused in an agent session (as the Shepherd's commands are).

use crate::Invocation;
use crate::args::Args;
use crate::operator::Env;
use tod_store::interview::{ACTOR_USER, InterviewCommand};
use tod_store::saved_views::{self as store, Collection, Op};

pub(crate) const COLLECTIONS_USAGE: &str = "\
tod-cli collections — the user's saved collections (a filter, sort and grouping of the items)

COMMANDS:
    list
    show    <ID>
    create  <NAME> --chips <JSON> [--id <ID>]
    rename  <ID> <NAME>
    delete  <ID>

A collection is a name and its chips, a JSON array in the app's own form, e.g.
[{\"Filter\":{\"field\":\"Status\",\"operator\":\"Is\",\"value\":\"Stalled\"}},
 {\"Sort\":{\"field\":\"Name\",\"descending\":false}},{\"Group\":\"Kind\"}]
(`--chips -` reads it from stdin). `create` makes the id from the name unless
`--id` is given; an id already in use is refused. `delete` is refused while the
Shepherd takes its tasks from that collection. `list` and `show` may be read
by an agent; `create`, `rename` and `delete` are the user's.
";

pub(crate) const VIEWS_USAGE: &str = "\
tod-cli views — the user's saved views (named window layouts)

COMMANDS:
    list
    show    <NAME>
    delete  <NAME>

`list` names every view and marks the one the window shows; `show` prints a
view's layout as JSON. `delete` removes one (the window keeps at least one; the
current view moves to the first when it is the one deleted). Views are made and
arranged in the app. `list` and `show` may be read by an agent; `delete` is the
user's.
";

fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

fn write(inv: &Invocation, what: &str, env: Env, op: Op) -> anyhow::Result<String> {
    crate::operator::refuse_agent_session(what, env)?;
    let client = tod_core::interview::client::InterviewClient::new(&inv.data_root, ACTOR_USER);
    let result = client.interview(InterviewCommand::SavedViews(op))?;
    if inv.json {
        return Ok(serde_json::to_string(&result)?);
    }
    Ok("ok".into())
}

fn chips_text(chips: &serde_json::Value) -> String {
    chips.as_array().map_or_else(|| chips.to_string(), |all| format!("{} chips", all.len()))
}

pub fn run_collections(inv: Invocation, env: Env) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(COLLECTIONS_USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    let args = Args::parse(&rest)?;
    let now = chrono::Utc::now().timestamp_millis();
    let positional = |n: usize, what: &str| -> anyhow::Result<String> {
        args.positional
            .get(n)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("usage: tod-cli collections {command} {what}"))
    };
    let find = |id: &str| -> anyhow::Result<Collection> {
        let id = id.to_string();
        let found = inv.client().read(move |conn| store::collection(conn, &id).map(|c| (c, id)))?;
        found.0.ok_or_else(|| anyhow::anyhow!("no saved collection {}", found.1))
    };
    match command.as_str() {
        "list" => {
            let all = inv.client().read(|conn| store::collections(conn))?;
            if inv.json {
                return Ok(serde_json::to_string(&all)?);
            }
            if all.is_empty() {
                return Ok("no saved collections".into());
            }
            Ok(all.iter().map(|c| format!("{}  {}  ({})", c.id, c.name, chips_text(&c.chips))).collect::<Vec<_>>().join("\n"))
        }
        "show" => {
            let collection = find(&positional(0, "<ID>")?)?;
            Ok(serde_json::to_string_pretty(&collection)?)
        }
        "create" => {
            let name = positional(0, "<NAME> --chips <JSON>")?;
            let chips: serde_json::Value = serde_json::from_str(args.require("--chips")?)
                .map_err(|error| anyhow::anyhow!("--chips is not JSON: {error}"))?;
            serde_json::from_value::<Vec<tod_core::collection::model::Chip>>(chips.clone())
                .map_err(|error| anyhow::anyhow!("--chips are not chips the app can read: {error}"))?;
            let id = match args.get("--id") {
                Some(id) => id.to_string(),
                None => slug(&name),
            };
            anyhow::ensure!(!id.is_empty(), "the name gives no id; pass --id");
            let taken = id.clone();
            anyhow::ensure!(
                inv.client().read(move |conn| store::collection(conn, &taken))?.is_none(),
                "a saved collection {id} already exists"
            );
            write(&inv, "creating a collection", env, Op::PutCollection { collection: Collection { id, name, chips }, at: now })
        }
        "rename" => {
            let mut collection = find(&positional(0, "<ID> <NAME>")?)?;
            let name = positional(1, "<ID> <NAME>")?;
            anyhow::ensure!(!name.trim().is_empty(), "a collection needs a name");
            collection.name = name;
            write(&inv, "renaming a collection", env, Op::PutCollection { collection, at: now })
        }
        "delete" => {
            let id = positional(0, "<ID>")?;
            write(&inv, "deleting a collection", env, Op::DeleteCollection { id })
        }
        other => anyhow::bail!("unknown command `{other}`\n\n{}", COLLECTIONS_USAGE.trim_end()),
    }
}

pub fn run_views(inv: Invocation, env: Env) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(VIEWS_USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    let args = Args::parse(&rest)?;
    let name = || -> anyhow::Result<String> {
        args.positional.first().cloned().ok_or_else(|| anyhow::anyhow!("usage: tod-cli views {command} <NAME>"))
    };
    let all = inv.client().read(|conn| store::views(conn))?;
    match command.as_str() {
        "list" => {
            if inv.json {
                return Ok(serde_json::to_string(&all)?);
            }
            if all.views.is_empty() {
                return Ok("no saved views".into());
            }
            Ok(all
                .views
                .iter()
                .map(|v| format!("{}{}", v.name, if all.current.as_deref() == Some(v.name.as_str()) { "  (current)" } else { "" }))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "show" => {
            let name = name()?;
            let view = all.views.iter().find(|v| v.name == name).ok_or_else(|| anyhow::anyhow!("no saved view {name}"))?;
            Ok(serde_json::to_string_pretty(view)?)
        }
        "delete" => {
            let name = name()?;
            anyhow::ensure!(all.views.iter().any(|v| v.name == name), "no saved view {name}");
            anyhow::ensure!(all.views.len() > 1, "the window keeps at least one view");
            let views: Vec<store::View> = all.views.iter().filter(|v| v.name != name).cloned().collect();
            let current = match all.current.as_deref() {
                Some(current) if current != name => current.to_string(),
                _ => views[0].name.clone(),
            };
            write(&inv, "deleting a view", env, Op::PutViews { views, current, at: chrono::Utc::now().timestamp_millis() })
        }
        other => anyhow::bail!("unknown command `{other}`\n\n{}", VIEWS_USAGE.trim_end()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_are_made_from_names() {
        assert_eq!(super::slug("My  Stalled tasks!"), "my-stalled-tasks");
    }
}
