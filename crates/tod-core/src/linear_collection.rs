//! Load, refresh and accept the Linear source used by a flat collection.

use anyhow::{Context, Result, ensure};
use tod_store::fleet::{FleetMutation, FleetStore};
use tod_store::linear::{fetch_assigned_issues, fetch_collection_issue};
use tod_store::linear_collection as cache;
use tod_store::{CredentialStore, resolve_linear_api_key};
use uuid::Uuid;

pub use tod_store::linear_collection::{Collection, Issue};

/// Render from the cache immediately, including when Linear is unavailable.
pub fn load_assigned(fleet: &FleetStore) -> Result<Collection> {
    fleet.read(cache::assigned)
}

/// Check the assignment list and update changed issue bodies in one snapshot.
pub fn refresh_assigned(fleet: &FleetStore) -> Result<Collection> {
    let checked_at = chrono::Utc::now().timestamp_millis();
    let issues = fetch_assigned_issues(&api_key(fleet)?)?;
    fleet.enqueue(FleetMutation::CacheAssignedLinearIssues { issues, checked_at })?;
    load_assigned(fleet)
}

/// Check one issue for changes, including if it has since been reassigned.
pub fn refresh_issue(fleet: &FleetStore, issue_id: &str) -> Result<Issue> {
    let issue = fetch_collection_issue(&api_key(fleet)?, issue_id)?;
    ensure!(issue.id == issue_id, "Linear returned a different issue");
    fleet.enqueue(FleetMutation::CacheLinearIssue(issue))?;
    fleet
        .read(|conn| cache::issue(conn, issue_id))?
        .context("The refreshed issue is missing from the local cache")
}

/// Link to an existing local task or create a flat task from a cached issue.
pub fn accept(fleet: &FleetStore, issue_id: &str) -> Result<Uuid> {
    fleet.enqueue(FleetMutation::AcceptLinearIssue {
        issue_id: issue_id.to_owned(),
    })?;
    fleet
        .read(|conn| cache::issue(conn, issue_id))?
        .and_then(|issue| issue.task)
        .context("The accepted issue is missing its local task")
}

fn api_key(fleet: &FleetStore) -> Result<String> {
    let root = fleet.paths().root();
    let store = CredentialStore::from_data_root(root);
    resolve_linear_api_key(&store)
        .context("Configure the workspace's Linear API key or set LINEAR_API_KEY, then refresh")
}
