use crate::fleet::schema;
use anyhow::{Context, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// In-memory fleet metadata loaded at launch and on external-edit reload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FleetMetadata {
    pub task_count: usize,
    pub run_count: usize,
    pub notification_count: usize,
    pub shell_session_count: usize,
}

/// Read-only projection with external-edit detection via `PRAGMA data_version`.
pub struct FleetProjection {
    db_path: PathBuf,
    conn: Mutex<Connection>,
    data_version: i64,
    metadata: FleetMetadata,
    change_tx: broadcast::Sender<()>,
}

impl FleetProjection {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let db_path = db_path.as_ref().to_path_buf();
        let conn = schema::open_read_connection(&db_path)?;
        let data_version = read_data_version(&conn)?;
        let metadata = load_metadata(&conn)?;
        let (change_tx, _) = broadcast::channel(16);
        Ok(Self {
            db_path,
            conn: Mutex::new(conn),
            data_version,
            metadata,
            change_tx,
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn data_version(&self) -> i64 {
        self.data_version
    }

    pub fn metadata(&self) -> &FleetMetadata {
        &self.metadata
    }

    /// Subscribe to coarse fleet-changed notifications (writer commit or external reload).
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.change_tx.subscribe()
    }

    /// The sender behind [`Self::subscribe`], for announcing a change made on
    /// a connection of its own without taking the projection's lock (callers
    /// such as the journey change feed already hold it).
    pub fn change_sender(&self) -> broadcast::Sender<()> {
        self.change_tx.clone()
    }

    /// Reload when the on-disk store changed since this projection last read
    /// it ([`Self::reload_on_external_commit`]).
    pub fn reload_if_stale(&mut self) -> Result<bool> {
        self.reload_on_external_commit()
    }

    /// Reload when another connection has committed since this projection
    /// last read (`PRAGMA data_version` on the connection it already holds:
    /// no file is opened, so this is cheap enough to run on a short tick).
    /// Announces the change like any reload.
    pub fn reload_on_external_commit(&mut self) -> Result<bool> {
        let current = read_data_version(&self.conn.lock().expect("projection connection mutex"))?;
        if current == self.data_version {
            return Ok(false);
        }
        self.reload()?;
        Ok(true)
    }

    /// Force reload from disk (e.g. after writer commit notification).
    pub fn reload(&mut self) -> Result<()> {
        // On the connection already held: opening one parses the whole schema
        // again, which costs far more than the counts.
        {
            let conn = self.conn.lock().expect("projection connection mutex");
            self.data_version = read_data_version(&conn)?;
            self.metadata = load_metadata(&conn)?;
        }
        let _ = self.change_tx.send(());
        Ok(())
    }

    /// What a reload needs, so it can run with no lock held.
    fn reload_source(&self) -> PathBuf {
        self.db_path.clone()
    }

    /// Swap in a load made by [`Loaded::from_disk`]. Cheap: no SQLite work.
    /// A load made for a path the projection has since left is dropped.
    /// Returns the connection it replaced, for the next load.
    fn install(&mut self, from: &Path, loaded: Loaded) -> Option<Connection> {
        if from != self.db_path {
            return None;
        }
        self.data_version = loaded.data_version;
        self.metadata = loaded.metadata;
        let replaced = std::mem::replace(
            &mut *self.conn.lock().expect("projection connection mutex"),
            loaded.conn,
        );
        let _ = self.change_tx.send(());
        Some(replaced)
    }

    /// Reopen the projection against a new database path (storage-root handoff).
    pub fn reopen(&mut self, db_path: impl AsRef<Path>) -> Result<()> {
        let db_path = db_path.as_ref().to_path_buf();
        let loaded = Loaded::from_disk(&db_path, None)?;
        self.db_path = db_path.clone();
        self.install(&db_path, loaded);
        Ok(())
    }

    pub fn connection(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("projection connection mutex")
    }
}

/// A connection that has already parsed the schema, with what it read.
struct Loaded {
    conn: Connection,
    data_version: i64,
    metadata: FleetMetadata,
}

impl Loaded {
    /// All the slow SQLite work of a reload (opening, parsing the schema,
    /// counting). It must run with the projection's lock NOT held: gap 194,
    /// the UI thread waited on that lock for minutes while this ran after
    /// every commit the daemon made. `spare` is a connection to the same
    /// database that has its schema parsed already.
    fn from_disk(db_path: &Path, spare: Option<Connection>) -> Result<Self> {
        let conn = match spare {
            Some(conn) => conn,
            None => schema::open_read_connection(db_path)?,
        };
        let data_version = read_data_version(&conn)?;
        let metadata = load_metadata(&conn)?;
        Ok(Self { conn, data_version, metadata })
    }
}

/// Reload the projection from disk, holding its lock only to read the path
/// and to swap the result in. `mid_load` runs while the load is in progress
/// (a test seam: the lock must be free then). `spare` keeps the connection a
/// reload replaced, with the path it is open on, so the next one does not parse
/// the schema again.
fn reload_outside_lock(
    projection: &Mutex<FleetProjection>,
    spare: &mut Option<(PathBuf, Connection)>,
    only_if_external_commit: bool,
    mid_load: impl FnOnce(),
) -> Result<bool> {
    let (path, stale) = {
        let guard = projection.lock().expect("fleet projection mutex");
        let stale = !only_if_external_commit
            || read_data_version(&guard.connection())? != guard.data_version;
        (guard.reload_source(), stale)
    };
    if !stale {
        return Ok(false);
    }
    let started = std::time::Instant::now();
    let reusable = spare.take().filter(|(open_on, _)| *open_on == path).map(|(_, conn)| conn);
    let loaded = Loaded::from_disk(&path, reusable)?;
    mid_load();
    let load_ms = started.elapsed().as_millis();
    let held = std::time::Instant::now();
    let replaced = projection.lock().expect("fleet projection mutex").install(&path, loaded);
    tracing::debug!(
        load_ms,
        lock_held_us = held.elapsed().as_micros() as u64,
        "fleet projection reloaded"
    );
    let installed = replaced.is_some();
    *spare = replaced.map(|conn| (path, conn));
    Ok(installed)
}

fn read_data_version(conn: &Connection) -> Result<i64> {
    conn.pragma_query_value(None, "data_version", |row| row.get(0))
        .context("failed to read PRAGMA data_version")
}

fn load_metadata(conn: &Connection) -> Result<FleetMetadata> {
    let task_count: usize = conn
        .query_row(
            "SELECT COUNT(*) FROM node_capabilities WHERE capability = 'agent'",
            [],
            |row| row.get::<_, i64>(0).map(|n| n as usize),
        )
        .unwrap_or(0);
    let run_count: usize = conn.query_row("SELECT COUNT(*) FROM agent_runs", [], |row| {
        row.get::<_, i64>(0).map(|n| n as usize)
    })?;
    let notification_count: usize =
        conn.query_row("SELECT COUNT(*) FROM notifications", [], |row| {
            row.get::<_, i64>(0).map(|n| n as usize)
        })?;
    let shell_session_count: usize =
        conn.query_row("SELECT COUNT(*) FROM shell_sessions", [], |row| {
            row.get::<_, i64>(0).map(|n| n as usize)
        })?;
    Ok(FleetMetadata {
        task_count,
        run_count,
        notification_count,
        shell_session_count,
    })
}

/// Hook for writer commits — reload projection when the writer notifies.
pub fn spawn_commit_reloader(
    projection: Arc<Mutex<FleetProjection>>,
    writer_notify: Arc<tokio::sync::Notify>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
) {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("fleet commit reloader runtime");
        rt.block_on(async move {
            let mut spare = None;
            loop {
                if shutdown.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                tokio::select! {
                    _ = writer_notify.notified() => {
                        if shutdown.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        if let Err(err) = reload_outside_lock(&projection, &mut spare, false, || {}) {
                            tracing::error!(
                                "fleet projection reload after commit failed: {err:#}"
                            );
                        }
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                        // A write that came from another connection with no
                        // commit notice (a sync applying the orchestrator's
                        // changes, a `tod-cli` run straight on the file)
                        // still has to reach the views.
                        if let Err(err) = reload_outside_lock(&projection, &mut spare, true, || {}) {
                            tracing::error!("fleet projection external-change check failed: {err:#}");
                        }
                    }
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::writer::FleetWriter;
    use std::fs;
    use std::time::Duration;

    fn temp_projection() -> (std::path::PathBuf, FleetWriter, FleetProjection) {
        let dir = tod_test_util::scratch_dir(format!("tod-fleet-proj-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tod.db");
        let writer = FleetWriter::open_with_debounce(
            &path,
            Duration::from_millis(50),
            crate::fleet::command_log::CommandLog::shared(),
        )
        .unwrap();
        let projection = FleetProjection::open(&path).unwrap();
        (dir, writer, projection)
    }

    #[test]
    fn a_reload_does_not_hold_the_projection_lock_while_loading() {
        let (dir, _writer, projection) = temp_projection();
        let projection = Mutex::new(projection);
        let other = rusqlite::Connection::open(dir.join("tod.db")).unwrap();
        other.execute_batch("CREATE TABLE IF NOT EXISTS external_probe (x INTEGER)").unwrap();
        let mut lock_was_free = false;
        let reloaded = reload_outside_lock(&projection, &mut None, true, || {
            lock_was_free = projection.try_lock().is_ok();
        })
        .unwrap();
        assert!(reloaded, "the external commit went unnoticed");
        assert!(lock_was_free, "the projection lock was held during the reload's SQLite work");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_reload_on_the_spare_connection_sees_every_commit_and_new_table() {
        let (dir, _writer, projection) = temp_projection();
        let projection = Mutex::new(projection);
        let other = rusqlite::Connection::open(dir.join("tod.db")).unwrap();
        let mut spare = None;
        for round in 0..4 {
            other
                .execute_batch(&format!("CREATE TABLE probe_{round} (x INTEGER); INSERT INTO probe_{round} VALUES (1);"))
                .unwrap();
            assert!(reload_outside_lock(&projection, &mut spare, true, || {}).unwrap(), "round {round}");
            assert!(spare.is_some(), "the replaced connection is kept");
            let seen: i64 = projection
                .lock()
                .unwrap()
                .connection()
                .query_row(&format!("SELECT count(*) FROM probe_{round}"), [], |row| row.get(0))
                .unwrap();
            assert_eq!(seen, 1);
            assert!(!reload_outside_lock(&projection, &mut spare, true, || {}).unwrap(), "nothing new");
        }
    }

    #[test]
    fn an_external_commit_reloads_and_announces_once() {
        let (dir, _writer, mut projection) = temp_projection();
        let mut rx = projection.subscribe();
        assert!(!projection.reload_on_external_commit().unwrap());
        let other = rusqlite::Connection::open(dir.join("tod.db")).unwrap();
        other.execute_batch("CREATE TABLE IF NOT EXISTS external_probe (x INTEGER)").unwrap();
        assert!(projection.reload_on_external_commit().unwrap());
        assert!(rx.try_recv().is_ok());
        assert!(!projection.reload_on_external_commit().unwrap());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_external_commit_to_an_uncounted_table_is_noticed_by_reload_if_stale() {
        let (dir, _writer, mut projection) = temp_projection();
        let mut rx = projection.subscribe();
        let other = rusqlite::Connection::open(dir.join("tod.db")).unwrap();
        other.execute_batch("CREATE TABLE IF NOT EXISTS external_probe (x INTEGER)").unwrap();
        assert!(projection.reload_if_stale().unwrap(), "the external commit went unnoticed");
        assert!(rx.try_recv().is_ok(), "nothing was announced");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn loads_metadata_at_open() {
        let (dir, writer, mut projection) = temp_projection();
        {
            let conn = schema::open_writer_connection(writer.db_path()).unwrap();
            let node_id = uuid::Uuid::new_v4();
            let blob = node_id.as_bytes().to_vec();
            let now = chrono::Utc::now().timestamp_millis();
            conn.execute(
                "INSERT INTO nodes (id, slug, title, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                rusqlite::params![blob, "one", "One", now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, 'agent', ?2)",
                rusqlite::params![blob, now],
            )
            .unwrap();
        }
        projection.reload().unwrap();
        assert_eq!(projection.metadata().task_count, 1);
        writer.shutdown().unwrap();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn external_edit_triggers_reload() {
        let (dir, writer, mut projection) = temp_projection();
        let db_path = writer.db_path().to_path_buf();
        let version_before = projection.data_version();
        writer.shutdown().unwrap();
        {
            let conn = schema::open_writer_connection(&db_path).unwrap();
            let node_id = uuid::Uuid::new_v4();
            let blob = node_id.as_bytes().to_vec();
            let now = chrono::Utc::now().timestamp_millis();
            conn.execute(
                "INSERT INTO nodes (id, slug, title, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                rusqlite::params![blob, "external", "External", now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, 'agent', ?2)",
                rusqlite::params![blob, now],
            )
            .unwrap();
        }
        assert_eq!(projection.metadata().task_count, 0);
        let reloaded = projection.reload_if_stale().unwrap();
        assert!(reloaded);
        assert!(projection.data_version() >= version_before);
        assert_eq!(projection.metadata().task_count, 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn subscribe_receives_reload_notification() {
        let (dir, _writer, mut projection) = temp_projection();
        let mut rx = projection.subscribe();
        projection.reload().unwrap();
        rx.try_recv().unwrap();
        let _ = fs::remove_dir_all(dir);
    }
}
