//! What the user can set up on one task: its capabilities and their settings,
//! where its files are, its branch, and its lifecycle state
//! (`doc/redesign/task-setup.md`). [`plan`] says what a [`Change`] needs first
//! (nothing, a confirmation, or worktrees and sandboxes removed) or why it is
//! refused; [`apply`] makes it. Both read or write the store, and some run git
//! or call Linear, so never on a UI thread.

pub mod environment;
pub mod generator;
pub mod phases;

use crate::linear_import::{apply_linear_fields_to_node, parse_ticket_reference, tags_with_linear};
use tod_store::fleet::provision::{locations_affected_by, rename_branch_for_node};
use tod_store::fleet::{
    AffectedLocation, AgentDocs, FilesDirectory, FilesPlace, FleetMutation, FleetStore, ResolvedAgent, ResolvedFiles,
    validate_interview_workspace,
};
use tod_store::outline::repos::NodeRepo;
use tod_store::outline::DisplayTitle;
use tod_store::outline::{Capability, OutlineMutation};
use uuid::Uuid;

/// One thing the user changes on a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Set the lifecycle state by hand.
    State(String),
    Enable(Capability),
    Disable(Capability),
    /// Pick a location (`files_places.id`) for the task's own Files.
    Location(String),
    /// Move a task whose files are made. Only [`plan`] makes this one.
    Migrate { place: String, left_sandbox: bool },
    /// Remove the task's worktree or sandbox; the next launch makes a new one.
    RemoveFiles,
    AgentDocs(AgentDocs),
    Agent { platform: Option<String>, model: Option<String>, effort: Option<String> },
    /// Empty clears it.
    Branch(String),
    /// A ticket id or a Linear link; empty clears it.
    Ticket(String),
    /// The first linked pull request; the others are kept.
    PullRequest(String),
    GroupByLifecycle(bool),
}

/// What must be confirmed before a change.
pub struct Ask {
    pub title: String,
    pub intro: String,
    pub confirm: String,
    /// Removed first, each branch pushed. Empty: only the question is asked.
    pub affected: Vec<AffectedLocation>,
    /// The change to [`apply`] once confirmed and everything is removed.
    pub then: Change,
}

pub enum Plan {
    /// It is already so.
    Nothing,
    Apply(Change),
    Ask(Ask),
}

/// A task's setup as it is now.
#[derive(Debug, Clone)]
pub struct Setup {
    pub title: String,
    pub state: Option<String>,
    pub capabilities: Vec<Capability>,
    pub agent: Option<ResolvedAgent>,
    pub files: Option<ResolvedFiles>,
    pub places: Vec<FilesPlace>,
    pub branch: String,
    pub ticket: String,
    pub pull_requests: Vec<String>,
    pub group_by_lifecycle: bool,
}

impl Setup {
    pub fn has(&self, cap: Capability) -> bool {
        self.capabilities.contains(&cap)
    }

    /// Off here, but its settings come from an ancestor.
    pub fn inherits(&self, cap: Capability) -> bool {
        inherits(cap, self.agent.as_ref(), self.files.as_ref())
    }

    /// The capabilities to show settings for ([`shown_capabilities`]).
    pub fn shown(&self) -> Vec<Capability> {
        shown_capabilities(&self.capabilities, self.agent.as_ref(), self.files.as_ref())
    }

    pub fn own_files(&self) -> Option<&ResolvedFiles> {
        self.files.as_ref().filter(|files| !files.inherited)
    }

    pub fn own_agent(&self) -> Option<&ResolvedAgent> {
        self.agent.as_ref().filter(|agent| !agent.inherited)
    }
}

fn inherits(cap: Capability, agent: Option<&ResolvedAgent>, files: Option<&ResolvedFiles>) -> bool {
    match cap {
        Capability::Agent => agent.is_some_and(|a| a.inherited),
        Capability::Files => files.is_some_and(|f| f.inherited),
        _ => false,
    }
}

/// The capabilities a task lists: those it has, and the inherited Agent and
/// Files, whose resolved settings (and the task's own worktree) would
/// otherwise be out of reach.
pub fn shown_capabilities(
    own: &[Capability],
    agent: Option<&ResolvedAgent>,
    files: Option<&ResolvedFiles>,
) -> Vec<Capability> {
    Capability::ALL.into_iter().filter(|&cap| own.contains(&cap) || inherits(cap, agent, files)).collect()
}

pub fn load(fleet: &FleetStore, node: Uuid) -> Result<Setup, String> {
    let read = || -> anyhow::Result<Option<Setup>> {
        fleet.reload_if_stale()?;
        let id = node.to_string();
        let Some(task) = fleet.get_node(&id)? else { return Ok(None) };
        let (title, capabilities, group_by_lifecycle) = fleet.read(|conn| {
            let repo = NodeRepo::new(conn);
            Ok((
                repo.get(node)?.map(|n| n.display_title()).unwrap_or_default(),
                repo.list_capabilities(node)?,
                tod_store::groups::by_lifecycle(conn, node)?,
            ))
        })?;
        Ok(Some(Setup {
            title,
            state: capabilities.contains(&Capability::Lifecycle).then_some(task.lifecycle),
            capabilities,
            agent: fleet.resolve_agent_for_node(&id)?,
            files: fleet.resolve_files_for_node(&id)?,
            places: tod_store::fleet::places::list(fleet)?,
            branch: task.branch.unwrap_or_default(),
            ticket: task.ticket.unwrap_or_default(),
            pull_requests: task.linked_prs,
            group_by_lifecycle,
        }))
    };
    read()
        .map_err(|e| format!("Could not read the task's setup: {e:#}"))?
        .ok_or_else(|| "This task is no longer in the workspace.".into())
}

/// Where a task's files are, or why it has none.
pub fn files_summary(files: &ResolvedFiles, inherited: bool) -> String {
    if let Some(stale) = files.stale_location.as_ref().filter(|_| files.location.is_none()) {
        return format!(
            "Its {} was made from Files settings that have changed. Remove it; the next launch makes a new one.",
            stale.describe()
        );
    }
    let branch = files
        .branch()
        .filter(|_| files.per_node())
        .map(|branch| format!(" · branch {branch}"))
        .unwrap_or_default();
    let mut summary = match files.directory() {
        FilesDirectory::Ready(path) => match files.repo_sandbox() {
            Some(sandbox) => format!("Sandbox {sandbox}, {path}{branch}"),
            None => format!("{path}{branch}"),
        },
        FilesDirectory::NotMade => format!(
            "{} for this node{branch}, made when it first needs its files",
            capitalize(&files.describe_recipe())
        ),
        FilesDirectory::Missing(reason) => reason,
    };
    if inherited && let Some(container) = files.dev_container.as_ref().and_then(|dev| dev.mounted_container()) {
        summary = format!("{summary} · in dev container {container}");
    }
    summary
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn capabilities(fleet: &FleetStore, node: Uuid) -> Result<Vec<Capability>, String> {
    fleet
        .read(|conn| NodeRepo::new(conn).list_capabilities(node))
        .map_err(|e| format!("Could not read the task's capabilities: {e:#}"))
}

fn files(fleet: &FleetStore, node: Uuid) -> Result<Option<ResolvedFiles>, String> {
    fleet.resolve_files_for_node(&node.to_string()).map_err(|e| format!("Could not read the task's Files: {e:#}"))
}

/// The locations a change to this task's Files settings touches.
fn affected(
    fleet: &FleetStore,
    node: Uuid,
    keep: impl Fn(&AffectedLocation) -> bool,
) -> Result<Vec<AffectedLocation>, String> {
    let all = locations_affected_by(fleet, &node.to_string())
        .map_err(|e| format!("Could not check which worktrees and sandboxes this affects: {e:#}"))?;
    Ok(all.into_iter().filter(keep).collect())
}

fn has_children(fleet: &FleetStore, node: Uuid) -> Result<bool, String> {
    fleet.node_has_children(node).map_err(|e| format!("Failed to check children: {e}"))
}

/// Why `cap` cannot be turned on, given what is on.
fn enable_refusal(fleet: &FleetStore, node: Uuid, own: &[Capability], cap: Capability) -> Result<(), String> {
    if cap == Capability::Generator {
        if own.contains(&Capability::Lifecycle) {
            return Err("Generator cannot be enabled while Lifecycle is enabled".into());
        }
        if has_children(fleet, node)? {
            return Err("Generator cannot be enabled on a node with children".into());
        }
    }
    if cap == Capability::Lifecycle && own.contains(&Capability::Generator) {
        return Err("Lifecycle cannot be enabled while Generator is enabled".into());
    }
    Ok(())
}

fn disable_refusal(fleet: &FleetStore, node: Uuid, cap: Capability) -> Result<(), String> {
    if !matches!(cap, Capability::Agent | Capability::Files) {
        return Ok(());
    }
    match fleet.capability_disable_blocker(&node.to_string(), cap) {
        Ok(None) => Ok(()),
        Ok(Some(reason)) => Err(reason),
        Err(e) => Err(format!("Failed to check {}: {e}", cap.label())),
    }
}

/// What `change` needs before it is made, or why it cannot be.
pub fn plan(fleet: &FleetStore, node: Uuid, change: Change) -> Result<Plan, String> {
    let id = node.to_string();
    let ask = |title: &str, intro: String, confirm: &str, affected, then| {
        Ok(Plan::Ask(Ask { title: title.into(), intro, confirm: confirm.into(), affected, then }))
    };
    match &change {
        Change::Enable(cap) => {
            let own = capabilities(fleet, node)?;
            if own.contains(cap) {
                return Ok(Plan::Nothing);
            }
            enable_refusal(fleet, node, &own, *cap)?;
            if *cap == Capability::Files {
                let affected = affected(fleet, node, |a| a.location.source_node_id != id)?;
                if !affected.is_empty() {
                    return ask(
                        "Give this node Files of its own?",
                        "These were made from an ancestor's Files settings, which this node's own would replace. \
                         They are removed first (each branch is pushed before it goes)."
                            .into(),
                        "Remove and enable",
                        affected,
                        change,
                    );
                }
            }
            Ok(Plan::Apply(change))
        }
        Change::Disable(cap) => {
            if !capabilities(fleet, node)?.contains(cap) {
                return Ok(Plan::Nothing);
            }
            if *cap == Capability::Files {
                let affected = affected(fleet, node, |a| a.location.source_node_id == id)?;
                if !affected.is_empty() {
                    return ask(
                        "Disable Files?",
                        format!(
                            "These were made from this node's Files settings, and are removed first (each branch is \
                             pushed before it goes). {}",
                            cap.disable_warning()
                        ),
                        "Remove and disable",
                        affected,
                        change,
                    );
                }
            }
            disable_refusal(fleet, node, *cap)?;
            // A generator that made nothing has nothing to lose.
            if *cap == Capability::Generator && !has_children(fleet, node)? {
                return Ok(Plan::Apply(change));
            }
            ask(&format!("Disable {}?", cap.label()), cap.disable_warning().into(), "Disable", Vec::new(), change)
        }
        Change::Location(place_id) => {
            let files = own_files(fleet, node)?;
            if files.place_id.as_deref() == Some(place_id) {
                return Ok(Plan::Nothing);
            }
            let place = tod_store::fleet::places::list(fleet)
                .map_err(|e| format!("Failed to list locations: {e:#}"))?
                .into_iter()
                .find(|place| place.id == *place_id)
                .ok_or("That location was deleted meanwhile.")?;
            // A task whose files are made moves them: its sessions are kept,
            // and a task with children is refused. Picking for one with
            // nothing made yet (what its children inherit) is the plain way.
            if files.location.is_some() || files.stale_location.is_some() {
                let affected = crate::runner_operator::prepare_migration(fleet, &id, place_id)
                    .map_err(|e| format!("Could not migrate: {e:#}"))?;
                let left_sandbox = affected.iter().any(|a| a.location.sandbox().is_some());
                return ask(
                    "Migrate this node?",
                    migrate_intro(&place.name),
                    "Remove and migrate",
                    affected,
                    Change::Migrate { place: place_id.clone(), left_sandbox },
                );
            }
            let recipe = place.recipe_key();
            let affected = affected(fleet, node, |a| a.location.source_node_id == id && a.location.recipe != recipe)?;
            if affected.is_empty() {
                return Ok(Plan::Apply(change));
            }
            ask(
                "Change this node's location?",
                format!(
                    "{} puts the files somewhere else. These were made from the old location, and are removed first \
                     (each branch is pushed before it goes).",
                    place.name
                ),
                "Remove and change",
                affected,
                change,
            )
        }
        Change::RemoveFiles => {
            let Some(location) = files(fleet, node)?.and_then(|f| f.location.or(f.stale_location)) else {
                return Ok(Plan::Nothing);
            };
            let node_title = fleet
                .read(|conn| Ok(NodeRepo::new(conn).get(node)?.map(|n| n.display_title()).unwrap_or_default()))
                .map_err(|e| format!("Could not read the task: {e:#}"))?;
            ask(
                "Remove this node's files?",
                format!(
                    "Its branch is pushed, then its {} is removed. The next time the node needs its files, a new one \
                     is made from the current Files settings.",
                    location.describe()
                ),
                "Remove",
                vec![AffectedLocation { node_id: id, node_title, location }],
                change,
            )
        }
        Change::AgentDocs(mode) => {
            if own_files(fleet, node)?.agent_docs == *mode {
                return Ok(Plan::Nothing);
            }
            match affected(fleet, node, |a| a.location.source_node_id == id)?.len() {
                0 => Ok(Plan::Apply(change)),
                // They stay: only what fresh sessions read changes.
                count => ask("Change agent docs?", docs_intro(*mode, count), "Change agent docs", Vec::new(), change),
            }
        }
        Change::Branch(value) => {
            let value = value.trim().to_string();
            let task = fleet
                .get_node(&id)
                .map_err(|e| format!("Could not read the branch: {e:#}"))?
                .ok_or("This task is no longer in the workspace.")?;
            if task.branch.unwrap_or_default() == value {
                return Ok(Plan::Nothing);
            }
            Ok(Plan::Apply(Change::Branch(value)))
        }
        _ => Ok(Plan::Apply(change)),
    }
}

/// What migrating a task to `place` does, for the confirmation.
pub fn migrate_intro(place: &str) -> String {
    format!(
        "{place} puts this node's files somewhere else. Its current files are removed first (each branch is pushed \
         before it goes); its agent sessions are kept and resume in the new place."
    )
}

fn docs_intro(mode: AgentDocs, count: usize) -> String {
    match mode {
        AgentDocs::Overlay => {
            format!("Fresh sessions in {count} existing location(s) will use tod’s overlay.")
        }
        AgentDocs::Project => format!(
            "Fresh sessions in {count} existing location(s) will use the project’s agent docs. tod will restore the \
             tracked docs in each worktree."
        ),
    }
}

fn own_files(fleet: &FleetStore, node: Uuid) -> Result<ResolvedFiles, String> {
    files(fleet, node)?
        .filter(|f| !f.inherited)
        .ok_or_else(|| "this node no longer owns its Files settings".into())
}

/// The node `text` names, by its slug or id.
pub fn find(fleet: &FleetStore, text: &str) -> Result<Uuid, String> {
    let text = text.trim();
    if let Ok(id) = Uuid::parse_str(text) {
        return Ok(id);
    }
    fleet
        .read(|conn| NodeRepo::new(conn).get_by_slug(text))
        .map_err(|e| format!("Could not look for {text}: {e:#}"))?
        .map(|node| node.id)
        .ok_or_else(|| format!("No node with slug \"{text}\""))
}

/// Write what was enqueued and read it back; `what` names it in an error.
fn settle(fleet: &FleetStore, what: &str) -> Result<(), String> {
    fleet.writer().flush().map_err(|e| format!("{what}: {e}"))?;
    fleet.reload_if_stale().map_err(|e| format!("{what}, reading it back: {e:#}"))?;
    Ok(())
}

/// Make `change`. Returns what the user should know about it: it was made,
/// but not everything around it was.
pub fn apply(fleet: &FleetStore, node: Uuid, change: &Change) -> Result<Vec<String>, String> {
    let id = node.to_string();
    let outline = |mutation, what: &str| {
        fleet.enqueue_outline(mutation).map_err(|e| format!("{what}: {e}"))?;
        settle(fleet, what)
    };
    let write = |mutation, what: &str| {
        fleet.enqueue(mutation).map_err(|e| format!("{what}: {e}"))?;
        settle(fleet, what)
    };
    match change {
        Change::State(state) => {
            crate::lifecycle::set_lifecycle_by_user(fleet, node, state).map_err(|e| format!("{e:#}"))?;
        }
        Change::Enable(cap) => {
            enable_refusal(fleet, node, &capabilities(fleet, node)?, *cap)?;
            // Files turned on here start from the location the task already
            // works from (an ancestor's), so enabling it changes nothing.
            let inherited = match cap {
                Capability::Files => files(fleet, node)?.and_then(|f| f.place_id),
                _ => None,
            };
            outline(
                OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![*cap] },
                &format!("Failed to enable {}", cap.label()),
            )?;
            if let Some(place_id) = inherited {
                write(
                    FleetMutation::SetNodeFilesPlace { node_id: id, place_id: Some(place_id) },
                    "Files is on, but its location could not be picked",
                )?;
            }
        }
        Change::Disable(cap) => {
            disable_refusal(fleet, node, *cap)?;
            outline(
                OutlineMutation::DisableCapability { node_id: node, capability: *cap },
                &format!("Failed to disable {}", cap.label()),
            )?;
        }
        Change::Location(place_id) => {
            own_files(fleet, node)?;
            write(
                FleetMutation::SetNodeFilesPlace { node_id: id, place_id: Some(place_id.clone()) },
                "Failed to save the location",
            )?;
        }
        Change::Migrate { place, left_sandbox } => {
            crate::runner_operator::finish_migration(fleet, &id, place, *left_sandbox)
                .map_err(|e| format!("Could not migrate: {e:#}"))?;
        }
        // The confirmation removed them; nothing is left to write.
        Change::RemoveFiles => {}
        Change::AgentDocs(mode) => {
            let files = own_files(fleet, node).map_err(|e| format!("Could not save agent docs: {e}"))?;
            outline(
                OutlineMutation::SetNodeFiles {
                    node_id: node,
                    place_id: files.place_id,
                    branch: files.branch,
                    agent_docs: Some(*mode),
                },
                "Could not save agent docs",
            )?;
        }
        Change::Agent { platform, model, effort } => write(
            FleetMutation::UpsertNodeAgent {
                node_id: id,
                platform: platform.clone(),
                model: model.clone(),
                effort: effort.clone(),
            },
            "Failed to save agent settings",
        )?,
        Change::Branch(value) => return set_branch(fleet, node, value.trim()),
        Change::Ticket(raw) => return link_ticket(fleet, node, raw),
        Change::PullRequest(url) => {
            let mut linked = fleet
                .read(|conn| tod_store::github::NodePrRepo::new(conn).links(node))
                .map_err(|e| format!("Could not read the linked pull requests: {e:#}"))?;
            edit_first_link(&mut linked, url.trim());
            write(FleetMutation::UpdateTaskLinkedPrs { id, linked_prs: linked }, "Failed to save the pull request")?;
        }
        Change::GroupByLifecycle(on) => {
            outline(OutlineMutation::SetNodeGroups { node_id: node, by_lifecycle: *on }, "Failed to save the grouping")?
        }
    }
    Ok(Vec::new())
}

/// The field edits the first link; any others (`tod-cli pr open` adds one per
/// repository) are kept.
pub fn edit_first_link(linked: &mut Vec<String>, value: &str) {
    match (linked.is_empty(), value.is_empty()) {
        (true, true) => {}
        (true, false) => linked.push(value.into()),
        (false, true) => {
            linked.remove(0);
        }
        (false, false) => linked[0] = value.into(),
    }
}

/// With the files made, the branch is renamed in place (superproject and
/// submodules) rather than the task moving to another worktree.
fn set_branch(fleet: &FleetStore, node: Uuid, value: &str) -> Result<Vec<String>, String> {
    let id = node.to_string();
    let files = files(fleet, node)?;
    if files.as_ref().is_some_and(|f| f.location.is_some()) {
        let notes = rename_branch_for_node(fleet, &id, value).map_err(|e| format!("Branch: {e:#}"))?;
        settle(fleet, "Branch")?;
        return Ok(notes);
    }
    if let Some(repo) = files.as_ref().and_then(local_worktree_repo) {
        validate_interview_workspace(std::path::Path::new(repo), value).map_err(|e| format!("Branch: {e:#}"))?;
    }
    let branch = (!value.is_empty()).then(|| value.to_string());
    fleet
        .enqueue(FleetMutation::UpdateTaskBranch { id, branch })
        .map_err(|e| format!("Failed to save branch: {e}"))?;
    settle(fleet, "Failed to save branch")?;
    Ok(Vec::new())
}

/// The workspace directory on this machine a task makes its worktree in.
fn local_worktree_repo(files: &ResolvedFiles) -> Option<&str> {
    let remote = files.dev_container.as_ref().is_some_and(|dev| dev.repo_is_remote());
    (files.use_worktree && !remote).then(|| files.repo()).flatten()
}

/// Link a ticket and, with a Linear key, bring in its description. A ticket
/// Linear could not give is still linked, and the note says so.
fn link_ticket(fleet: &FleetStore, node: Uuid, raw: &str) -> Result<Vec<String>, String> {
    let raw = raw.trim();
    let link = |ticket: Option<&str>| {
        fleet
            .enqueue(FleetMutation::UpdateTaskTicket { id: node.to_string(), ticket: ticket.map(str::to_string) })
            .map_err(|e| format!("Failed to save the ticket: {e}"))?;
        settle(fleet, "Failed to save the ticket")
    };
    let Some(ticket) = parse_ticket_reference(raw) else {
        link((!raw.is_empty()).then_some(raw))?;
        return Ok(Vec::new());
    };
    let key = match tod_store::environment::linear_api_key_for(fleet, node) {
        Ok(Some(key)) => key,
        missing => {
            link(Some(&ticket))?;
            let why = match missing {
                Err(e) => format!("Linear API key unreadable ({e:#})"),
                _ => "Linear API key not configured".into(),
            };
            return Ok(vec![format!("{why} — linked ticket only; description not imported")]);
        }
    };
    let issue = match tod_store::linear::fetch_issue(&key, &ticket) {
        Ok(issue) => issue,
        Err(e) => {
            link(Some(&ticket))?;
            return Ok(vec![format!("Failed to fetch {ticket} from Linear: {e}")]);
        }
    };
    let tags = fleet
        .get_node(&node.to_string())
        .map_err(|e| format!("Could not read the task's tags: {e:#}"))?
        .map(|task| task.tags)
        .unwrap_or_default();
    apply_linear_fields_to_node(
        fleet,
        node,
        &issue.identifier,
        None,
        issue.description.as_deref(),
        Some(tags_with_linear(&tags)),
        true,
    )
    .map_err(|e| format!("Failed to import {ticket}: {e}"))?;
    settle(fleet, "Failed to import the ticket")?;
    Ok(Vec::new())
}

#[cfg(test)]
mod tests;
