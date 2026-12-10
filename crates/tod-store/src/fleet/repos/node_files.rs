//! Files capability repository: the location a node with Files picked.
//!
//! What a location holds (workspace directory, worktrees, where launches
//! run) is in [`crate::fleet::repos::files_place`]; the directory each node
//! works in (its own worktree or sandbox) is made from it when the node
//! first needs its files, and kept in [`crate::fleet::repos::files_location`].
//! The branch lives on `node_fields.branch`. The other columns of
//! `node_files` predate locations (schema v82 moved them to
//! `files_places`) and are no longer read.

use crate::fleet::repos::{node_id_blob, node_id_column};
use crate::outline::uuid_blob::now_ms;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// A node's launches run inside a running dev container rather than on this
/// machine.
///
/// Usually the repository lives in the container: the workspace directory
/// and worktree are container paths, and git runs there. With
/// `repo_on_host`, the repository is on this machine and mounted into the
/// container: the workspace directory stays a host path, git runs here, and
/// only the launches go into the container.
///
/// With `sandbox`, every node works in a cloud sandbox of its own (see
/// [`crate::fleet::sandbox`]), made from `sandbox_from` when the node first
/// needs its files; `container` is unused. The repository always lives in
/// the sandbox: a fork's golden must already hold it, and an image either
/// holds it or is given `clone_url`, which tod clones. A fork of
/// [`tod_sandbox::config::GOLDEN`] names the repository whose golden it
/// forks in `clone_url` too.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevContainerSetting {
    /// Container name or id; `None` until one is chosen.
    #[serde(default)]
    pub container: Option<String>,
    /// The repository is on this machine, mounted into the container.
    #[serde(default)]
    pub repo_on_host: bool,
    /// Each node works in a cloud sandbox of its own, not a Docker container.
    #[serde(default)]
    pub sandbox: bool,
    /// What each node's sandbox is made from.
    #[serde(default)]
    pub sandbox_from: SandboxFrom,
    /// The repository's GitHub HTTPS URL. From an image, tod clones it into
    /// each new sandbox (an empty image has none to ask); a fork of `golden`
    /// forks that repository's golden. A fork of a sandbox by name holds
    /// its own (its `tod-repo` label says which), and `normalized` clears
    /// it there. Machine-local, like the rest.
    #[serde(default)]
    pub clone_url: Option<String>,
    /// The `treehouse` to run in the container, as an absolute path there,
    /// for a repository that lives in the container. `None` finds it on the
    /// container's `PATH` (else a login shell's). Set when it is only on an
    /// interactive shell's `PATH`, which tod never starts. Machine-local.
    #[serde(default)]
    pub treehouse: Option<String>,
}

/// What a node's new sandbox starts from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxFrom {
    /// An image; empty is the account's default (Settings → Cloud sandboxes).
    Image(String),
    /// A copy of this sandbox's current state.
    Fork(String),
}

impl Default for SandboxFrom {
    fn default() -> Self {
        Self::Image(String::new())
    }
}

impl SandboxFrom {
    /// `(sandbox_source, sandbox_from)` as stored.
    pub(crate) fn columns(&self) -> (&'static str, &str) {
        match self {
            Self::Image(image) => ("image", image.trim()),
            Self::Fork(name) => ("fork", name.trim()),
        }
    }

    pub(crate) fn from_columns(source: &str, from: String) -> Self {
        if source == "fork" { Self::Fork(from) } else { Self::Image(from) }
    }

    /// Why a sandbox can't be made from this yet (user-facing).
    pub fn incomplete(&self) -> Option<&'static str> {
        matches!(self, Self::Fork(name) if name.trim().is_empty())
            .then_some("Choose the sandbox to fork")
    }

    /// A fork of the repository's golden (the alias, not a sandbox by name).
    pub fn is_golden(&self) -> bool {
        matches!(self, Self::Fork(name) if name.trim() == tod_sandbox::config::GOLDEN)
    }

    pub fn source(&self) -> crate::fleet::sandbox::NewSandboxSource {
        use crate::fleet::sandbox::NewSandboxSource;
        match self {
            Self::Image(image) => NewSandboxSource::Image(image.trim().into()),
            Self::Fork(name) => NewSandboxSource::Fork(name.trim().into()),
        }
    }

    /// For the user: "the default image", "image X", "a fork of Y".
    pub fn describe(&self) -> String {
        match self {
            Self::Image(image) if image.trim().is_empty() => "the default image".into(),
            Self::Image(image) => format!("image {}", image.trim()),
            Self::Fork(name) if name.trim().is_empty() => "a fork (none chosen)".into(),
            Self::Fork(name) => format!("a fork of {}", name.trim()),
        }
    }
}

impl DevContainerSetting {
    /// The repository URL tod clones into a sandbox made from an image.
    pub fn clone_url(&self) -> Option<&str> {
        if !self.sandbox || !matches!(self.sandbox_from, SandboxFrom::Image(_)) {
            return None;
        }
        self.clone_url.as_deref().map(str::trim).filter(|u| !u.is_empty())
    }

    /// The repository the location names: the one cloned into a sandbox made
    /// from an image, or the one whose golden a fork of `golden` forks.
    pub fn repo_url(&self) -> Option<&str> {
        if !self.sandbox || !(matches!(self.sandbox_from, SandboxFrom::Image(_)) || self.sandbox_from.is_golden()) {
            return None;
        }
        self.clone_url.as_deref().map(str::trim).filter(|u| !u.is_empty())
    }

    pub fn container(&self) -> Option<&str> {
        self.container.as_deref().map(str::trim).filter(|c| !c.is_empty())
    }

    /// The configured `treehouse` (see the field): only for a repository in
    /// a Docker container.
    pub fn treehouse(&self) -> Option<&str> {
        self.repo_container()?;
        self.treehouse.as_deref().map(str::trim).filter(|t| !t.is_empty())
    }

    /// The Docker container the repository lives in, when it lives in one.
    pub fn repo_container(&self) -> Option<&str> {
        if self.repo_on_host || self.sandbox {
            return None;
        }
        self.container()
    }

    /// The Docker container a repository on this machine is mounted into.
    pub fn mounted_container(&self) -> Option<&str> {
        if !self.repo_on_host || self.sandbox {
            return None;
        }
        self.container()
    }

    /// The repository is not on this machine (a container or a sandbox holds it).
    pub fn repo_is_remote(&self) -> bool {
        self.sandbox || self.repo_container().is_some()
    }

    /// `container_kind` as stored.
    pub fn kind(&self) -> &'static str {
        if self.sandbox { "sandbox" } else { "docker" }
    }
}

pub(crate) fn ensure_agent_docs(conn: &Connection) -> Result<()> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('node_files') WHERE name = 'agent_docs')",
        [], |row| row.get(0),
    )?;
    if !exists {
        conn.execute_batch("ALTER TABLE node_files ADD COLUMN agent_docs TEXT NOT NULL DEFAULT 'overlay' CHECK (agent_docs IN ('overlay', 'project'));")?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentDocs {
    #[default]
    Overlay,
    Project,
}

impl AgentDocs {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Overlay => "overlay",
            Self::Project => "project",
        }
    }

    pub(crate) fn from_column(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Self> {
        let value: String = row.get(index)?;
        value.parse().map_err(|error: anyhow::Error| {
            rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, error.into())
        })
    }
}

impl std::str::FromStr for AgentDocs {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "overlay" => Ok(Self::Overlay),
            "project" => Ok(Self::Project),
            _ => anyhow::bail!("agent docs must be overlay or project"),
        }
    }
}

/// A node's Files capability: the location it picked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeFiles {
    pub node_id: String,
    /// The location (`files_places.id`) this node's Files uses, if one is
    /// picked. The node's branch is its own, on `node_fields`.
    pub place_id: Option<String>,
    pub agent_docs: AgentDocs,
}

pub struct NodeFilesRepo<'a> {
    conn: &'a Connection,
}

impl<'a> NodeFilesRepo<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn get(&self, node_id: &str) -> Result<Option<NodeFiles>> {
        let blob = node_id_blob(node_id)?;
        self.conn
            .query_row(
                "SELECT node_id, place_id, agent_docs FROM node_files WHERE node_id = ?1",
                params![blob],
                |row| Ok(NodeFiles { node_id: node_id_column(row, 0)?, place_id: row.get(1)?, agent_docs: AgentDocs::from_column(row, 2)? }),
            )
            .optional()
            .map_err(Into::into)
    }

    /// Pick the location (`Some`) or none (`None`); the location must exist.
    pub fn set_place(&self, node_id: &str, place_id: Option<&str>) -> Result<()> {
        let blob = node_id_blob(node_id)?;
        if let Some(id) = place_id
            && crate::fleet::repos::files_place::FilesPlaceRepo::new(self.conn).get(id)?.is_none()
        {
            anyhow::bail!("Location {id} no longer exists");
        }
        self.conn.execute(
            "INSERT INTO node_files (node_id, use_worktree, place_id, updated_at)
             VALUES (?1, 0, ?2, ?3)
             ON CONFLICT(node_id) DO UPDATE SET
               place_id = excluded.place_id, updated_at = excluded.updated_at",
            params![blob, place_id, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_agent_docs(&self, node_id: &str, docs: AgentDocs) -> Result<()> {
        let blob = node_id_blob(node_id)?;
        self.conn.execute(
            "INSERT INTO node_files (node_id, use_worktree, agent_docs, updated_at)
              VALUES (?1, 0, ?2, ?3)
              ON CONFLICT(node_id) DO UPDATE SET agent_docs = excluded.agent_docs, updated_at = excluded.updated_at",
            params![blob, docs.as_str(), now_ms()],
        )?;
        Ok(())
    }

}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::repos::files_place::{FilesPlace, FilesPlaceRepo};
    use crate::fleet::repos::{cleanup_test_dir, seed_node, test_writer_conn};

    #[test]
    fn a_sibling_schema_146_gets_the_files_mode_when_it_opens() -> Result<()> {
        let root = tod_test_util::scratch_dir("tod-files-mode-migration");
        let db = root.join("tod.db");
        {
            let conn = crate::fleet::schema::open_writer_connection(&db)?;
            conn.execute_batch("DROP TRIGGER IF EXISTS trg_sync_node_files_insert;
                DROP TRIGGER IF EXISTS trg_sync_node_files_update;
                DROP TRIGGER IF EXISTS trg_sync_node_files_delete;
                ALTER TABLE node_files DROP COLUMN agent_docs;
                PRAGMA user_version = 146;")?;
        }
        let conn = crate::fleet::schema::open_writer_connection(&db)?;
        let default: String = conn.query_row(
            "SELECT dflt_value FROM pragma_table_info('node_files') WHERE name = 'agent_docs'", [], |row| row.get(0))?;
        assert_eq!(default, "'overlay'");
        Ok(())
    }

    #[test]
    fn picking_a_location_round_trips() {
        let (dir, conn) = test_writer_conn();
        let a = seed_node(&conn);
        let repo = NodeFilesRepo::new(&conn);
        assert!(repo.get(&a).unwrap().is_none());
        let place = FilesPlaceRepo::new(&conn)
            .save(&FilesPlace { name: "App".into(), ..Default::default() })
            .unwrap();
        repo.set_place(&a, Some(&place.id)).unwrap();
        assert_eq!(repo.get(&a).unwrap().unwrap().place_id.as_deref(), Some(place.id.as_str()));
        assert!(repo.set_place(&a, Some("gone")).is_err(), "an unknown location is refused");
        repo.set_place(&a, None).unwrap();
        assert_eq!(repo.get(&a).unwrap().unwrap().place_id, None);
        cleanup_test_dir(&dir);
    }

    #[test]
    fn deleting_a_location_unpicks_it() {
        let (dir, conn) = test_writer_conn();
        let a = seed_node(&conn);
        let places = FilesPlaceRepo::new(&conn);
        let place = places.save(&FilesPlace { name: "App".into(), ..Default::default() }).unwrap();
        NodeFilesRepo::new(&conn).set_place(&a, Some(&place.id)).unwrap();
        assert_eq!(places.nodes_using(&place.id).unwrap(), vec![a.clone()]);
        places.delete(&place.id).unwrap();
        assert!(places.get(&place.id).unwrap().is_none());
        assert_eq!(NodeFilesRepo::new(&conn).get(&a).unwrap().unwrap().place_id, None);
        cleanup_test_dir(&dir);
    }
}
