//! The local cache and task links for a workspace's assigned Linear collection.

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

use crate::fleet::node_actions::is_task_node;
use crate::fleet::repos::task::{FleetTask, TaskRepo};
use crate::linear::CollectionIssue;
use crate::outline::repos::NodeRepo;
use crate::outline::types::Capability;
use crate::outline::uuid_blob::{blob_to_uuid_sql, uuid_to_blob};
use crate::outline::{allocate_unique_slug, derive_node_slug};

pub(crate) const DDL: &str = "
    CREATE TABLE IF NOT EXISTS linear_collection_issues (
        id TEXT PRIMARY KEY NOT NULL,
        identifier TEXT NOT NULL,
        title TEXT NOT NULL,
        description TEXT,
        url TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        updated_at_micros INTEGER NOT NULL,
        state TEXT NOT NULL,
        assigned_to_viewer INTEGER NOT NULL DEFAULT 0,
        task_id BLOB UNIQUE REFERENCES nodes(id) ON DELETE SET NULL
    );
    CREATE TABLE IF NOT EXISTS linear_collection_snapshot (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        checked_at INTEGER NOT NULL
    );
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub id: String,
    pub identifier: String,
    pub title: String,
    pub description: Option<String>,
    pub url: String,
    pub updated_at: String,
    pub state: String,
    pub task: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub issues: Vec<Issue>,
    /// Unix milliseconds of the last successful request, sampled at its start.
    pub checked_at: Option<i64>,
}

const ISSUE_FIELDS: &str = "id, identifier, title, description, url, updated_at, state, task_id";

fn read_issue(row: &Row<'_>) -> rusqlite::Result<Issue> {
    let task: Option<Vec<u8>> = row.get(7)?;
    Ok(Issue {
        id: row.get(0)?,
        identifier: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        url: row.get(4)?,
        updated_at: row.get(5)?,
        state: row.get(6)?,
        task: task.as_deref().map(blob_to_uuid_sql).transpose()?,
    })
}

fn checked_at(conn: &Connection) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT checked_at FROM linear_collection_snapshot WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

pub fn assigned(conn: &Connection) -> Result<Collection> {
    let tx = conn.unchecked_transaction()?;
    let issues = {
        let mut statement = tx.prepare(&format!(
            "SELECT {ISSUE_FIELDS} FROM linear_collection_issues
             WHERE assigned_to_viewer = 1 ORDER BY updated_at_micros DESC, identifier"
        ))?;
        statement
            .query_map([], read_issue)?
            .collect::<rusqlite::Result<_>>()?
    };
    let checked_at = checked_at(&tx)?;
    tx.commit()?;
    Ok(Collection { issues, checked_at })
}

pub fn issue(conn: &Connection, id: &str) -> Result<Option<Issue>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ISSUE_FIELDS} FROM linear_collection_issues WHERE id = ?1"),
            [id],
            read_issue,
        )
        .optional()?)
}

/// Source context for a task linked through the flat collection.
pub fn issue_for_task(conn: &Connection, task: Uuid) -> Result<Option<Issue>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ISSUE_FIELDS} FROM linear_collection_issues WHERE task_id = ?1"),
            [uuid_to_blob(task)],
            read_issue,
        )
        .optional()?)
}

pub fn linked_task(conn: &Connection, task: Uuid) -> Result<bool> {
    Ok(conn
        .prepare("SELECT 1 FROM linear_collection_issues WHERE task_id = ?1")?
        .exists([uuid_to_blob(task)])?)
}

pub fn linked_tasks(conn: &Connection) -> Result<Vec<(Uuid, String)>> {
    let mut statement = conn.prepare(
        "SELECT task_id, identifier FROM linear_collection_issues WHERE task_id IS NOT NULL",
    )?;
    Ok(statement
        .query_map([], |row| {
            Ok((blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn cache_assigned(conn: &Connection, issues: &[CollectionIssue], at: i64) -> Result<()> {
    // A slow older refresh must not undo the more recent assignment snapshot.
    if checked_at(conn)?.is_some_and(|last| last > at) {
        return Ok(());
    }
    conn.execute(
        "UPDATE linear_collection_issues SET assigned_to_viewer = 0 WHERE assigned_to_viewer = 1",
        [],
    )?;
    for issue in issues {
        cache_issue(conn, issue)?;
        conn.execute(
            "UPDATE linear_collection_issues SET assigned_to_viewer = 1 WHERE id = ?1",
            [&issue.id],
        )?;
    }
    conn.execute(
        "INSERT INTO linear_collection_snapshot (singleton, checked_at) VALUES (1, ?1)
         ON CONFLICT(singleton) DO UPDATE SET checked_at = excluded.checked_at",
        [at],
    )?;
    Ok(())
}

pub(crate) fn cache_issue(conn: &Connection, issue: &CollectionIssue) -> Result<()> {
    Uuid::parse_str(&issue.id).context("Linear returned an invalid issue ID")?;
    let updated_at = chrono::DateTime::parse_from_rfc3339(&issue.updated_at)
        .context("Linear returned an invalid update timestamp")?
        .timestamp_micros();
    conn.execute(
        "INSERT INTO linear_collection_issues
            (id, identifier, title, description, url, updated_at, updated_at_micros, state)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(id) DO UPDATE SET
            identifier = excluded.identifier, title = excluded.title,
            description = excluded.description, url = excluded.url,
            updated_at = excluded.updated_at, updated_at_micros = excluded.updated_at_micros,
            state = excluded.state
         WHERE excluded.updated_at_micros > linear_collection_issues.updated_at_micros",
        params![
            issue.id,
            issue.identifier,
            issue.title,
            issue.description,
            issue.url,
            issue.updated_at,
            updated_at,
            issue.state.name
        ],
    )?;
    Ok(())
}

/// Execute on the single fleet writer alongside task creation, so repeat or
/// concurrent accepts of the same Linear UUID always resolve to the same task.
pub(crate) fn accept_issue(conn: &Connection, id: &str) -> Result<()> {
    let issue = issue(conn, id)?.context("This issue is unavailable in the local Linear cache")?;
    if issue.task.is_some() {
        return Ok(());
    }
    let assigned = conn
        .prepare("SELECT 1 FROM linear_collection_issues WHERE id = ?1 AND assigned_to_viewer = 1")?
        .exists([id])?;
    if !assigned {
        bail!("This issue is no longer in the assigned Linear collection.");
    }
    let task = match existing_task(conn, &issue.identifier)? {
        Some(task) => task,
        None => {
            let task = Uuid::new_v4();
            let base = derive_node_slug(&issue.title, Some(&issue.identifier));
            let slug = allocate_unique_slug(conn, &base, None)?;
            let mut new_task = FleetTask::new(task.to_string(), &issue.title, slug);
            new_task.ticket = Some(issue.identifier);
            TaskRepo::new(conn).insert(&new_task)?;
            let nodes = NodeRepo::new(conn);
            nodes.enable_capability(task, Capability::Agent)?;
            nodes.enable_capability(task, Capability::Ticket)?;
            task
        }
    };
    conn.execute(
        "UPDATE linear_collection_issues SET task_id = ?2 WHERE id = ?1",
        params![id, uuid_to_blob(task)],
    )?;
    Ok(())
}

/// Reuse an unambiguous task already associated with the ticket by legacy TOD.
/// Managed rows are source material and cannot serve as the local work record.
fn existing_task(conn: &Connection, identifier: &str) -> Result<Option<Uuid>> {
    let mut statement = conn.prepare(
        "SELECT n.id FROM node_fields f JOIN nodes n ON n.id = f.node_id
         WHERE f.ticket = ?1 COLLATE NOCASE AND n.managed = 0
           AND NOT EXISTS (SELECT 1 FROM linear_collection_issues WHERE task_id = n.id)",
    )?;
    let mut existing = None;
    for node in statement.query_map([identifier], |row| {
        blob_to_uuid_sql(&row.get::<_, Vec<u8>>(0)?)
    })? {
        let node = node?;
        if is_task_node(conn, node)? && existing.replace(node).is_some() {
            bail!(
                "Several local tasks already use {identifier}. Resolve the duplicate ticket links before accepting it."
            );
        }
    }
    Ok(existing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linear::CollectionIssueState;
    use crate::outline::EXTRA_CONTENT_DETAILS;

    fn database() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        crate::fleet::schema::apply_migrations(&conn).unwrap();
        conn
    }

    fn ticket() -> CollectionIssue {
        CollectionIssue {
            id: Uuid::new_v4().to_string(),
            identifier: "ENG-1".into(),
            title: "🐦🐦🐦🐦🐦 Workflow".into(),
            description: Some("Original Linear body".into()),
            url: "https://linear.app/example/issue/ENG-1".into(),
            updated_at: "2026-10-01T08:00:00.123456Z".into(),
            state: CollectionIssueState {
                name: "Backlog".into(),
            },
        }
    }

    #[test]
    fn repeated_accept_creates_one_flat_task_and_keeps_body_in_cache() {
        let conn = database();
        let ticket = ticket();
        cache_assigned(&conn, std::slice::from_ref(&ticket), 1).unwrap();
        accept_issue(&conn, &ticket.id).unwrap();
        let task = issue(&conn, &ticket.id).unwrap().unwrap().task.unwrap();
        accept_issue(&conn, &ticket.id).unwrap();
        assert_eq!(
            issue_for_task(&conn, task).unwrap().unwrap().description,
            ticket.description
        );
        assert_eq!(assigned(&conn).unwrap().issues[0].task, Some(task));
        assert_eq!(TaskRepo::new(&conn).list().unwrap().len(), 1);
        assert!(is_task_node(&conn, task).unwrap());
        let nodes = NodeRepo::new(&conn);
        assert_eq!(
            nodes.get_lifecycle(task).unwrap().as_deref(),
            Some("proposed")
        );
        assert_eq!(
            nodes
                .get_extra_content(task, EXTRA_CONTENT_DETAILS)
                .unwrap(),
            None
        );
        assert!(
            !conn
                .prepare("SELECT 1 FROM outline_entries")
                .unwrap()
                .exists([])
                .unwrap()
        );
    }

    #[test]
    fn newer_snapshots_remove_reassigned_issues_and_keep_linked_bodies_current() {
        let conn = database();
        let mut ticket = ticket();
        cache_assigned(&conn, std::slice::from_ref(&ticket), 100).unwrap();
        accept_issue(&conn, &ticket.id).unwrap();
        let task = issue(&conn, &ticket.id).unwrap().unwrap().task.unwrap();

        cache_assigned(&conn, &[], 200).unwrap();
        cache_assigned(&conn, std::slice::from_ref(&ticket), 150).unwrap();
        let snapshot = assigned(&conn).unwrap();
        assert!(snapshot.issues.is_empty());
        assert_eq!(snapshot.checked_at, Some(200));

        let previous = ticket.clone();
        ticket.updated_at = "2026-10-01T09:00:00.123457+01:00".into();
        ticket.description = Some("Edited in Linear".into());
        cache_issue(&conn, &ticket).unwrap();
        cache_issue(&conn, &previous).unwrap();
        assert_eq!(
            issue_for_task(&conn, task).unwrap().unwrap().description,
            ticket.description
        );
        assert!(assigned(&conn).unwrap().issues.is_empty());
    }

    #[test]
    fn accept_reuses_an_existing_task_with_an_unambiguous_ticket_link() {
        let conn = database();
        let ticket = ticket();
        let existing = Uuid::new_v4();
        let mut task = FleetTask::new(existing.to_string(), "Local title", "local-title");
        task.ticket = Some(ticket.identifier.to_lowercase());
        TaskRepo::new(&conn).insert(&task).unwrap();
        cache_assigned(&conn, std::slice::from_ref(&ticket), 1).unwrap();
        accept_issue(&conn, &ticket.id).unwrap();
        assert_eq!(
            issue_for_task(&conn, existing).unwrap().unwrap().id,
            ticket.id
        );
        assert_eq!(TaskRepo::new(&conn).list().unwrap(), vec![task]);
    }
}
