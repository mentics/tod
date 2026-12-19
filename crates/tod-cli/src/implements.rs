//! `tod-cli obligations` verbs for choosing what a task implements of a
//! product definition (`tod_store::implements`, REQ-PRODUCT-02): the same
//! operations the ZGX inspector's picker runs.

use crate::Invocation;
use crate::args::Args;
use tod_store::implements::{self, Change, Op, State};
use tod_store::interview::{InterviewCommand, InterviewRepo, short_id};
use uuid::Uuid;

fn now() -> anyhow::Result<i64> {
    Ok(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64)
}

fn ids(inv: &Invocation, args: &Args) -> anyhow::Result<Vec<Uuid>> {
    if args.positional.is_empty() {
        anyhow::bail!("give the obligation ids to act on");
    }
    args.positional
        .iter()
        .map(|raw| inv.client().read(|conn| InterviewRepo::new(conn).resolve_obligation_id(raw)))
        .collect()
}

/// `revisions <ID>`: every revision of an obligation, oldest first.
pub(crate) fn revisions(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let raw = args.target("an obligation id")?;
    let (id, rows, verified) = inv.client().read(|conn| {
        let id = InterviewRepo::new(conn).resolve_obligation_id(raw)?;
        Ok((id, implements::revisions(conn, id)?, implements::verified_revision(conn, id)?))
    })?;
    if inv.json {
        return Ok(serde_json::json!({ "obligation": id.to_string(), "verified_revision": verified, "revisions": rows }).to_string());
    }
    let mut lines: Vec<String> = rows
        .iter()
        .map(|r| format!("r{}{} {}", r.revision, if Some(r.revision) == verified { " (verified)" } else { "" }, r.body))
        .collect();
    lines.push(format!("[{}] {}", short_id(id), match verified {
        Some(at) => format!("last verified at revision {at}"),
        None => "never verified".to_string(),
    }));
    Ok(lines.join("\n"))
}

/// `scope --task <NODE> --product <NODE>`: the picker's groups.
pub(crate) fn scope(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let task = crate::node::flag(inv, args, "--task")?.ok_or_else(|| anyhow::anyhow!("--task <SLUG_OR_UUID> is required"))?;
    let product = crate::node::flag(inv, args, "--product")?.ok_or_else(|| anyhow::anyhow!("--product <SLUG_OR_UUID> is required"))?;
    let picker = inv.client().read(|conn| implements::picker(conn, task, product))?;
    if inv.json {
        return Ok(serde_json::to_string(&picker)?);
    }
    let mut out = Vec::new();
    for (state, title) in [(State::NotImplemented, "Not implemented"), (State::Changed, "Changed"), (State::Current, "Current")] {
        let rows: Vec<_> = picker.rows.iter().filter(|r| r.obligation.state == state).collect();
        if rows.is_empty() {
            continue;
        }
        out.push(format!("{title}:"));
        for row in rows {
            let mark = if row.chosen { "[x]" } else { "[ ]" };
            let o = &row.obligation;
            out.push(format!("  {mark} [{}] r{} {}", short_id(o.id), o.current_revision, o.body));
            if state == State::Changed {
                let shown: Vec<String> = row
                    .difference
                    .iter()
                    .filter_map(|s| match s.change {
                        Change::Same => None,
                        Change::Removed => Some(format!("-[{}]", s.text)),
                        Change::Added => Some(format!("+[{}]", s.text)),
                    })
                    .collect();
                out.push(format!("      since r{}: {}", o.verified_revision.unwrap_or(1), shown.join(" ")));
            }
        }
    }
    if out.is_empty() {
        return Ok("(the product has no obligations)".into());
    }
    Ok(out.join("\n"))
}

/// `unclaimed --product <NODE>`: not-implemented and changed obligations no open task has chosen.
pub(crate) fn unclaimed(inv: &Invocation, args: &Args) -> anyhow::Result<String> {
    let product = crate::node::flag(inv, args, "--product")?.ok_or_else(|| anyhow::anyhow!("--product <SLUG_OR_UUID> is required"))?;
    let rows = inv.client().read(|conn| implements::unclaimed(conn, product))?;
    if inv.json {
        return Ok(serde_json::to_string(&rows)?);
    }
    if rows.is_empty() {
        return Ok("(none: every obligation is current or chosen by an open task)".into());
    }
    Ok(rows
        .iter()
        .map(|o| format!("[{}] {} r{} {}", short_id(o.id), o.state.label(), o.current_revision, o.body))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// `choose|unchoose --task <NODE> <ID>...` and `take-change-set --task <NODE> --product <NODE>`.
pub(crate) fn write(inv: &Invocation, args: &Args, verb: &str) -> anyhow::Result<String> {
    let task = crate::node::flag(inv, args, "--task")?.ok_or_else(|| anyhow::anyhow!("--task <SLUG_OR_UUID> is required"))?;
    let op = match verb {
        "choose" => Op::Choose { task, obligations: ids(inv, args)?, at: now()? },
        "unchoose" => Op::Unchoose { task, obligations: ids(inv, args)? },
        _ => {
            let product =
                crate::node::flag(inv, args, "--product")?.ok_or_else(|| anyhow::anyhow!("--product <SLUG_OR_UUID> is required"))?;
            Op::TakeChangeSet { task, product, at: now()? }
        }
    };
    let result = inv.client().interview(InterviewCommand::Implements(op))?;
    Ok(if inv.json { serde_json::to_string(&result)? } else { format!("ok {verb} {result}") })
}
