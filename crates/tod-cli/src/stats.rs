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
    if let Some((verb, args)) = rest.split_first() {
        match verb.as_str() {
            "context" => return context(&inv, args),
            "usage" => return crate::stats_usage::usage(&inv, args),
            "burn" => return crate::stats_usage::burn(&inv, args),
            _ => {}
        }
    }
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

fn context(inv: &Invocation, args: &[String]) -> anyhow::Result<String> {
    use std::fmt::Write;
    use tod_store::{
        context_opening_stats,
        fleet::{FleetPaths, schema},
    };

    let phase = match args {
        [] => None,
        [flag, phase] if flag == "--phase" => Some(phase.as_str()),
        _ => anyhow::bail!("usage: tod-cli stats context [--phase <PHASE>]"),
    };
    let paths = FleetPaths::new(&inv.data_root)?;
    let conn = schema::open_read_connection(paths.db())?;
    let openings = context_opening_stats::report(&conn, phase)?;
    if inv.json {
        return Ok(serde_json::to_string(&openings)?);
    }
    let mut out = String::from("OPENING CONTEXT (estimated at four characters per token)\n");
    if openings.is_empty() {
        out.push_str("  No recorded openings match.\n");
    }
    for opening in openings {
        writeln!(
            out,
            "  {} | {} | {} | {} tokens | {}",
            opening.phase,
            opening.platform,
            opening.protocol,
            opening.opening_tokens,
            opening.source
        )?;
        if let (Some(version), Some(parts), Some(grown)) = (
            opening.context_version,
            opening.parts,
            opening.grown_guidance_tokens,
        ) {
            writeln!(out, "    Version {version} | grown guidance {grown} tokens")?;
            for part in parts {
                let growth = if part.grown_guidance {
                    "grown"
                } else {
                    "fixed"
                };
                writeln!(
                    out,
                    "    {:>6}  {growth:<5}  {:<16} {}",
                    part.tokens, part.kind, part.name
                )?;
            }
        } else {
            out.push_str(
                "    Part sizes and grown guidance unavailable for this archived opening.\n",
            );
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use tod_store::context_versions::{Part, Stamp};
    use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
    use tod_store::interview::{ACTOR_USER, InterviewCommand};

    #[test]
    fn context_report_and_review_measures_use_the_same_opening_version() {
        let (root, node) = crate::tests::data_root();
        let conn = tod_store::fleet::schema::open_writer_connection(&root.join("tod.db")).unwrap();
        let repo = ConversationRepo::new(&conn);
        let id = repo
            .create(
                Focus::Node(node),
                ProtocolKind::Review,
                Some("claude"),
                None,
                None,
            )
            .unwrap()
            .id;
        let user = repo.append_turn(id, TurnRole::User, "Review now.").unwrap();
        repo.record_report(id, &tod_store::review::done_report())
            .unwrap();
        repo.append_turn(id, TurnRole::Agent, "Review complete.")
            .unwrap();
        let platform = tod_store::parse_platform("claude").unwrap();
        let stamp = Stamp {
            phase: "review".into(),
            launch: tod_store::AgentLaunchOptions::for_platform(platform),
            overlay_commit: None,
            parts: vec![Part {
                kind: "skill".into(),
                name: "review check".into(),
                hash: Some("fixture".into()),
                tokens: 2,
                grown_guidance: true,
            }],
            tokens: 10,
        };
        let version = stamp.version().unwrap();
        tod_store::interview::execute(
            &conn,
            &root,
            ACTOR_USER,
            &InterviewCommand::StampConversationContext {
                conversation_id: id,
                seq: user.seq,
                stamp,
            },
        )
        .unwrap();
        drop(conn);

        let cli = |args: &[&str]| {
            let mut all = vec![
                "--data-root".to_owned(),
                root.display().to_string(),
                "--json".into(),
                "stats".into(),
            ];
            all.extend(args.iter().map(|arg| arg.to_string()));
            let result = crate::run_with(&all, &|key| {
                (key == "TOD_OPERATOR").then(|| "shepherd".into())
            })
            .unwrap();
            serde_json::from_str::<serde_json::Value>(&result).unwrap()
        };
        let context = cli(&["context", "--phase", "review"]);
        let measures = cli(&["--section", "measures"]);
        assert_eq!(context[0]["context_version"], version);
        assert_eq!(context[0]["parts"][0]["name"], "review check");
        assert_eq!(context[0]["grown_guidance_tokens"], 2);
        assert_eq!(measures["measures"]["rows"][0]["context_version"], version);
        assert_eq!(
            measures["measures"]["rows"][0]["first_pass_clean_rate"],
            1.0
        );
    }
}
