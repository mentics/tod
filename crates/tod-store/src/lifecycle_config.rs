//! The Lifecycle config capability: the skills the agent for each lifecycle
//! phase should use, and the provider, model, and effort it runs with.
//!
//! It is its own capability, not part of Lifecycle, because Lifecycle sits on
//! nearly every leaf node while this is meant for one or two high-level nodes
//! and inherited by everything below. A node with the capability holds a map
//! from [`PHASES`] key to an ordered list of skill names (`node_lifecycle_config`,
//! one JSON row). A node's skills for a phase come from the nearest node, from
//! itself up, that lists that phase ([`resolve`]); an explicit empty list
//! means no skills, and stops an ancestor's list applying below.
//!
//! Agent settings for a phase (`agents`, one JSON row beside the skills)
//! resolve each field from the nearest node that sets it ([`resolve_agent`]).
//! A launch applies them over the node's Agent capability and the settings.

use crate::outline::uuid_blob::{now_ms, uuid_to_blob};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use tod_agent::AgentPlatform;
use uuid::Uuid;

pub const CREATE_TABLE: &str = "
CREATE TABLE IF NOT EXISTS node_lifecycle_config (
    node_id     BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    skills      TEXT NOT NULL DEFAULT '{}',
    updated_at  INTEGER NOT NULL,
    delete_sandbox INTEGER,
    agents      TEXT NOT NULL DEFAULT '{}',
    pr_draft_review INTEGER,
    checks      TEXT NOT NULL DEFAULT '{}'
);";

/// The `pr_draft_review` column (idempotent, no schema bump, like `agents`):
/// NULL means this node says nothing and the nearest ancestor that does decides.
pub fn add_pr_draft_review(conn: &Connection) -> Result<()> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_lifecycle_config') WHERE name = 'pr_draft_review'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE node_lifecycle_config ADD COLUMN pr_draft_review INTEGER")?;
    }
    Ok(())
}

/// The `checks` column (idempotent, no schema bump): the commands each phase's
/// gate runs, by phase, as JSON.
pub fn add_checks(conn: &Connection) -> Result<()> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_lifecycle_config') WHERE name = 'checks'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE node_lifecycle_config ADD COLUMN checks TEXT NOT NULL DEFAULT '{}'")?;
    }
    Ok(())
}

/// The `agents` column (idempotent, no schema bump: the sync copies only the
/// columns both sides have): the model and effort by phase, as JSON.
pub fn add_agents(conn: &Connection) -> Result<()> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_lifecycle_config') WHERE name = 'agents'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE node_lifecycle_config ADD COLUMN agents TEXT NOT NULL DEFAULT '{}'")?;
    }
    Ok(())
}

/// The `delete_sandbox` column (schema v92, idempotent): NULL means this node
/// says nothing and the nearest ancestor that does decides.
pub fn add_delete_sandbox(conn: &Connection) -> Result<()> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_lifecycle_config') WHERE name = 'delete_sandbox'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE node_lifecycle_config ADD COLUMN delete_sandbox INTEGER")?;
    }
    Ok(())
}

/// The phases an agent works in, and so the keys a config may name: the
/// lifecycle states that have a phase agent, and the protocols that run
/// in the others (`implement`, `verify`, `review`, `fix`, `pr`), and the
/// guidance selector (`guidance`), which runs before `active` and review, and
/// the two cheap sessions of the escalation ladder (`doc/requests/design.md`
/// sections 5 and 4.2): the quick fix of one failing check (`quick_fix`) and
/// the small-change review of its commit in `pr_draft` (`small_review`).
pub const PHASES: [&str; 25] = [
    "proposed",
    "design",
    "guidance",
    "incident",
    DIAGNOSIS,
    "triage",
    TAG_CHANGE,
    "process_review",
    ATTRIBUTION,
    EFFICIENCY,
    "planning",
    "implement",
    "verify",
    "verify_evaluate",
    "review",
    "review_risk",
    "fix",
    "quick_fix",
    "small_review",
    "pr",
    "pr_draft",
    "pr_review",
    "merged",
    "released",
    "learn",
];

/// The independent evaluator of verification's evidence (in `verifying`).
/// Unset, it runs with what [`VERIFY`] sets: see [`fallback`].
pub const VERIFY_EVALUATE: &str = "verify_evaluate";

/// The verification protocol's key.
pub const VERIFY: &str = "verify";

/// The code review protocol's key: a review round's main reviewer.
pub const REVIEW: &str = "review";

/// A review round's risk reviewer (find-it-first 6h), which runs beside the
/// main reviewer. Unset, it runs with what [`REVIEW`] sets: see [`fallback`].
pub const REVIEW_RISK: &str = "review_risk";

/// The key whose settings `phase` takes where no node sets its own: the
/// evidence evaluator takes verification's, and the risk reviewer the main
/// review's, so a config written before either had a key of its own keeps
/// applying to it.
pub fn fallback(phase: &str) -> Option<&'static str> {
    match phase {
        VERIFY_EVALUATE => Some(VERIFY),
        REVIEW_RISK => Some(REVIEW),
        _ => None,
    }
}

/// Whether a phase's gate runs checks: not the evidence evaluator's, which is
/// one session inside `verifying` (whose checks are [`VERIFY`]'s), nor the
/// risk reviewer's, one session inside `review` (whose checks are
/// [`REVIEW`]'s), nor the guidance selector's, which has no gate.
pub fn takes_checks(phase: &str) -> bool {
    phase != VERIFY_EVALUATE && phase != REVIEW_RISK && !agent_only(phase)
}

/// The quick fix (`tod_core::conversation::quick_fix`): one cheap session on
/// one failing check, before the Fix protocol. Only its model and effort are
/// configured; unset, it runs on [`QUICK_FIX_DEFAULT_MODEL`] at
/// [`QUICK_FIX_DEFAULT_EFFORT`] (`doc/requests/design.md` section 5).
pub const QUICK_FIX: &str = "quick_fix";

/// The small-change review in `pr_draft` of a quick fix's commit: one cheap
/// reviewer, the diff only. Only its model and effort are configured.
pub const SMALL_REVIEW: &str = "small_review";

/// The incident investigation (`tod_core::incident`): one short session
/// about a failure many nodes share. Only its model and effort are
/// configured; it runs on the cheap tier unless its key says otherwise.
pub const INCIDENT: &str = "incident";

/// The Shepherd's diagnosis (`tod_core::conversation::diagnose`): one
/// read-only session about why a task stalled again, before it is handed to
/// the user. Only its model and effort are configured; unset, it runs as
/// triage does: a judgment worth more than the cheap tier.
pub const DIAGNOSIS: &str = "diagnosis";

/// Triage (`tod_core::conversation::triage`, `doc/lifecycle/triage.md`): one
/// session per request an agent files, which answers it, escalates it or
/// converts it. Only its model and effort are configured; unset, it runs on
/// [`TRIAGE_DEFAULT_MODEL`] at [`TRIAGE_DEFAULT_EFFORT`]: a judgment about
/// whether to interrupt a person is worth more than the cheap tier's matching.
pub const TRIAGE: &str = "triage";
pub const TRIAGE_DEFAULT_MODEL: &str = "sonnet";
pub const TRIAGE_DEFAULT_EFFORT: &str = "low";

/// The tag-change check (`tod_core::conversation::tag_change`): one small,
/// fast session per tagged task whose tag changed, past `planning`, which
/// answers with no action, re-verify some obligations, or send the task back.
/// Only its model and effort are configured; it runs on the cheap tier.
pub const TAG_CHANGE: &str = "tag_change";

/// One cheap session that attributes the findings of a completed review.
pub const ATTRIBUTION: &str = "attribution";
pub const EFFICIENCY: &str = "efficiency";

/// The process review (`tod_core::process_review`, `doc/lifecycle/self-improvement.md`):
/// one session per run, drafting changes to tod's own process from the lessons.
/// Only its model and effort are configured.
pub const PROCESS_REVIEW: &str = "process_review";
pub const PROCESS_REVIEW_DEFAULT_MODEL: &str = "sonnet";
pub const PROCESS_REVIEW_DEFAULT_EFFORT: &str = "low";

/// What the cheap sessions run on unless their key says otherwise.
pub const CHEAP_DEFAULT_MODEL: &str = "haiku";
pub const CHEAP_DEFAULT_EFFORT: &str = "low";
pub const QUICK_FIX_DEFAULT_MODEL: &str = CHEAP_DEFAULT_MODEL;
pub const QUICK_FIX_DEFAULT_EFFORT: &str = CHEAP_DEFAULT_EFFORT;

/// Whether a phase key names a session that has no gate and takes no skills,
/// only a model and effort: the guidance selector, the quick fix and the
/// small-change review.
pub fn agent_only(phase: &str) -> bool {
    phase == GUIDANCE || phase == QUICK_FIX || phase == SMALL_REVIEW || phase == INCIDENT || phase == DIAGNOSIS || phase == TRIAGE || phase == TAG_CHANGE || phase == PROCESS_REVIEW || phase == ATTRIBUTION || phase == EFFICIENCY
}

/// The model and effort a phase's session runs on when no node sets them:
/// the cheap tier for the sessions that are matching or small work
/// (`doc/requests/design.md` section 6).
pub fn default_agent(phase: &str) -> Option<(&'static str, &'static str)> {
    if phase == PROCESS_REVIEW {
        return Some((PROCESS_REVIEW_DEFAULT_MODEL, PROCESS_REVIEW_DEFAULT_EFFORT));
    }
    if phase == TRIAGE || phase == DIAGNOSIS {
        return Some((TRIAGE_DEFAULT_MODEL, TRIAGE_DEFAULT_EFFORT));
    }
    agent_only(phase).then_some((CHEAP_DEFAULT_MODEL, CHEAP_DEFAULT_EFFORT))
}

/// The guidance selector (`tod_core::guidance`): only its model and effort
/// are configured; unset, it runs on [`GUIDANCE_DEFAULT_MODEL`] at
/// [`GUIDANCE_DEFAULT_EFFORT`] (find-it-first section 13: matching is
/// Haiku's work).
pub const GUIDANCE: &str = "guidance";
pub const GUIDANCE_DEFAULT_MODEL: &str = "haiku";
pub const GUIDANCE_DEFAULT_EFFORT: &str = "low";

/// Whether a phase's agent takes skills: not the guidance selector, which
/// reads none (it picks the guidance every other phase gets).
pub fn takes_skills(phase: &str) -> bool {
    !agent_only(phase)
}

/// The last lifecycle state (`done`, which has no agent and so no entry in
/// [`PHASES`]): a node entering it has its sandbox deleted unless
/// [`resolve_delete_sandbox`] says otherwise.
pub const FINAL_PHASE: &str = crate::settings::VALID_LIFECYCLE_STATES[crate::settings::VALID_LIFECYCLE_STATES.len() - 1];

/// Skills by phase key, as stored on one node.
///
/// A phase's list is ordered and flat, with [`GROUP_BREAK`] elements between
/// groups: the first group is worked in the phase agent's own session, and each
/// later one in a session of its own (`a, b; c` is two groups, `; a` is an empty
/// first group and then `a`). A list with no break is one group, as before.
pub type Skills = BTreeMap<String, Vec<String>>;

/// The element of a stored list that separates two groups of skills. It is
/// never a skill name (names are plain file names), so no name can collide.
pub const GROUP_BREAK: &str = ";";

/// Parse the text a user enters for one phase: names separated by commas,
/// groups by semicolons. A leading semicolon is an empty first group (so the
/// phase agent's own session runs no skills); a trailing semicolon or two in a
/// row would be an empty group that means nothing, and is an error.
pub fn parse_list(text: &str) -> Result<Vec<String>> {
    let mut list = Vec::new();
    for (index, group) in text.split(';').enumerate() {
        if index > 0 {
            list.push(GROUP_BREAK.to_string());
        }
        let names: Vec<&str> = group.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
        if names.is_empty() && index > 0 {
            bail!(
                "an empty skill group after a `;` means nothing: remove the extra or trailing `;` \
                 (only a leading `;` is meaningful, and keeps the first skills out of the phase agent's session)"
            );
        }
        list.extend(names.into_iter().map(String::from));
    }
    // Text with no names at all (`''`) stays the explicit empty list.
    Ok(list)
}

/// The text form of a stored list, as [`parse_list`] reads it.
pub fn format_list(list: &[String]) -> String {
    let mut out = String::new();
    let mut first_in_group = true;
    for name in list {
        if name == GROUP_BREAK {
            out.push(';');
            first_in_group = true;
            continue;
        }
        if !first_in_group {
            out.push(',');
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(name);
        first_in_group = false;
    }
    out
}

/// A stored list as its groups, in order. An empty list has none; otherwise
/// the first is the phase agent's (possibly empty).
pub fn groups(list: &[String]) -> Vec<Vec<String>> {
    if list.is_empty() {
        return Vec::new();
    }
    list.split(|n| n == GROUP_BREAK).map(<[String]>::to_vec).collect()
}

/// Agent settings for one phase on one node. Unset fields inherit from an
/// ancestor, the node's Agent capability, or the application settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PhaseAgent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<AgentPlatform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl PhaseAgent {
    pub fn is_empty(&self) -> bool {
        self.platform.is_none() && self.model.is_none() && self.effort.is_none()
    }
}

/// Agent settings by phase key, as stored on one node.
pub type Agents = BTreeMap<String, PhaseAgent>;

/// The agent settings for one phase after inheritance, each with the node
/// it came from. `None` where no node sets it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedAgent {
    pub platform: Option<(AgentPlatform, Uuid)>,
    pub model: Option<(String, Uuid)>,
    pub effort: Option<(String, Uuid)>,
}

/// The skills for one phase after inheritance, and the node they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub skills: Vec<String>,
    pub source_node: Uuid,
    pub inherited: bool,
}

/// Whether `phase` is a key a config may name.
pub fn is_phase(phase: &str) -> bool {
    PHASES.contains(&phase)
}

/// The skills defined on `node_id` itself.
pub fn skills(conn: &Connection, node_id: Uuid) -> Result<Skills> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT skills FROM node_lifecycle_config WHERE node_id = ?1",
            params![uuid_to_blob(node_id)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

/// Replace the skills on `node_id`. Rejects an unknown phase, and trims
/// names, dropping blanks and repeats within a phase.
pub fn set_skills(conn: &Connection, node_id: Uuid, config: &Skills) -> Result<()> {
    let mut clean = Skills::new();
    for (phase, names) in config {
        if !is_phase(phase) {
            bail!("{phase} is not a lifecycle phase ({})", PHASES.join(", "));
        }
        if !takes_skills(phase) && names.iter().any(|n| !n.trim().is_empty()) {
            bail!(
                "{phase} takes no skills: the guidance selector, the quick fix and the small-change review run \
                 on a model and effort only; set those instead"
            );
        }
        let mut list: Vec<String> = Vec::new();
        // Blanks and repeats within one group are dropped; a break must follow
        // a name or open the list, never repeat or end it.
        let mut group_start = 0;
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            if name == GROUP_BREAK {
                if list.last().is_some_and(|n| n == GROUP_BREAK) {
                    bail!("{phase}: an empty skill group means nothing (two `;` in a row)");
                }
                list.push(name.to_string());
                group_start = list.len();
            } else if !list[group_start..].iter().any(|have| have == name) {
                list.push(name.to_string());
            }
        }
        if list.last().is_some_and(|n| n == GROUP_BREAK) {
            bail!("{phase}: a trailing `;` leaves an empty skill group, which means nothing");
        }
        clean.insert(phase.clone(), list);
    }
    conn.execute(
        "INSERT INTO node_lifecycle_config (node_id, skills, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(node_id) DO UPDATE SET skills = excluded.skills, updated_at = excluded.updated_at",
        params![uuid_to_blob(node_id), serde_json::to_string(&clean)?, now_ms()],
    )?;
    Ok(())
}

/// The skills for `phase` on `node_id`: the nearest node, from itself up,
/// that lists the phase wins. `None` when no node does.
///
/// Where no node lists it, a phase with a [`fallback`] resolves as that one.
pub fn resolve(conn: &Connection, node_id: Uuid, phase: &str) -> Result<Option<Resolved>> {
    // `ancestor_chain` runs from the root down to the node: scan nearest first.
    for id in crate::outline::ancestor_chain(conn, node_id)?.into_iter().rev() {
        if let Some(list) = skills(conn, id)?.remove(phase) {
            return Ok(Some(Resolved { skills: list, source_node: id, inherited: id != node_id }));
        }
    }
    match fallback(phase) {
        Some(other) => resolve(conn, node_id, other),
        None => Ok(None),
    }
}

/// The agent settings defined on `node_id` itself, by phase.
pub fn agents(conn: &Connection, node_id: Uuid) -> Result<Agents> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_lifecycle_config') WHERE name = 'agents'")?
        .exists([])?;
    if !has {
        return Ok(Agents::new());
    }
    let raw: Option<String> = conn
        .query_row(
            "SELECT agents FROM node_lifecycle_config WHERE node_id = ?1",
            params![uuid_to_blob(node_id)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

/// Replace agent settings by phase on `node_id`. Rejects an unknown
/// phase; trims values, and drops a blank one and a phase that sets nothing.
pub fn set_agents(conn: &Connection, node_id: Uuid, config: &Agents) -> Result<()> {
    let mut clean = Agents::new();
    for (phase, agent) in config {
        if !is_phase(phase) {
            bail!("{phase} is not a lifecycle phase ({})", PHASES.join(", "));
        }
        let trim = |v: &Option<String>| v.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(String::from);
        let agent = PhaseAgent { platform: agent.platform, model: trim(&agent.model), effort: trim(&agent.effort) };
        if !agent.is_empty() {
            clean.insert(phase.clone(), agent);
        }
    }
    conn.execute(
        "INSERT INTO node_lifecycle_config (node_id, skills, updated_at, agents) VALUES (?1, '{}', ?2, ?3)
         ON CONFLICT(node_id) DO UPDATE SET agents = excluded.agents, updated_at = excluded.updated_at",
        params![uuid_to_blob(node_id), now_ms(), serde_json::to_string(&clean)?],
    )?;
    Ok(())
}

/// The agent settings for `phase` on `node_id`, each from the nearest
/// node, from itself up, that sets it.
pub fn resolve_agent(conn: &Connection, node_id: Uuid, phase: &str) -> Result<ResolvedAgent> {
    let mut out = ResolvedAgent::default();
    for id in crate::outline::ancestor_chain(conn, node_id)?.into_iter().rev() {
        let Some(agent) = agents(conn, id)?.remove(phase) else { continue };
        if out.platform.is_none() && let Some(platform) = agent.platform {
            out.platform = Some((platform, id));
        }
        if out.model.is_none() && let Some(model) = agent.model {
            out.model = Some((model, id));
        }
        if out.effort.is_none() && let Some(effort) = agent.effort {
            out.effort = Some((effort, id));
        }
        if out.platform.is_some() && out.model.is_some() && out.effort.is_some() {
            break;
        }
    }
    // Each field no node sets for `phase` comes from its fallback's.
    if let Some(other) = fallback(phase) && (out.platform.is_none() || out.model.is_none() || out.effort.is_none()) {
        let from = resolve_agent(conn, node_id, other)?;
        if out.platform.is_none() {
            out.platform = from.platform;
        }
        if out.model.is_none() {
            out.model = from.model;
        }
        if out.effort.is_none() {
            out.effort = from.effort;
        }
    }
    Ok(out)
}

/// One command a phase's gate runs (type checking, lint, and so on): it
/// passes when it exits 0, and fails otherwise, with its output as the finding.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// What messages call it ("pyright"); the command itself when blank.
    #[serde(default)]
    pub label: String,
    /// Run by the shell in `dir`.
    pub command: String,
    /// Where it runs, relative to the node's Files directory (`flagship`);
    /// blank for the directory itself.
    #[serde(default)]
    pub dir: String,
    /// The path whose changes make the check apply (relative to the Files
    /// directory); blank means `dir`. With neither this, `dir` nor a
    /// `pattern`, the check applies always. `.` is the whole tree.
    #[serde(default)]
    pub changed: String,
    /// Space-separated globs (`*.py`) a changed file must match, matched
    /// against its path under `dir`; blank matches any. The matching files are
    /// exported to the command as `TOD_CHANGED_FILES`, one per line.
    #[serde(default)]
    pub pattern: String,
    /// A command that prepares `dir` for the check (installs dependencies,
    /// builds a generated client): run once per worktree in `dir` before the
    /// check, its pass recorded so it does not repeat (`checks::ensure_setup`).
    /// Blank means the check needs none. A failed or timed-out setup is the
    /// check's own stop, never a fallback to running the check without it.
    #[serde(default)]
    pub setup: String,
    /// A command that fixes the check's failure mechanically (a formatter, a
    /// lint autofix), run by tod in `dir` when the check fails: its change is
    /// committed as tod's own mechanical commit and only this check is run
    /// again (`checks::run_stale_notifying`), with no Fix session and no new
    /// review round when it passes. Blank means none. A fix that fails, or
    /// leaves the check failing, hands the failure on as it was, with the
    /// fixer's own output added. It gets the check's `TOD_CHANGED_FILES`, and
    /// one that uses it is not run when the list is empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fix: String,
    /// Skip rung 1 for this check: when it fails and no fix command cured it,
    /// the Fix protocol is sent for it at once, with no quick fix first
    /// (`doc/requests/design.md` section 5). For a check whose quick fixes
    /// usually fail (`tod_store::quick_fixes::failure_rate`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_quick_fix: bool,
}

impl Check {
    /// The name shown for the check: its label, else its command.
    pub fn name(&self) -> &str {
        let label = self.label.trim();
        if label.is_empty() { self.command.trim() } else { label }
    }

    /// [`Self::name`], with the directory when there is one, since the same
    /// label may be configured for several repositories.
    pub fn display(&self) -> String {
        display_name(&self.label, &self.command, &self.dir)
    }

    /// The path whose changes make this check apply: `changed`, else `dir`,
    /// else `.` (the whole tree).
    pub fn scope(&self) -> &str {
        let changed = self.changed.trim();
        let dir = self.dir.trim();
        if !changed.is_empty() {
            changed
        } else if !dir.is_empty() {
            dir
        } else {
            "."
        }
    }

    /// Whether the check applies only when something changed: it has a scope
    /// of its own or a pattern. Otherwise it applies always.
    pub fn is_scoped(&self) -> bool {
        self.scope() != "." || !self.pattern.trim().is_empty()
    }
}

/// A check's name in messages: its label, else its command, then ` in <dir>`.
pub fn display_name(label: &str, command: &str, dir: &str) -> String {
    let label = label.trim();
    let name = if label.is_empty() { command.trim() } else { label };
    let dir = dir.trim();
    if dir.is_empty() { name.to_string() } else { format!("{name} in {dir}") }
}

/// A relative path as `set_checks` keeps it: no `./`, no trailing `/`, `.` or
/// blank for the root; absolute paths and `..` are refused (a check stays
/// inside the node's files).
pub fn clean_rel_path(what: &str, raw: &str) -> Result<String> {
    let text = raw.trim().replace('\\', "/");
    let mut parts = Vec::new();
    for part in text.split('/') {
        match part {
            "" | "." => {}
            ".." => bail!("{what} {raw:?} leaves the node's files"),
            other => parts.push(other),
        }
    }
    if text.starts_with('/') {
        bail!("{what} {raw:?} must be relative to the node's files");
    }
    Ok(parts.join("/"))
}

/// Checks by phase key, as stored on one node.
pub type Checks = BTreeMap<String, Vec<Check>>;

/// The checks for one phase after inheritance, and the node they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedChecks {
    pub checks: Vec<Check>,
    pub source_node: Uuid,
    pub inherited: bool,
}

/// The checks defined on `node_id` itself, by phase.
pub fn checks(conn: &Connection, node_id: Uuid) -> Result<Checks> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_lifecycle_config') WHERE name = 'checks'")?
        .exists([])?;
    if !has {
        return Ok(Checks::new());
    }
    let raw: Option<String> = conn
        .query_row(
            "SELECT checks FROM node_lifecycle_config WHERE node_id = ?1",
            params![uuid_to_blob(node_id)],
            |row| row.get(0),
        )
        .optional()?;
    match raw {
        Some(s) => serde_json::from_str(&s).map_err(|err| anyhow::anyhow!("the stored checks of {node_id} are not readable: {err}")),
        None => Ok(Checks::new()),
    }
}

/// Replace the checks by phase on `node_id`. Rejects an unknown phase and a
/// blank command; trims, and keeps an explicit empty list (it stops an
/// ancestor's checks applying below, as an empty skill list does).
pub fn set_checks(conn: &Connection, node_id: Uuid, config: &Checks) -> Result<()> {
    let mut clean = Checks::new();
    for (phase, list) in config {
        if !is_phase(phase) {
            bail!("{phase} is not a lifecycle phase ({})", PHASES.join(", "));
        }
        if !takes_checks(phase) && !list.is_empty() {
            if agent_only(phase) {
                bail!("{phase} runs no checks: it has no gate");
            }
            bail!("{phase} runs no checks: its gate is `verifying`'s, so put them under `{VERIFY}`");
        }
        let mut out = Vec::new();
        for check in list {
            let command = check.command.trim();
            if command.is_empty() {
                bail!("{phase}: a check has no command (label {:?})", check.label.trim());
            }
            let dir = clean_rel_path("a check's directory", &check.dir)?;
            let changed = clean_rel_path("a check's changed path", &check.changed)?;
            out.push(Check {
                label: check.label.trim().to_string(),
                command: command.to_string(),
                dir,
                changed,
                pattern: check.pattern.split_whitespace().collect::<Vec<_>>().join(" "),
                setup: check.setup.trim().to_string(),
                fix: check.fix.trim().to_string(),
                skip_quick_fix: check.skip_quick_fix,
            });
        }
        clean.insert(phase.clone(), out);
    }
    conn.execute(
        "INSERT INTO node_lifecycle_config (node_id, skills, updated_at, checks) VALUES (?1, '{}', ?2, ?3)
         ON CONFLICT(node_id) DO UPDATE SET checks = excluded.checks, updated_at = excluded.updated_at",
        params![uuid_to_blob(node_id), now_ms(), serde_json::to_string(&clean)?],
    )?;
    Ok(())
}

/// The checks for `phase` on `node_id`: the nearest node, from itself up,
/// that lists the phase wins. `None` when no node does.
pub fn resolve_checks(conn: &Connection, node_id: Uuid, phase: &str) -> Result<Option<ResolvedChecks>> {
    for id in crate::outline::ancestor_chain(conn, node_id)?.into_iter().rev() {
        if let Some(list) = checks(conn, id)?.remove(phase) {
            return Ok(Some(ResolvedChecks { checks: list, source_node: id, inherited: id != node_id }));
        }
    }
    Ok(None)
}

/// Whether the node's sandbox is deleted when it enters [`FINAL_PHASE`], and
/// the node the answer came from: the nearest node, from itself up, that
/// states it; on by default when none does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteSandbox {
    pub enabled: bool,
    pub source_node: Option<Uuid>,
}

/// What `node_id` itself says about deleting its sandbox, if anything.
pub fn own_delete_sandbox(conn: &Connection, node_id: Uuid) -> Result<Option<bool>> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_lifecycle_config') WHERE name = 'delete_sandbox'")?
        .exists([])?;
    if !has {
        return Ok(None);
    }
    let value: Option<Option<i64>> = conn
        .query_row(
            "SELECT delete_sandbox FROM node_lifecycle_config WHERE node_id = ?1",
            params![uuid_to_blob(node_id)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.flatten().map(|v| v != 0))
}

/// [`DeleteSandbox`] for `node_id`.
pub fn resolve_delete_sandbox(conn: &Connection, node_id: Uuid) -> Result<DeleteSandbox> {
    for id in crate::outline::ancestor_chain(conn, node_id)?.into_iter().rev() {
        if let Some(enabled) = own_delete_sandbox(conn, id)? {
            return Ok(DeleteSandbox { enabled, source_node: Some(id) });
        }
    }
    Ok(DeleteSandbox { enabled: true, source_node: None })
}

/// Set (`Some`) or clear (`None`, so an ancestor's choice applies again) what
/// `node_id` says about deleting its sandbox.
pub fn set_delete_sandbox(conn: &Connection, node_id: Uuid, value: Option<bool>) -> Result<()> {
    conn.execute(
        "INSERT INTO node_lifecycle_config (node_id, skills, updated_at, delete_sandbox) VALUES (?1, '{}', ?2, ?3)
         ON CONFLICT(node_id) DO UPDATE SET delete_sandbox = excluded.delete_sandbox, updated_at = excluded.updated_at",
        params![uuid_to_blob(node_id), now_ms(), value.map(i64::from)],
    )?;
    Ok(())
}

/// Whether `pr_draft` includes the review steps (the `review` phase's code
/// review, posted on the pull request, and the `fix` phase's skills for its
/// agent), and the node the answer came from: the nearest node, from itself
/// up, that states it; off by default when none does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrDraftReview {
    pub enabled: bool,
    pub source_node: Option<Uuid>,
}

/// What `node_id` itself says about the review steps in `pr_draft`, if anything.
pub fn own_pr_draft_review(conn: &Connection, node_id: Uuid) -> Result<Option<bool>> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_lifecycle_config') WHERE name = 'pr_draft_review'")?
        .exists([])?;
    if !has {
        return Ok(None);
    }
    let value: Option<Option<i64>> = conn
        .query_row(
            "SELECT pr_draft_review FROM node_lifecycle_config WHERE node_id = ?1",
            params![uuid_to_blob(node_id)],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.flatten().map(|v| v != 0))
}

/// [`PrDraftReview`] for `node_id`.
pub fn resolve_pr_draft_review(conn: &Connection, node_id: Uuid) -> Result<PrDraftReview> {
    for id in crate::outline::ancestor_chain(conn, node_id)?.into_iter().rev() {
        if let Some(enabled) = own_pr_draft_review(conn, id)? {
            return Ok(PrDraftReview { enabled, source_node: Some(id) });
        }
    }
    Ok(PrDraftReview { enabled: false, source_node: None })
}

/// Set (`Some`) or clear (`None`, so an ancestor's choice applies again) what
/// `node_id` says about the review steps in `pr_draft`.
pub fn set_pr_draft_review(conn: &Connection, node_id: Uuid, value: Option<bool>) -> Result<()> {
    conn.execute(
        "INSERT INTO node_lifecycle_config (node_id, skills, updated_at, pr_draft_review) VALUES (?1, '{}', ?2, ?3)
         ON CONFLICT(node_id) DO UPDATE SET pr_draft_review = excluded.pr_draft_review, updated_at = excluded.updated_at",
        params![uuid_to_blob(node_id), now_ms(), value.map(i64::from)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_list_without_a_semicolon_is_one_group() {
        assert_eq!(parse_list("a, b").unwrap(), v(&["a", "b"]));
        assert_eq!(groups(&v(&["a", "b"])), vec![v(&["a", "b"])]);
        assert!(parse_list("").unwrap().is_empty());
        assert!(groups(&[]).is_empty());
    }

    #[test]
    fn semicolons_separate_groups() {
        let list = parse_list("a, b; c; d, e").unwrap();
        assert_eq!(list, v(&["a", "b", ";", "c", ";", "d", "e"]));
        assert_eq!(groups(&list), vec![v(&["a", "b"]), v(&["c"]), v(&["d", "e"])]);
        assert_eq!(format_list(&list), "a, b; c; d, e");
    }

    #[test]
    fn a_leading_semicolon_leaves_the_first_group_empty() {
        let list = parse_list("; a, b").unwrap();
        assert_eq!(groups(&list), vec![vec![], v(&["a", "b"])]);
        assert_eq!(format_list(&list), "; a, b");
        assert_eq!(parse_list(&format_list(&list)).unwrap(), list);
    }

    #[test]
    fn an_empty_group_after_the_first_is_refused() {
        for text in ["a;", "a;;b", ";", "; ;a", "a; ,"] {
            assert!(parse_list(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn set_agents_trims_and_drops_phases_that_set_nothing() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE nodes (id BLOB PRIMARY KEY NOT NULL);").unwrap();
        conn.execute_batch(CREATE_TABLE).unwrap();
        let node = Uuid::new_v4();
        conn.execute("INSERT INTO nodes (id) VALUES (?1)", params![uuid_to_blob(node)]).unwrap();
        let mut config = Agents::new();
        config.insert("review".into(), PhaseAgent { platform: None, model: Some(" opus ".into()), effort: Some("".into()) });
        config.insert("fix".into(), PhaseAgent::default());
        set_agents(&conn, node, &config).unwrap();
        let stored = agents(&conn, node).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored["review"], PhaseAgent { platform: None, model: Some("opus".into()), effort: None });
        // The skills column is untouched by it.
        assert!(skills(&conn, node).unwrap().is_empty());
        let mut bad = Agents::new();
        bad.insert("done".into(), PhaseAgent { platform: None, model: Some("opus".into()), effort: None });
        assert!(set_agents(&conn, node, &bad).is_err());
    }

    #[test]
    fn set_skills_refuses_empty_groups_and_keeps_breaks() {
        let conn = Connection::open_in_memory().unwrap();
        let mut bad = Skills::new();
        bad.insert("pr_draft".into(), v(&["a", ";", ";", "b"]));
        // No table needed: validation runs before the write.
        assert!(set_skills(&conn, Uuid::new_v4(), &bad).is_err());
        bad.insert("pr_draft".into(), v(&["a", ";"]));
        assert!(set_skills(&conn, Uuid::new_v4(), &bad).is_err());
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn paths_are_kept_relative_and_inside_the_files() {
        assert_eq!(clean_rel_path("p", " ./flagship/ ").unwrap(), "flagship");
        assert_eq!(clean_rel_path("p", ".").unwrap(), "");
        assert_eq!(clean_rel_path("p", "a//b/./c").unwrap(), "a/b/c");
        assert!(clean_rel_path("p", "../x").is_err());
        assert!(clean_rel_path("p", "a/../../x").is_err());
        assert!(clean_rel_path("p", "/etc").is_err());
    }

    #[test]
    fn a_checks_scope_is_changed_else_dir_else_everything() {
        let c = |dir: &str, changed: &str, pattern: &str| Check {
            command: "x".into(),
            dir: dir.into(),
            changed: changed.into(),
            pattern: pattern.into(),
            ..Check::default()
        };
        assert_eq!(c("", "", "").scope(), ".");
        assert!(!c("", "", "").is_scoped());
        assert_eq!(c("kb", "", "").scope(), "kb");
        assert_eq!(c("kb", "kb/api", "").scope(), "kb/api");
        assert!(c("", "", "*.py").is_scoped());
        assert_eq!(c("kb", "", "").display(), "x in kb");
    }
}
