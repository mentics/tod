//! `tod-cli stats` — how the lifecycle is going, for the operator tier
//! (`TOD_OPERATOR=shepherd`, see `operator.rs`). Read-only; all of the work is
//! `tod_core::shepherd_stats`.

use crate::Invocation;
use crate::args::Args;
use crate::operator::{Env, STATS_USAGE};
use tod_core::shepherd_stats::{self, Filter, Section};

pub fn run(inv: Invocation, env: Env) -> anyhow::Result<String> {
    let rest = inv.rest.clone();
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(STATS_USAGE.trim_end().to_string());
    }
    crate::operator::refuse_agent_session("the lifecycle statistics", env)?;
    if let [verb, conversation] = rest.as_slice()
        && verb == "session"
    {
        return session(&inv, conversation);
    }
    anyhow::ensure!(
        rest.first().is_none_or(|arg| arg != "session"),
        "stats session requires one conversation UUID"
    );
    let args = Args::parse(&rest)?;
    let sections = match args.get("--section") {
        Some(name) => vec![Section::parse(name)?],
        None => Section::ALL.to_vec(),
    };
    let since_ms = match args.get("--since") {
        Some(raw) => {
            let secs = tod_store::waits::parse_duration(raw)?;
            Some(tod_store::outline::uuid_blob::now_ms() - secs * 1000)
        }
        None => None,
    };
    let node = match args.positional.first() {
        Some(raw) => Some(slug_of(&inv, raw)?),
        None => None,
    };
    let filter = Filter { node, since_ms };
    let root = inv.data_root.clone();
    let stats = inv.client().read(move |conn| {
        shepherd_stats::compute_with_root(conn, &filter, &sections, Some(&root))
    })?;
    if inv.json {
        Ok(serde_json::to_string(&stats)?)
    } else {
        Ok(stats.text())
    }
}

/// The slug of the node `raw` names (a slug or a UUID), which must exist.
fn slug_of(inv: &Invocation, raw: &str) -> anyhow::Result<String> {
    let id = crate::node::resolve(inv, raw)?;
    inv.client().read(move |conn| {
        tod_store::outline::repos::NodeRepo::new(conn)
            .get(id)?
            .map(|n| n.slug)
            .ok_or_else(|| anyhow::anyhow!("node {id} not found"))
    })
}

fn session(inv: &Invocation, conversation: &str) -> anyhow::Result<String> {
    use anyhow::Context;

    let id: uuid::Uuid = conversation
        .parse()
        .context("stats session requires a conversation UUID")?;
    let paths = tod_store::fleet::FleetPaths::new(&inv.data_root)?;
    let conn = tod_store::fleet::schema::open_read_connection(paths.db())?;
    let conversation = tod_store::conversation::ConversationRepo::new(&conn)
        .get(id)?
        .with_context(|| format!("conversation {id} not found"))?;
    let profile = tod_core::session_profile::read(&inv.data_root, &conversation)?;
    if inv.json {
        Ok(serde_json::to_string(&profile)?)
    } else {
        Ok(profile.text())
    }
}
