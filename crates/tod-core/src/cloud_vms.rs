//! The workspace's cloud sandboxes for a person to look at and manage: what
//! each is for, how it is billed, and what deleting it does. The old app's
//! Cloud VMs window and the ZGX app's Settings page both show it.
//!
//! Listing asks Blaxel's control plane and billing API only, so it wakes no
//! sandbox. Every call that asks Blaxel blocks: never on the UI thread.
//!
//! The workspace is shared by a team, so a sandbox that no task on this
//! computer uses may be someone else's. Only two kinds are deleted from here:
//! a task's own sandbox, by the same job as the task's runner menu
//! (`cloud_jobs`), and an orphan ([`provisioning::find_orphans`]), which is
//! checked again as one first.

use crate::cloud_jobs::{self, JobResult};
use crate::cloud_sync::{
    lost::runner_blocker,
    provisioning::{self, ORPHAN_MIN_AGE, OrphanSandbox, age_text},
};
use anyhow::{Context, Result};
use std::collections::HashMap;
use tod_sandbox::vms::{Billing, Vm};
use tod_store::fleet::{FleetStore, repos::files_location::FilesLocationRepo};
use tod_store::outline::{DisplayTitle, repos::NodeRepo};
use uuid::Uuid;

/// What the list says when the workspace has none.
pub const EMPTY: &str = "No tod-managed sandboxes.";

/// `2026-10-28T14:03:11Z` as `2026-10-28 14:03 UTC`; anything else as it is.
pub fn created_text(raw: Option<&str>) -> String {
    match raw {
        Some(s) if s.is_ascii() && s.len() >= 16 && s.as_bytes()[10] == b'T' => format!("{} {} UTC", &s[..10], &s[11..16]),
        Some(s) => s.to_string(),
        None => "unknown".to_string(),
    }
}

pub fn labels_text(labels: &[(String, String)]) -> String {
    if labels.is_empty() {
        return "none".to_string();
    }
    labels.iter().map(|(k, v)| if v.is_empty() { k.clone() } else { format!("{k}={v}") }).collect::<Vec<_>>().join(", ")
}

/// The line above the list: how many, and when Blaxel was asked (seconds since
/// the epoch).
pub fn status_line(count: usize, asked_at: u64) -> String {
    format!(
        "{count} managed · refreshed {:02}:{:02}:{:02} UTC · billing lags a few minutes",
        asked_at / 3600 % 24,
        asked_at / 60 % 60,
        asked_at % 60
    )
}

/// What the old window says above the orphans it found.
pub fn orphans_line(count: usize) -> String {
    format!("{count} found (node-* sandboxes no node names, over {} hours old)", ORPHAN_MIN_AGE.as_secs() / 3600)
}

/// The question before an orphan is deleted.
pub fn orphan_question(name: &str) -> String {
    format!("Delete {name} at Blaxel? This cannot be undone.")
}

/// A task this computer's records say a sandbox belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub node_id: Uuid,
    pub title: String,
    /// The task's Files location names the sandbox. Otherwise only its cloud
    /// row does, and the location is what a delete goes by.
    pub located: bool,
}

/// The part of the list a sandbox is in, in the order shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Section {
    Golden,
    Tasks,
    Orphans,
    Other,
}

impl Section {
    pub const ALL: [Section; 4] = [Section::Golden, Section::Tasks, Section::Orphans, Section::Other];

    pub fn title(self) -> &'static str {
        match self {
            Section::Golden => "Golden sandboxes",
            Section::Tasks => "Tasks’ sandboxes",
            Section::Orphans => "Orphans",
            Section::Other => "Other sandboxes",
        }
    }
}

/// How a sandbox is deleted from here, or why it is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    /// As this task's sandbox.
    Task(Uuid),
    Orphan,
    /// Not from here: the reason, shown in place of the action.
    No(&'static str),
}

/// One sandbox as the list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudVm {
    pub name: String,
    pub section: Section,
    pub owners: Vec<Owner>,
    pub created: String,
    pub billing: String,
    /// It is in no ordinary state (failed, deploying): shown as a problem.
    pub trouble: bool,
    pub labels: String,
    pub removal: Removal,
}

impl CloudVm {
    /// What it is for: the task (or tasks), else nothing.
    pub fn used_by(&self) -> Option<String> {
        (!self.owners.is_empty()).then(|| self.owners.iter().map(|o| o.title.as_str()).collect::<Vec<_>>().join(", "))
    }
}

/// The rows for what Blaxel lists (`vms`), given what this computer's records
/// say (`owners`, by sandbox name) and which sandboxes are orphans. An orphan
/// Blaxel's managed list leaves out is a row too.
pub fn rows(vms: &[Vm], owners: &HashMap<String, Vec<Owner>>, orphans: &[OrphanSandbox]) -> Vec<CloudVm> {
    let mut out: Vec<CloudVm> = vms
        .iter()
        .map(|vm| {
            let owners = owners.get(&vm.name).cloned().unwrap_or_default();
            let orphan = owners.is_empty() && orphans.iter().any(|o| o.name == vm.name);
            let orchestrator = vm.labels.iter().any(|(k, v)| k == "tod-role" && v == "orchestrator");
            let located: Vec<&Owner> = owners.iter().filter(|o| o.located).collect();
            let (section, removal) = if vm.golden {
                (Section::Golden, Removal::No("New sandboxes are copied from it."))
            } else if orchestrator {
                (Section::Other, Removal::No("It runs the workspace’s cloud orchestrator."))
            } else if !owners.is_empty() {
                let removal = match located.as_slice() {
                    [one] => Removal::Task(one.node_id),
                    [] => Removal::No("The task’s files on this computer do not name it. Adopt it from the task first."),
                    _ => Removal::No("More than one task’s files name it."),
                };
                (Section::Tasks, removal)
            } else if orphan {
                (Section::Orphans, Removal::Orphan)
            } else {
                (Section::Other, Removal::No("No task on this computer uses it. It may be a teammate’s."))
            };
            CloudVm {
                name: vm.name.clone(),
                section,
                owners,
                created: created_text(vm.created_at.as_deref()),
                billing: vm.billing.label(),
                trouble: matches!(vm.billing, Billing::Other(_)),
                labels: labels_text(&vm.labels),
                removal,
            }
        })
        .collect();
    out.extend(orphans.iter().filter(|o| !vms.iter().any(|vm| vm.name == o.name)).map(|o| CloudVm {
        name: o.name.clone(),
        section: Section::Orphans,
        owners: Vec::new(),
        created: format!("{} ago", age_text(o.age)),
        billing: o.status.clone(),
        trouble: o.status != "DEPLOYED",
        labels: "none".to_string(),
        removal: Removal::Orphan,
    }));
    out.sort_by(|a, b| (a.section, &a.name).cmp(&(b.section, &b.name)));
    out
}

/// The tasks each sandbox belongs to, from the Files locations and the cloud
/// rows (which another computer of the user's may have written).
fn owners(conn: &rusqlite::Connection) -> Result<HashMap<String, Vec<Owner>>> {
    let mut found: Vec<(String, Uuid, bool)> = Vec::new();
    for location in FilesLocationRepo::new(conn).list_all()? {
        let Some(sandbox) = location.sandbox() else { continue };
        let node = Uuid::parse_str(&location.node_id).with_context(|| format!("the files location of {}", location.node_id))?;
        found.push((sandbox.to_string(), node, true));
    }
    for row in tod_store::cloud_nodes::list(conn)? {
        if !row.sandbox.is_empty() && !found.iter().any(|(sandbox, node, _)| *sandbox == row.sandbox && *node == row.node_id) {
            found.push((row.sandbox, row.node_id, false));
        }
    }
    let nodes = NodeRepo::new(conn);
    let mut out: HashMap<String, Vec<Owner>> = HashMap::new();
    for (sandbox, node_id, located) in found {
        // A record whose node is gone still names it: by id.
        let title = nodes.get(node_id)?.map_or_else(|| node_id.to_string(), |n| n.display_title());
        out.entry(sandbox).or_default().push(Owner { node_id, title, located });
    }
    Ok(out)
}

/// Every sandbox tod manages in the workspace. Asks Blaxel, and wakes nothing.
pub fn list(fleet: &FleetStore) -> Result<Vec<CloudVm>> {
    let vms = tod_store::fleet::sandbox::list_vms(fleet.paths().root())?;
    let orphans = provisioning::list_orphan_sandboxes(fleet, ORPHAN_MIN_AGE).context("find the orphans")?;
    // Read after Blaxel answered, so a sandbox made meanwhile has its task.
    fleet.reload_if_stale()?;
    Ok(rows(&vms, &fleet.read(|conn| owners(conn))?, &orphans))
}

/// What the user is asked before a sandbox is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub heading: String,
    /// What happens, a sentence each.
    pub impact: Vec<String>,
    /// The confirming button.
    pub confirm: &'static str,
    /// The task's runner is active: confirming stops it first.
    pub stop: bool,
}

/// What deleting `vm` does, for the user to confirm; an error when it is not
/// deleted from here. Reads the store only.
pub fn question(fleet: &FleetStore, vm: &CloudVm) -> Result<Question> {
    match &vm.removal {
        Removal::No(why) => anyhow::bail!("{} is not deleted here. {why}", vm.name),
        Removal::Orphan => Ok(Question {
            heading: orphan_question(&vm.name),
            impact: vec![
                "No task on this computer uses it.".into(),
                "It is woken to look for work first. It is kept if it holds uncommitted changes, or commits that cannot be pushed.".into(),
            ],
            confirm: "Delete it",
            stop: false,
        }),
        Removal::Task(node) => {
            let running = runner_blocker(fleet, &node.to_string())?;
            Ok(task_question(vm, running.as_deref()))
        }
    }
}

/// The question for a task's sandbox; `running` says why its runner is active.
fn task_question(vm: &CloudVm, running: Option<&str>) -> Question {
    let task = vm.used_by().unwrap_or_else(|| "The task".to_string());
    let mut impact = vec![
        format!("{task} has no sandbox afterwards. It gets a new one when it next has work."),
        "Its commits are pushed and its uncommitted changes are saved first, which may wake it. If that fails, nothing is deleted.".to_string(),
    ];
    if let Some(why) = running {
        impact.insert(0, format!("The task is running: {why}."));
    }
    Question {
        heading: if running.is_some() { "This task is running. Stop it and delete its sandbox?".into() } else { format!("Delete {}?", vm.name) },
        impact,
        confirm: if running.is_some() { "Stop and delete" } else { "Delete" },
        stop: running.is_some(),
    }
}

/// Delete `vm` as the user confirmed. `stop`: its task's runner is stopped
/// first ([`Question::stop`]); without it, a runner that has become active
/// since is an error. `keep_changes` false loses a task's uncommitted changes:
/// offered only after a delete that could not save them. Blocks.
pub fn delete(fleet: &FleetStore, vm: &CloudVm, stop: bool, keep_changes: bool, progress: &mut dyn FnMut(&str)) -> JobResult {
    match &vm.removal {
        Removal::No(why) => Err(format!("{} was not deleted. {why}", vm.name)),
        Removal::Orphan => provisioning::delete_orphan_sandboxes(fleet, std::slice::from_ref(&vm.name), ORPHAN_MIN_AGE)
            .map(|_| format!("Deleted {}.", vm.name))
            .map_err(|err| cloud_jobs::describe("Delete sandbox failed", &err)),
        Removal::Task(node) => {
            let node = node.to_string();
            // The list may be old: delete what was confirmed, or nothing.
            let now = tod_store::fleet::provision::node_location(fleet, &node)
                .map_err(|err| cloud_jobs::describe("Delete sandbox failed", &err))?;
            if now.as_ref().and_then(|l| l.sandbox()) != Some(vm.name.as_str()) {
                return Err(format!("{} was not deleted: it is no longer the task’s sandbox. Refresh the list.", vm.name));
            }
            match (stop, keep_changes) {
                (true, keep) => cloud_jobs::stop_and_delete_sandbox(fleet, &node, keep, progress),
                (false, true) => cloud_jobs::delete_sandbox(fleet, &node),
                (false, false) => cloud_jobs::delete_sandbox_anyway(fleet, &node),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn vm(name: &str, golden: bool, labels: &[(&str, &str)]) -> Vm {
        Vm {
            name: name.into(),
            created_at: Some("2026-10-28T14:03:11Z".into()),
            labels: labels.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            billing: Billing::Standby,
            golden,
        }
    }

    fn owner(title: &str, located: bool) -> Owner {
        Owner { node_id: Uuid::new_v4(), title: title.into(), located }
    }

    #[test]
    fn created_is_shortened() {
        assert_eq!(created_text(Some("2026-10-28T14:03:11Z")), "2026-10-28 14:03 UTC");
        assert_eq!(created_text(Some("yesterday")), "yesterday");
        assert_eq!(created_text(None), "unknown");
    }

    #[test]
    fn labels_and_status_read_as_text() {
        assert_eq!(labels_text(&[]), "none");
        assert_eq!(labels_text(&[("tod".into(), String::new()), ("tod-kind".into(), "node".into())]), "tod, tod-kind=node");
        assert_eq!(status_line(3, 3_661), "3 managed · refreshed 01:01:01 UTC · billing lags a few minutes");
        assert_eq!(orphans_line(2), "2 found (node-* sandboxes no node names, over 6 hours old)");
    }

    #[test]
    fn each_sandbox_is_in_its_section_with_its_task_and_what_may_be_deleted() {
        let mine = owner("ENG-1: Mine", true);
        let elsewhere = owner("Elsewhere", false);
        let owners = HashMap::from([
            ("tod-mine".to_string(), vec![mine.clone()]),
            ("tod-away".to_string(), vec![elsewhere]),
            ("tod-shared".to_string(), vec![owner("A", true), owner("B", true)]),
        ]);
        let orphans = [
            OrphanSandbox { name: "node-lost".into(), age: Duration::from_secs(7 * 3600), status: "DEPLOYED".into() },
            OrphanSandbox { name: "node-bare".into(), age: Duration::from_secs(7 * 3600), status: "FAILED".into() },
        ];
        let vms = [
            vm("tod-theirs", false, &[("tod-kind", "node")]),
            vm("tod-orch", false, &[("tod-role", "orchestrator")]),
            vm("node-lost", false, &[("tod-kind", "node")]),
            vm("tod-shared", false, &[]),
            vm("tod-mine", false, &[]),
            vm("tod-away", false, &[]),
            vm("golden", true, &[]),
        ];
        let rows = rows(&vms, &owners, &orphans);
        let names: Vec<_> = rows.iter().map(|r| (r.section, r.name.as_str())).collect();
        assert_eq!(
            names,
            [
                (Section::Golden, "golden"),
                (Section::Tasks, "tod-away"),
                (Section::Tasks, "tod-mine"),
                (Section::Tasks, "tod-shared"),
                (Section::Orphans, "node-bare"),
                (Section::Orphans, "node-lost"),
                (Section::Other, "tod-orch"),
                (Section::Other, "tod-theirs"),
            ]
        );
        let get = |name: &str| rows.iter().find(|r| r.name == name).unwrap();
        assert_eq!(get("tod-mine").removal, Removal::Task(mine.node_id));
        assert_eq!(get("tod-mine").used_by().as_deref(), Some("ENG-1: Mine"));
        assert_eq!(get("tod-shared").used_by().as_deref(), Some("A, B"));
        assert_eq!(get("node-lost").removal, Removal::Orphan);
        assert_eq!(get("node-bare").removal, Removal::Orphan);
        assert!(get("node-bare").trouble);
        for kept in ["golden", "tod-orch", "tod-theirs", "tod-away", "tod-shared"] {
            assert!(matches!(get(kept).removal, Removal::No(_)), "{kept} is not deleted from here");
        }
    }

    #[test]
    fn a_golden_a_task_also_names_is_still_not_deletable() {
        let owners = HashMap::from([("g".to_string(), vec![owner("T", true)])]);
        let rows = rows(&[vm("g", true, &[])], &owners, &[]);
        assert_eq!(rows[0].section, Section::Golden);
        assert!(matches!(rows[0].removal, Removal::No(_)));
    }

    #[test]
    fn a_running_task_is_stopped_only_when_the_question_said_so() {
        let owners = HashMap::from([("tod-mine".to_string(), vec![owner("Mine", true)])]);
        let row = rows(&[vm("tod-mine", false, &[])], &owners, &[]).remove(0);
        let idle = task_question(&row, None);
        assert_eq!((idle.confirm, idle.stop), ("Delete", false));
        assert!(idle.heading.contains("tod-mine") && idle.impact[0].starts_with("Mine has no sandbox"), "{idle:?}");
        let running = task_question(&row, Some("its runner is active"));
        assert_eq!((running.confirm, running.stop), ("Stop and delete", true));
        assert!(running.impact[0].contains("its runner is active"), "{running:?}");
    }

    #[test]
    fn nothing_but_the_confirmed_sandbox_is_deleted() {
        let root = tod_test_util::scratch_dir("tod-cloud-vms");
        let fleet = FleetStore::open(&root).unwrap();
        let node = Uuid::new_v4();
        let mut row = rows(&[vm("tod-old", false, &[])], &HashMap::new(), &[]).remove(0);
        let refused = delete(&fleet, &row, true, true, &mut |_| {}).unwrap_err();
        assert!(refused.contains("teammate"), "{refused}");
        assert!(question(&fleet, &row).is_err());
        row.removal = Removal::Task(node);
        let stale = delete(&fleet, &row, true, true, &mut |_| {}).unwrap_err();
        assert!(stale.contains("no longer the task’s sandbox"), "{stale}");
    }

    #[test]
    fn a_sandbox_belongs_to_the_task_whose_files_location_names_it() {
        use tod_store::{
            fleet::{FilesLocation, FleetMutation},
            outline::{CreatePosition, OutlineMutation},
        };
        let root = tod_test_util::scratch_dir("tod-cloud-vms-owner");
        let fleet = FleetStore::open(&root).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        fleet.writer().flush().unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let (parent_id, anchor_id, position) = (None, None, CreatePosition::Below);
        fleet.enqueue_outline(OutlineMutation::CreateNode { node_id: None, list_id, parent_id, anchor_id, position, title: "Mine".into() }).unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().unwrap();
        let node = fleet.flatten_outline(list_id).unwrap()[0].node.id;
        let location = FilesLocation {
            node_id: node.to_string(),
            source_node_id: node.to_string(),
            recipe: String::new(),
            repo: None,
            container: None,
            worktree_path: None,
            worktree_lease_id: None,
            worktree_lease_holder: None,
            sandbox: Some("tod-mine".into()),
            created_at: 0,
        };
        fleet.enqueue(FleetMutation::RecordFilesLocation { location }).unwrap();
        fleet.writer().flush().unwrap();
        let found = fleet.read(owners).unwrap();
        assert_eq!(found["tod-mine"], vec![Owner { node_id: node, title: "Mine".into(), located: true }]);
        assert_eq!(found.len(), 1);
    }
}
