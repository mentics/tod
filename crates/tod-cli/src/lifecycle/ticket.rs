//! Inspect a task's Linear issue and record its explicit prerequisites.

use crate::{Invocation, args::Args};
use anyhow::{Context, Result};
use tod_store::credentials::CredentialStore;
use tod_store::outline::repos::NodeRepo;

pub(super) fn run(inv: &Invocation, args: &Args, record: bool) -> Result<String> {
    let node = match args.positional.first() {
        Some(raw) => crate::node::resolve(inv, raw)?,
        None => crate::review::env_uuid(tod_core::conversation::implement::IMPLEMENT_NODE_ENV)?
            .context("supply the TOD node or run in its task session")?,
    };
    let client = inv.client();
    if record {
        let source = client
            .read(|conn| tod_core::linear_prerequisites::source(conn, &inv.data_root, node))?
            .context("this node needs a linked Linear ticket and a Linear API key")?;
        let issue = source.issue.clone();
        let result = client.interview(source.refresh(node)?)?;
        if inv.json {
            return Ok(serde_json::to_string(&result)?);
        }
        let count = result["recorded"]
            .as_array()
            .context("missing sync result")?
            .len();
        return Ok(format!(
            "{issue} is waiting on {count} release prerequisites."
        ));
    }

    let (ticket, env) = client.read(|conn| {
        Ok((
            NodeRepo::new(conn).get_ticket_id(node)?,
            tod_store::environment::resolve(conn, node)?,
        ))
    })?;
    let issue = args
        .get("--issue")
        .or(ticket.as_deref())
        .and_then(tod_core::linear_import::parse_ticket_reference)
        .context("no Linear issue linked to this node")?;
    let key = tod_store::environment::linear_api_key(
        &env,
        &CredentialStore::from_data_root(&inv.data_root),
    )
    .context("no Linear API key in this node's environment")?;
    let context = tod_store::linear::ticket_context(&key, &issue).with_context(|| {
        let message = format!("load Linear ticket context for {issue}");
        if std::env::var("CODEX_SANDBOX_NETWORK_DISABLED").as_deref() == Ok("1") {
            format!("{message}. This shell restricts network access. For a connection failure, request permission to retry this exact tod-cli command by itself")
        } else {
            message
        }
    })?;
    Ok(serde_json::to_string_pretty(&context)?)
}
