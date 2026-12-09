//! Inspect a task's Linear issue and record its explicit prerequisites.

use crate::{Invocation, args::Args};
use anyhow::{Context, Result, bail};
use tod_store::credentials::CredentialStore;
use tod_store::fleet::repos::task::TaskRepo;
use tod_store::interview::InterviewCommand;
use tod_store::outline::repos::{NodeRepo, generator::GeneratorRepo};

pub(super) fn run(inv: &Invocation, args: &Args, record: bool) -> Result<String> {
    let node = match args.positional.first() {
        Some(raw) => crate::node::resolve(inv, raw)?,
        None => crate::review::env_uuid(tod_core::conversation::implement::IMPLEMENT_NODE_ENV)?
            .context("supply the TOD node or run in its task session")?,
    };
    let client = inv.client();
    let (ticket, env) = client.read(|conn| {
        let ticket = TaskRepo::new(conn)
            .get_node(&node.to_string())?
            .and_then(|task| task.ticket);
        Ok((ticket, tod_store::environment::resolve(conn, node)?))
    })?;
    let reference = if record {
        ticket.as_deref()
    } else {
        args.get("--issue").or(ticket.as_deref())
    };
    let issue = reference
        .and_then(tod_core::linear_import::parse_ticket_reference)
        .context("no Linear issue linked to this node")?;
    let key = tod_store::environment::linear_api_key(
        &env,
        &CredentialStore::from_data_root(&inv.data_root),
    )
    .context("no Linear API key in this node's environment")?;
    let context = tod_store::linear::ticket_context(&key, &issue)?;
    if !record {
        return Ok(serde_json::to_string_pretty(&context)?);
    }

    let mut recorded = Vec::new();
    let mut unresolved = Vec::new();
    let blockers = context["blockedBy"]
        .as_array()
        .context("Linear did not return a blocker list")?;
    for blocker in blockers {
        let blocker_id = blocker["identifier"]
            .as_str()
            .context("a Linear blocker has no issue ID")?;
        let candidates = client.read(|conn| {
            let repo = NodeRepo::new(conn);
            let mut candidates = Vec::new();
            for holder in GeneratorRepo::new(conn).holders_of(blocker_id)? {
                if let Some(state) = repo.get_lifecycle(holder.node_id)? {
                    candidates.push((holder.node_id, state));
                }
            }
            Ok(candidates)
        })?;
        match candidates.as_slice() {
            [(on, state)] if !tod_core::node_block::shipped(state) => {
                client.interview(InterviewCommand::RequireRelease {
                    node_id: node,
                    on: *on,
                    reason: format!("{issue} is blocked by {blocker_id} in Linear"),
                })?;
                recorded.push(blocker_id);
            }
            [_] => {}
            [] => unresolved.push(format!(
                "{blocker_id} has no TOD work node with release status"
            )),
            _ => unresolved.push(format!(
                "{blocker_id} has multiple TOD work nodes; choose one with require-release"
            )),
        }
    }
    if !unresolved.is_empty() {
        bail!(
            "Recorded {} release prerequisites. Unresolved:\n{}",
            recorded.len(),
            unresolved.join("\n")
        );
    }
    if inv.json {
        return Ok(serde_json::json!({ "recorded": recorded }).to_string());
    }
    Ok(format!(
        "Recorded {} release prerequisites for {issue}.",
        recorded.len()
    ))
}
