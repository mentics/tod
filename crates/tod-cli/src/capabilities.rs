//! `tod-cli capabilities` — which capabilities a node has, and their settings.
//!
//! Every write goes through the same mutations the app's capability editor
//! uses, so inside a conversation each one lands in the change set and can be
//! reversed there. The lifecycle *state* is deliberately absent: only the
//! lifecycle processes move it.

use crate::Invocation;
use crate::args::Args;
use tod_store::conversation::{CapabilitySettings, Entity, EntitySnapshot, snapshot};
use tod_store::interview::InterviewCommand;
use tod_store::outline::{Capability, OutlineMutation};
use uuid::Uuid;

pub(crate) const USAGE: &str = "\
tod-cli capabilities — a node's capabilities and their settings

Nodes may be addressed by slug or full UUID. <CAP> is one of spec, lifecycle,
agent, generator, tags, files, ticket, environment, lifecycle-config, groups.

COMMANDS:
    list    <NODE>
    enable  <NODE> <CAP>...
    disable <NODE> <CAP>
    set     <NODE> agent [--platform claude|codex|cursor|google] [--model <TEXT>] [--effort <TEXT>]
    set     <NODE> files [--location <NAME|ID>] [--branch <TEXT>] [--agent-docs overlay|project]
    set     <NODE> ticket [--ticket <ID>] [--pr <URL>]...
    set     <NODE> tags (--tags <A,B,..> | --add <TAG> | --remove <TAG>)
    set     <NODE> generator --source <TYPE> --config <JSON>
    set     <NODE> lifecycle-config (--phase <PHASE> [--skills <A,B,..>] [--platform <NAME>] [--model <TEXT>] [--effort <TEXT>] | --clear <PHASE> | --pr-draft-review on|off|inherit)
    set     <NODE> groups --lifecycle <true|false>

`list` shows the enabled capabilities and each one's settings. `enable` adds
capabilities with their defaults; generator and lifecycle cannot both be on.
`disable` removes one capability and everything that belongs to it (a Spec's
obligations and details, a generator's generated nodes, ...); it is archived,
so it can be reversed, and refused while something still runs off it (a live
agent, an open shell, a worktree). `set` changes only the settings given; an
empty value (`--model ''`) clears one. A node is at most one ticket:
`--ticket` replaces it (`--ticket ''` clears it); note any related tickets
on the node instead. `--pr` replaces the whole list when given. The capability must already be enabled. A node's lifecycle
state cannot be set here.

`lifecycle-config` sets the skills the agent for a phase uses, and the model
and effort it runs with, for this node and everything below it. <PHASE> is one
of proposed, design, planning, implement, verify, verify_evaluate, review,
review_risk, fix, pr, pr_draft, pr_review, merged, released, learn
(`verify_evaluate` is the evaluator of verification's evidence; unset, it
takes `verify`'s. `review_risk` is a review round's risk reviewer; unset, it
takes `review`'s), or
guidance (the guidance selector: `--model` and `--effort` only, haiku at low
effort unless set). `--skills` replaces that phase's list
(`--skills ''` means no skills, even where an ancestor sets some); `--model`
and `--effort` set that phase's (`--model ''` unsets one, so an ancestor's, the
node's Agent capability, or the settings apply again); each resolves on its own
from the nearest node that sets it, and wins over the Agent capability for that
phase only. `--clear` removes the phase from this node so the nearest ancestor's
applies again. Other phases are untouched.

`--skills` takes names separated by commas. A semicolon starts a new group:
the first group is worked in the phase agent's own session and every later one
in a session of its own, run in order each time the phase runs (`a, b; c` is two
groups). A leading semicolon (`; c`) leaves the phase agent's own session with no
skills. An empty group (a trailing `;`, or two in a row) is refused.

`--pr-draft-review on` includes the review steps in `pr_draft`: once the bots
and checks are done, the `review` phase's code review runs on the pull request,
its findings are posted there, and the pull request's agent fixes them with the
`fix` phase's skills. `off` leaves them out; `inherit` takes the nearest
ancestor's choice again (off when none says).

`groups --lifecycle true` shows the node's children grouped by lifecycle state.
Every child then needs the Lifecycle capability: those without it move down to
the first place that accepts them (the next sibling of the node, and so on up).

`--location` picks which of the user's Files locations the node (and every node
below it that does not enable Files itself) works from; `--location ''` picks
none. A location is a named setup the user keeps in the app (a workspace
directory, and whether each node gets a worktree, runs in a dev container, or
gets a cloud sandbox). They cannot be created or edited from here, and an
unknown name is refused with the names that exist. `--branch` is this node's
own branch.

Picking a different location is refused while any node has a worktree or
sandbox made from this node's current one that the new one would not make:
the user removes those in the app, which pushes each branch first.
";

pub fn run(inv: Invocation) -> anyhow::Result<String> {
    let mut rest = inv.rest.clone();
    if rest.is_empty() || rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(USAGE.trim_end().to_string());
    }
    let command = rest.remove(0);
    let args = Args::parse(&rest)?;
    let raw_node = args
        .positional
        .first()
        .ok_or_else(|| anyhow::anyhow!("<NODE> is required\n\n{}", USAGE.trim_end()))?;
    let node = crate::node::resolve(&inv, raw_node)?;
    match command.as_str() {
        "list" => list(&inv, node),
        "enable" => enable(&inv, node, &args.positional[1..]),
        "disable" => disable(&inv, node, &args.positional[1..]),
        "set" => set(&inv, node, &args),
        other => anyhow::bail!("unknown command `{other}`\n\n{}", USAGE.trim_end()),
    }
}

fn parse_cap(raw: &str) -> anyhow::Result<Capability> {
    Capability::parse(&raw.to_ascii_lowercase()).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown capability `{raw}` (expected: spec, lifecycle, agent, generator, tags, files, ticket, environment, lifecycle-config, groups)"
        )
    })
}

/// The location `reference` names (its name or id), or why there is none.
fn find_location(
    inv: &Invocation,
    reference: &str,
) -> anyhow::Result<tod_store::fleet::FilesPlace> {
    use tod_store::fleet::repos::files_place::FilesPlaceRepo;
    let (found, all) = inv.client().read(|conn| {
        let repo = FilesPlaceRepo::new(conn);
        Ok((repo.find(reference)?, repo.list()?))
    })?;
    found.ok_or_else(|| {
        let names: Vec<String> = all.iter().map(|p| p.name.clone()).collect();
        if names.is_empty() {
            anyhow::anyhow!(
                "no Files location named `{reference}`, and none are set up: ask the user to \
                 create one in the app (the status bar's Locations)"
            )
        } else {
            anyhow::anyhow!(
                "no Files location named `{reference}`; the user has: {}",
                names.join(", ")
            )
        }
    })
}

/// Refuse picking `place` when worktrees or sandboxes made from this node's
/// current location would be left behind: removing those needs the user
/// (uncommitted work, a push), so it happens in the app.
fn refuse_orphaning_locations(
    inv: &Invocation,
    node: Uuid,
    place: Option<&tod_store::fleet::FilesPlace>,
) -> anyhow::Result<()> {
    use tod_store::fleet::repos::files_location::FilesLocationRepo;
    let recipe = place.map(|p| p.clone().normalized().recipe_key());
    let source = node.to_string();
    let made = inv.client().read(|conn| {
        Ok(FilesLocationRepo::new(conn)
            .list_all()?
            .into_iter()
            .filter(|l| l.source_node_id == source && Some(&l.recipe) != recipe.as_ref())
            .count())
    })?;
    if made > 0 {
        anyhow::bail!(
            "{made} node(s) have a worktree or sandbox made from this node's current Files \
             location. Picking another would leave them behind; ask the user to change it in \
             the app, which removes them (pushing each branch first)."
        );
    }
    Ok(())
}

/// The node's enabled capabilities and settings.
fn current(inv: &Invocation, node: Uuid) -> anyhow::Result<(Vec<Capability>, CapabilitySettings)> {
    match inv
        .client()
        .read(|conn| snapshot(conn, Entity::Capabilities, node))?
    {
        Some(EntitySnapshot::Capabilities {
            enabled, settings, ..
        }) => Ok((enabled, settings)),
        _ => anyhow::bail!("node {node} not found"),
    }
}

fn list(inv: &Invocation, node: Uuid) -> anyhow::Result<String> {
    let (enabled, s) = current(inv, node)?;
    if inv.json {
        return Ok(serde_json::json!({
            "enabled": enabled.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            "settings": s,
        })
        .to_string());
    }
    if enabled.is_empty() {
        return Ok("(none)".to_string());
    }
    let or_none = |v: &Option<String>| v.clone().unwrap_or_else(|| "(none)".to_string());
    let list = |v: &[String]| {
        if v.is_empty() {
            "(none)".to_string()
        } else {
            v.join(", ")
        }
    };
    let mut lines = Vec::new();
    for cap in &enabled {
        lines.push(match cap {
            Capability::Spec => format!("spec: {} obligation(s)", s.obligations),
            Capability::Lifecycle => "lifecycle".to_string(),
            Capability::Agent => format!(
                "agent: platform {}, model {}, effort {}",
                or_none(&s.agent_platform),
                or_none(&s.agent_model),
                or_none(&s.agent_effort)
            ),
            Capability::Files => {
                let place = match (&s.files_place_name, &s.files_place) {
                    (Some(name), _) => name.clone(),
                    (None, Some(id)) => format!("{id} (no longer exists)"),
                    (None, None) => "(none)".to_string(),
                };
                let detail = match &s.files_place {
                    Some(id) => inv
                        .client()
                        .read(|conn| {
                            tod_store::fleet::repos::files_place::FilesPlaceRepo::new(conn).get(id)
                        })?
                        .map(|p| {
                            format!(
                                " ({}, dir {})",
                                p.describe(),
                                p.repo().unwrap_or("not set")
                            )
                        })
                        .unwrap_or_default(),
                    None => String::new(),
                };
                format!("files: location {place}{detail}, branch {}", or_none(&s.branch))
            }
            Capability::Ticket => format!(
                "ticket: ticket {}; pull requests {}",
                or_none(&s.ticket),
                list(&s.linked_prs)
            ),
            Capability::Tags => format!("tags: {}", list(&s.tags)),
            Capability::Environment => {
                "environment: see `tod-cli environment list`".to_string()
            }
            Capability::LifecycleConfig => {
                let (skills, agents) = inv.client().read(|conn| {
                    Ok((
                        tod_store::lifecycle_config::skills(conn, node)?,
                        tod_store::lifecycle_config::agents(conn, node)?,
                    ))
                })?;
                let review = inv
                    .client()
                    .read(|conn| tod_store::lifecycle_config::own_pr_draft_review(conn, node))?
                    .map(|on| format!("; pr_draft review steps {}", if on { "on" } else { "off" }))
                    .unwrap_or_default();
                let phases: std::collections::BTreeSet<&String> = skills.keys().chain(agents.keys()).collect();
                let listed = if phases.is_empty() {
                    "lifecycle-config: no phases set".to_string()
                } else {
                    let phases: Vec<String> = phases
                        .into_iter()
                        .map(|phase| {
                            let mut parts = Vec::new();
                            match skills.get(phase) {
                                Some(names) if names.is_empty() => parts.push("skills none".to_string()),
                                Some(names) => parts.push(format!(
                                    "skills {}",
                                    tod_store::lifecycle_config::format_list(names)
                                )),
                                None => {}
                            }
                            if let Some(agent) = agents.get(phase) {
                                if let Some(platform) = agent.platform {
                                    parts.push(format!("provider {}", platform.label()));
                                }
                                if let Some(model) = &agent.model {
                                    parts.push(format!("model {model}"));
                                }
                                if let Some(effort) = &agent.effort {
                                    parts.push(format!("effort {effort}"));
                                }
                            }
                            format!("{phase}: {}", parts.join(", "))
                        })
                        .collect();
                    format!("lifecycle-config: {}", phases.join("; "))
                };
                format!("{listed}{review}")
            }
            Capability::Groups => {
                let on = inv.client().read(|conn| tod_store::groups::by_lifecycle(conn, node))?;
                format!("groups: by lifecycle {}", if on { "on" } else { "off" })
            }
            Capability::Generator => match &s.generator {
                Some((source, config)) => format!(
                    "generator: source {source}, {} generated node(s), config {config}",
                    s.managed_nodes
                ),
                None => "generator: not configured".to_string(),
            },
        });
    }
    Ok(lines.join("\n"))
}

fn enable(inv: &Invocation, node: Uuid, raw: &[String]) -> anyhow::Result<String> {
    if raw.is_empty() {
        anyhow::bail!("give at least one <CAP> to enable");
    }
    let caps = raw.iter().map(|r| parse_cap(r)).collect::<anyhow::Result<Vec<_>>>()?;
    let (have, _) = current(inv, node)?;
    let wanted: Vec<Capability> = caps.into_iter().filter(|c| !have.contains(c)).collect();
    if wanted.is_empty() {
        return Ok("already enabled".to_string());
    }
    let labels: Vec<&str> = wanted.iter().map(|c| c.as_str()).collect();
    write(inv, OutlineMutation::EnableCapabilities {
        node_id: node,
        capabilities: wanted.clone(),
    })?;
    Ok(format!("enabled {}", labels.join(", ")))
}

fn disable(inv: &Invocation, node: Uuid, raw: &[String]) -> anyhow::Result<String> {
    let [raw] = raw else {
        anyhow::bail!("give exactly one <CAP> to disable");
    };
    let cap = parse_cap(raw)?;
    let (have, _) = current(inv, node)?;
    if !have.contains(&cap) {
        return Ok(format!("{} is not enabled", cap.as_str()));
    }
    write(inv, OutlineMutation::DisableCapability {
        node_id: node,
        capability: cap,
    })?;
    Ok(format!("disabled {}", cap.as_str()))
}

/// Apply one mutation the way every other outline write from `tod-cli` is
/// applied, so a conversation records it in its change set.
fn write(inv: &Invocation, mutation: OutlineMutation) -> anyhow::Result<()> {
    inv.client().interview(InterviewCommand::Outline {
        mutation,
    })?;
    Ok(())
}

/// A flag's new value: absent keeps `old`, empty clears it.
fn merged(args: &Args, flag: &str, old: Option<String>) -> Option<String> {
    match args.get(flag) {
        None => old,
        Some(v) if v.trim().is_empty() => None,
        Some(v) => Some(v.trim().to_string()),
    }
}

fn parse_agent_platform(value: &str) -> anyhow::Result<Option<tod_store::AgentPlatform>> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    tod_store::agent_launch::parse_platform(value).map(Some).ok_or_else(|| {
        anyhow::anyhow!("unknown provider `{value}` (expected claude, codex, cursor, or google)")
    })
}

fn set(inv: &Invocation, node: Uuid, args: &Args) -> anyhow::Result<String> {
    let cap = parse_cap(
        args.positional
            .get(1)
            .ok_or_else(|| anyhow::anyhow!("set needs a capability: agent, files, ticket, tags, or generator"))?,
    )?;
    let (have, s) = current(inv, node)?;
    if !have.contains(&cap) {
        anyhow::bail!(
            "{} is not enabled on this node; `capabilities enable` it first",
            cap.as_str()
        );
    }
    let mutation = match cap {
        Capability::Agent => {
            let platform = match args.get("--platform") {
                Some(value) => parse_agent_platform(value)?.map(|provider| {
                    tod_store::agent_launch::platform_storage(provider).to_string()
                }),
                None => s.agent_platform,
            };
            OutlineMutation::SetNodeAgent {
                node_id: node,
                platform,
                model: merged(args, "--model", s.agent_model),
                effort: merged(args, "--effort", s.agent_effort),
            }
        }
        Capability::Files => {
            for gone in ["--dir", "--worktree", "--container", "--mounted", "--sandbox"] {
                if args.get(gone).is_some() {
                    anyhow::bail!(
                        "{gone} is no longer set per node: the directory, worktrees and where \
                         files run belong to the user's Files locations. Pick one with \
                         `--location <NAME>`; the user edits locations in the app"
                    );
                }
            }
            let place_id = match args.get("--location").map(str::trim) {
                None => s.files_place,
                Some("") => {
                    refuse_orphaning_locations(inv, node, None)?;
                    None
                }
                Some(reference) => {
                    let place = find_location(inv, reference)?;
                    refuse_orphaning_locations(inv, node, Some(&place))?;
                    Some(place.id)
                }
            };
            let agent_docs = args.get("--agent-docs").map(str::parse).transpose()?;
            if agent_docs.is_some() {
                crate::operator::refuse_agent_session("changing the project's agent docs mode", &crate::operator::process_env)?;
            }
            OutlineMutation::SetNodeFiles {
                node_id: node,
                place_id,
                branch: merged(args, "--branch", s.branch),
                agent_docs,
            }
        }
        Capability::Ticket => {
            if args.get_all("--ticket").len() > 1 {
                anyhow::bail!(
                    "a node is at most one ticket: give --ticket once, and put related tickets in its notes"
                );
            }
            let given = |flag: &str, old: Vec<String>| {
                let values: Vec<String> = args
                    .get_all(flag)
                    .into_iter()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(String::from)
                    .collect();
                if args.get(flag).is_some() { values } else { old }
            };
            OutlineMutation::SetNodeTicket {
                node_id: node,
                ticket: merged(args, "--ticket", s.ticket),
                linked_prs: given("--pr", s.linked_prs),
            }
        }
        Capability::Tags => {
            let mut tags = match args.get("--tags") {
                Some(all) => all
                    .split(',')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(String::from)
                    .collect(),
                None => s.tags,
            };
            for tag in args.get_all("--add") {
                let tag = tag.trim();
                if !tag.is_empty() && !tags.iter().any(|t| t == tag) {
                    tags.push(tag.to_string());
                }
            }
            for tag in args.get_all("--remove") {
                tags.retain(|t| t != tag.trim());
            }
            OutlineMutation::SetNodeTags { node_id: node, tags }
        }
        Capability::Generator => {
            let source = args.require("--source")?.trim().to_string();
            if tod_core::generator::data_source_for_type(&source).is_none() {
                let known: Vec<&str> = tod_core::generator::available_data_sources()
                    .into_iter()
                    .map(|(key, _, _)| key)
                    .collect();
                anyhow::bail!("unknown --source `{source}` (expected: {})", known.join(", "));
            }
            let config = args.require("--config")?;
            let parsed: serde_json::Value = serde_json::from_str(config)
                .map_err(|e| anyhow::anyhow!("--config is not valid JSON: {e}"))?;
            OutlineMutation::SetGeneratorConfig {
                node_id: node,
                data_source_type: source,
                config_json: parsed.to_string(),
            }
        }
        Capability::LifecycleConfig => {
            let (mut skills, mut agents) = inv.client().read(|conn| {
                Ok((
                    tod_store::lifecycle_config::skills(conn, node)?,
                    tod_store::lifecycle_config::agents(conn, node)?,
                ))
            })?;
            let phase_ok = |phase: &str| -> anyhow::Result<()> {
                if tod_store::lifecycle_config::is_phase(phase) {
                    Ok(())
                } else {
                    anyhow::bail!(
                        "unknown phase `{phase}` (expected: {})",
                        tod_store::lifecycle_config::PHASES.join(", ")
                    )
                }
            };
            if let Some(value) = args.get("--pr-draft-review") {
                if args.get("--phase").is_some() || args.get("--clear").is_some() {
                    anyhow::bail!("give `--pr-draft-review` on its own, not with `--phase` or `--clear`");
                }
                let pr_draft_review = match value {
                    "on" => Some(true),
                    "off" => Some(false),
                    "inherit" => None,
                    other => anyhow::bail!("`--pr-draft-review {other}`: expected on, off, or inherit"),
                };
                write(inv, OutlineMutation::SetNodeLifecyclePrDraftReview { node_id: node, pr_draft_review })?;
                return Ok(format!("set {}", cap.as_str()));
            }
            let (names, platform, model, effort) = (args.get("--skills"), args.get("--platform"), args.get("--model"), args.get("--effort"));
            // The two halves are separate rows' columns, so a change to one
            // is one mutation; both change only when both are given.
            let mut mutations = Vec::new();
            match (args.get("--phase"), args.get("--clear")) {
                (Some(phase), None) if names.is_some() || platform.is_some() || model.is_some() || effort.is_some() => {
                    phase_ok(phase)?;
                    if let Some(names) = names {
                        skills.insert(phase.to_string(), tod_store::lifecycle_config::parse_list(names)?);
                        mutations.push(OutlineMutation::SetNodeLifecycleConfig { node_id: node, skills });
                    }
                    if platform.is_some() || model.is_some() || effort.is_some() {
                        let agent = agents.entry(phase.to_string()).or_default();
                        if let Some(platform) = platform {
                            agent.platform = parse_agent_platform(platform)?;
                        }
                        if let Some(model) = model {
                            agent.model = Some(model.to_string()).filter(|m| !m.trim().is_empty());
                        }
                        if let Some(effort) = effort {
                            agent.effort = Some(effort.to_string()).filter(|e| !e.trim().is_empty());
                        }
                        mutations.push(OutlineMutation::SetNodeLifecycleAgents { node_id: node, agents });
                    }
                }
                (None, Some(phase)) => {
                    phase_ok(phase)?;
                    skills.remove(phase);
                    agents.remove(phase);
                    mutations.push(OutlineMutation::SetNodeLifecycleConfig { node_id: node, skills });
                    mutations.push(OutlineMutation::SetNodeLifecycleAgents { node_id: node, agents });
                }
                _ => anyhow::bail!(
                    "give `--phase <PHASE>` with `--skills`, `--platform`, `--model` or `--effort`, `--clear <PHASE>`, or `--pr-draft-review on|off|inherit`"
                ),
            }
            let last = mutations.pop().expect("at least one mutation");
            for mutation in mutations {
                write(inv, mutation)?;
            }
            last
        }
        Capability::Groups => {
            let on = match args.require("--lifecycle")?.trim() {
                "true" => true,
                "false" => false,
                other => anyhow::bail!("--lifecycle takes true or false, not `{other}`"),
            };
            OutlineMutation::SetNodeGroups { node_id: node, by_lifecycle: on }
        }
        Capability::Environment => anyhow::bail!(
            "environment entries are managed with `tod-cli environment`, not `capabilities set`"
        ),
        Capability::Spec | Capability::Lifecycle => anyhow::bail!(
            "{} has no settings to set here",
            cap.as_str()
        ),
    };
    write(inv, mutation)?;
    Ok(format!("set {}", cap.as_str()))
}
