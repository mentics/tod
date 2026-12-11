//! Linear GraphQL client for issue collections, lookup, and ticket operations.

use serde::Deserialize;
use std::time::Duration;
use thiserror::Error;

const LINEAR_GRAPHQL_URL: &str = "https://api.linear.app/graphql";
const ISSUE_QUERY: &str =
    "query Issue($id: String!) { issue(id: $id) { identifier title description } }";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearIssue {
    pub identifier: String,
    pub title: String,
    pub description: Option<String>,
}

const ASSIGNED_ISSUES_QUERY: &str = "
    query AssignedIssues($after: String) {
        viewer {
            assignedIssues(first: 50, after: $after, orderBy: updatedAt) {
                nodes { id identifier title description url updatedAt state { name } }
                pageInfo { hasNextPage endCursor }
            }
        }
    }";

const COLLECTION_ISSUE_QUERY: &str = "
    query CollectionIssue($id: String!) {
        issue(id: $id) { id identifier title description url updatedAt state { name } }
    }";

/// The issue fields cached by a flat Linear collection, keyed by Linear's UUID.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionIssue {
    pub id: String,
    pub identifier: String,
    pub title: String,
    pub description: Option<String>,
    pub url: String,
    pub updated_at: String,
    pub state: CollectionIssueState,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct CollectionIssueState {
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection<T> {
    nodes: Vec<T>,
    page_info: PageInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

/// Fetch the authenticated viewer's assigned issues, excluding archived issues.
pub fn fetch_assigned_issues(api_key: &str) -> Result<Vec<CollectionIssue>, LinearError> {
    let agent = collection_agent();
    let mut issues = Vec::new();
    let mut after = None;
    loop {
        let data = post_graphql_with(
            agent.post(LINEAR_GRAPHQL_URL),
            api_key,
            ASSIGNED_ISSUES_QUERY,
            serde_json::json!({ "after": after }),
        )?;
        let connection: Connection<CollectionIssue> = serde_json::from_value(
            data.pointer("/viewer/assignedIssues")
                .cloned()
                .ok_or_else(|| {
                    LinearError::Api("Assigned issues are missing from the response".into())
                })?,
        )
        .map_err(|error| LinearError::Api(format!("Invalid assigned issues response: {error}")))?;
        issues.extend(connection.nodes);
        if !connection.page_info.has_next_page {
            return Ok(issues);
        }
        let cursor = connection
            .page_info
            .end_cursor
            .filter(|cursor| !cursor.is_empty() && Some(cursor) != after.as_ref());
        after = Some(cursor.ok_or_else(|| LinearError::Api("Missing next issue cursor".into()))?);
    }
}

pub fn fetch_collection_issue(api_key: &str, id: &str) -> Result<CollectionIssue, LinearError> {
    let data = post_graphql_with(
        collection_agent().post(LINEAR_GRAPHQL_URL),
        api_key,
        COLLECTION_ISSUE_QUERY,
        serde_json::json!({ "id": id }),
    )?;
    let issue = data
        .get("issue")
        .filter(|value| !value.is_null())
        .cloned()
        .ok_or_else(|| LinearError::NotFound(id.into()))?;
    serde_json::from_value(issue)
        .map_err(|error| LinearError::Api(format!("Invalid issue response: {error}")))
}

fn collection_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

#[derive(Debug, Error)]
pub enum LinearError {
    #[error("Linear API key not configured")]
    MissingApiKey,
    #[error("HTTP request failed: {0}")]
    Http(String),
    #[error("issue {0} not found")]
    NotFound(String),
    #[error("Linear API error: {0}")]
    Api(String),
}

pub fn fetch_issue(api_key: &str, identifier: &str) -> Result<LinearIssue, LinearError> {
    let identifier = identifier.trim();
    if identifier.is_empty() {
        return Err(LinearError::NotFound(String::new()));
    }

    let body = serde_json::json!({
        "query": ISSUE_QUERY,
        "variables": { "id": identifier },
    });

    let mut response = ureq::post(LINEAR_GRAPHQL_URL)
        .header("Authorization", api_key)
        .header("Content-Type", "application/json")
        .send_json(body)
        .map_err(|err| LinearError::Http(err.to_string()))?;

    let status = response.status();
    let payload: GraphQlResponse = response
        .body_mut()
        .read_json()
        .map_err(|err| LinearError::Http(format!("invalid JSON (HTTP {status}): {err}")))?;

    if let Some(errors) = payload.errors.filter(|errors| !errors.is_empty()) {
        let message = errors
            .into_iter()
            .map(|error| error.message)
            .collect::<Vec<_>>()
            .join("; ");
        if status == 401 || message.to_ascii_lowercase().contains("authentication") {
            return Err(LinearError::Api("Invalid Linear API key".into()));
        }
        return Err(LinearError::Api(message));
    }

    let Some(issue) = payload.data.and_then(|data| data.issue) else {
        return Err(LinearError::NotFound(identifier.to_string()));
    };

    Ok(LinearIssue {
        identifier: issue.identifier,
        title: issue.title,
        description: issue.description.filter(|d| !d.trim().is_empty()),
    })
}

const STATES_QUERY: &str = "query Issue($id: String!) { issue(id: $id) { id state { id name type } team { states { nodes { id name type position } } } } }";
const SET_STATE_MUTATION: &str = "mutation SetState($id: String!, $stateId: String!) { issueUpdate(id: $id, input: { stateId: $stateId }) { success } }";

/// A workflow state of an issue's team.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WorkflowState {
    pub id: String,
    pub name: String,
    /// `triage`, `backlog`, `unstarted`, `started`, `completed`, `canceled`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub position: f64,
}

/// Where a ticket should be at least: a state of `kind`, preferring one whose
/// name contains a `name_hints` entry (case-insensitive), else the team's
/// first of that kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateGoal {
    pub kind: &'static str,
    pub name_hints: &'static [&'static str],
}

/// How far along a workflow-state type is; `None` for `canceled`, which is
/// never moved out of or into.
fn kind_rank(kind: &str) -> Option<u8> {
    match kind {
        "triage" | "backlog" => Some(0),
        "unstarted" => Some(1),
        "started" => Some(2),
        "completed" => Some(3),
        _ => None,
    }
}

fn hint_matches(state: &WorkflowState, goal: &StateGoal) -> bool {
    let name = state.name.to_ascii_lowercase();
    goal.name_hints.iter().any(|hint| name.contains(hint))
}

/// The state to move an issue in `current` to so it is at least at `goal`;
/// `None` when it already is (never moves backward), is canceled, or the
/// team has no state to go to.
pub fn choose_state<'a>(
    current: &WorkflowState,
    team: &'a [WorkflowState],
    goal: &StateGoal,
) -> Option<&'a WorkflowState> {
    let have = kind_rank(&current.kind)?;
    let want = kind_rank(goal.kind)?;
    if have > want || (have == want && (goal.name_hints.is_empty() || hint_matches(current, goal))) {
        return None;
    }
    let mut candidates: Vec<&WorkflowState> = team.iter().filter(|s| s.kind == goal.kind).collect();
    candidates.sort_by(|a, b| a.position.total_cmp(&b.position));
    let hinted = candidates.iter().copied().find(|s| hint_matches(s, goal));
    if have == want {
        // Already that kind: only on to a hinted state further along.
        return hinted.filter(|s| s.position > current.position);
    }
    hinted.or_else(|| candidates.first().copied())
}

/// Moves the issue to `goal` if it is not there or beyond. `Ok(Some(name))`
/// is the state it was moved to.
pub fn ensure_state_at_least(
    api_key: &str,
    identifier: &str,
    goal: &StateGoal,
) -> Result<Option<String>, LinearError> {
    let data = post_graphql(api_key, STATES_QUERY, serde_json::json!({ "id": identifier }))?;
    let issue = data
        .get("issue")
        .filter(|issue| !issue.is_null())
        .ok_or_else(|| LinearError::NotFound(identifier.to_string()))?;
    let parse = |value: Option<&serde_json::Value>| {
        value
            .cloned()
            .and_then(|v| serde_json::from_value::<WorkflowState>(v).ok())
    };
    let issue_id = issue.get("id").and_then(|v| v.as_str()).unwrap_or(identifier);
    let current = parse(issue.get("state"))
        .ok_or_else(|| LinearError::Api("issue has no workflow state".into()))?;
    let team: Vec<WorkflowState> = issue
        .pointer("/team/states/nodes")
        .and_then(|v| v.as_array())
        .map(|nodes| nodes.iter().filter_map(|n| parse(Some(n))).collect())
        .unwrap_or_default();
    let Some(target) = choose_state(&current, &team, goal) else {
        return Ok(None);
    };
    post_graphql(
        api_key,
        SET_STATE_MUTATION,
        serde_json::json!({ "id": issue_id, "stateId": target.id }),
    )?;
    Ok(Some(target.name.clone()))
}

const ASSIGNEE_QUERY: &str =
    "query Issue($id: String!) { viewer { id } issue(id: $id) { id assignee { id } } }";
const SET_ASSIGNEE_MUTATION: &str = "mutation SetAssignee($id: String!, $assigneeId: String!) { issueUpdate(id: $id, input: { assigneeId: $assigneeId }) { success } }";

/// Assigns the issue to the API key's user when nobody is assigned yet.
/// `Ok(true)` is that it was assigned; an issue with an assignee is left alone.
pub fn assign_to_viewer_if_unassigned(api_key: &str, identifier: &str) -> Result<bool, LinearError> {
    let data = post_graphql(api_key, ASSIGNEE_QUERY, serde_json::json!({ "id": identifier }))?;
    let issue = data
        .get("issue")
        .filter(|issue| !issue.is_null())
        .ok_or_else(|| LinearError::NotFound(identifier.to_string()))?;
    if issue.get("assignee").is_some_and(|a| !a.is_null()) {
        return Ok(false);
    }
    let issue_id = issue.get("id").and_then(|v| v.as_str()).unwrap_or(identifier);
    let viewer_id = data
        .pointer("/viewer/id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LinearError::Api("Linear returned no current user".into()))?;
    post_graphql(
        api_key,
        SET_ASSIGNEE_MUTATION,
        serde_json::json!({ "id": issue_id, "assigneeId": viewer_id }),
    )?;
    Ok(true)
}

const DUPLICATES_QUERY: &str = "query Duplicates($filter: IssueFilter) { issues(first: 40, filter: $filter) { nodes { identifier title url } } }";
const TEAM_QUERY: &str = "query Team($id: String!) { issue(id: $id) { team { id } } }";
const CREATE_ISSUE_MUTATION: &str = "mutation CreateIssue($teamId: String!, $title: String!, $description: String!) { issueCreate(input: { teamId: $teamId, title: $title, description: $description }) { success issue { identifier url } } }";

/// Words too common to say what a ticket is about.
const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "with", "from", "that", "this", "when", "then", "into", "make", "add", "fix", "use",
    "not", "are", "should", "could", "would", "have", "has", "its", "ticket", "follow", "followup", "issue",
];

/// Most search terms taken from a title.
pub const MAX_TERMS: usize = 6;
/// Most likely duplicates kept.
pub const MAX_DUPLICATES: usize = 5;

/// The words of `title` worth searching for: lowercase, at least three
/// letters or digits, not a stop word, each once, the longest first, at most
/// [`MAX_TERMS`].
pub fn title_terms(title: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for word in title.split(|c: char| !c.is_alphanumeric()) {
        let word = word.to_lowercase();
        if word.chars().count() >= 3 && !STOP_WORDS.contains(&word.as_str()) && !terms.contains(&word) {
            terms.push(word);
        }
    }
    // Stable, so equal lengths keep the title's order.
    terms.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
    terms.truncate(MAX_TERMS);
    terms
}

/// The tickets in `hits` that share enough of `title`'s terms to be the same
/// work, best match first: at least half of its terms, and at least two when
/// it has two or more. Pure; the tracker search only narrows `hits`.
pub fn rank_duplicates(title: &str, hits: &[crate::suggestions::Duplicate]) -> Vec<crate::suggestions::Duplicate> {
    let terms = title_terms(title);
    if terms.is_empty() {
        return Vec::new();
    }
    let needed = terms.len().min(2);
    let mut scored: Vec<(usize, &crate::suggestions::Duplicate)> = hits
        .iter()
        .filter_map(|hit| {
            let theirs = hit.title.to_lowercase();
            let shared = terms.iter().filter(|t| theirs.contains(t.as_str())).count();
            (shared >= needed && shared * 2 >= terms.len()).then_some((shared, hit))
        })
        .collect();
    scored.sort_by_key(|(shared, _)| std::cmp::Reverse(*shared));
    scored.into_iter().take(MAX_DUPLICATES).map(|(_, hit)| hit.clone()).collect()
}

/// Tickets whose titles may be the same work as `title`: a search by its
/// terms, then [`rank_duplicates`]. No match is an empty list, a failed
/// search an error.
pub fn find_duplicates(api_key: &str, title: &str) -> Result<Vec<crate::suggestions::Duplicate>, LinearError> {
    let terms = title_terms(title);
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let filter = serde_json::json!({
        "or": terms.iter().map(|t| serde_json::json!({ "title": { "containsIgnoreCase": t } })).collect::<Vec<_>>()
    });
    let data = post_graphql(api_key, DUPLICATES_QUERY, serde_json::json!({ "filter": filter }))?;
    let hits: Vec<crate::suggestions::Duplicate> = data
        .pointer("/issues/nodes")
        .and_then(|v| v.as_array())
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|n| {
                    Some(crate::suggestions::Duplicate {
                        id: n.get("identifier")?.as_str()?.to_string(),
                        title: n.get("title")?.as_str()?.to_string(),
                        url: n.get("url").and_then(|u| u.as_str()).unwrap_or_default().to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(rank_duplicates(title, &hits))
}

/// A ticket created in Linear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedIssue {
    pub identifier: String,
    pub url: String,
}

/// Creates a ticket with exactly this `title` and `description` in the team
/// that `sibling` (an existing ticket's identifier, such as the node's own)
/// belongs to.
pub fn create_issue_in_team_of(
    api_key: &str,
    sibling: &str,
    title: &str,
    description: &str,
) -> Result<CreatedIssue, LinearError> {
    crate::replay_guard::require_writes("Linear issue creation").map_err(|error| LinearError::Api(error.to_string()))?;
    let data = post_graphql(api_key, TEAM_QUERY, serde_json::json!({ "id": sibling }))?;
    let team_id = data
        .pointer("/issue/team/id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| LinearError::NotFound(sibling.to_string()))?
        .to_string();
    let data = post_graphql(
        api_key,
        CREATE_ISSUE_MUTATION,
        serde_json::json!({ "teamId": team_id, "title": title, "description": description }),
    )?;
    let created = data.pointer("/issueCreate").filter(|c| c.get("success").and_then(|s| s.as_bool()) == Some(true));
    let issue = created
        .and_then(|c| c.get("issue"))
        .filter(|i| !i.is_null())
        .ok_or_else(|| LinearError::Api("Linear did not create the ticket".into()))?;
    let identifier = issue.get("identifier").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    if identifier.is_empty() {
        return Err(LinearError::Api("Linear created a ticket but returned no identifier".into()));
    }
    Ok(CreatedIssue { identifier, url: issue.get("url").and_then(|v| v.as_str()).unwrap_or_default().to_string() })
}

#[cfg(test)]
mod duplicate_tests {
    use super::*;
    use crate::suggestions::Duplicate;

    fn dup(id: &str, title: &str) -> Duplicate {
        Duplicate { id: id.into(), title: title.into(), url: String::new() }
    }

    #[test]
    fn terms_are_the_distinctive_words() {
        assert_eq!(title_terms("Add a retry for the webhook delivery"), ["delivery", "webhook", "retry"]);
        assert!(title_terms("Fix the add").is_empty());
    }

    #[test]
    fn ranks_by_shared_terms_and_drops_weak_matches() {
        let hits = [
            dup("ENG-1", "Webhook delivery retry with backoff"),
            dup("ENG-2", "Delivery address validation"),
            dup("ENG-3", "Retry webhook delivery on 5xx"),
            dup("ENG-4", "Unrelated billing page"),
        ];
        let got = rank_duplicates("Add a retry for the webhook delivery", &hits);
        let ids: Vec<&str> = got.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["ENG-1", "ENG-3"]);
    }

    #[test]
    fn a_one_term_title_needs_that_term() {
        let hits = [dup("ENG-1", "Flaky tests"), dup("ENG-2", "Slow build")];
        let got = rank_duplicates("Flaky", &hits);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, "ENG-1");
    }
}

/// One GraphQL round trip; the response's `data`.
fn post_graphql(
    api_key: &str,
    query: &str,
    variables: serde_json::Value,
) -> Result<serde_json::Value, LinearError> {
    post_graphql_with(ureq::post(LINEAR_GRAPHQL_URL), api_key, query, variables)
}

fn read_prerequisite_page(
    api_key: &str, query: &str, variables: serde_json::Value,
) -> Result<serde_json::Value, LinearError> {
    static AGENT: std::sync::LazyLock<ureq::Agent> = std::sync::LazyLock::new(|| {
        ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(15)))
            .build().new_agent()
    });
    post_graphql_with(AGENT.post(LINEAR_GRAPHQL_URL), api_key, query, variables)
}

fn post_graphql_with(
    request: ureq::RequestBuilder<ureq::typestate::WithBody>,
    api_key: &str,
    query: &str,
    variables: serde_json::Value,
) -> Result<serde_json::Value, LinearError> {
    if !query.trim_start().starts_with("query ") {
        crate::replay_guard::require_writes("Linear mutation").map_err(|error| LinearError::Api(error.to_string()))?;
    }
    let mut response = request
        .header("Authorization", api_key)
        .header("Content-Type", "application/json")
        .send_json(serde_json::json!({ "query": query, "variables": variables }))
        .map_err(|err| LinearError::Http(err.to_string()))?;
    let status = response.status();
    let payload: serde_json::Value = response
        .body_mut()
        .read_json()
        .map_err(|err| LinearError::Http(format!("invalid JSON (HTTP {status}): {err}")))?;
    if let Some(errors) = payload.get("errors").and_then(|e| e.as_array()).filter(|e| !e.is_empty()) {
        let message = errors
            .iter()
            .filter_map(|e| e.get("message").and_then(|m| m.as_str()))
            .collect::<Vec<_>>()
            .join("; ");
        if status == 401 || message.to_ascii_lowercase().contains("authentication") {
            return Err(LinearError::Api("Invalid Linear API key".into()));
        }
        return Err(LinearError::Api(message));
    }
    Ok(payload.get("data").cloned().unwrap_or(serde_json::Value::Null))
}

#[cfg(test)]
mod state_tests {
    use super::*;

    fn st(name: &str, kind: &str, position: f64) -> WorkflowState {
        WorkflowState { id: name.into(), name: name.into(), kind: kind.into(), position }
    }

    fn team() -> Vec<WorkflowState> {
        vec![
            st("Backlog", "backlog", 0.0),
            st("Todo", "unstarted", 1.0),
            st("Up Next", "unstarted", 0.5),
            st("In Progress", "started", 2.0),
            st("In Review", "started", 3.0),
            st("Done", "completed", 4.0),
            st("Canceled", "canceled", 5.0),
        ]
    }

    const UP_NEXT: StateGoal = StateGoal { kind: "unstarted", name_hints: &["up next"] };
    const STARTED: StateGoal = StateGoal { kind: "started", name_hints: &[] };
    const REVIEW: StateGoal = StateGoal { kind: "started", name_hints: &["review"] };
    const DONE: StateGoal = StateGoal { kind: "completed", name_hints: &[] };

    fn pick(current: &str, goal: &StateGoal) -> Option<String> {
        let team = team();
        let current = team.iter().find(|s| s.name == current).unwrap();
        choose_state(current, &team, goal).map(|s| s.name.clone())
    }

    #[test]
    fn moves_forward_to_the_hinted_or_first_state() {
        assert_eq!(pick("Backlog", &UP_NEXT).as_deref(), Some("Up Next"));
        assert_eq!(pick("Todo", &STARTED).as_deref(), Some("In Progress"));
        assert_eq!(pick("In Progress", &REVIEW).as_deref(), Some("In Review"));
        assert_eq!(pick("In Review", &DONE).as_deref(), Some("Done"));
    }

    #[test]
    fn never_moves_backward_or_sideways() {
        assert_eq!(pick("In Progress", &UP_NEXT), None);
        assert_eq!(pick("In Review", &STARTED), None);
        assert_eq!(pick("In Review", &REVIEW), None);
        assert_eq!(pick("Done", &REVIEW), None);
        assert_eq!(pick("Up Next", &UP_NEXT), None);
        assert_eq!(pick("Todo", &UP_NEXT), None);
    }

    #[test]
    fn canceled_is_left_alone() {
        assert_eq!(pick("Canceled", &STARTED), None);
    }
}

#[derive(Debug, Deserialize)]
struct GraphQlResponse {
    data: Option<GraphQlData>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Debug, Deserialize)]
struct GraphQlData {
    issue: Option<LinearIssueRaw>,
}

#[derive(Debug, Deserialize)]
struct LinearIssueRaw {
    identifier: String,
    title: String,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GraphQlError {
    message: String,
}

/// Issue structure used when reviewing a ticket's scope and release order.
pub fn ticket_context(api_key: &str, identifier: &str) -> Result<serde_json::Value, LinearError> {
    let data = post_graphql(
        api_key,
        r#"
        query TicketContext($id: String!) {
          issue(id: $id) {
            ...IssueSummary
            description
            children(first: 50) { nodes { ...IssueSummary } pageInfo { hasNextPage } }
            parent {
              ...IssueSummary
              children(first: 50) { nodes { ...IssueSummary } pageInfo { hasNextPage } }
            }
            inverseRelations(first: 50) {
              nodes { type issue { ...IssueSummary } }
              pageInfo { hasNextPage endCursor }
            }
          }
        }
        fragment IssueSummary on Issue { id identifier title url state { name type } }
        "#,
        serde_json::json!({ "id": identifier }),
    )?;
    let mut issue = data.get("issue").filter(|issue| !issue.is_null())
        .cloned().ok_or_else(|| LinearError::NotFound(identifier.to_string()))?;
    let relations = issue.as_object_mut().and_then(|issue| issue.remove("inverseRelations"))
        .ok_or_else(|| LinearError::Api("Missing Linear issue relations".into()))?;
    issue["blockedBy"] = serde_json::Value::Array(blocking_issues(api_key, identifier, relations)?);
    Ok(issue)
}

/// Read only blocking relations for the background refresh.
pub fn fetch_prerequisites(api_key: &str, identifier: &str)
    -> Result<Vec<crate::node_blocks::LinearPrerequisite>, LinearError>
{
    let data = read_prerequisite_page(
        api_key,
        r#"
        query IssuePrerequisites($id: String!) {
          issue(id: $id) {
            inverseRelations(first: 50) {
              nodes { type issue { id identifier } }
              pageInfo { hasNextPage endCursor }
            }
          }
        }
        "#,
        serde_json::json!({ "id": identifier }),
    )?;
    if data["issue"].is_null() {
        return Err(LinearError::NotFound(identifier.to_string()));
    }
    blocking_issues(api_key, identifier, data["issue"]["inverseRelations"].clone())?
        .into_iter().map(|issue| {
            serde_json::from_value(issue).map_err(|err| LinearError::Api(format!("Invalid blocker: {err}")))
        }).collect()
}

fn blocking_issues(
    api_key: &str, identifier: &str, mut relations: serde_json::Value,
) -> Result<Vec<serde_json::Value>, LinearError> {
    let mut blockers = Vec::new();
    loop {
        let nodes = relations["nodes"].as_array()
            .ok_or_else(|| LinearError::Api("Missing Linear issue relation page".into()))?;
        blockers.extend(nodes.iter().filter(|relation| relation["type"] == "blocks")
            .map(|relation| relation["issue"].clone()));
        let more = relations["pageInfo"]["hasNextPage"].as_bool()
            .ok_or_else(|| LinearError::Api("Missing Linear issue page info".into()))?;
        if !more {
            break;
        }
        let after = relations["pageInfo"]["endCursor"].as_str()
            .ok_or_else(|| LinearError::Api("Missing cursor for issue relations".into()))?;
        let page = read_prerequisite_page(
            api_key,
            r#"
            query TicketRelations($id: String!, $after: String!) {
              issue(id: $id) {
                inverseRelations(first: 50, after: $after) {
                  nodes { type issue { id identifier title url state { name type } } }
                  pageInfo { hasNextPage endCursor }
                }
              }
            }
            "#,
            serde_json::json!({ "id": identifier, "after": after }),
        )?;
        relations = page["issue"]["inverseRelations"].clone();
    }
    Ok(blockers)
}
