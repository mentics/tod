use anyhow::{Context, Result};
use tod_store::{
    interview::InterviewCommand,
    patterns::{self, Sort},
};
use uuid::Uuid;

use crate::{Invocation, args::Args};

pub(crate) const USAGE: &str = "\
tod-cli improve — persistent process improvement

COMMANDS:
    mine --from <DATE> --to <DATE> [--node <TASK>]... [--under <PARENT>]
         [--platform claude|codex] [--passes <LIST>] [--budget <DOLLARS>]
         [--then review] [--dry-run]
    mine status [<RUN>]
    mine stop <RUN>
    mine resume <RUN>
    replay --change <ID> --node <NODE>... [--phase design|active|review] [--guidance half|without:<ITEM>]
    session register --kind shepherd --path <FILE> --role manager|cli|ui --owner <ID>
                     [--platform claude|codex] [--node <NODE>]
    overlay seed --project <CHECKOUT> [--from <DIR>]
    overlay decide <PATH> --take project|overlay|merge --reason <TEXT> [--text <BODY>]
    overlay accept <NODE>
    status
    ledger [--target <TARGET>] [--limit <N>]
    stats
    review
    patterns [--status <STATUS>] [--target <TARGET>]
    pattern show <PATTERN>
    pattern assign <LESSON> <PATTERN>
    pattern new <LESSON> --target <TARGET> --cause <CAUSE> --title <TITLE>
    pattern merge <FROM> <INTO>
    change record --pattern <PATTERN> --target <PATH> --mechanism <MECHANISM>
                  --stronger-ruled-out <TEXT> --expects <TEXT> [--measure opening_tokens_down] [--ref <COMMIT>]
                  [--lesson <LESSON> (repeatable)] [--contradicts <CHANGE> --reconciled <TEXT>]
";

pub(crate) fn run(inv: Invocation, env: crate::operator::Env) -> Result<String> {
    if inv.rest.is_empty()
        || inv
            .rest
            .iter()
            .any(|arg| matches!(arg.as_str(), "-h" | "--help"))
    {
        return Ok(USAGE.trim_end().into());
    }
    if inv.rest.first().is_some_and(|noun| noun == "mine") {
        return crate::improve_mine::run(inv, env);
    }
    let args = Args::parse(&inv.rest)?;
    let positional: Vec<_> = args.positional.iter().map(String::as_str).collect();
    if positional.as_slice() == ["replay-child"] {
        let request = serde_json::from_reader(std::io::stdin().lock())?;
        return Ok(serde_json::to_string(&tod_core::replay::lifecycle::run(request, &inv.data_root)?)?);
    }
    if positional.as_slice() == ["replay"] {
        crate::operator::refuse_agent_session("starting a lifecycle replay", env)?;
        return replay(&inv, &args);
    }
    let op = match positional.as_slice() {
        ["session", "register"] => {
            crate::operator::refuse_agent_session("registering a shepherd transcript", env)?;
            anyhow::ensure!(args.require("--kind")? == "shepherd", "only shepherd sessions can be registered");
            let paths = std::path::absolute(args.require("--path")?)?;
            let path = if paths.exists() { std::fs::canonicalize(paths)? } else { paths };
            let client = tod_core::interview::client::InterviewClient::new(&inv.data_root, tod_store::interview::ACTOR_USER);
            let settings = tod_store::TodSettings::load(&tod_store::TodPaths::at(&inv.data_root))?;
            let node = args.get("--node").or(settings.process_review.parent.as_deref())
                .map(|slug| crate::node::resolve(&inv, slug)).transpose()?;
            let platform = match args.get("--platform").unwrap_or("claude") {
                "claude" => "claude",
                "codex" | "open_ai" => "open_ai",
                other => anyhow::bail!("unsupported shepherd platform {other:?}"),
            };
            let registered = client.interview(InterviewCommand::RegisterShepherdSession(tod_store::shepherd_sessions::Register {
                path, owner: args.require("--owner")?.into(), role: args.require("--role")?.into(), platform: platform.into(), node,
            }))?;
            let id: Uuid = serde_json::from_value(registered["conversation"].clone())?;
            return if inv.json { Ok(serde_json::to_string(&registered)?) } else { Ok(format!("registered shepherd session {id}")) };
        }
        ["overlay", "seed"] => {
            crate::operator::refuse_agent_session("seeding an overlay", env)?;
            let project = std::fs::canonicalize(args.require("--project")?)?;
            let checkout = tod_store::fleet::Workdir::host(project);
            let candidate = args.get("--from").map(std::path::Path::new);
            let overlay = tod_store::overlay::seed(&inv.data_root, &checkout, candidate)?;
            let head = overlay.head()?;
            return if inv.json {
                Ok(serde_json::to_string(&serde_json::json!({"path": overlay.path(), "commit": head}))?)
            } else {
                Ok(format!("Seeded overlay {} at {head}", overlay.path().display()))
            };
        }
        ["overlay", "decide", path] => {
            let client = phase_client(&inv, env);
            client.interview(InterviewCommand::DecideOverlayReview {
                choice: tod_store::overlay::review::Choice {
                    path: path.to_string(),
                    take: args.require("--take")?.parse()?,
                    text: args.get("--text").map(str::to_owned),
                    reason: args.require("--reason")?.into(),
                },
            })?;
            return Ok(format!("Recorded the overlay decision for {path}."));
        }
        ["overlay", "accept", node] => {
            crate::operator::refuse_agent_session("accepting an overlay review", env)?;
            let node = crate::node::resolve(&inv, node)?;
            let client = tod_core::interview::client::InterviewClient::new(&inv.data_root, tod_store::interview::ACTOR_USER);
            let review = client.read_existing(|conn| tod_store::overlay::review::ready(conn, node))?;
            let commit = tod_store::overlay::review::apply_approved(&inv.data_root, &review)?;
            client.interview(InterviewCommand::CompleteOverlayReview { node, commit: commit.clone() })?;
            return Ok(format!("Merged the overlay review at {commit}."));
        }
        ["change", "record"] => return record_change(&inv, &args),
        ["status"] => return lifecycle_status(&inv),
        ["ledger"] => return ledger(&inv, &args),
        ["stats"] => return lifecycle_stats(&inv),
        ["review"] => {
            crate::operator::refuse_agent_session("starting a process review", env)?;
            return manual_review(&inv);
        }
        ["patterns"] => return list(&inv, &args),
        ["pattern", "show", id] => return show(&inv, id.parse()?),
        ["pattern", "assign", lesson, pattern] => Sort::Assign {
            lesson: lesson.parse()?,
            pattern: pattern.parse()?,
        },
        ["pattern", "new", lesson] => Sort::New {
            lesson: lesson.parse()?,
            target: args.require("--target")?.into(),
            cause: args.require("--cause")?.into(),
            title: args.require("--title")?.into(),
        },
        ["pattern", "merge", from, into] => Sort::Merge {
            from: from.parse()?,
            into: into.parse()?,
        },
        _ => anyhow::bail!("{USAGE}"),
    };
    let client = if crate::operator::enabled(env) && env("TOD_INTERVIEW_ACTOR").is_none() {
        tod_core::interview::client::InterviewClient::new(
            &inv.data_root,
            tod_store::interview::ACTOR_USER,
        )
    } else {
        inv.client()
    };
    let result = client.interview(InterviewCommand::SortPattern(op))?;
    if inv.json {
        return Ok(serde_json::to_string(&result)?);
    }
    let pattern: Uuid = serde_json::from_value(result["pattern"].clone())
        .context("the writer returned no pattern")?;
    Ok(format!("pattern {pattern}"))
}

fn list(inv: &Invocation, args: &Args) -> Result<String> {
    use tod_core::self_improvement::reports;
    let settings = settings(inv)?;
    let patterns = inv.client().read_existing(|conn| reports::patterns(
        conn, &settings, tod_store::outline::now_ms(), args.get("--status"), args.get("--target"),
    ))?;
    if inv.json { return Ok(serde_json::to_string(&patterns)?); }
    if patterns.is_empty() { return Ok("no patterns".into()); }
    Ok(patterns.into_iter().map(|row| {
        let rank = row.rank.map(|rank| format!("#{rank}")).unwrap_or_else(|| "unranked".into());
        format!("{rank}  {}  {}  {}  {}", row.pattern.id, row.pattern.status, row.pattern.target, row.pattern.title)
    }).collect::<Vec<_>>().join("\n"))
}

fn settings(inv: &Invocation) -> Result<tod_store::settings::ProcessReviewSettings> {
    Ok(tod_store::TodSettings::load(&tod_store::TodPaths::at(&inv.data_root))?.process_review)
}

fn lifecycle_status(inv: &Invocation) -> Result<String> {
    use std::fmt::Write;
    let status = inv.client().read_existing(tod_core::self_improvement::reports::status)?;
    if inv.json { return Ok(serde_json::to_string(&status)?); }
    let mut out = String::from("Improvement lifecycle\n");
    for (heading, counts) in [("Patterns", status.patterns), ("Changes", status.changes)] {
        let _ = writeln!(out, "{heading}");
        for (state, count) in counts { let _ = writeln!(out, "  {state}  {count}"); }
    }
    let _ = writeln!(out, "Mining runs");
    for progress in status.runs {
        let _ = writeln!(out, "  {}  {}  {}/{} passes  ${:.6}", progress.run.id, progress.run.state,
            progress.completed, progress.total, progress.run.spent_micros as f64 / 1_000_000.0);
    }
    Ok(out.trim_end().into())
}

fn ledger(inv: &Invocation, args: &Args) -> Result<String> {
    use std::fmt::Write;
    let limit = args.get("--limit").map(str::parse).transpose()?.unwrap_or(50);
    anyhow::ensure!((1..=500).contains(&limit), "--limit must be between 1 and 500");
    let rows = inv.client().read_existing(|conn|
        tod_core::self_improvement::reports::changes(conn, args.get("--target"), limit))?;
    if inv.json { return Ok(serde_json::to_string(&rows)?); }
    if rows.is_empty() { return Ok("no improvement changes".into()); }
    let mut out = String::new();
    for row in rows {
        let change = row.change;
        let _ = writeln!(out, "{}  {}  {}  {}", change.id, change.draft.target, change.draft.commit,
            change.verdict.as_deref().unwrap_or("pending"));
        let _ = writeln!(out, "  Expected effect  {}", change.draft.expects);
        if let Some(watch) = row.watch {
            for platform in &watch.required {
                match watch.platforms.get(platform) {
                    Some(item) => { let _ = writeln!(out, "  {platform}  {}  {}/{} → {}/{} cases per node",
                        item.verdict.as_str(), item.before.cases, item.before.nodes, item.after.cases, item.after.nodes); }
                    None => { let _ = writeln!(out, "  {platform}  pending"); }
                }
            }
        }
        if let Some(replay) = row.replay { let _ = writeln!(out, "  Replay  {}", replay.detail); }
    }
    Ok(out.trim_end().into())
}

fn lifecycle_stats(inv: &Invocation) -> Result<String> {
    use std::fmt::Write;
    use tod_core::self_improvement::reports;
    let settings = settings(inv)?;
    let (budget, measures) = inv.client().read_existing(|conn| Ok((reports::budget(conn, &settings)?, reports::measures(conn)?)))?;
    if inv.json { return Ok(serde_json::to_string(&serde_json::json!({"budget": budget, "measures": measures}))?); }
    let mut out = String::from("Opening guidance budget\n");
    for phase in budget {
        let _ = writeln!(out, "{}  {} token maximum", phase.phase, phase.max_tokens);
        for opening in phase.openings {
            let guidance = opening.grown_guidance_tokens.map(|tokens| tokens.to_string()).unwrap_or_else(|| "unmeasured".into());
            let _ = writeln!(out, "  {} {}  {} opening tokens  {guidance} guidance tokens", opening.platform, opening.protocol, opening.opening_tokens);
            for part in opening.parts.into_iter().flatten() {
                let _ = writeln!(out, "    {}  {} tokens", part.name, part.tokens);
            }
        }
    }
    let _ = writeln!(out, "Lifecycle measures");
    for row in measures.rows {
        let _ = writeln!(out, "  {}  {}  {}  {} clean / {} first reviews, {} later findings, {} agent turns",
            row.dimensions.phase, row.dimensions.platform.as_deref().unwrap_or("unknown platform"),
            row.dimensions.context_version.as_deref().unwrap_or("unversioned"), row.totals.first_pass_clean,
            row.totals.first_passes, row.totals.later_round_findings, row.totals.turns);
    }
    for reason in measures.unavailable { let _ = writeln!(out, "  {reason}"); }
    Ok(out.trim_end().into())
}

fn manual_review(inv: &Invocation) -> Result<String> {
    let settings = settings(inv)?;
    let client = tod_core::interview::client::InterviewClient::new(&inv.data_root, tod_store::interview::ACTOR_USER);
    anyhow::ensure!(settings.parent.is_some(), "process_review.parent is not set");
    let lessons = client.read_existing(tod_store::patterns::ready)?;
    if !lessons.is_empty() {
        client.interview(InterviewCommand::MatchPatterns { lessons })?;
    }
    let (nodes, commands) = client.read_existing(|conn| tod_core::process_review::prepare_manual_review(
        conn, &settings, tod_store::outline::now_ms(),
    ))?;
    if !commands.is_empty() {
        client.interview(InterviewCommand::Batch { commands })?;
    }
    if inv.json { return Ok(serde_json::to_string(&serde_json::json!({"review_nodes": nodes}))?); }
    if nodes.is_empty() { return Ok("No eligible patterns or unsorted cases.".into()); }
    Ok(nodes.into_iter().map(|id| format!("Created process review {id}")).collect::<Vec<_>>().join("\n"))
}

fn show(inv: &Invocation, id: Uuid) -> Result<String> {
    use std::fmt::Write as _;
    let (pattern, history) = inv.client().read(move |conn| patterns::history(conn, id))?;
    if inv.json {
        return Ok(serde_json::to_string(
            &serde_json::json!({ "pattern": pattern, "history": history }),
        )?);
    }
    let mut out = format!(
        "{} · {} ({})\nTarget: {}\nCause: {}",
        pattern.id, pattern.title, pattern.status, pattern.target, pattern.cause
    );
    if !pattern.platforms.is_empty() {
        let _ = write!(out, "\nPlatforms: {}", pattern.platforms.join(", "));
    }
    for evidence in history {
        let case = evidence.lesson;
        let _ = write!(
            out,
            "\n- {}  {}  {}  {}",
            case.id, case.status, case.node_id, case.summary
        );
        for session in evidence.sessions {
            let _ = write!(
                out,
                "\n  - {} on {} (turns {}–{})",
                session.conversation, session.node, session.first_turn, session.last_turn
            );
            if let Some(tokens) = session.cost_tokens {
                let _ = write!(
                    out,
                    ", {tokens} {}tokens",
                    if session.estimated { "estimated " } else { "" }
                );
            }
        }
    }
    Ok(out)
}

fn phase_client(inv: &Invocation, env: crate::operator::Env) -> tod_core::interview::client::InterviewClient {
    let actor = env(tod_store::interview::ACTOR_ENV)
        .or_else(|| env(tod_core::conversation::implement::IMPLEMENT_CONVERSATION_ENV)
            .and_then(|value| value.parse::<Uuid>().ok())
            .map(tod_store::conversation::agent_actor_for))
        .unwrap_or_else(|| tod_store::interview::ACTOR_AGENT.to_string());
    tod_core::interview::client::InterviewClient::new(&inv.data_root, actor)
}

fn record_change(inv: &Invocation, args: &Args) -> Result<String> {
    use tod_store::fleet::{FilesDirectory, node_actions::resolve_files_for_node};
    use tod_store::improvement_changes::{self, RecordChange};

    let client = inv.client();
    let target = args.require("--target")?.trim().trim_start_matches("./");
    anyhow::ensure!(
        !target.is_empty()
            && std::path::Path::new(target)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_))),
        "--target must be a checkout-relative file path"
    );
    let workdir = client.read(|conn| {
        let run = improvement_changes::run_for_actor(conn, client.actor())?;
        let files =
            resolve_files_for_node(conn, &run.to_string())?.context("the review has no Files")?;
        match files.directory() {
            FilesDirectory::Ready(workdir) => Ok(workdir),
            FilesDirectory::NotMade => anyhow::bail!("the review checkout has not been made"),
            FilesDirectory::Missing(reason) => anyhow::bail!("{reason}"),
        }
    })?;
    let reference = format!("{}^{{commit}}", args.get("--ref").unwrap_or("HEAD"));
    let commit = workdir.git(&["rev-parse", "--verify", "--end-of-options", &reference])?;
    let commit = commit.trim().to_string();
    let changed = workdir.git(&[
        "diff-tree",
        "--root",
        "--no-commit-id",
        "--name-only",
        "--no-renames",
        "-r",
        "-z",
        &commit,
    ])?;
    anyhow::ensure!(
        changed.split('\0').any(|file| file == target),
        "commit {commit} does not change {target}"
    );
    let description = args.require("--expects")?;
    let expects = match args.get("--measure") {
        None => description.to_owned(),
        Some("opening_tokens_down") => format!("opening_tokens_down: {description}"),
        Some(measure) => anyhow::bail!("unknown watch measure {measure:?}"),
    };
    let result = client.interview(InterviewCommand::RecordImprovementChange(RecordChange {
        pattern: args.require("--pattern")?.parse()?,
        target: target.into(),
        mechanism: args.require("--mechanism")?.parse()?,
        stronger_ruled_out: args.require("--stronger-ruled-out")?.into(),
        expects,
        contradicts: args.get("--contradicts").map(str::parse).transpose()?,
        reconciled: args.get("--reconciled").map(str::to_owned),
        commit,
        evidence: args
            .get_all("--lesson")
            .into_iter()
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()?,
    }))?;
    if inv.json {
        return Ok(serde_json::to_string(&result)?);
    }
    let id: Uuid = serde_json::from_value(result["id"].clone())?;
    Ok(format!("improvement change {id}"))
}


fn replay(inv: &Invocation, args: &Args) -> Result<String> {
    use std::{io::Write, process::{Command, Stdio}};
    let change = args.require("--change")?.parse::<Uuid>()?;
    let names = args.get_all("--node");
    anyhow::ensure!(!names.is_empty(), "replay needs at least one --node");
    let mut comparisons = Vec::new();
    let client = inv.client();
    for raw in names {
        let node = match raw.parse::<Uuid>() {
            Ok(id) => id,
            Err(_) => client.read_existing(|conn| Ok(tod_store::outline::repos::NodeRepo::new(conn)
                .get_by_slug(raw)?.with_context(|| format!("node {raw:?} does not exist"))?.id))?,
        };
        let phase = args.get("--phase").unwrap_or("active");
        let request = client.read_existing(|conn| tod_core::replay::lifecycle::capture(
            conn, &inv.data_root, node, change, phase, args.get("--guidance"), false,
        ))?;
        let root = tempfile::Builder::new().prefix("tod-lifecycle-replay-").tempdir()?;
        let mut command = Command::new(std::env::current_exe()?);
        command.env_clear().env(tod_store::replay_guard::ENV, "1").env("HOME", root.path());
        for key in ["PATH", "DOCKER_HOST", "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "TOD_MEDIA_ROOT", "TMPDIR"] {
            if let Some(value) = std::env::var_os(key) { command.env(key, value); }
        }
        let mut child = command.arg("--data-root").arg(root.path()).args(["improve", "replay-child"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        child.stdin.take().context("replay child has no input")?.write_all(&serde_json::to_vec(&request)?)?;
        let output = child.wait_with_output()?;
        anyhow::ensure!(output.status.success(), "replay of {node} failed: {}", String::from_utf8_lossy(&output.stderr).trim());
        comparisons.push(serde_json::from_slice::<tod_core::replay::lifecycle::Comparison>(&output.stdout)?);
    }
    if inv.json {
        return Ok(serde_json::to_string_pretty(&comparisons)?);
    }
    Ok(comparisons.iter().map(|result| format!(
        "{} · {} original kickbacks, {} in replay · ended in {} ({:?})",
        result.original, result.original_kickbacks, result.replay_kickbacks, result.stopped_in, result.outcome,
    )).collect::<Vec<_>>().join("\n"))
}
