//! Editing a node's Lifecycle config: per phase, the skills, the agent and the
//! checks (`tod_store::lifecycle_config` holds and resolves them).

use super::settle;
use tod_store::fleet::FleetStore;
pub use tod_store::lifecycle_config::{Check, Checks, PhaseAgent};
use tod_store::lifecycle_config::{self, Agents, Skills};
use tod_store::outline::repos::NodeRepo;
use tod_store::outline::{Capability, OutlineMutation};
use uuid::Uuid;

/// The label a phase is shown under.
pub fn label(phase: &str) -> &'static str {
    match phase {
        "proposed" => "Proposed",
        "design" => "Design",
        "guidance" => "Guidance selector",
        "incident" => "Incident investigation",
        "triage" => "Request triage",
        "tag_change" => "Tag-change check",
        "process_review" => "Process review",
        "attribution" => "Finding attribution",
        "efficiency" => "Session efficiency",
        "planning" => "Planning",
        "implement" => "Implement",
        "verify" => "Verify",
        "verify_evaluate" => "Verify: evidence evaluator",
        "review" => "Review (finds problems)",
        "review_risk" => "Review: risk reviewer",
        "fix" => "Fix (resolves the review's findings)",
        "diagnosis" => "Diagnosis",
        "quick_fix" => "Quick fix",
        "small_review" => "Small-change review",
        "pr" => "Pull request",
        "pr_draft" => "Pull request draft",
        "pr_review" => "Pull request review",
        "merged" => "Merged",
        "released" => "Released",
        "learn" => "Learn",
        _ => "Phase",
    }
}

/// What a phase's skills are for, where the phase name alone does not say.
/// Review and Fix are two agents in two sessions, each with its own list.
pub fn blurb(phase: &str) -> Option<&'static str> {
    match phase {
        "review" => Some(
            "For the main reviewer, which reviews the change through every lens and records \
             findings. Optional: leave it empty and the review still runs; add project-specific \
             things to look for.",
        ),
        "review_risk" => Some(
            "For the risk reviewer, which runs beside the main reviewer in every round and looks \
             only at data, external systems, persisted results, interactions, reach and data \
             writes. Left unset, it uses Review's skills, model and effort.",
        ),
        "fix" => Some(
            "For the separate agent that fixes what the review found, then is reviewed again. \
             Optional: leave it empty and the fix still runs; add project-specific ways to fix.",
        ),
        "guidance" => Some(
            "The short session that picks which of the project's skills, files, lenses and checks a \
             task's change needs, before the work and again at review. It takes no skills; it runs on \
             haiku at low effort unless set here.",
        ),
        "incident" => Some(
            "The short session that looks into a failure many nodes share, once per incident: it fixes \
             what it can or files one request. It takes no skills; it runs on haiku at low effort \
             unless set here.",
        ),
        "triage" => Some(
            "The fresh session that reads each judgment request an agent files before you do: it \
             answers what the task's own obligations settle, converts what is not a decision, and \
             hands you the rest with a brief. It takes no skills; it runs on sonnet at low effort \
             unless set here.",
        ),
        "tag_change" => Some(
            "The small session that checks, once per change, what a changed tag means for a task \
             already past planning: no action, re-verify some obligations, or send it back. It takes \
             no skills; it runs on haiku at low effort unless set here.",
        ),
        "process_review" => Some(
            "The session of each process-review run, which drafts changes to the app's context \
             fragments, role docs, triage guidance and project skills from the new lessons, in its \
             own task's checkout. It takes no skills; it runs on sonnet at low effort unless set \
             here. Whether and where runs are made is `process_review` in `tod.yml`.",
        ),
        "verify_evaluate" => Some(
            "For the independent agent that audits verification's evidence (with independent \
             evaluation on). Left unset, it uses Verify's skills, model and effort.",
        ),
        _ => None,
    }
}

/// What the user set for one phase.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PhaseEdit {
    /// As typed: names in order, `;` between groups. Empty means no skills.
    /// `None` leaves them to an ancestor.
    pub skills: Option<String>,
    pub agent: PhaseAgent,
    pub checks: Vec<Check>,
}

/// The rows worth saving: an empty row is dropped, one without a command is
/// refused.
pub fn clean_checks(rows: Vec<Check>) -> Result<Vec<Check>, String> {
    let mut out = Vec::new();
    for row in rows {
        let trim = |text: &str| text.trim().to_string();
        let row = Check {
            label: trim(&row.label),
            command: trim(&row.command),
            dir: trim(&row.dir),
            changed: trim(&row.changed),
            pattern: trim(&row.pattern),
            setup: trim(&row.setup),
            fix: trim(&row.fix),
            skip_quick_fix: row.skip_quick_fix,
        };
        if !row.command.is_empty() {
            out.push(row);
        } else if [&row.label, &row.dir, &row.changed, &row.pattern, &row.setup, &row.fix].iter().any(|f| !f.is_empty())
        {
            return Err(format!("the check `{}` has no command", row.label));
        }
    }
    Ok(out)
}

/// Put `edit` into a node's own config. No checks, or an agent with nothing
/// set, leaves that to an ancestor again.
pub fn edit(
    phase: &str,
    edit: PhaseEdit,
    skills: &mut Skills,
    agents: &mut Agents,
    checks: &mut Checks,
) -> Result<(), String> {
    let names = edit.skills.as_deref().map(lifecycle_config::parse_list).transpose().map_err(|e| e.to_string())?;
    let rows = clean_checks(edit.checks)?;
    if rows.is_empty() {
        checks.remove(phase);
    } else {
        checks.insert(phase.into(), rows);
    }
    match names {
        Some(names) if lifecycle_config::takes_skills(phase) => {
            skills.insert(phase.into(), names);
        }
        _ => {
            skills.remove(phase);
        }
    }
    if edit.agent.is_empty() {
        agents.remove(phase);
    } else {
        agents.insert(phase.into(), edit.agent);
    }
    Ok(())
}

fn configured(fleet: &FleetStore, node: Uuid) -> Result<(), String> {
    let on = fleet
        .read(|conn| Ok(NodeRepo::new(conn).list_capabilities(node)?.contains(&Capability::LifecycleConfig)))
        .map_err(|e| format!("Could not read the task's capabilities: {e:#}"))?;
    on.then_some(()).ok_or_else(|| "Lifecycle config is off for this task. Turn it on in the task's setup first.".into())
}

fn write(fleet: &FleetStore, mutations: Vec<OutlineMutation>) -> Result<(), String> {
    const WHAT: &str = "Could not save the lifecycle config";
    for mutation in mutations {
        fleet.enqueue_outline(mutation).map_err(|e| format!("{WHAT}: {e}"))?;
    }
    settle(fleet, WHAT)
}

/// Save one phase of `node`'s own config.
pub fn save(fleet: &FleetStore, node: Uuid, phase: &str, change: PhaseEdit) -> Result<(), String> {
    configured(fleet, node)?;
    if !lifecycle_config::is_phase(phase) {
        return Err(format!("`{phase}` is not a lifecycle phase"));
    }
    let (mut skills, mut agents, mut checks) = fleet
        .read(|conn| {
            Ok((
                lifecycle_config::skills(conn, node)?,
                lifecycle_config::agents(conn, node)?,
                lifecycle_config::checks(conn, node)?,
            ))
        })
        .map_err(|e| format!("Could not read the lifecycle config: {e:#}"))?;
    let before = (skills.clone(), agents.clone(), checks.clone());
    edit(phase, change, &mut skills, &mut agents, &mut checks)?;
    let mut out = Vec::new();
    if before.0 != skills {
        out.push(OutlineMutation::SetNodeLifecycleConfig { node_id: node, skills });
    }
    if before.1 != agents {
        out.push(OutlineMutation::SetNodeLifecycleAgents { node_id: node, agents });
    }
    if before.2 != checks {
        out.push(OutlineMutation::SetNodeLifecycleChecks { node_id: node, checks });
    }
    write(fleet, out)
}

/// Whether `done` deletes the sandbox; `None` leaves it to an ancestor.
pub fn set_delete_sandbox(fleet: &FleetStore, node: Uuid, value: Option<bool>) -> Result<(), String> {
    configured(fleet, node)?;
    write(fleet, vec![OutlineMutation::SetNodeLifecycleDeleteSandbox { node_id: node, delete_sandbox: value }])
}

/// Whether a draft pull request's changes are reviewed; `None` leaves it to an ancestor.
pub fn set_pr_draft_review(fleet: &FleetStore, node: Uuid, value: Option<bool>) -> Result<(), String> {
    configured(fleet, node)?;
    write(fleet, vec![OutlineMutation::SetNodeLifecyclePrDraftReview { node_id: node, pr_draft_review: value }])
}

/// A node's own checks as YAML, empty when it has none.
pub fn checks_to_yaml(checks: &Checks) -> Result<String, String> {
    if checks.is_empty() {
        return Ok(String::new());
    }
    serde_yaml::to_string(checks).map_err(|e| format!("could not write the checks as YAML: {e}"))
}

pub fn checks_from_yaml(text: &str) -> Result<Checks, String> {
    if text.trim().is_empty() {
        return Ok(Checks::new());
    }
    serde_yaml::from_str(text).map_err(|e| format!("the checks are not valid: {e}"))
}

/// Replace all of `node`'s own checks with the YAML.
pub fn import_checks(fleet: &FleetStore, node: Uuid, text: &str) -> Result<(), String> {
    configured(fleet, node)?;
    let checks = checks_from_yaml(text)?;
    write(fleet, vec![OutlineMutation::SetNodeLifecycleChecks { node_id: node, checks }])
}
