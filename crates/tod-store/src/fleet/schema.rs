use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};
use rusqlite::backup::Backup;
use std::path::Path;
use std::time::Duration;

/// Current fleet schema epoch stored in `PRAGMA user_version`.
pub const CURRENT_USER_VERSION: i32 = 166;

const BUSY_TIMEOUT_MS: i64 = 5000;

/// Open a read-write connection with writer pragmas (WAL journal).
pub fn open_writer_connection(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create fleet database parent dir {}",
                parent.display()
            )
        })?;
    }
    #[cfg(debug_assertions)]
    test_template::start_from_copy(path)?;
    open_and_migrate(path)
}

fn open_and_migrate(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)
        .with_context(|| format!("failed to open fleet database at {}", path.display()))?;
    apply_connection_pragmas(&conn, false)?;
    conn.execute_batch("PRAGMA journal_mode=WAL;")?;
    apply_migrations(&conn)?;
    Ok(conn)
}

/// A new database under nextest is a copy of one this program already
/// migrated. Nearly every test makes a store, and replaying every migration
/// for each took seconds of CPU a test. Compiled only into builds with debug
/// assertions, and only for a test program nextest started; a database that
/// exists is never touched.
#[cfg(debug_assertions)]
mod test_template {
    use anyhow::{Context, Result};
    use std::path::{Path, PathBuf};

    pub(super) fn start_from_copy(path: &Path) -> Result<()> {
        // Set by nextest for each test, and inherited by what a test starts.
        if std::env::var_os("NEXTEST_RUN_ID").is_none() || path.exists() {
            return Ok(());
        }
        let exe = std::env::current_exe().context("find this program")?;
        // Anything else a test starts (a daemon, `tod-cli`) opens a database
        // the way it does for a user.
        if !is_test_program(&exe) {
            return Ok(());
        }
        let template = template(&exe)?;
        let dir = path.parent().context("a database path has a parent directory")?;
        let copy = tempfile::NamedTempFile::new_in(dir)
            .with_context(|| format!("make a test database in {}", dir.display()))?;
        std::fs::copy(&template, copy.path())
            .with_context(|| format!("copy the test database template {}", template.display()))?;
        match copy.persist_noclobber(path) {
            Ok(_) => Ok(()),
            // Another opener made it first: it is theirs.
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error.error).with_context(|| format!("make the test database {}", path.display())),
        }
    }

    /// Cargo ends a test program's name with a hash (`tod_store-f96447929e0233e4`)
    /// and gives a program people run a plain one. The rest of the name is a
    /// crate's, so it has no `-`, unlike an installed daemon's
    /// (`tod-agentd-ddd2d4f9e99b5177`). Which folder Cargo builds them into has
    /// changed between versions.
    fn is_test_program(exe: &Path) -> bool {
        exe.file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| name.rsplit_once('-'))
            .is_some_and(|(name, hash)| !name.contains('-') && hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// Without the copy every test still passes, only several times slower, so
    /// nothing else says when it has stopped working (it did on Rust 1.101).
    #[test]
    fn a_test_program_starts_from_a_copy() {
        for (exe, test) in [
            ("target/debug/deps/tod_store-f96447929e0233e4", true),
            ("target/debug/build/tod-store/f96447929e0233e4/out/tod_store-f96447929e0233e4.exe", true),
            ("target/debug/tod-cli", false),
            ("target/debug/build/tod-cli/0cedb5ab640c6fc7/out/tod_cli", false),
            (".config/tod/daemon/tod-agentd-ddd2d4f9e99b5177", false),
        ] {
            assert_eq!(is_test_program(Path::new(exe)), test, "{exe}");
        }
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tod.db");
        start_from_copy(&db).unwrap();
        assert_eq!(db.exists(), std::env::var_os("NEXTEST_RUN_ID").is_some(), "a new database is a copy under nextest");
    }

    /// This program's migrated database, made by the first process that asks.
    /// Named by the program's modification time as well, since a rebuilt
    /// program may migrate differently.
    fn template(exe: &Path) -> Result<PathBuf> {
        let built = std::fs::metadata(exe)?.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_nanos();
        let program = exe.file_name().context("this program has a name")?.to_string_lossy().into_owned();
        let dir = exe.parent().context("this program is in a directory")?.join("test-db-templates");
        let template = dir.join(format!("{program}.{built}.db"));
        if template.exists() {
            return Ok(template);
        }
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let lock = std::fs::File::create(dir.join(format!("{program}.lock")))?;
        fs2::FileExt::lock_exclusive(&lock).context("wait for the test database template")?;
        if template.exists() {
            return Ok(template);
        }
        let making = tempfile::TempDir::new_in(&dir)?;
        let made = making.path().join("tod.db");
        let conn = super::open_and_migrate(&made).context("migrate the test database template")?;
        // It keeps this machine's git identity: every test would seed the same.
        // Out of the write-ahead log, so the one file is the whole database.
        conn.execute_batch("PRAGMA journal_mode=DELETE;")?;
        conn.close().map_err(|(_, error)| error).context("close the test database template")?;
        // The templates of this program's earlier builds.
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&format!("{program}.")) && name.ends_with(".db") {
                std::fs::remove_file(entry.path())?;
            }
        }
        std::fs::rename(&made, &template)?;
        Ok(template)
    }
}

/// Open a read-only connection with query-only pragma.
pub fn open_read_connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| {
        format!(
            "failed to open fleet database read-only at {}",
            path.display()
        )
    })?;
    apply_connection_pragmas(&conn, true)?;
    Ok(conn)
}

fn apply_connection_pragmas(conn: &Connection, read_only: bool) -> Result<()> {
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS as u64))?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    if read_only {
        conn.execute_batch("PRAGMA query_only=ON;")?;
    }
    Ok(())
}

/// Remove the retired interview process while retaining obligation history.
fn remove_legacy_interviews(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    // Keep archived task data restorable, while removing transcript rows from
    // both direct capability archives and those inside deleted subtrees.
    fn scrub(payload: &str) -> Result<Option<String>> {
        let mut value: serde_json::Value = serde_json::from_str(payload)
            .context("reading capability archive while removing interviews")?;
        let Some(rows) = value.get_mut("rows").and_then(|rows| rows.as_array_mut()) else {
            return Ok(None);
        };
        let before = rows.len();
        rows.retain(|row| row.get("table").and_then(|v| v.as_str()) != Some("interview_transcripts"));
        if rows.len() == before { Ok(None) } else { Ok(Some(serde_json::to_string(&value)?)) }
    }
    for table in ["capability_archives", "node_subtree_archives"] {
        let archives: Vec<(Vec<u8>, String)> = {
            let mut stmt = tx.prepare(&format!("SELECT id, payload FROM {table}"))?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            rows
        };
        for (id, payload) in archives {
            let updated = if table == "capability_archives" {
                scrub(&payload)?
            } else {
                let mut value: serde_json::Value = serde_json::from_str(&payload)
                    .context("reading subtree archive while removing interviews")?;
                let mut changed = false;
                if let Some(nodes) = value.get_mut("nodes").and_then(|v| v.as_array_mut()) {
                    for node in nodes {
                        if let Some(archives) = node.get_mut("capability_archives").and_then(|v| v.as_array_mut()) {
                            for archive in archives {
                                if let Some(payload) = archive.get("payload").and_then(|v| v.as_str()) {
                                    if let Some(clean) = scrub(payload)? {
                                        archive["payload"] = serde_json::Value::String(clean);
                                        changed = true;
                                    }
                                }
                            }
                        }
                    }
                }
                if changed { Some(serde_json::to_string(&value)?) } else { None }
            };
            if let Some(updated) = updated {
                tx.execute(&format!("UPDATE {table} SET payload = ?1 WHERE id = ?2"), rusqlite::params![updated, id])?;
            }
        }
    }
    let has_session_ids = tx.prepare("SELECT 1 FROM pragma_table_info('interview_agent_sessions') WHERE name='agent_session_id'")?.exists([])?;
    if has_session_ids {
        tx.execute_batch("DELETE FROM agent_sessions WHERE agent_session_id IN
            (SELECT agent_session_id FROM interview_agent_sessions WHERE agent_session_id IS NOT NULL)
            AND NOT EXISTS (SELECT 1 FROM agent_runs WHERE agent_runs.agent_session_id = agent_sessions.agent_session_id)
            AND NOT EXISTS (SELECT 1 FROM conversations WHERE conversations.agent_session_id = agent_sessions.agent_session_id)")?;
    }
    tx.execute_batch("        DELETE FROM journey_changes WHERE tbl IN ('interview_transcripts', 'interview_sessions');
        DELETE FROM interview_changes WHERE entity IN ('question', 'memory');
        DROP TABLE IF EXISTS interview_questions;
        DROP TABLE IF EXISTS interview_memory;
        DROP TABLE IF EXISTS interview_agent_sessions;
        DROP TABLE IF EXISTS interview_transcripts;
        DROP TABLE IF EXISTS interview_sessions;
    ")?;
    tx.commit()?;
    Ok(())
}

/// Margin kept free on top of a database-sized copy.
const COPY_MARGIN_BYTES: u64 = 64 * 1024 * 1024;

/// Bytes a copy of the database at `db` needs (a backup, or VACUUM's
/// temporary copy): the file, its write-ahead log, and a margin.
pub(crate) fn database_copy_space_needed(db: &Path) -> u64 {
    let len = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let wal = db.with_file_name(format!("{}-wal", db.file_name().and_then(|n| n.to_str()).unwrap_or("tod.db")));
    len(db) + len(&wal) + COPY_MARGIN_BYTES
}

/// Fails, naming the path, the free bytes and the needed bytes, when `dir`'s
/// volume has less than `needed` free. `available` reads the free bytes
/// (`fs2::available_space`; tests inject a short disk). A reading that fails is
/// an error too, never a pass.
pub(crate) fn require_free_space(
    dir: &Path,
    needed: u64,
    what: &str,
    available: &dyn Fn(&Path) -> std::io::Result<u64>,
) -> std::result::Result<(), String> {
    match available(dir) {
        Ok(free) if free < needed => Err(format!(
            "only {} MB free on {} ({free} bytes free, {needed} bytes needed), {} MB needed to {what}",
            free / (1024 * 1024),
            dir.display(),
            needed.div_ceil(1024 * 1024)
        )),
        Ok(_) => Ok(()),
        Err(err) => Err(format!("could not read the free space of {}: {err}", dir.display())),
    }
}

/// VACUUM was not run because the disk has no room for its copy (or could not
/// be measured). Distinct from a VACUUM that ran and failed, so a caller can
/// carry on without vacuuming while still reporting it.
#[derive(Debug)]
pub struct VacuumRefused {
    pub db: std::path::PathBuf,
    pub reason: String,
}

impl std::fmt::Display for VacuumRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not vacuuming {}: {}", self.db.display(), self.reason)
    }
}

impl std::error::Error for VacuumRefused {}

/// Checks there is room for VACUUM's temporary copy of `db`: on the volume
/// holding it and on the one SQLite puts temporary files on.
pub(crate) fn require_vacuum_space(
    db: &Path,
    available: &dyn Fn(&Path) -> std::io::Result<u64>,
) -> Result<()> {
    let needed = database_copy_space_needed(db);
    let dir = db.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let tmp = std::env::var_os("SQLITE_TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    for d in [dir, tmp.as_path()] {
        require_free_space(d, needed, "vacuum the database", available)
            .map_err(|reason| VacuumRefused { db: db.to_path_buf(), reason })?;
    }
    Ok(())
}

/// Runs `VACUUM` on `conn` (the database at `db`) after checking the disk.
pub(crate) fn vacuum_checked(conn: &Connection, db: &Path) -> Result<()> {
    vacuum_checked_with(conn, db, &|p| fs2::available_space(p))
}

pub(crate) fn vacuum_checked_with(
    conn: &Connection,
    db: &Path,
    available: &dyn Fn(&Path) -> std::io::Result<u64>,
) -> Result<()> {
    require_vacuum_space(db, available)?;
    conn.execute_batch("VACUUM;").with_context(|| format!("failed to vacuum {}", db.display()))
}

/// Free space in the database file (pages on the freelist) that is worth
/// giving back: deleting rows never shrinks a SQLite file.
pub const RECLAIM_THRESHOLD_BYTES: u64 = 64 * 1024 * 1024;

/// Runs `VACUUM` on the database at `db` when its freelist holds at least
/// `min_free_bytes`, and returns how many bytes the file shrank by (`None`
/// when there was too little to bother). It rewrites the whole file, so it
/// is only for an owner that has the database to itself (the store's open,
/// under its lock, before any other connection exists) and only when the
/// threshold is met, never on every start. A failure is an error.
pub fn reclaim_free_space(db: &Path, min_free_bytes: u64) -> Result<Option<u64>> {
    reclaim_free_space_with(db, min_free_bytes, &|p| fs2::available_space(p))
}

/// [`reclaim_free_space`] with the free-space reading given.
pub(crate) fn reclaim_free_space_with(
    db: &Path,
    min_free_bytes: u64,
    available: &dyn Fn(&Path) -> std::io::Result<u64>,
) -> Result<Option<u64>> {
    let conn = Connection::open(db).with_context(|| format!("failed to open {}", db.display()))?;
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS as u64))?;
    let page_size: u64 = conn.pragma_query_value(None, "page_size", |r| r.get(0))?;
    let free: u64 = conn.pragma_query_value(None, "freelist_count", |r| r.get(0))?;
    if free * page_size < min_free_bytes {
        return Ok(None);
    }
    let size = |conn: &Connection| -> Result<u64> {
        let pages: u64 = conn.pragma_query_value(None, "page_count", |r| r.get(0))?;
        Ok(pages * page_size)
    };
    let before = size(&conn)?;
    let started = std::time::Instant::now();
    vacuum_checked_with(&conn, db, available)?;
    let after = size(&conn)?;
    let reclaimed = before.saturating_sub(after);
    tracing::info!(
        reclaimed_mb = reclaimed / (1024 * 1024),
        before_mb = before / (1024 * 1024),
        after_mb = after / (1024 * 1024),
        took_ms = started.elapsed().as_millis() as u64,
        "reclaimed free space in the database"
    );
    Ok(Some(reclaimed))
}

/// Read `user_version` without applying migrations.
pub fn peek_user_version(path: &Path) -> Result<i32> {
    let conn = Connection::open(path)
        .with_context(|| format!("failed to open fleet database at {}", path.display()))?;
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .context("failed to read fleet user_version")
}

/// Whether `path` can be read, as it is, by this build, without migrating it
/// (a read-only window): its `user_version` is this build's, and every table
/// this build's schema makes is there (the machine-local ones are created
/// outside the versioned steps, on the first writer open of a build that has
/// them). Reads only; the error says how to bring the data root up to date.
pub fn check_readable_as_is(path: &Path) -> std::result::Result<(), String> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|error| format!("Could not open {} for reading. {error}", path.display()))?;
    let version: i32 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| format!("Could not read the schema version of {}. {error}", path.display()))?;
    let upgrade = "Open it once without --read-only (or restart tod-agentd) to upgrade it.";
    if version != CURRENT_USER_VERSION {
        return Err(format!("This data root is at schema {version}; this build reads {CURRENT_USER_VERSION}. {upgrade}"));
    }
    let tables = |conn: &Connection| -> rusqlite::Result<std::collections::BTreeSet<String>> {
        conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect()
    };
    let have = tables(&conn).map_err(|error| format!("Could not list the tables of {}. {error}", path.display()))?;
    let current = Connection::open_in_memory()
        .map_err(|error| error.to_string())
        .and_then(|memory| {
            apply_migrations(&memory).map_err(|error| format!("Could not build this build's schema to compare. {error:#}"))?;
            tables(&memory).map_err(|error| error.to_string())
        })?;
    let missing: Vec<&String> = current.difference(&have).collect();
    if !missing.is_empty() {
        let names = missing.iter().map(|name| name.as_str()).collect::<Vec<_>>().join(", ");
        return Err(format!(
            "This data root is at schema {version} but lacks tables this build reads ({names}). {upgrade}"
        ));
    }
    Ok(())
}

/// Copy a fleet database using the SQLite Online Backup API, a few pages
/// at a time with a pause between (so a live database's writers are not
/// held off for the whole copy): about 40 s for an 8 MB database.
///
/// The pause protects a live database's writers, so this crate's own tests,
/// which copy idle ones, do without it (it made each take several seconds).
pub fn backup_database(from: &Path, to: &Path) -> Result<()> {
    let pause = if cfg!(test) { Duration::ZERO } else { Duration::from_millis(100) };
    copy_with_backup(from, to, 5, pause)
}

/// Copy a fleet database in one step of the SQLite Online Backup API
/// (pausing only while the source is busy): the source is read-locked for
/// the copy itself, well under a second for megabytes. For copies someone
/// waits on: a snapshot to seed another replica from, and its restore
/// (`crate::sync`).
pub fn copy_database(from: &Path, to: &Path) -> Result<()> {
    copy_with_backup(from, to, std::os::raw::c_int::MAX, Duration::from_millis(10))
}

fn copy_with_backup(from: &Path, to: &Path, pages_per_step: std::os::raw::c_int, pause: Duration) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create backup parent dir {}", parent.display()))?;
    }
    let src = Connection::open(from)
        .with_context(|| format!("failed to open source database {}", from.display()))?;
    apply_connection_pragmas(&src, false)?;
    let mut dst = Connection::open(to)
        .with_context(|| format!("failed to open backup destination {}", to.display()))?;
    apply_connection_pragmas(&dst, false)?;
    let backup = Backup::new(&src, &mut dst).context("failed to start SQLite online backup")?;
    backup
        .run_to_completion(pages_per_step, pause, None)
        .context("SQLite online backup failed")?;
    Ok(())
}

/// Restore `tod.db` from a backup file created by [`backup_database`].
pub fn restore_database(backup: &Path, db: &Path) -> Result<()> {
    backup_database(backup, db)
}

/// Apply versioned migrations keyed by `PRAGMA user_version`.
pub fn apply_migrations(conn: &Connection) -> Result<()> {
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > CURRENT_USER_VERSION {
        anyhow::bail!(
            "fleet database user_version {version} is newer than supported {CURRENT_USER_VERSION}"
        );
    }
    let version = rewind_pre_merge_conversation_store(conn, version)?;
    if (1..34).contains(&version) {
        // v34's staleness triggers write to `node_extra_content`, which older
        // migrations rebuild. A real store below v34 has none; this clears them
        // off a store whose `user_version` was wound back to replay those
        // migrations (as tests do). `migrate_v33_to_v34` recreates them.
        conn.execute_batch(SUMMARY_STALE_TRIGGER_DROPS)?;
    }
    if version < 1 {
        bootstrap_v1(conn)?;
        conn.pragma_update(None, "user_version", 1)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 2 {
        migrate_v1_to_v2(conn)?;
        conn.pragma_update(None, "user_version", 2)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 3 {
        migrate_v2_to_v3(conn)?;
        conn.pragma_update(None, "user_version", 3)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 4 {
        migrate_v3_to_v4(conn)?;
        conn.pragma_update(None, "user_version", 4)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 5 {
        migrate_v4_to_v5(conn)?;
        conn.pragma_update(None, "user_version", 5)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 6 {
        migrate_v5_to_v6(conn)?;
        conn.pragma_update(None, "user_version", 6)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 7 {
        migrate_v6_to_v7(conn)?;
        conn.pragma_update(None, "user_version", 7)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 8 {
        migrate_v7_to_v8(conn)?;
        conn.pragma_update(None, "user_version", 8)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 9 {
        migrate_v8_to_v9(conn)?;
        conn.pragma_update(None, "user_version", 9)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 10 {
        migrate_v9_to_v10(conn)?;
        conn.pragma_update(None, "user_version", 10)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 11 {
        migrate_v10_to_v11(conn)?;
        conn.pragma_update(None, "user_version", 11)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 12 {
        migrate_v11_to_v12(conn)?;
        conn.pragma_update(None, "user_version", 12)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 13 {
        migrate_v12_to_v13(conn)?;
        conn.pragma_update(None, "user_version", 13)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 14 {
        migrate_v13_to_v14(conn)?;
        conn.pragma_update(None, "user_version", 14)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 15 {
        migrate_v14_to_v15(conn)?;
        conn.pragma_update(None, "user_version", 15)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 16 {
        migrate_v15_to_v16(conn)?;
        conn.pragma_update(None, "user_version", 16)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 17 {
        migrate_v16_to_v17(conn)?;
        conn.pragma_update(None, "user_version", 17)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 18 {
        migrate_v17_to_v18(conn)?;
        conn.pragma_update(None, "user_version", 18)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 19 {
        migrate_v18_to_v19(conn)?;
        conn.pragma_update(None, "user_version", 19)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 20 {
        migrate_v19_to_v20(conn)?;
        conn.pragma_update(None, "user_version", 20)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 21 {
        migrate_v20_to_v21(conn)?;
        conn.pragma_update(None, "user_version", 21)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 22 {
        migrate_v21_to_v22(conn)?;
        conn.pragma_update(None, "user_version", 22)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 23 {
        migrate_v22_to_v23(conn)?;
        conn.pragma_update(None, "user_version", 23)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 24 {
        migrate_v23_to_v24(conn)?;
        conn.pragma_update(None, "user_version", 24)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 25 {
        migrate_v24_to_v25(conn)?;
        conn.pragma_update(None, "user_version", 25)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 26 {
        migrate_v25_to_v26(conn)?;
        conn.pragma_update(None, "user_version", 26)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 27 {
        migrate_v26_to_v27(conn)?;
        conn.pragma_update(None, "user_version", 27)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 28 {
        migrate_v27_to_v28(conn)?;
        conn.pragma_update(None, "user_version", 28)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 29 {
        migrate_v28_to_v29(conn)?;
        conn.pragma_update(None, "user_version", 29)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 30 {
        migrate_v29_to_v30(conn)?;
        conn.pragma_update(None, "user_version", 30)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 31 {
        migrate_v30_to_v31(conn)?;
        conn.pragma_update(None, "user_version", 31)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 32 {
        migrate_v31_to_v32(conn)?;
        conn.pragma_update(None, "user_version", 32)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 33 {
        migrate_v32_to_v33(conn)?;
        conn.pragma_update(None, "user_version", 33)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 34 {
        migrate_v33_to_v34(conn)?;
        conn.pragma_update(None, "user_version", 34)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 35 {
        migrate_v34_to_v35(conn)?;
        conn.pragma_update(None, "user_version", 35)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 36 {
        migrate_v35_to_v36(conn)?;
        conn.pragma_update(None, "user_version", 36)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 37 {
        migrate_v36_to_v37(conn)?;
        conn.pragma_update(None, "user_version", 37)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 38 {
        migrate_v37_to_v38(conn)?;
        conn.pragma_update(None, "user_version", 38)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 39 {
        migrate_v38_to_v39(conn)?;
        conn.pragma_update(None, "user_version", 39)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 40 {
        migrate_v39_to_v40(conn)?;
        conn.pragma_update(None, "user_version", 40)?;
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < 41 {
        migrate_v40_to_v41(conn)?;
        conn.pragma_update(None, "user_version", 41)?;
    }
    if version < 42 {
        migrate_v41_to_v42(conn)?;
        conn.pragma_update(None, "user_version", 42)?;
    }
    if version < 43 {
        migrate_v42_to_v43(conn)?;
        conn.pragma_update(None, "user_version", 43)?;
    }
    if version < 44 {
        migrate_v43_to_v44(conn)?;
        conn.pragma_update(None, "user_version", 44)?;
    }
    if version < 45 {
        migrate_v44_to_v45(conn)?;
        conn.pragma_update(None, "user_version", 45)?;
    }
    if version < 46 {
        migrate_v45_to_v46(conn)?;
        conn.pragma_update(None, "user_version", 46)?;
    }
    if version < 47 {
        migrate_v46_to_v47(conn)?;
        conn.pragma_update(None, "user_version", 47)?;
    }
    if version < 48 {
        migrate_v47_to_v48(conn)?;
        conn.pragma_update(None, "user_version", 48)?;
    }
    if version < 49 {
        migrate_v48_to_v49(conn)?;
        conn.pragma_update(None, "user_version", 49)?;
    }
    if version < 50 {
        migrate_v49_to_v50(conn)?;
        conn.pragma_update(None, "user_version", 50)?;
    }
    if version < 51 {
        migrate_v50_to_v51(conn)?;
        conn.pragma_update(None, "user_version", 51)?;
    }
    if version < 52 {
        migrate_v51_to_v52(conn)?;
        conn.pragma_update(None, "user_version", 52)?;
    }
    if version < 53 {
        conn.execute_batch(crate::incoming::CREATE_VERDICTS_TABLE)?;
        conn.pragma_update(None, "user_version", 53)?;
    }
    if version < 54 {
        conn.execute_batch(crate::outline::references::CREATE_NODE_REFERENCES)?;
        crate::outline::references::backfill_reference_edges(conn)?;
        conn.pragma_update(None, "user_version", 54)?;
    }
    if version < 55 {
        conn.execute_batch(crate::learn::CREATE_LEARN_TABLES)?;
        conn.pragma_update(None, "user_version", 55)?;
    }
    if version < 56 {
        migrate_v55_to_v56(conn)?;
        conn.pragma_update(None, "user_version", 56)?;
    }
    if version < 57 {
        migrate_v56_to_v57(conn)?;
        conn.pragma_update(None, "user_version", 57)?;
    }
    if version < 58 {
        migrate_v57_to_v58(conn)?;
        conn.pragma_update(None, "user_version", 58)?;
    }
    if version < 59 {
        migrate_v58_to_v59(conn)?;
        conn.pragma_update(None, "user_version", 59)?;
    }
    if version < 60 {
        migrate_v59_to_v60(conn)?;
        conn.pragma_update(None, "user_version", 60)?;
    }
    if version < 61 {
        conn.execute_batch(crate::journey_changes::CREATE_JOURNEY_CHANGES)?;
        conn.execute_batch(&crate::journey_changes::create_triggers_sql())?;
        conn.pragma_update(None, "user_version", 61)?;
    }
    if version < 62 {
        conn.execute_batch(crate::journey_submissions::CREATE_JOURNEY_SUBMISSIONS)?;
        conn.pragma_update(None, "user_version", 62)?;
    }
    if version < 63 {
        migrate_v62_to_v63(conn)?;
        conn.pragma_update(None, "user_version", 63)?;
    }
    if version < 64 {
        conn.execute_batch(crate::decisions::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::decisions_triggers_sql())?;
        conn.pragma_update(None, "user_version", 64)?;
    }
    if version < 65 {
        migrate_v64_to_v65(conn)?;
        conn.pragma_update(None, "user_version", 65)?;
    }
    if version < 66 {
        // The sync change log (`crate::sync`); its triggers are recreated
        // on every open below, from the live schema.
        crate::sync::install(conn)?;
        conn.pragma_update(None, "user_version", 66)?;
    }
    if version < 67 {
        // What autonomous nodes wait on (`crate::waits`); synced, so its
        // sync triggers come from `crate::sync::install` below.
        conn.execute_batch(crate::waits::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::waits_triggers_sql())?;
        conn.pragma_update(None, "user_version", 67)?;
    }
    if version < 68 {
        // Which nodes run in the cloud and when their context changed
        // (`crate::cloud_nodes`); synced.
        conn.execute_batch(crate::cloud_nodes::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::cloud_nodes_triggers_sql())?;
        conn.pragma_update(None, "user_version", 68)?;
    }
    if version < 69 {
        // Webhook events routed to a node (`crate::node_events`); synced.
        conn.execute_batch(crate::node_events::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::node_events_triggers_sql())?;
        conn.pragma_update(None, "user_version", 69)?;
    }
    if version < 70 {
        // When the orchestrator found a cloud node's sandbox gone
        // (`crate::cloud_nodes::mark_lost`); synced with the rest of the row.
        crate::cloud_nodes::add_lost_at(conn)?;
        crate::waits::add_detail(conn)?;
        conn.pragma_update(None, "user_version", 70)?;
    }
    if version < 71 {
        // The task panel's request reasons.
        ensure_decisions_reason(conn)?;
        conn.pragma_update(None, "user_version", 71)?;
    }
    if version < 72 {
        // The task panel's "Shouldn't have asked" (`crate::request_feedback`).
        conn.execute_batch(crate::request_feedback::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::request_feedback_triggers_sql())?;
        conn.pragma_update(None, "user_version", 72)?;
    }
    if version < 73 {
        // Images the user attached to a message.
        ensure_turn_attachments(conn)?;
        conn.pragma_update(None, "user_version", 73)?;
    }
    if version < 74 {
        // Phase certifications (`crate::phase`, `doc/lifecycle/phase-agents.md`);
        // synced. Certificates replace the buildable criterion and the
        // trigger that reset it on every obligation change.
        crate::phase::ensure_table(conn)?;
        conn.execute_batch(&crate::journey_changes::phase_events_triggers_sql())?;
        conn.execute_batch("DROP TRIGGER IF EXISTS trg_buildable_reset;")?;
        conn.pragma_update(None, "user_version", 74)?;
    }
    if version < 75 {
        // Files settings become a recipe for each node's own worktree or
        // sandbox (`crate::fleet::repos::files_location`).
        migrate_v74_to_v75(conn)?;
        conn.pragma_update(None, "user_version", 75)?;
    }
    if version < 76 {
        // A node's pull requests are its Ticket capability's `linked_prs`
        // alone; `node_pr` is folded into them and dropped.
        migrate_v75_to_v76(conn)?;
        conn.pragma_update(None, "user_version", 76)?;
    }
    if version < 77 {
        // The lifecycle phase whose agent does each plan step
        // (`doc/lifecycle/plan-step-phases.md`).
        ensure_plan_step_phase(conn)?;
        conn.pragma_update(None, "user_version", 77)?;
    }
    if version < 78 {
        // A node has one ticket, `node_fields.ticket`, and generators find
        // their nodes by it; `managed_node_links` is folded in and dropped.
        migrate_v77_to_v78(conn)?;
        conn.pragma_update(None, "user_version", 78)?;
    }
    if version < 79 {
        // The lifecycle state whose agent acts on each obligation, apart
        // from the state it was introduced in (`phase`).
        ensure_obligation_acts_in(conn)?;
        conn.pragma_update(None, "user_version", 79)?;
    }
    if version < 80 {
        // The Environment capability's variables and credentials.
        migrate_v79_to_v80(conn)?;
        conn.pragma_update(None, "user_version", 80)?;
    }
    if version < 81 {
        // The Lifecycle config capability's per-phase skills.
        migrate_v80_to_v81(conn)?;
        conn.pragma_update(None, "user_version", 81)?;
    }
    if version < 82 {
        // Files settings become locations configured once for the app
        // (`crate::fleet::repos::files_place`); a node picks one.
        migrate_v81_to_v82(conn)?;
        conn.pragma_update(None, "user_version", 82)?;
    }
    if version < 83 {
        // The Groups capability's table, and the capability CHECKs widened.
        migrate_v82_to_v83(conn)?;
        conn.pragma_update(None, "user_version", 83)?;
    }
    if version < 84 {
        // When a location's sandbox proxy last took the user's credentials.
        migrate_v83_to_v84(conn)?;
        conn.pragma_update(None, "user_version", 84)?;
    }
    if version < 85 {
        // The `pr_review` lifecycle state.
        migrate_v84_to_v85(conn)?;
        conn.pragma_update(None, "user_version", 85)?;
    }
    if version < 86 {
        // The `pr_draft` lifecycle state.
        migrate_v85_to_v86(conn)?;
        conn.pragma_update(None, "user_version", 86)?;
    }
    if version < 87 {
        // Why a cloud supervisor's last wake stopped (`crate::cloud_activity`,
        // the `stopped` column); the sync triggers are remade below.
        crate::cloud_activity::add_stopped(conn)?;
        conn.pragma_update(None, "user_version", 87)?;
    }
    if version < 88 {
        // The lifecycle stay a wait was recorded in (`crate::waits::Wait::stay`);
        // the sync triggers are remade below.
        crate::waits::add_stay(conn)?;
        conn.pragma_update(None, "user_version", 88)?;
    }
    if version < 89 {
        // Whose a cloud node is: workspace, owner client, repository
        // (`crate::cloud_nodes::add_ownership`); the sync triggers are remade below.
        crate::cloud_nodes::add_ownership(conn)?;
        conn.pragma_update(None, "user_version", 89)?;
    }
    if version < 90 {
        // Explicit user requests to a node as consumable rows
        // (`crate::node_requests`, robustness plan 3.4); synced.
        conn.execute_batch(crate::node_requests::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::node_requests_triggers_sql())?;
        conn.pragma_update(None, "user_version", 90)?;
    }
    if version < 91 {
        // One synced run state per node (`crate::run_state`, robustness plan 3.1).
        conn.execute_batch(crate::run_state::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::run_state_triggers_sql())?;
        conn.pragma_update(None, "user_version", 91)?;
    }
    if version < 92 {
        // Whether a node's sandbox is deleted on the final phase
        // (`crate::lifecycle_config::add_delete_sandbox`); the sync triggers are remade below.
        crate::lifecycle_config::add_delete_sandbox(conn)?;
        conn.pragma_update(None, "user_version", 92)?;
    }
    if version < 93 {
        // `pause`, `stop_now` and `fresh_budget` node requests: the kind
        // CHECK is rebuilt keeping rows (`crate::node_requests::ensure_kinds`);
        // the triggers are remade below.
        crate::node_requests::ensure_kinds(conn)?;
        conn.pragma_update(None, "user_version", 93)?;
    }
    if version < 94 {
        // An option that sends the node back when picked (`crate::decisions::OptionMove`).
        crate::decisions::add_option_moves(conn)?;
        conn.pragma_update(None, "user_version", 94)?;
    }
    if version < 95 {
        // The plan steps a decision holds up (`crate::decisions::Decision::blocks`).
        crate::decisions::add_blocks(conn)?;
        conn.pragma_update(None, "user_version", 95)?;
    }
    if version < 96 {
        // What an agent said was new when it asked an answered question again.
        crate::decisions::add_new_evidence(conn)?;
        conn.pragma_update(None, "user_version", 96)?;
    }
    if version < 97 {
        // The opening context moves to `conversation_openings`, written
        // once, so an update to a conversation row no longer copies it into
        // the sync log and feed.
        migrate_v96_to_v97(conn)?;
        conn.pragma_update(None, "user_version", 97)?;
    }
    if version < 98 {
        // Obligation edits an option carries (`crate::decisions::OptionEdit`).
        crate::decisions::add_option_edits(conn)?;
        conn.pragma_update(None, "user_version", 98)?;
    }
    if version < 99 {
        // A review round's coverage record, lens by lens, and a finding's
        // root cause (`crate::review::coverage`, find-it-first 6c-6e);
        // synced, journaled.
        conn.execute_batch(crate::review::coverage::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::review_coverage_triggers_sql())?;
        crate::review::add_root_cause_column(conn)?;
        conn.pragma_update(None, "user_version", 99)?;
    }
    if version < 100 {
        // Verifying rework: an obligation may be marked code-only (with the
        // reason), and a verdict records how it was checked and what ran.
        migrate_v99_to_v100(conn)?;
        conn.pragma_update(None, "user_version", 100)?;
    }
    if version < 101 {
        // What each agent turn spent (`crate::conversation_usage`).
        conn.execute_batch(crate::conversation_usage::CREATE_TABLE)?;
        conn.pragma_update(None, "user_version", 101)?;
    }
    if version < 102 {
        // Every head a node's pull request was seen at, and whether tod's
        // review cleared it (`crate::pr_pushes`): synced and journaled.
        conn.execute_batch(crate::pr_pushes::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::pr_pushes_triggers_sql())?;
        conn.pragma_update(None, "user_version", 102)?;
    }
    if version < 103 {
        // An agent's send-backs (`crate::send_back`): synced, journaled.
        conn.execute_batch(crate::send_back::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::send_backs_triggers_sql())?;
        conn.pragma_update(None, "user_version", 103)?;
    }
    if version < 104 {
        // The project guidance selected for each node, and the runs that
        // selected it (`crate::guidance`): synced, journaled.
        conn.execute_batch(crate::guidance::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::guidance_triggers_sql())?;
        conn.pragma_update(None, "user_version", 104)?;
    }
    if version < 105 {
        // Two reviewers per review round (find-it-first 6h): which reviewer
        // recorded each finding, and on a review conversation which reviewer
        // it is and its round (`crate::review::add_reviewer_columns`).
        // Synced (sync copies the columns both sides have); the findings
        // table is journaled already.
        crate::review::add_reviewer_columns(conn)?;
        conn.pragma_update(None, "user_version", 105)?;
    }
    if version < 106 {
        // Requests tod settles itself (step 1 of `doc/requests/design.md`):
        // who decided an answer, the triage session behind it and how
        // (`crate::decisions::add_answer_columns`), and the `mechanical`
        // verdict a fixer's commit is recorded with
        // (`crate::pr_pushes::ensure_mechanical`; the triggers are remade
        // below). Both tables are synced and journaled already.
        crate::decisions::add_answer_columns(conn)?;
        crate::pr_pushes::ensure_mechanical(conn)?;
        conn.pragma_update(None, "user_version", 106)?;
    }
    if version < 107 {
        // The structured fields of an access, broken or capability request
        // and the signature of its error (`crate::decisions::Brief`). Synced
        // (sync copies the columns both sides have); `decisions` is journaled
        // already.
        crate::decisions::add_brief(conn)?;
        conn.pragma_update(None, "user_version", 107)?;
    }
    if version < 108 {
        // Requests design step 3 (`doc/requests/design.md` section 10):
        // who stands behind each obligation (`node_obligations.authority`),
        // and a send-back's resolution and the dispute it passes up
        // (`crate::send_back::add_dispute_columns`). Synced (sync copies the
        // columns both sides have); both tables are journaled already.
        crate::outline::repos::obligations::add_authority(conn)?;
        crate::send_back::add_dispute_columns(conn)?;
        conn.pragma_update(None, "user_version", 108)?;
    }
    if version < 109 {
        // Suggestions: out-of-scope work filed on a node without blocking it
        // (`crate::suggestions`): synced, journaled.
        conn.execute_batch(crate::suggestions::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::suggestions_triggers_sql())?;
        conn.pragma_update(None, "user_version", 109)?;
    }
    if version < 110 {
        // Quick-fix attempts, one per try at a failing check before the Fix
        // protocol (`crate::quick_fixes`): synced, journaled.
        conn.execute_batch(crate::quick_fixes::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::quick_fixes_triggers_sql())?;
        conn.pragma_update(None, "user_version", 110)?;
    }
    if version < 111 {
        // Cross-node incidents (`crate::incidents`, `doc/lifecycle/incidents.md`):
        // machine-local, not synced; `incident_nodes` is journaled. Version 110
        // is the quick-fix step's, built beside this one.
        conn.execute_batch(crate::incidents::CREATE_TABLES)?;
        conn.execute_batch(&crate::journey_changes::incident_nodes_triggers_sql())?;
        conn.pragma_update(None, "user_version", 111)?;
    }
    if version < 112 {
        // Triage (`doc/lifecycle/triage.md`): a decision may be `triage`, and
        // records its triage session and the asking agent's own words; the
        // improvement lessons it and later steps write (`crate::lessons`):
        // synced, journaled.
        crate::decisions::ensure_triage(conn)?;
        conn.execute_batch(crate::lessons::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::lessons_triggers_sql())?;
        conn.pragma_update(None, "user_version", 112)?;
    }
    if version < 113 {
        // Lessons and the process review (`doc/lifecycle/self-improvement.md`):
        // the lessons' event key and run link, and the rows of the retired
        // `request_feedback` as lessons (the table stays).
        let tx = conn.unchecked_transaction()?;
        crate::lessons::ensure_columns(&tx)?;
        crate::lessons::ensure_attribution_schema(&tx)?;
        // The feedback converter writes with the current lesson reader.
        crate::patterns::ensure_schema(&tx)?;
        crate::lessons::migrate_request_feedback(&tx)?;
        tx.pragma_update(None, "user_version", 113)?;
        tx.commit()?;
    }
    if version < 114 {
        remove_legacy_interviews(conn)?;
        conn.pragma_update(None, "user_version", 114)?;
    }
    if version < 115 {
        // Requests that share a cause are read by one triage session
        // (`decisions.cause`; `doc/lifecycle/triage.md`).
        crate::decisions::ensure_cause(conn)?;
        conn.pragma_update(None, "user_version", 115)?;
    }
    // 116 is unused: the cloud half of incidents needed no schema change.
    if version < 117 {
        // Review findings are scored (`doc/requests/design.md` 5.1): importance,
        // impact and complexity replace severity, a finding may be `left`, and
        // may cite a rule and the quick fix that settled it
        // (`crate::review::migrate_to_scored`). Synced (sync copies the
        // columns both sides have) and journaled, as before.
        crate::review::migrate_to_scored(conn)?;
        crate::quick_fixes::migrate_review_source(conn)?;
        conn.pragma_update(None, "user_version", 117)?;
    }
    if version < 118 {
        conn.execute_batch(crate::workflow_catalog::DDL)?;
        conn.execute_batch(crate::workflow_run::DDL)?;
        conn.pragma_update(None, "user_version", 118)?;
    }
    if version < 119 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::workflow_actions::DDL)?;
        crate::workflow_catalog::add_action_bundle(&tx)?;
        tx.pragma_update(None, "user_version", 119)?;
        tx.commit()?;
    }
    if version < 120 {
        conn.execute_batch(crate::workflow_migration::DDL)?;
        conn.pragma_update(None, "user_version", 120)?;
    }
    if version < 123 {
        let tx = conn.unchecked_transaction()?;
        add_workflow_handoff_columns(&tx)?;
        tx.pragma_update(None, "user_version", 123)?;
        tx.commit()?;
    }
    if version < 124 {
        // Triage's recommendation on an escalated request
        // (`decisions.triage_recommended`), measured against the user's answer
        // (`lesson_stats`). The table is journaled and synced already.
        crate::decisions::ensure_triage_recommended(conn)?;
        conn.pragma_update(None, "user_version", 124)?;
    }
    if version < 125 {
        // A node blocked on another node (`crate::node_blocks`, gap 172):
        // synced, journaled.
        conn.execute_batch(crate::node_blocks::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::node_blocks_triggers_sql())?;
        conn.pragma_update(None, "user_version", 125)?;
    }
    if version < 126 {
        let tx = conn.unchecked_transaction()?;
        crate::context_versions::ensure_schema(&tx)?;
        tx.pragma_update(None, "user_version", 126)?;
        tx.commit()?;
    }
    if version < 127 {
        let tx = conn.unchecked_transaction()?;
        crate::lessons::ensure_attribution_schema(&tx)?;
        tx.pragma_update(None, "user_version", 127)?;
        tx.commit()?;
    }
    if version < 128 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::outside_findings::CREATE_TABLES)?;
        tx.execute_batch(&crate::journey_changes::outside_findings_triggers_sql())?;
        tx.pragma_update(None, "user_version", 128)?;
        tx.commit()?;
    }
    if version < 129 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::review_capture::CREATE_TABLES)?;
        tx.execute_batch(&crate::journey_changes::review_capture_triggers_sql())?;
        tx.pragma_update(None, "user_version", 129)?;
        tx.commit()?;
    }
    if version < 130 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::attribution::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::attribution_batch_triggers_sql())?;
        tx.pragma_update(None, "user_version", 130)?;
        tx.commit()?;
    }
    if version < 131 {
        let tx = conn.unchecked_transaction()?;
        crate::attribution::ensure_retry_columns(&tx)?;
        tx.pragma_update(None, "user_version", 131)?;
        tx.commit()?;
    }
    if version < 132 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::session_profiles::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::session_profile_triggers_sql())?;
        tx.pragma_update(None, "user_version", 132)?;
        tx.commit()?;
    }
    if version < 133 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::efficiency::CREATE_TABLES)?;
        tx.pragma_update(None, "user_version", 133)?;
        tx.commit()?;
    }
    if version < 134 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::efficiency_reads::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::efficiency_triggers_sql())?;
        tx.pragma_update(None, "user_version", 134)?;
        tx.commit()?;
    }
    if version < 135 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::efficiency_reads::CREATE_PASSES)?;
        tx.pragma_update(None, "user_version", 135)?;
        tx.commit()?;
    }
    if version < 136 {
        let tx = conn.unchecked_transaction()?;
        crate::patterns::ensure_schema(&tx)?;
        tx.pragma_update(None, "user_version", 136)?;
        tx.commit()?;
    }
    if version < 137 {
        let tx = conn.unchecked_transaction()?;
        crate::patterns::ensure_schema(&tx)?;
        tx.pragma_update(None, "user_version", 137)?;
        tx.commit()?;
    }
    if version < 138 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::patterns::CREATE_RUNS)?;
        tx.execute_batch(&crate::journey_changes::pattern_run_triggers_sql())?;
        tx.execute("UPDATE improvement_lessons SET status = 'new' WHERE status = 'grouped'", [])?;
        tx.pragma_update(None, "user_version", 138)?;
        tx.commit()?;
    }
    if version < 139 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::improvement_changes::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::improvement_change_triggers_sql())?;
        tx.pragma_update(None, "user_version", 139)?;
        tx.commit()?;
    }
    if version < 140 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::improvement_runs::CREATE_TABLES)?;
        tx.execute_batch(&crate::journey_changes::improvement_run_triggers_sql())?;
        tx.pragma_update(None, "user_version", 140)?;
        tx.commit()?;
    }
    if version < 141 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::improvement_import::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::improvement_import_triggers_sql())?;
        tx.pragma_update(None, "user_version", 141)?;
        tx.commit()?;
    }
    if version < 142 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::improvement_spend::CREATE_TABLE)?;
        tx.pragma_update(None, "user_version", 142)?;
        tx.commit()?;
    }
    if version < 143 {
        let tx = conn.unchecked_transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('improvement_runs') WHERE name = 'review_nodes')",
            [], |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch("ALTER TABLE improvement_runs ADD COLUMN review_nodes TEXT;")?;
        }
        tx.pragma_update(None, "user_version", 143)?;
        tx.commit()?;
    }
    if version < 144 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::improvement_audit::CREATE_TABLES)?;
        tx.execute_batch(&crate::journey_changes::improvement_audit_triggers_sql())?;
        tx.pragma_update(None, "user_version", 144)?;
        tx.commit()?;
    }
    if version < 145 {
        let tx = conn.unchecked_transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('improvement_runs') WHERE name = 'audit_count')",
            [], |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch("ALTER TABLE improvement_runs ADD COLUMN audit_count INTEGER NOT NULL DEFAULT 0;")?;
        }
        tx.execute_batch("UPDATE improvement_runs SET audit_count = (
            SELECT COUNT(*) FROM improvement_audit_events e
            WHERE e.run_id = improvement_runs.id AND e.class NOT IN ('known', 'new')
        ) WHERE EXISTS (SELECT 1 FROM improvement_audit_events e WHERE e.run_id = improvement_runs.id);")?;
        tx.pragma_update(None, "user_version", 145)?;
        tx.commit()?;
    }
    if version < 146 {
        let tx = conn.unchecked_transaction()?;
        crate::fleet::repos::node_files::ensure_agent_docs(&tx)?;
        tx.pragma_update(None, "user_version", 146)?;
        tx.commit()?;
    }
    if version < 147 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::overlay::review::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::overlay_review_triggers_sql())?;
        tx.pragma_update(None, "user_version", 147)?;
        tx.commit()?;
    }
    if version < 148 {
        let tx = conn.unchecked_transaction()?;
        crate::watch::ensure_schema(&tx)?;
        tx.pragma_update(None, "user_version", 148)?;
        tx.commit()?;
    }
    crate::watch::ensure_schema(conn)?;
    if version < 149 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::improvement_cases::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::improvement_case_triggers_sql())?;
        tx.pragma_update(None, "user_version", 149)?;
        tx.commit()?;
    }
    if version < 150 {
        let tx = conn.unchecked_transaction()?;
        crate::improvement_changes::ensure_replay(&tx)?;
        tx.pragma_update(None, "user_version", 150)?;
        tx.commit()?;
    }
    crate::improvement_changes::ensure_replay(conn)?;
    if version < 151 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::shepherd_sessions::CREATE_TABLE)?;
        tx.pragma_update(None, "user_version", 151)?;
        tx.commit()?;
    }
    if version < 152 {
        let tx = conn.unchecked_transaction()?;
        crate::shepherd_sessions::ensure_measures(&tx)?;
        tx.pragma_update(None, "user_version", 152)?;
        tx.commit()?;
    }
    if version < 153 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::urgent_lessons::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::urgent_lesson_triggers_sql())?;
        tx.pragma_update(None, "user_version", 153)?;
        tx.commit()?;
    }
    if version < 154 {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::overlay::upstream::CREATE_TABLE)?;
        tx.execute_batch(&crate::journey_changes::overlay_proposal_triggers_sql())?;
        tx.pragma_update(None, "user_version", 154)?;
        tx.commit()?;
    }
    if version < 155 {
        let tx = conn.unchecked_transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'transcript_missing')",
            [], |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch("ALTER TABLE conversations ADD COLUMN transcript_missing TEXT")?;
        }
        tx.pragma_update(None, "user_version", 155)?;
        tx.commit()?;
    }
    if version < 156 {
        let tx = conn.unchecked_transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('node_blocks') WHERE name = 'for_review')",
            [], |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch("ALTER TABLE node_blocks ADD COLUMN for_review INTEGER NOT NULL DEFAULT 0;")?;
        }
        tx.pragma_update(None, "user_version", 156)?;
        tx.commit()?;
    }
    if version < 157 {
        let tx = conn.unchecked_transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('node_blocks') WHERE name = 'linear_issue')",
            [], |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch("ALTER TABLE node_blocks ADD COLUMN linear_issue TEXT;")?;
        }
        tx.pragma_update(None, "user_version", 157)?;
        tx.commit()?;
    }
    if version < 158 {
        // An obligation may act in `pr`: only the pull request's CI on its
        // head can show it true (`doc/lifecycle/obligation-acts-in.md`).
        // SQLite cannot alter the CHECK, so the table is rebuilt.
        crate::outline::repos::obligations::widen_acts_in(conn)?;
        conn.pragma_update(None, "user_version", 158)?;
    }
    if version < 159 {
        // A request's brief diagram (`crate::brief_diagram`), written by triage
        // when it escalates. `decisions` is journaled and synced already.
        crate::brief_diagram::ensure_column(conn)?;
        conn.pragma_update(None, "user_version", 159)?;
    }
    if version < 160 {
        // A draft's brief (`crate::draft_briefs`): synced, journaled.
        conn.execute_batch(crate::draft_briefs::CREATE_TABLE)?;
        conn.execute_batch(&crate::journey_changes::draft_briefs_triggers_sql())?;
        conn.pragma_update(None, "user_version", 160)?;
    }
    if version < 161 {
        // Typed links, their types and tag effects are work data now: synced
        // (`crate::relationships`). Starters take their fixed ids, then the
        // rows that already exist are put in the change log as inserts, so
        // the other copies get them.
        crate::relationships::create(conn)?;
        crate::relationships::rekey_starters(conn)?;
        crate::sync::install(conn)?;
        crate::sync::log_existing(
            conn,
            &["relationship_types", "item_links", "tag_effects", "relationship_state"],
        )?;
        conn.pragma_update(None, "user_version", 161)?;
    }
    if version < 162 {
        // Links and tag effects keyed by what they join, so the same one made
        // on two machines is one row (`crate::relationships::migrate_162`).
        crate::relationships::create(conn)?;
        crate::relationships::migrate_162(conn)?;
        conn.pragma_update(None, "user_version", 162)?;
    }
    if version < 163 {
        // Every other synced table with a natural key takes the id the key
        // gives (`crate::natural_ids::migrate_163`).
        crate::natural_ids::migrate_163(conn)?;
        conn.pragma_update(None, "user_version", 163)?;
    }
    if version < 164 {
        // Obligations are no longer inherited through the outline: a tag
        // carries them (`crate::relationships`). Tags get definitions (a
        // description, synced), a tag effect may carry an obligation item,
        // and the incoming queue learns `via = 'tag'`. Existing ancestors are
        // turned into tags only by `tod-cli tags from-ancestors --apply`,
        // which the user runs after reading its preview.
        crate::relationships::create(conn)?;
        crate::incoming::widen_via(conn)?;
        conn.pragma_update(None, "user_version", 164)?;
    }
    if version < 165 {
        // Obligation revisions, the revision each verdict checked, and the
        // obligations a task chose to implement (`crate::implements`,
        // REQ-PRODUCT-02). Synced like the obligations; the rows already
        // there are logged so the other copies receive them, except the
        // revisions every copy writes itself.
        crate::implements::migrate_165(conn)?;
        crate::sync::install(conn)?;
        conn.pragma_update(None, "user_version", 165)?;
    }
    if version < 166 {
        // When a cloud turn began and what its conversation had spent
        // (`crate::conversation_live`), so this machine can list the cloud's
        // running agent sessions. The sync triggers are remade with the column.
        crate::conversation_live::add_session_columns(conn)?;
        crate::sync::install(conn)?;
        conn.pragma_update(None, "user_version", 166)?;
    }
    // Other branches (the task panel) numbered their own steps 66–67 at the
    // same time as 66–70 above, so a store may be past a version without
    // having these. Every one is idempotent: make sure of them all.
    conn.execute_batch(crate::environment::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::environment_triggers_sql())?;
    conn.execute_batch(crate::lifecycle_config::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::lifecycle_config_triggers_sql())?;
    conn.execute_batch(crate::groups::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::groups_triggers_sql())?;
    conn.execute_batch(crate::waits::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::waits_triggers_sql())?;
    conn.execute_batch(crate::cloud_nodes::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::cloud_nodes_triggers_sql())?;
    conn.execute_batch(crate::node_events::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::node_events_triggers_sql())?;
    crate::node_requests::ensure_kinds(conn)?;
    conn.execute_batch(&crate::journey_changes::node_requests_triggers_sql())?;
    conn.execute_batch(crate::run_state::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::run_state_triggers_sql())?;
    crate::cloud_nodes::add_lost_at(conn)?;
    crate::cloud_nodes::add_ownership(conn)?;
    crate::waits::add_detail(conn)?;
    crate::waits::add_retry(conn)?;
    crate::waits::add_stay(conn)?;
    crate::lifecycle_config::add_delete_sandbox(conn)?;
    crate::lifecycle_config::add_agents(conn)?;
    crate::lifecycle_config::add_checks(conn)?;
    crate::lifecycle_config::add_pr_draft_review(conn)?;
    crate::decisions::add_option_moves(conn)?;
    crate::decisions::add_blocks(conn)?;
    crate::decisions::add_new_evidence(conn)?;
    crate::decisions::add_option_edits(conn)?;
    crate::decisions::add_brief(conn)?;
    crate::decisions::add_answer_columns(conn)?;
    crate::review::add_pr_columns(conn)?;
    crate::review::add_root_cause_column(conn)?;
    crate::review::add_reviewer_columns(conn)?;
    // Idempotent, so a store that skipped 117 for a branch's 115 or 116 has it.
    crate::review::migrate_to_scored(conn)?;
    crate::quick_fixes::migrate_review_source(conn)?;
    conn.execute_batch(crate::review::coverage::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::review_coverage_triggers_sql())?;
    // A cloud supervisor's heartbeat for a node (`crate::cloud_activity`):
    // synced, and not journaled (high-frequency bookkeeping).
    conn.execute_batch(crate::cloud_activity::CREATE_TABLE)?;
    crate::cloud_activity::add_stopped(conn)?;
    // The reply a cloud supervisor has in flight (`crate::conversation_live`):
    // synced, and not journaled, for the same reason.
    conn.execute_batch(crate::conversation_live::CREATE_TABLE)?;
    crate::conversation_live::add_session_columns(conn)?;
    conn.execute_batch(crate::conversation_usage::CREATE_TABLE)?;
    // Machine-local lease bookkeeping: no sync, no journey trigger
    // (`crate::activity`).
    conn.execute_batch(crate::activity::CREATE_TABLE)?;
    // The latest result of each gate check: machine-local, not journaled
    // (`crate::check_runs`).
    crate::check_runs::migrate(conn)?;
    // Where each node's branch was born, for the lost-work rule: machine-local,
    // no schema version, not journaled (`crate::branch_starts`).
    conn.execute_batch(crate::branch_starts::CREATE_TABLE)?;
    crate::branch_starts::ensure_columns(conn)?;
    // The refreshes of generated lists this machine started: machine-local, no
    // schema version, not journaled (`crate::generator_refreshes`).
    conn.execute_batch(crate::generator_refreshes::CREATE_TABLE)?;
    // The Shepherd's state: machine-local, no schema version, not journaled
    // (`crate::shepherd`).
    crate::shepherd::ensure(conn)?;
    // Saved views and collections: machine-local, no schema version, not
    // journaled (`crate::saved_views`).
    conn.execute_batch(crate::saved_views::CREATE_TABLES)?;
    // What each chat was started with and has been read to: machine-local, no
    // schema version, not journaled (`crate::chats`).
    conn.execute_batch(crate::chats::CREATE_TABLES)?;
    // The user's undo and redo stacks: machine-local, no schema version, not
    // journaled (`crate::fleet::command_log::persist`).
    conn.execute_batch(crate::fleet::command_log::CREATE_TABLES)?;
    // Notification choices and command shortcuts: machine-local, no schema
    // version, not journaled (`crate::machine_settings`).
    conn.execute_batch(crate::machine_settings::CREATE_TABLES)?;
    // Workflow improvement proposals: machine-local, no schema version.
    conn.execute_batch(crate::workflow_proposals::CREATE_TABLES)?;
    // Typed links between items, relationship types and tag effects: synced
    // since v161, links journaled (`crate::relationships`). Idempotent, so a
    // store that skipped 161 for a branch's own has them.
    crate::relationships::ensure(conn)?;
    // Revisions and chosen obligations: idempotent (`crate::implements`).
    crate::implements::ensure(conn)?;
    // Where lessons were captured, analyses and watched metrics: machine-local,
    // no schema version, not journaled (`crate::improvement_local`).
    conn.execute_batch(crate::improvement_local::CREATE_TABLES)?;
    // The user's deferrals of nodes: machine-local, not synced, journaled.
    conn.execute_batch(crate::deferrals::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::deferrals_triggers_sql())?;
    // Idempotent, so a store that skipped 111 for a branch's 110 still has them.
    conn.execute_batch(crate::incidents::CREATE_TABLES)?;
    crate::incidents::ensure_columns(conn)?;
    conn.execute_batch(crate::quota_stops::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::incident_nodes_triggers_sql())?;
    conn.execute_batch(crate::node_problems::CREATE_TABLE)?;
    crate::node_problems::ensure_columns(conn)?;
    conn.execute_batch(&crate::journey_changes::node_problems_triggers_sql())?;
    // The task panel's own steps, first numbered 66–69 on its branch.
    ensure_decisions_reason(conn)?;
    conn.execute_batch(crate::request_feedback::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::request_feedback_triggers_sql())?;
    crate::phase::ensure_table(conn)?;
    conn.execute_batch(&crate::journey_changes::phase_events_triggers_sql())?;
    conn.execute_batch(crate::send_back::CREATE_TABLE)?;
    crate::send_back::add_dispute_columns(conn)?;
    crate::outline::repos::obligations::add_authority(conn)?;
    // Idempotent, so a store that skipped 158 for a branch's own has it.
    crate::outline::repos::obligations::widen_acts_in(conn)?;
    conn.execute_batch(&crate::journey_changes::send_backs_triggers_sql())?;
    conn.execute_batch(crate::guidance::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::guidance_triggers_sql())?;
    ensure_turn_attachments(conn)?;
    // Added to the v73 step after stores had passed it, so it is made sure of
    // here, like the rest (`conversations.skill_group`).
    ensure_skill_group(conn)?;
    // `files_places.clone_url`: machine-local, no schema version.
    crate::fleet::repos::files_place::ensure_clone_url(conn)?;
    // `files_places.container_treehouse`: machine-local, no schema version.
    crate::fleet::repos::files_place::ensure_container_treehouse(conn)?;
    // `node_files_locations.used_at`: machine-local, no schema version.
    crate::fleet::repos::files_location::ensure_used_at(conn)?;
    crate::fleet::repos::node_files::ensure_agent_docs(conn)?;
    // The git identity cloud sandboxes author commits as: seeded from this
    // machine's git config when first made (`crate::git_identity`).
    crate::git_identity::ensure(conn, crate::git_identity::read_local)?;
    // The node's timeline of gate checks, command runs and phase changes:
    // synced, not journaled (`crate::node_timeline`).
    conn.execute_batch(crate::node_timeline::CREATE_TABLE)?;
    // Transient git failures that were retried: machine-local telemetry, no
    // schema version (`crate::git_retries`).
    conn.execute_batch(crate::git_retries::CREATE_TABLE)?;
    // The ZGX Linear cache is additive and local. Initialize it on every
    // writer open, including on current stores shared with the main app.
    {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(crate::linear_collection::DDL)?;
        tx.commit()?;
    }
    // Pull request heads and whether tod's review cleared them (v102).
    crate::pr_pushes::ensure_mechanical(conn)?;
    conn.execute_batch(&crate::journey_changes::pr_pushes_triggers_sql())?;
    conn.execute_batch(crate::quick_fixes::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::quick_fixes_triggers_sql())?;
    // Idempotent, so a store that skipped 125 still has it.
    conn.execute_batch(crate::node_blocks::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::node_blocks_triggers_sql())?;
    conn.execute_batch(crate::draft_briefs::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::draft_briefs_triggers_sql())?;
    // Idempotent, so a store that skipped 112 still has them.
    crate::decisions::ensure_triage(conn)?;
    crate::decisions::ensure_cause(conn)?;
    crate::decisions::ensure_triage_recommended(conn)?;
    crate::brief_diagram::ensure_column(conn)?;
    conn.execute_batch(crate::lessons::CREATE_TABLE)?;
    crate::lessons::ensure_columns(conn)?;
    conn.execute_batch(&crate::journey_changes::lessons_triggers_sql())?;
    {
        let tx = conn.unchecked_transaction()?;
        crate::context_versions::ensure_schema(&tx)?;
        crate::lessons::ensure_attribution_schema(&tx)?;
        tx.commit()?;
    }
    crate::patterns::ensure_schema(conn)?;
    conn.execute_batch(crate::patterns::CREATE_RUNS)?;
    conn.execute_batch(&crate::journey_changes::pattern_run_triggers_sql())?;
    conn.execute_batch(crate::improvement_changes::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::improvement_change_triggers_sql())?;
    conn.execute_batch(crate::improvement_runs::CREATE_TABLES)?;
    conn.execute_batch(&crate::journey_changes::improvement_run_triggers_sql())?;
    conn.execute_batch(crate::improvement_import::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::improvement_import_triggers_sql())?;
    conn.execute_batch(crate::improvement_spend::CREATE_TABLE)?;
    conn.execute_batch(crate::overlay::review::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::overlay_review_triggers_sql())?;
    conn.execute_batch(crate::improvement_audit::CREATE_TABLES)?;
    conn.execute_batch(&crate::journey_changes::improvement_audit_triggers_sql())?;
    conn.execute_batch(crate::efficiency_reads::CREATE_TABLE)?;
    conn.execute_batch(crate::efficiency_reads::CREATE_PASSES)?;
    conn.execute_batch(crate::efficiency::CREATE_TABLES)?;
    conn.execute_batch(&crate::journey_changes::efficiency_triggers_sql())?;
    conn.execute_batch(crate::session_profiles::CREATE_TABLE)?;
    conn.execute_batch(&crate::journey_changes::session_profile_triggers_sql())?;
    conn.execute_batch(crate::attribution::CREATE_TABLE)?;
    crate::attribution::ensure_retry_columns(conn)?;
    conn.execute_batch(&crate::journey_changes::attribution_batch_triggers_sql())?;
    conn.execute_batch(crate::review_capture::CREATE_TABLES)?;
    conn.execute_batch(&crate::journey_changes::review_capture_triggers_sql())?;
    conn.execute_batch(crate::outside_findings::CREATE_TABLES)?;
    conn.execute_batch(&crate::journey_changes::outside_findings_triggers_sql())?;
    crate::sync::install(conn)?;
    // Idempotent and cheap — keeps the gate criteria catalog's wording in
    // sync with the source on every startup, not just the migration that
    // first seeded it (`INSERT OR IGNORE` alone would never update labels
    // on an install that already ran that migration long ago).
    crate::outline::gate_criteria_seed::seed_gate_criteria(conn)?;
    Ok(())
}

/// Workflow waits (121), adoption (122), and exact stay identity (123) are
/// additive and may already be present on a database stamped at an older version.
fn add_workflow_handoff_columns(conn: &Connection) -> Result<()> {
    for (table, column, definition) in [
        ("workflow_runs", "wait_due_at", "INTEGER"),
        ("workflow_runs", "wait_reason", "TEXT"),
        ("workflow_runs", "adopted_phase", "TEXT"),
        ("workflow_runs", "adopted_stay", "INTEGER"),
        ("workflow_runs", "detached_at", "INTEGER"),
        ("workflow_runs", "adopted_stay_generation", "INTEGER"),
        ("node_lifecycle", "stay_generation", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let present = conn
            .prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?
            .exists([table, column])?;
        if !present {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition};"))?;
        }
    }
    Ok(())
}

/// Files locations: the `files_places` table, the location a `node_files`
/// row picks, and each existing Files capability's recipe made into one.
fn migrate_v81_to_v82(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(crate::fleet::repos::files_place::CREATE_TABLE)?;
    let present = tx
        .prepare("SELECT 1 FROM pragma_table_info('node_files') WHERE name = 'place_id'")?
        .exists([])?;
    if !present {
        tx.execute_batch("ALTER TABLE node_files ADD COLUMN place_id TEXT;")?;
    }
    crate::fleet::repos::files_place::migrate_from_node_files(&tx)?;
    tx.commit()?;
    Ok(())
}

/// The Environment capability: its table, and the capability CHECKs on
/// `node_capabilities` and `capability_archives` (SQLite cannot alter a
/// CHECK, so both are rebuilt).
fn migrate_v79_to_v80(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE node_capabilities_v80 (
            node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            capability  TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags', 'files', 'ticket', 'environment')),
            enabled_at  INTEGER NOT NULL,
            PRIMARY KEY (node_id, capability)
        );
        INSERT INTO node_capabilities_v80 SELECT node_id, capability, enabled_at FROM node_capabilities;
        DROP TABLE node_capabilities;
        PRAGMA legacy_alter_table = ON;
        ALTER TABLE node_capabilities_v80 RENAME TO node_capabilities;
        PRAGMA legacy_alter_table = OFF;

        CREATE TABLE capability_archives_v80 (
            id              BLOB PRIMARY KEY NOT NULL,
            node_id         BLOB NOT NULL,
            capability      TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags', 'files', 'ticket', 'environment')),
            archived_at     INTEGER NOT NULL,
            payload         TEXT NOT NULL
        );
        INSERT INTO capability_archives_v80 SELECT id, node_id, capability, archived_at, payload FROM capability_archives;
        DROP INDEX IF EXISTS idx_capability_archives_node;
        DROP TABLE capability_archives;
        PRAGMA legacy_alter_table = ON;
        ALTER TABLE capability_archives_v80 RENAME TO capability_archives;
        PRAGMA legacy_alter_table = OFF;
        CREATE INDEX IF NOT EXISTS idx_capability_archives_node ON capability_archives(node_id, archived_at);
        ",
    )?;
    tx.execute_batch(crate::environment::CREATE_TABLE)?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    // The rebuilt tables lost their journey triggers.
    conn.execute_batch(&crate::journey_changes::create_triggers_sql())?;
    conn.execute_batch(&crate::journey_changes::environment_triggers_sql())?;
    Ok(())
}

/// The Lifecycle config capability: its table, and the capability CHECKs
/// widened again.
fn migrate_v80_to_v81(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE node_capabilities_v81 (
            node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            capability  TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags', 'files', 'ticket', 'environment', 'lifecycle_config')),
            enabled_at  INTEGER NOT NULL,
            PRIMARY KEY (node_id, capability)
        );
        INSERT INTO node_capabilities_v81 SELECT node_id, capability, enabled_at FROM node_capabilities;
        DROP TABLE node_capabilities;
        PRAGMA legacy_alter_table = ON;
        ALTER TABLE node_capabilities_v81 RENAME TO node_capabilities;
        PRAGMA legacy_alter_table = OFF;

        CREATE TABLE capability_archives_v81 (
            id              BLOB PRIMARY KEY NOT NULL,
            node_id         BLOB NOT NULL,
            capability      TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags', 'files', 'ticket', 'environment', 'lifecycle_config')),
            archived_at     INTEGER NOT NULL,
            payload         TEXT NOT NULL
        );
        INSERT INTO capability_archives_v81 SELECT id, node_id, capability, archived_at, payload FROM capability_archives;
        DROP INDEX IF EXISTS idx_capability_archives_node;
        DROP TABLE capability_archives;
        PRAGMA legacy_alter_table = ON;
        ALTER TABLE capability_archives_v81 RENAME TO capability_archives;
        PRAGMA legacy_alter_table = OFF;
        CREATE INDEX IF NOT EXISTS idx_capability_archives_node ON capability_archives(node_id, archived_at);
        ",
    )?;
    tx.execute_batch(crate::lifecycle_config::CREATE_TABLE)?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    // The rebuilt tables lost their journey triggers.
    conn.execute_batch(&crate::journey_changes::create_triggers_sql())?;
    conn.execute_batch(&crate::journey_changes::environment_triggers_sql())?;
    conn.execute_batch(&crate::journey_changes::lifecycle_config_triggers_sql())?;
    Ok(())
}

fn migrate_v83_to_v84(conn: &Connection) -> Result<()> {
    let has: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_files_locations') WHERE name = 'creds_synced_at'")?
        .exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE node_files_locations ADD COLUMN creds_synced_at INTEGER NOT NULL DEFAULT 0;")?;
    }
    Ok(())
}

/// The Groups capability: its table, and the capability CHECKs widened.
fn migrate_v82_to_v83(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE node_capabilities_v83 (
            node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            capability  TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags', 'files', 'ticket', 'environment', 'lifecycle_config', 'groups')),
            enabled_at  INTEGER NOT NULL,
            PRIMARY KEY (node_id, capability)
        );
        INSERT INTO node_capabilities_v83 SELECT node_id, capability, enabled_at FROM node_capabilities;
        DROP TABLE node_capabilities;
        PRAGMA legacy_alter_table = ON;
        ALTER TABLE node_capabilities_v83 RENAME TO node_capabilities;
        PRAGMA legacy_alter_table = OFF;

        CREATE TABLE capability_archives_v83 (
            id              BLOB PRIMARY KEY NOT NULL,
            node_id         BLOB NOT NULL,
            capability      TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags', 'files', 'ticket', 'environment', 'lifecycle_config', 'groups')),
            archived_at     INTEGER NOT NULL,
            payload         TEXT NOT NULL
        );
        INSERT INTO capability_archives_v83 SELECT id, node_id, capability, archived_at, payload FROM capability_archives;
        DROP INDEX IF EXISTS idx_capability_archives_node;
        DROP TABLE capability_archives;
        PRAGMA legacy_alter_table = ON;
        ALTER TABLE capability_archives_v83 RENAME TO capability_archives;
        PRAGMA legacy_alter_table = OFF;
        CREATE INDEX IF NOT EXISTS idx_capability_archives_node ON capability_archives(node_id, archived_at);
        ",
    )?;
    tx.execute_batch(crate::groups::CREATE_TABLE)?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    // The rebuilt tables lost their journey triggers.
    conn.execute_batch(&crate::journey_changes::create_triggers_sql())?;
    conn.execute_batch(&crate::journey_changes::environment_triggers_sql())?;
    conn.execute_batch(&crate::journey_changes::lifecycle_config_triggers_sql())?;
    conn.execute_batch(&crate::journey_changes::groups_triggers_sql())?;
    Ok(())
}

/// `decisions.reason` (the task panel's request reasons); a no-op when the
/// column is already there.
fn ensure_decisions_reason(conn: &Connection) -> Result<()> {
    let has_reason: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('decisions') WHERE name = 'reason'",
        [],
        |row| row.get(0),
    )?;
    if !has_reason {
        conn.execute_batch("ALTER TABLE decisions ADD COLUMN reason TEXT NOT NULL DEFAULT 'other';")?;
    }
    Ok(())
}

/// Before the conversation view was merged with main, its branch numbered its
/// own migrations v34 (conversation tables) and v35 (drop drafting and the
/// obligation marks), the numbers main used for the summary rework and the
/// global-obligation drop. A store written by that branch has `conversations`
/// but not main's `node_extra_content.stale`; wind it back to v33 so main's v34
/// and v35 run, then the (idempotent) v36 and v37 again.
fn rewind_pre_merge_conversation_store(conn: &Connection, version: i32) -> Result<i32> {
    if !(34..=35).contains(&version) {
        return Ok(version);
    }
    let has = |sql: &str| -> Result<bool> { Ok(conn.prepare(sql)?.exists([])?) };
    let branch_store = has("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'conversations'")?
        && !has("SELECT 1 FROM pragma_table_info('node_extra_content') WHERE name = 'stale'")?;
    if !branch_store {
        return Ok(version);
    }
    conn.pragma_update(None, "user_version", 33)?;
    Ok(33)
}

/// Remove action configs: their configuration moves onto node capabilities and
/// their runs / shells / notifications attach to nodes.
///
/// - `node_capabilities` / `capability_archives` allow 'files' and 'ticket'.
/// - New `node_files` (worktree flag + set-up worktree) and `node_agent`
///   (platform / model / effort, each optional). Each node takes its most
///   recently active non-interview config (else its interview config); an empty
///   `node_fields.repo` takes that config's work directory.
/// - Agent nodes with a workspace directory or config gain Files; Agent nodes
///   with linked issues or PRs gain Ticket.
/// - `agent_runs` / `shell_sessions` key on `node_id` (runs renumbered per node
///   by start time, and snapshot the config's platform / model / effort);
///   `notification_agents` becomes `notification_runs` (the config's latest run);
///   `interview_sessions.agent_config_id` and `agent_configs` are dropped.
/// Add `location` (the physical `tod_agent::RunLocation` a run executes in)
/// as its own column, separate from `run_kind` (why the run was launched —
/// auto/interactive/implementation/terminal). Existing `terminal`-kind runs
/// are the only ones that ran outside tod's own window, so they backfill to
/// `terminal`; everything else backfills to `local_window`.
fn migrate_v29_to_v30(conn: &Connection) -> Result<()> {
    let has_location: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('agent_runs') WHERE name = 'location'")?
        .exists([])?;
    if has_location {
        // Some tests replay migrations from an earlier `user_version` against
        // a connection that already ran the full migration chain once; the
        // column is already there in that case.
        return Ok(());
    }
    conn.execute_batch(
        "
        ALTER TABLE agent_runs ADD COLUMN location TEXT NOT NULL DEFAULT 'local_window';
        UPDATE agent_runs SET location = 'terminal' WHERE run_kind = 'terminal';
        ",
    )?;
    Ok(())
}

/// Drop `global_obligations`: every obligation lives on a node in the outline.
/// The table only ever held copies of the repo's shared constraint docs,
/// written by the `doc/process` bootstrap import.
fn migrate_v34_to_v35(conn: &Connection) -> Result<()> {
    conn.execute_batch("DROP TABLE IF EXISTS global_obligations;")?;
    Ok(())
}

const SUMMARY_STALE_TRIGGER_DROPS: &str = "
    DROP TRIGGER IF EXISTS trg_summary_stale_details_insert;
    DROP TRIGGER IF EXISTS trg_summary_stale_details_update;
    DROP TRIGGER IF EXISTS trg_summary_stale_obligation_insert;
    DROP TRIGGER IF EXISTS trg_summary_stale_obligation_update;
    DROP TRIGGER IF EXISTS trg_summary_stale_obligation_delete;
";

/// A node is described by its `details` and, with Spec, by the `summary`
/// descendants inherit; the separate `goal` statement goes.
///
/// - Each `goal` merges into the node's `details`: it becomes the details when
///   there are none, and otherwise leads them (unless they already contain it).
/// - `node_extra_content` is rebuilt without 'goal' and gains `stale`, set on
///   a node's summary whenever its details or obligations change and cleared
///   when the summary is rewritten (`NodeRepo::set_extra_content`). Triggers
///   keep it, so every write path marks it.
/// - The rebuild drops the change-log triggers; they are recreated as
///   `migrate_v27_to_v28` defined them.
fn migrate_v33_to_v34(conn: &Connection) -> Result<()> {
    const NOW: &str = "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)";
    let triggers = extra_content_triggers_sql();
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "
        UPDATE node_extra_content AS d
        SET body = CASE
                WHEN trim(d.body) = '' THEN g.body
                ELSE trim(g.body) || char(10) || char(10) || d.body
            END,
            updated_at = {NOW}
        FROM node_extra_content AS g
        WHERE d.content_type = 'details'
            AND g.content_type = 'goal'
            AND g.node_id = d.node_id
            AND trim(g.body) != ''
            AND instr(d.body, trim(g.body)) = 0;
        INSERT INTO node_extra_content (id, node_id, content_type, body, updated_at)
        SELECT randomblob(16), g.node_id, 'details', g.body, {NOW}
        FROM node_extra_content AS g
        WHERE g.content_type = 'goal'
            AND trim(g.body) != ''
            AND NOT EXISTS (
                SELECT 1 FROM node_extra_content AS d
                WHERE d.node_id = g.node_id AND d.content_type = 'details'
            );

        CREATE TABLE node_extra_content_v34 (
            id           BLOB PRIMARY KEY NOT NULL,
            node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            content_type TEXT NOT NULL CHECK (content_type IN ('design', 'plan', 'notes', 'details', 'summary')),
            body         TEXT NOT NULL DEFAULT '',
            updated_at   INTEGER NOT NULL,
            stale        INTEGER NOT NULL DEFAULT 0,
            UNIQUE (node_id, content_type)
        );
        INSERT INTO node_extra_content_v34 (id, node_id, content_type, body, updated_at)
        SELECT id, node_id, content_type, body, updated_at FROM node_extra_content
        WHERE content_type != 'goal';
        DROP TABLE node_extra_content;
        ALTER TABLE node_extra_content_v34 RENAME TO node_extra_content;

        {triggers}
        "
    ))?;
    tx.commit()?;
    Ok(())
}

/// The triggers that hang off `node_extra_content`: the interview change log's
/// and the summary staleness marks. Dropping the table takes the ones defined
/// on it along, so every rebuild of the table ends by running this.
fn extra_content_triggers_sql() -> String {
    const NOW: &str = "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)";
    const ACTOR: &str = "COALESCE((SELECT actor FROM interview_actor WHERE id = 1), 'user')";
    format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_ic_content_insert AFTER INSERT ON node_extra_content BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'content', NEW.id, 'insert', NULL, {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_content_update AFTER UPDATE ON node_extra_content
        WHEN OLD.body IS NOT NEW.body BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'content', NEW.id, 'update',
                CASE WHEN length(NEW.body) > length(OLD.body)
                        AND substr(NEW.body, 1, length(OLD.body)) = OLD.body
                    THEN 'append:' || length(CAST(OLD.body AS BLOB)) ELSE 'body' END,
                {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_content_delete AFTER DELETE ON node_extra_content BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (OLD.node_id, 'content', OLD.id, 'delete', NULL, {ACTOR}, {NOW});
        END;

        CREATE TRIGGER IF NOT EXISTS trg_summary_stale_details_insert
        AFTER INSERT ON node_extra_content WHEN NEW.content_type = 'details' BEGIN
            UPDATE node_extra_content SET stale = 1
            WHERE node_id = NEW.node_id AND content_type = 'summary';
        END;
        CREATE TRIGGER IF NOT EXISTS trg_summary_stale_details_update
        AFTER UPDATE ON node_extra_content
        WHEN NEW.content_type = 'details' AND OLD.body IS NOT NEW.body BEGIN
            UPDATE node_extra_content SET stale = 1
            WHERE node_id = NEW.node_id AND content_type = 'summary';
        END;
        CREATE TRIGGER IF NOT EXISTS trg_summary_stale_obligation_insert
        AFTER INSERT ON node_obligations BEGIN
            UPDATE node_extra_content SET stale = 1
            WHERE node_id = NEW.node_id AND content_type = 'summary';
        END;
        CREATE TRIGGER IF NOT EXISTS trg_summary_stale_obligation_update
        AFTER UPDATE ON node_obligations
        WHEN OLD.node_id IS NOT NEW.node_id OR OLD.body IS NOT NEW.body
            OR OLD.kind IS NOT NEW.kind OR OLD.section IS NOT NEW.section
            OR OLD.phase IS NOT NEW.phase
        BEGIN
            UPDATE node_extra_content SET stale = 1
            WHERE node_id IN (OLD.node_id, NEW.node_id) AND content_type = 'summary';
        END;
        CREATE TRIGGER IF NOT EXISTS trg_summary_stale_obligation_delete
        AFTER DELETE ON node_obligations BEGIN
            UPDATE node_extra_content SET stale = 1
            WHERE node_id = OLD.node_id AND content_type = 'summary';
        END;
        "
    )
}

/// Allow 'metadata' as a `node_extra_content.content_type`: the data-source
/// fields a generator keeps beside a generated node's details
/// (`EXTRA_CONTENT_METADATA`). The constant arrived without this, so every
/// generator refresh that had metadata to write failed the CHECK.
fn migrate_v47_to_v48(conn: &Connection) -> Result<()> {
    let triggers = extra_content_triggers_sql();
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "
        {SUMMARY_STALE_TRIGGER_DROPS}
        CREATE TABLE node_extra_content_v48 (
            id           BLOB PRIMARY KEY NOT NULL,
            node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            content_type TEXT NOT NULL CHECK (content_type IN ('design', 'plan', 'notes', 'details', 'summary', 'metadata')),
            body         TEXT NOT NULL DEFAULT '',
            updated_at   INTEGER NOT NULL,
            stale        INTEGER NOT NULL DEFAULT 0,
            UNIQUE (node_id, content_type)
        );
        INSERT INTO node_extra_content_v48 (id, node_id, content_type, body, updated_at, stale)
        SELECT id, node_id, content_type, body, updated_at, stale FROM node_extra_content;
        DROP TABLE node_extra_content;
        ALTER TABLE node_extra_content_v48 RENAME TO node_extra_content;
        {triggers}
        "
    ))?;
    tx.commit()?;
    Ok(())
}

/// The obligation columns the drafting-era marks used (provenance and
/// attention). `migrate_v36_to_v37` drops them; unsure flags now live per
/// conversation in `conversation_flags`.
const OBLIGATION_MARK_COLUMNS: [&str; 3] = ["attention_why", "attention", "provenance"];

/// Drafting is gone (the conversation view replaced it):
///
/// - drop `drafting_dumps`, `drafting_choices`, and `drafting_summaries`;
/// - retire live `drafter` agent sessions (the role stays valid so old rows
///   still parse);
/// - replace the `buildable` reset trigger with one that has no `provenance`
///   filter (nothing writes such a change row any more);
/// - recreate the obligation update/delete change-log triggers so their
///   `prior` JSON no longer reads the mark columns, then drop those columns
///   (`ALTER TABLE .. DROP COLUMN` refuses while any trigger names them).
///
/// Every step checks before it acts, so running it twice is harmless.
fn migrate_v36_to_v37(conn: &Connection) -> Result<()> {
    const NOW: &str = "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)";
    const ACTOR: &str = "COALESCE((SELECT actor FROM interview_actor WHERE id = 1), 'user')";
    const PRIOR: &str = "json_object(
                'kind', OLD.kind, 'ordinal', OLD.ordinal, 'section', OLD.section,
                'body', OLD.body, 'phase', OLD.phase,
                'visual_design_path', OLD.visual_design_path,
                'created_at', OLD.created_at, 'updated_at', OLD.updated_at)";
    let tx = conn.unchecked_transaction()?;
    if tx.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='interview_agent_sessions'")?.exists([])? {
        tx.execute("UPDATE interview_agent_sessions SET state = 'retired' WHERE role = 'drafter' AND state = 'live'", [])?;
    }
    let batch = format!(
        "
        DROP INDEX IF EXISTS idx_drafting_dumps_target;
        DROP TABLE IF EXISTS drafting_dumps;
        DROP INDEX IF EXISTS idx_drafting_choices_node;
        DROP TABLE IF EXISTS drafting_choices;
        DROP TABLE IF EXISTS drafting_summaries;

        DROP TRIGGER IF EXISTS trg_drafting_buildable_reset;
        CREATE TRIGGER IF NOT EXISTS trg_buildable_reset AFTER INSERT ON interview_changes
        WHEN NEW.entity = 'obligation'
        BEGIN
            UPDATE node_gate_evaluations
               SET outcome = 'pending', detail = NULL, evaluated_at = {NOW}
             WHERE node_id = NEW.node_id AND outcome != 'pending'
               AND criterion_id = (SELECT id FROM gate_criteria WHERE slug = 'design-planning.buildable');
        END;

        DROP TRIGGER IF EXISTS trg_ic_obligation_update;
        DROP TRIGGER IF EXISTS trg_ic_obligation_delete;
        CREATE TRIGGER trg_ic_obligation_update AFTER UPDATE ON node_obligations
        WHEN OLD.node_id = NEW.node_id
            AND (OLD.body IS NOT NEW.body OR OLD.section IS NOT NEW.section OR OLD.kind IS NOT NEW.kind)
        BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at, prior)
            VALUES (NEW.node_id, 'obligation', NEW.id, 'update',
                rtrim(CASE WHEN OLD.body IS NOT NEW.body THEN 'body,' ELSE '' END
                    || CASE WHEN OLD.section IS NOT NEW.section THEN 'section,' ELSE '' END
                    || CASE WHEN OLD.kind IS NOT NEW.kind THEN 'kind,' ELSE '' END, ','),
                {ACTOR}, {NOW}, {PRIOR});
        END;
        CREATE TRIGGER trg_ic_obligation_delete AFTER DELETE ON node_obligations BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at, prior)
            VALUES (OLD.node_id, 'obligation', OLD.id, 'delete', NULL, {ACTOR}, {NOW}, {PRIOR});
        END;
        "
    );
    tx.execute_batch(&batch)?;
    for column in OBLIGATION_MARK_COLUMNS {
        let present = tx
            .prepare("SELECT 1 FROM pragma_table_info('node_obligations') WHERE name = ?1")?
            .exists([column])?;
        if present {
            tx.execute_batch(&format!(
                "ALTER TABLE node_obligations DROP COLUMN {column};"
            ))
            .with_context(|| format!("failed to drop node_obligations.{column}"))?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Quick-accept for generator ticket nodes: the destination node accepted
/// copies are created under, and the capabilities to auto-enable on them.
/// Both start unset — accept is inert until the user configures a
/// destination.
fn migrate_v57_to_v58(conn: &Connection) -> Result<()> {
    for (column, ddl) in [
        ("accept_destination_node_id", "BLOB"),
        ("accept_capabilities", "TEXT NOT NULL DEFAULT '[]'"),
    ] {
        let present = conn
            .prepare("SELECT 1 FROM pragma_table_info('node_generator_config') WHERE name = ?1")?
            .exists([column])?;
        if !present {
            conn.execute_batch(&format!(
                "ALTER TABLE node_generator_config ADD COLUMN {column} {ddl};"
            ))?;
        }
    }
    Ok(())
}

/// Files settings make each node a worktree or sandbox of its own: a sandbox
/// recipe says what each node's is made from (`sandbox_source` 'image' or
/// 'fork', and `sandbox_from`), and the locations already made move to
/// `node_files_locations`.
fn migrate_v74_to_v75(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    for (column, ddl) in [
        ("sandbox_source", "TEXT NOT NULL DEFAULT 'image'"),
        ("sandbox_from", "TEXT NOT NULL DEFAULT ''"),
    ] {
        let present = tx
            .prepare("SELECT 1 FROM pragma_table_info('node_files') WHERE name = ?1")?
            .exists([column])?;
        if !present {
            tx.execute_batch(&format!("ALTER TABLE node_files ADD COLUMN {column} {ddl};"))?;
        }
    }
    tx.execute_batch(crate::fleet::repos::files_location::CREATE_TABLE)?;
    tx.execute_batch(&crate::journey_changes::files_locations_triggers_sql())?;
    crate::fleet::repos::files_location::migrate_from_node_files(&tx)?;
    tx.commit()?;
    Ok(())
}

/// `node_pr` held the pull request `tod-cli pr open` recorded, apart from the
/// links the user edits (`node_fields.linked_prs`), and only it was what the
/// gates read. Each row becomes a link (enabling Ticket, where links are
/// shown) and the table goes.
fn migrate_v75_to_v76(conn: &Connection) -> Result<()> {
    let present = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'node_pr'")?
        .exists([])?;
    if !present {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    let rows: Vec<(Vec<u8>, String, String, i64, String)> = tx
        .prepare(
            "SELECT p.node_id, p.owner, p.repo, p.pr_number, p.url FROM node_pr p
             JOIN nodes n ON n.id = p.node_id",
        )?
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let prs = crate::github::NodePrRepo::new(&tx);
    for (node_id, owner, repo, number, url) in rows {
        let node_id = crate::outline::uuid_blob::blob_to_uuid(&node_id)?;
        let mut pr = crate::github::NodePr::new(&owner, &repo, number);
        if !url.is_empty() {
            pr.url = url;
        }
        prs.add(node_id, &pr)?;
    }
    tx.execute_batch("DROP TABLE node_pr;")?;
    tx.commit()?;
    Ok(())
}

/// A node has at most one ticket, and every link between a generator and a
/// node is found by that id (`doc/lifecycle/plan-step-phases.md`, section 4):
///
/// - `node_fields.ticket` (indexed) replaces the `linked_issues` array. A
///   node with several keeps the first; the rest go into a note, "Related
///   tickets: A, B".
/// - Each `managed_node_links` row gives its node the link's external id as
///   its ticket (managed nodes never had one; a copy keeps its own) and its
///   `user_modified_fields` as `node_fields.ticket_modified_fields`. Then the
///   table goes, with its journey and sync triggers.
///
/// Every step checks before it acts, so running it twice is harmless.
fn migrate_v77_to_v78(conn: &Connection) -> Result<()> {
    use crate::outline::uuid_blob::now_ms;
    use rusqlite::params;

    let has_column = |column: &str| -> Result<bool> {
        Ok(conn
            .prepare("SELECT 1 FROM pragma_table_info('node_fields') WHERE name = ?1")?
            .exists([column])?)
    };
    let has_links = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'managed_node_links'")?
        .exists([])?;
    let tx = conn.unchecked_transaction()?;
    if !has_column("ticket")? {
        tx.execute_batch("ALTER TABLE node_fields ADD COLUMN ticket TEXT;")?;
    }
    if !has_column("ticket_modified_fields")? {
        tx.execute_batch(
            "ALTER TABLE node_fields ADD COLUMN ticket_modified_fields TEXT NOT NULL DEFAULT '[]';",
        )?;
    }
    tx.execute_batch("CREATE INDEX IF NOT EXISTS idx_node_fields_ticket ON node_fields(ticket);")?;

    if has_column("linked_issues")? {
        let rows: Vec<(Vec<u8>, String)> = tx
            .prepare(
                "SELECT f.node_id, f.linked_issues FROM node_fields f
                 JOIN nodes n ON n.id = f.node_id
                 WHERE f.linked_issues != '[]'",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let tasks = crate::fleet::repos::task::TaskRepo::new(&tx);
        for (node_id, raw) in rows {
            let mut tickets = Vec::<String>::new();
            for ticket in serde_json::from_str::<Vec<String>>(&raw).unwrap_or_default() {
                let ticket = ticket.trim();
                if !ticket.is_empty() && !tickets.iter().any(|t| t == ticket) {
                    tickets.push(ticket.to_string());
                }
            }
            let Some((first, rest)) = tickets.split_first() else {
                continue;
            };
            tx.execute(
                "UPDATE node_fields SET ticket = ?2 WHERE node_id = ?1 AND ticket IS NULL",
                params![node_id, first],
            )?;
            if !rest.is_empty() {
                let node_id = crate::outline::uuid_blob::blob_to_uuid(&node_id)?;
                tasks.append_note(node_id, &format!("Related tickets: {}", rest.join(", ")))?;
            }
        }
        // The sync triggers name every column, and `DROP COLUMN` refuses
        // while any trigger does; `crate::sync::install` recreates them.
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS trg_sync_node_fields_insert;
             DROP TRIGGER IF EXISTS trg_sync_node_fields_update;
             DROP TRIGGER IF EXISTS trg_sync_node_fields_delete;
             ALTER TABLE node_fields DROP COLUMN linked_issues;",
        )?;
    }

    if has_links {
        let rows: Vec<(Vec<u8>, String, String)> = tx
            .prepare(
                "SELECT l.node_id, l.external_id, l.user_modified_fields FROM managed_node_links l
                 JOIN nodes n ON n.id = l.node_id",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (node_id, external_id, modified) in rows {
            tx.execute(
                "INSERT OR IGNORE INTO node_fields (node_id, linked_prs, updated_at)
                 VALUES (?1, '[]', ?2)",
                params![node_id, now_ms()],
            )?;
            tx.execute(
                "UPDATE node_fields
                 SET ticket = COALESCE(ticket, NULLIF(TRIM(?2), '')), ticket_modified_fields = ?3
                 WHERE node_id = ?1",
                params![node_id, external_id, modified],
            )?;
        }
        tx.execute_batch("DROP TABLE managed_node_links;")?;
    }
    tx.commit()?;
    Ok(())
}

/// The Files capability's container can be a cloud sandbox
/// (`container_kind = 'sandbox'`) instead of a Docker container.
fn migrate_v64_to_v65(conn: &Connection) -> Result<()> {
    let present = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_files') WHERE name = 'container_kind'")?
        .exists([])?;
    if !present {
        conn.execute_batch(
            "ALTER TABLE node_files ADD COLUMN container_kind TEXT NOT NULL DEFAULT 'docker';",
        )?;
    }
    Ok(())
}

/// The Files capability can run a node's launches in a dev container.
fn migrate_v56_to_v57(conn: &Connection) -> Result<()> {
    for (column, ddl) in [
        ("dev_container", "INTEGER NOT NULL DEFAULT 0"),
        ("container", "TEXT"),
        ("container_repo_on_host", "INTEGER NOT NULL DEFAULT 0"),
    ] {
        let present = conn
            .prepare("SELECT 1 FROM pragma_table_info('node_files') WHERE name = ?1")?
            .exists([column])?;
        if !present {
            conn.execute_batch(&format!("ALTER TABLE node_files ADD COLUMN {column} {ddl};"))?;
        }
    }
    Ok(())
}

/// `node_lifecycle.state`'s CHECK constraint predates the `pr` state; SQLite
/// cannot alter a CHECK, so rebuild the table with the current list.
fn migrate_v62_to_v63(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "ALTER TABLE node_lifecycle RENAME TO node_lifecycle_old;
         CREATE TABLE node_lifecycle (
             node_id     BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
             state       TEXT NOT NULL CHECK (state IN (
                             'proposed', 'design', 'planning', 'ready', 'active',
                             'verifying', 'review', 'pr', 'approved', 'merged',
                             'released', 'learn', 'done'
                         )),
             updated_at  INTEGER NOT NULL
         );
         INSERT INTO node_lifecycle SELECT node_id, state, updated_at FROM node_lifecycle_old;
         DROP TABLE node_lifecycle_old;",
    )?;
    // The drop took the triggers on the table with it; both sets are
    // `IF NOT EXISTS`.
    tx.execute_batch(crate::learn::CREATE_LEARN_TABLES)?;
    tx.execute_batch(&crate::journey_changes::create_triggers_sql())?;
    tx.commit()?;
    Ok(())
}

/// `node_lifecycle.state`'s CHECK constraint predates the `pr_review` state
/// (the pull request in front of its reviewers, after `pr` opened it as a
/// draft); rebuilt as in [`migrate_v62_to_v63`].
fn migrate_v84_to_v85(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "ALTER TABLE node_lifecycle RENAME TO node_lifecycle_old;
         CREATE TABLE node_lifecycle (
             node_id     BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
             state       TEXT NOT NULL CHECK (state IN (
                             'proposed', 'design', 'planning', 'ready', 'active',
                             'verifying', 'review', 'pr', 'pr_review', 'approved', 'merged',
                             'released', 'learn', 'done'
                         )),
             updated_at  INTEGER NOT NULL
         );
         INSERT INTO node_lifecycle SELECT node_id, state, updated_at FROM node_lifecycle_old;
         DROP TABLE node_lifecycle_old;",
    )?;
    tx.execute_batch(crate::learn::CREATE_LEARN_TABLES)?;
    tx.execute_batch(&crate::journey_changes::create_triggers_sql())?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}

/// `node_lifecycle.state`'s CHECK constraint predates the `pr_draft` state
/// (the draft pull request being worked before a person reviews it, after
/// `pr` opened it); rebuilt as in [`migrate_v62_to_v63`].
fn migrate_v85_to_v86(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "ALTER TABLE node_lifecycle RENAME TO node_lifecycle_old;
         CREATE TABLE node_lifecycle (
             node_id     BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
             state       TEXT NOT NULL CHECK (state IN (
                             'proposed', 'design', 'planning', 'ready', 'active',
                             'verifying', 'review', 'pr', 'pr_draft', 'pr_review', 'approved',
                             'merged', 'released', 'learn', 'done'
                         )),
             updated_at  INTEGER NOT NULL
         );
         INSERT INTO node_lifecycle SELECT node_id, state, updated_at FROM node_lifecycle_old;
         DROP TABLE node_lifecycle_old;",
    )?;
    tx.execute_batch(crate::learn::CREATE_LEARN_TABLES)?;
    tx.execute_batch(&crate::journey_changes::create_triggers_sql())?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}

/// The `pr` lifecycle state's PR reference: one row per node once its pull
/// request has been opened (`tod-cli pr open`), read by the `pr -> approved`
/// and `approved -> merged` gates and shown in the side pane.
fn migrate_v58_to_v59(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS node_pr (
            node_id BLOB PRIMARY KEY,
            owner TEXT NOT NULL,
            repo TEXT NOT NULL,
            pr_number INTEGER NOT NULL,
            url TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );",
    )?;
    Ok(())
}

/// `conversation_turns.sent_context`: the part of what was sent to the agent
/// on a user turn that is not the user's own text (the protocol delta
/// prepended to it). Continuation turns leave this null: their body already
/// equals what was sent. See `doc/journeys/spec.md` §3.2.
fn migrate_v59_to_v60(conn: &Connection) -> Result<()> {
    let present = conn
        .prepare("SELECT 1 FROM pragma_table_info('conversation_turns') WHERE name = 'sent_context'")?
        .exists([])?;
    if !present {
        conn.execute_batch("ALTER TABLE conversation_turns ADD COLUMN sent_context TEXT;")?;
    }
    Ok(())
}

/// `conversation_turns.attachments`: the images the user attached to a
/// message (JSON `crate::conversation::TurnAttachment`s, null when none); the
/// files themselves are under the data root. A no-op when the column is
/// already there.
fn ensure_turn_attachments(conn: &Connection) -> Result<()> {
    let present = conn
        .prepare("SELECT 1 FROM pragma_table_info('conversation_turns') WHERE name = 'attachments'")?
        .exists([])?;
    if !present {
        conn.execute_batch("ALTER TABLE conversation_turns ADD COLUMN attachments TEXT;")?;
    }
    Ok(())
}

/// `conversations.skill_group`: which group of the phase's skills
/// (`lifecycle_config::groups`) the conversation works with; 0 is the phase
/// agent's own. A no-op when the column is already there.
fn ensure_skill_group(conn: &Connection) -> Result<()> {
    let present = conn
        .prepare("SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'skill_group'")?
        .exists([])?;
    if !present {
        conn.execute_batch("ALTER TABLE conversations ADD COLUMN skill_group INTEGER NOT NULL DEFAULT 0;")?;
    }
    Ok(())
}

/// `conversation_turns.parts`: an agent reply as it was streamed (JSON
/// `tod_agent::ReplyPart`s), so the transcript can show the answer apart from
/// the narration, thoughts, and tool calls around it.
fn migrate_v37_to_v38(conn: &Connection) -> Result<()> {
    let present = conn
        .prepare("SELECT 1 FROM pragma_table_info('conversation_turns') WHERE name = 'parts'")?
        .exists([])?;
    if !present {
        conn.execute_batch("ALTER TABLE conversation_turns ADD COLUMN parts TEXT;")?;
    }
    Ok(())
}

/// Conversation protocols: which protocol runs a conversation, the fleet run
/// its agent process belongs to, the `continuation` turn role the protocol
/// loop appends, and the parsed reports a reply-parsing protocol stores.
/// See `doc/conversation/protocols.md`.
fn migrate_v38_to_v39(conn: &Connection) -> Result<()> {
    let column = |table: &str, name: &str| -> Result<bool> {
        Ok(conn
            .prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"))?
            .exists([name])?)
    };
    if !column("conversations", "protocol")? {
        conn.execute_batch(
            "ALTER TABLE conversations ADD COLUMN protocol TEXT NOT NULL DEFAULT 'outline';",
        )?;
    }
    if !column("conversations", "agent_run_id")? {
        conn.execute_batch("ALTER TABLE conversations ADD COLUMN agent_run_id TEXT;")?;
    }
    // `role`'s CHECK has to grow `continuation`, which means a table rebuild.
    conn.execute_batch(
        "
        PRAGMA foreign_keys=OFF;
        CREATE TABLE conversation_turns_v39 (
            id              BLOB PRIMARY KEY,
            conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            seq             INTEGER NOT NULL,
            role            TEXT NOT NULL
                CHECK (role IN ('user','agent','error','rotation','continuation')),
            body            TEXT NOT NULL DEFAULT '',
            parts           TEXT,
            created_at      INTEGER NOT NULL,
            UNIQUE (conversation_id, seq)
        );
        INSERT INTO conversation_turns_v39
            (id, conversation_id, seq, role, body, parts, created_at)
        SELECT id, conversation_id, seq, role, body, parts, created_at
        FROM conversation_turns;
        DROP TABLE conversation_turns;
        ALTER TABLE conversation_turns_v39 RENAME TO conversation_turns;

        CREATE TABLE IF NOT EXISTS conversation_reports (
            conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            turn_seq        INTEGER NOT NULL,
            body            TEXT NOT NULL,
            PRIMARY KEY (conversation_id, turn_seq)
        );
        PRAGMA foreign_keys=ON;
        ",
    )?;
    Ok(())
}

/// The lifecycle transition a gate-check or on-entry conversation is about:
/// the state it started in and the state it checks (or, for on-entry, enters).
fn migrate_v46_to_v47(conn: &Connection) -> Result<()> {
    for column in ["from_state", "to_state"] {
        let present = conn
            .prepare("SELECT 1 FROM pragma_table_info('conversations') WHERE name = ?1")?
            .exists([column])?;
        if !present {
            conn.execute_batch(&format!(
                "ALTER TABLE conversations ADD COLUMN {column} TEXT;"
            ))?;
        }
    }
    Ok(())
}

/// `agent_sessions`: every agent session tod started, recorded when the agent
/// reports its id (see `repos::agent_session`). Seeded from the tables that
/// kept session ids before: fleet runs, conversations, and interview agents.
fn migrate_v39_to_v40(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS agent_sessions (
            agent_session_id       TEXT PRIMARY KEY NOT NULL,
            platform               TEXT,
            session_key            TEXT,
            title                  TEXT,
            cwd                    TEXT,
            started_at             INTEGER NOT NULL,
            cached_transcript      TEXT,
            transcript_fingerprint TEXT
        );

        INSERT OR IGNORE INTO agent_sessions
            (agent_session_id, platform, session_key, title, started_at,
             cached_transcript, transcript_fingerprint)
        SELECT agent_session_id, platform, id, session_name, started_at,
               cached_transcript, transcript_fingerprint
        FROM agent_runs
        WHERE agent_session_id IS NOT NULL AND agent_session_id != '';

        INSERT OR IGNORE INTO agent_sessions
            (agent_session_id, platform, session_key, title, started_at)
        SELECT agent_session_id, platform,
               'conversation-' || substr(h, 1, 8) || '-' || substr(h, 9, 4) || '-'
                   || substr(h, 13, 4) || '-' || substr(h, 17, 4) || '-' || substr(h, 21),
               session_name, created_at
        FROM (SELECT *, lower(hex(id)) AS h FROM conversations)
        WHERE agent_session_id IS NOT NULL AND agent_session_id != '';

        ",
    )?;
    if conn.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='interview_agent_sessions'")?.exists([])? {
        conn.execute_batch("INSERT OR IGNORE INTO agent_sessions (agent_session_id, title, started_at)
            SELECT agent_session_id, 'Interview ' || role || ' · ' || phase, created_at
            FROM interview_agent_sessions WHERE agent_session_id IS NOT NULL AND agent_session_id != '';")?;
    }
    Ok(())
}

/// Plan steps: the `partial` status (done as far as it can go without the
/// user) and the `note` a `partial` or `blocked` step carries — what is left,
/// and how to unblock it. `status`'s CHECK has to grow, which means a table
/// rebuild; the table's own indexes and triggers are recreated as they were.
fn migrate_v40_to_v41(conn: &Connection) -> Result<()> {
    let table_sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'node_plan_steps'",
        [],
        |row| row.get(0),
    )?;
    if table_sql.contains("'partial'") {
        return Ok(());
    }
    let dependents: Vec<String> = conn
        .prepare(
            "SELECT sql FROM sqlite_master
             WHERE tbl_name = 'node_plan_steps' AND type IN ('index', 'trigger')
               AND sql IS NOT NULL",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    // `node_plan_steps` is referenced by the dependency and obligation-link
    // tables, and the pragma is a no-op inside a transaction.
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE node_plan_steps_v41 (
            id           BLOB PRIMARY KEY NOT NULL,
            node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            ordinal      INTEGER NOT NULL,
            body         TEXT NOT NULL,
            status       TEXT NOT NULL CHECK (status IN
                             ('pending','ready','in_progress','implemented','verified',
                              'partial','blocked')),
            note         TEXT,
            created_at   INTEGER NOT NULL,
            updated_at   INTEGER NOT NULL,
            UNIQUE (node_id, ordinal)
        );
        INSERT INTO node_plan_steps_v41
            (id, node_id, ordinal, body, status, created_at, updated_at)
        SELECT id, node_id, ordinal, body, status, created_at, updated_at
        FROM node_plan_steps;
        DROP TABLE node_plan_steps;
        ",
    )?;
    tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
    tx.execute_batch("ALTER TABLE node_plan_steps_v41 RENAME TO node_plan_steps;")?;
    tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
    for sql in &dependents {
        tx.execute_batch(sql)?;
    }
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}

/// Plan steps: the phase whose agent does each (`active` for every step
/// written before phases); a no-op when the column is already there.
fn ensure_plan_step_phase(conn: &Connection) -> Result<()> {
    let has_phase: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('node_plan_steps') WHERE name = 'phase'",
        [],
        |row| row.get(0),
    )?;
    if !has_phase {
        conn.execute_batch(
            "ALTER TABLE node_plan_steps ADD COLUMN phase TEXT NOT NULL DEFAULT 'active'
                 CHECK (phase IN ('active', 'verifying', 'merged', 'released'));",
        )?;
    }
    Ok(())
}

/// `node_obligations.acts_in`: where an obligation is acted on, which
/// defaults to `active` (it is built). A no-op when the column is there.
/// A `verification` value in `phase` (an obligation phase that briefly
/// existed) was really this: it becomes a design obligation acting in
/// `verifying`.
fn ensure_obligation_acts_in(conn: &Connection) -> Result<()> {
    let has: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('node_obligations') WHERE name = 'acts_in'",
        [],
        |row| row.get(0),
    )?;
    if !has {
        conn.execute_batch(
            &format!(
                "ALTER TABLE node_obligations ADD COLUMN acts_in TEXT NOT NULL DEFAULT 'active'
                 {};",
                crate::outline::repos::obligations::ACTS_IN_CHECK
            ),
        )?;
    }
    conn.execute_batch(
        "UPDATE node_obligations SET acts_in = 'verifying', phase = 'design'
         WHERE phase = 'verification';",
    )?;
    Ok(())
}

/// Plan steps: the `reason` a `partial` or `blocked` step needs the user
/// (`HandoffReason`, as JSON). Steps handed back before this keep their note
/// and have no reason.
fn migrate_v41_to_v42(conn: &Connection) -> Result<()> {
    let has_reason: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('node_plan_steps') WHERE name = 'reason'",
        [],
        |row| row.get(0),
    )?;
    if !has_reason {
        conn.execute_batch("ALTER TABLE node_plan_steps ADD COLUMN reason TEXT;")?;
    }
    Ok(())
}

/// `review_findings`: what a review conversation's agent found in a node's
/// change, and the response each gets (`crate::review`).
fn migrate_v43_to_v44(conn: &Connection) -> Result<()> {
    conn.execute_batch(crate::review::CREATE_TABLE_V116)?;
    Ok(())
}

/// `obligation_verdicts`: what verification found for each obligation it
/// exercised, kept as a history (`crate::verification`).
fn migrate_v48_to_v49(conn: &Connection) -> Result<()> {
    conn.execute_batch(crate::verification::CREATE_TABLE)?;
    Ok(())
}

/// `node_obligations.code_only` (the reason an obligation is checked in the
/// code alone; NULL means live), and `obligation_verdicts.method` / `ran`
/// (how a verdict was reached and what was run). Idempotent.
fn migrate_v99_to_v100(conn: &Connection) -> Result<()> {
    let has_column = |table: &str, column: &str| -> Result<bool> {
        Ok(conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info(?1) WHERE name = ?2",
            rusqlite::params![table, column],
            |row| row.get(0),
        )?)
    };
    if !has_column("node_obligations", "code_only")? {
        conn.execute_batch("ALTER TABLE node_obligations ADD COLUMN code_only TEXT;")?;
    }
    if !has_column("obligation_verdicts", "method")? {
        conn.execute_batch(
            "ALTER TABLE obligation_verdicts ADD COLUMN method TEXT
                 CHECK (method IS NULL OR method IN ('live', 'local-data', 'static', 'unit'));",
        )?;
    }
    if !has_column("obligation_verdicts", "ran")? {
        conn.execute_batch("ALTER TABLE obligation_verdicts ADD COLUMN ran TEXT;")?;
    }
    Ok(())
}

/// `lifecycle_baselines`: each node's obligations and plan as they stood
/// when it entered `ready` (`crate::lifecycle_baseline`).
fn migrate_v49_to_v50(conn: &Connection) -> Result<()> {
    conn.execute_batch(crate::lifecycle_baseline::CREATE_TABLE)?;
    Ok(())
}

/// `conversation_actions` records every node, obligation, and plan-step
/// change, not only a conversation's: `conversation_id` becomes nullable and
/// `source` says who wrote a row outside a conversation (the fleet writer's
/// actor, e.g. `user` for a direct edit). Dropping `NOT NULL` means a table
/// rebuild; ids are copied as-is so `reverses` / `reversed_by` still line up.
fn migrate_v50_to_v51(conn: &Connection) -> Result<()> {
    let present = conn
        .prepare("SELECT 1 FROM pragma_table_info('conversation_actions') WHERE name = 'source'")?
        .exists([])?;
    if present {
        return Ok(());
    }
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
    tx.execute_batch(
        "DROP INDEX IF EXISTS conversation_actions_conv;
         DROP INDEX IF EXISTS conversation_actions_entity;
         ALTER TABLE conversation_actions RENAME TO conversation_actions_v50;",
    )?;
    tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
    tx.execute_batch(
        "
        CREATE TABLE conversation_actions (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            conversation_id BLOB REFERENCES conversations(id) ON DELETE CASCADE,
            source          TEXT NOT NULL DEFAULT 'conversation',
            turn_seq        INTEGER NOT NULL,
            actor           TEXT NOT NULL CHECK (actor IN ('agent','user')),
            kind            TEXT NOT NULL
                CHECK (kind IN ('create','edit','move','delete','reverse')),
            entity          TEXT NOT NULL CHECK (entity IN ('node','obligation','plan_step')),
            entity_id       BLOB NOT NULL,
            node_id         BLOB,
            mutation        TEXT NOT NULL,
            before          TEXT,
            after           TEXT,
            archive_id      BLOB,
            reverses        INTEGER REFERENCES conversation_actions(id),
            reversed_by     INTEGER REFERENCES conversation_actions(id),
            at              INTEGER NOT NULL,
            CHECK ((conversation_id IS NOT NULL) = (source = 'conversation'))
        );
        INSERT INTO conversation_actions
            (id, conversation_id, source, turn_seq, actor, kind, entity, entity_id, node_id,
             mutation, before, after, archive_id, reverses, reversed_by, at)
        SELECT id, conversation_id, 'conversation', turn_seq, actor, kind, entity, entity_id,
             node_id, mutation, before, after, archive_id, reverses, reversed_by, at
        FROM conversation_actions_v50;
        DROP TABLE conversation_actions_v50;
        CREATE INDEX conversation_actions_conv
            ON conversation_actions(conversation_id, id);
        CREATE INDEX conversation_actions_entity
            ON conversation_actions(entity_id);
        ",
    )?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}

/// Conversation actions and flags may be about a node's capabilities
/// (`entity = 'capabilities'`). Widening a CHECK means a rebuild; each table
/// is recreated from its own stored definition with only the entity list
/// changed, and its rows (ids included) copied across.
fn migrate_v55_to_v56(conn: &Connection) -> Result<()> {
    const OLD: &str = "'node','obligation','plan_step')";
    const NEW: &str = "'node','obligation','plan_step','capabilities')";
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    for table in ["conversation_actions", "conversation_flags"] {
        let Some(sql) = tx
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        else {
            continue;
        };
        if !sql.contains(OLD) {
            continue;
        }
        let indexes: Vec<(String, String)> = tx
            .prepare(
                "SELECT name, sql FROM sqlite_master
                 WHERE type = 'index' AND tbl_name = ?1 AND sql IS NOT NULL",
            )?
            .query_map([table], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let old = format!("{table}_v55");
        for (name, _) in &indexes {
            tx.execute_batch(&format!("DROP INDEX IF EXISTS {name};"))?;
        }
        tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
        tx.execute_batch(&format!("ALTER TABLE {table} RENAME TO {old};"))?;
        tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
        tx.execute_batch(&sql.replace(OLD, NEW))?;
        tx.execute_batch(&format!("INSERT INTO {table} SELECT * FROM {old}; DROP TABLE {old};"))?;
        for (_, index) in &indexes {
            tx.execute_batch(index)?;
        }
    }
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}

/// `incoming_changes`: recorded changes a node inherits (an ancestor's
/// constraint, later a referenced component) and has not yet been checked
/// against. See `doc/conversation/incoming-changes.md` §4.
fn migrate_v51_to_v52(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS incoming_changes (
            node_id     BLOB NOT NULL,
            action_id   INTEGER NOT NULL,
            via         TEXT NOT NULL CHECK (via IN ('ancestor','reference')),
            source_node BLOB NOT NULL,
            queued_at   INTEGER NOT NULL,
            PRIMARY KEY (node_id, action_id)
        );
        CREATE INDEX IF NOT EXISTS incoming_changes_node ON incoming_changes(node_id);
        CREATE INDEX IF NOT EXISTS incoming_changes_action ON incoming_changes(action_id);",
    )?;
    Ok(())
}

/// `conversations.opening_context`: the context the conversation's first
/// turn sent, so the view can hand it to the user.
fn migrate_v44_to_v45(conn: &Connection) -> Result<()> {
    let present = conn
        .prepare(
            "SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'opening_context'",
        )?
        .exists([])?;
    if !present {
        conn.execute_batch("ALTER TABLE conversations ADD COLUMN opening_context TEXT;")?;
    }
    Ok(())
}

/// The context a conversation's first turn sent, in a table of its own.
///
/// It was `conversations.opening_context` (v45), up to ~50 KB on a row that
/// changes all the time: every later update copied it into the sync log
/// (`old_row`) and sent it again in the feed. A row here is written once.
pub const CONVERSATION_OPENINGS: &str = "
    CREATE TABLE IF NOT EXISTS conversation_openings (
        conversation_id BLOB PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
        context         TEXT NOT NULL
    );";

/// `conversations.opening_context` becomes `conversation_openings`. The copy
/// is not logged (that table's sync triggers come later, from
/// `crate::sync::install`): every store makes the same rows from its own
/// conversations, and logging them would send each context once more.
fn migrate_v96_to_v97(conn: &Connection) -> Result<()> {
    conn.execute_batch(CONVERSATION_OPENINGS)?;
    let present = conn
        .prepare("SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'opening_context'")?
        .exists([])?;
    if present {
        // The sync triggers name every column, and `DROP COLUMN` refuses
        // while any trigger does; `crate::sync::install` recreates them.
        conn.execute_batch(
            "INSERT OR IGNORE INTO conversation_openings (conversation_id, context)
                 SELECT id, opening_context FROM conversations WHERE opening_context IS NOT NULL;
             DROP TRIGGER IF EXISTS trg_sync_conversations_insert;
             DROP TRIGGER IF EXISTS trg_sync_conversations_update;
             DROP TRIGGER IF EXISTS trg_sync_conversations_delete;
             ALTER TABLE conversations DROP COLUMN opening_context;",
        )?;
    }
    Ok(())
}

/// Review findings: the `rejected` status (the fix agent's pushback). The
/// status CHECK has to grow, which means a table rebuild; nothing references
/// `review_findings`, so it is renamed aside and copied back.
fn migrate_v45_to_v46(conn: &Connection) -> Result<()> {
    let table_sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'review_findings'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(table_sql) = table_sql else {
        conn.execute_batch(crate::review::CREATE_TABLE_V116)?;
        return Ok(());
    };
    if table_sql.contains("'rejected'") {
        return Ok(());
    }
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
    tx.execute_batch(
        "DROP INDEX IF EXISTS idx_review_findings_node;
         ALTER TABLE review_findings RENAME TO review_findings_v45;",
    )?;
    tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
    tx.execute_batch(crate::review::CREATE_TABLE_V116)?;
    tx.execute_batch(
        "INSERT INTO review_findings
             (id, node_id, conversation_id, seq, severity, file, line, summary, detail,
              status, response, created_at, updated_at)
         SELECT id, node_id, conversation_id, seq, severity, file, line, summary, detail,
              status, response, created_at, updated_at
         FROM review_findings_v45;
         DROP TABLE review_findings_v45;",
    )?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}

/// Plan steps: the `failed` status (verification found the step not done)
/// and `node_plan_step_notes`, every note a step has been given, oldest
/// first. The step's own `note` stays its current one; the history is what
/// shows a step that has failed, or been handed back, more than once.
/// `status`'s CHECK has to grow, which means a table rebuild, as in v41.
fn migrate_v42_to_v43(conn: &Connection) -> Result<()> {
    let table_sql: String = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'node_plan_steps'",
        [],
        |row| row.get(0),
    )?;
    if !table_sql.contains("'failed'") {
        let dependents: Vec<String> = conn
            .prepare(
                "SELECT sql FROM sqlite_master
                 WHERE tbl_name = 'node_plan_steps' AND type IN ('index', 'trigger')
                   AND sql IS NOT NULL",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "
            CREATE TABLE node_plan_steps_v43 (
                id           BLOB PRIMARY KEY NOT NULL,
                node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                ordinal      INTEGER NOT NULL,
                body         TEXT NOT NULL,
                status       TEXT NOT NULL CHECK (status IN
                                 ('pending','ready','in_progress','implemented','verified',
                                  'failed','partial','blocked')),
                note         TEXT,
                created_at   INTEGER NOT NULL,
                updated_at   INTEGER NOT NULL,
                reason       TEXT,
                UNIQUE (node_id, ordinal)
            );
            INSERT INTO node_plan_steps_v43
                (id, node_id, ordinal, body, status, note, created_at, updated_at, reason)
            SELECT id, node_id, ordinal, body, status, note, created_at, updated_at, reason
            FROM node_plan_steps;
            DROP TABLE node_plan_steps;
            ",
        )?;
        tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
        tx.execute_batch("ALTER TABLE node_plan_steps_v43 RENAME TO node_plan_steps;")?;
        tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
        for sql in &dependents {
            tx.execute_batch(sql)?;
        }
        tx.commit()?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    }
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS node_plan_step_notes (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            step_id    BLOB NOT NULL REFERENCES node_plan_steps(id) ON DELETE CASCADE,
            status     TEXT NOT NULL,
            body       TEXT NOT NULL,
            created_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_node_plan_step_notes_step
            ON node_plan_step_notes(step_id, id);
        INSERT INTO node_plan_step_notes (step_id, status, body, created_at)
        SELECT id, status, note, updated_at FROM node_plan_steps
        WHERE note IS NOT NULL AND note != ''
          AND NOT EXISTS (SELECT 1 FROM node_plan_step_notes n WHERE n.step_id = node_plan_steps.id);
        ",
    )?;
    Ok(())
}

/// Conversation log: conversations (each about one focus), their turns, the
/// outline actions made during them (with enough state to reverse each one),
/// and the per-conversation unsure flags. See `crate::conversation`.
fn migrate_v35_to_v36(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS conversations (
            id               BLOB PRIMARY KEY,
            focus_kind       TEXT NOT NULL
                CHECK (focus_kind IN ('project','node','obligation','plan_step')),
            focus_id         BLOB,
            focus_node_id    BLOB,
            agent_session_id TEXT,
            session_name     TEXT,
            platform         TEXT,
            model            TEXT,
            effort           TEXT,
            created_at       INTEGER NOT NULL,
            updated_at       INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS conversations_focus
            ON conversations(focus_kind, focus_id, updated_at);

        CREATE TABLE IF NOT EXISTS conversation_turns (
            id              BLOB PRIMARY KEY,
            conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            seq             INTEGER NOT NULL,
            role            TEXT NOT NULL CHECK (role IN ('user','agent','error','rotation')),
            body            TEXT NOT NULL DEFAULT '',
            sent_context    TEXT,
            created_at      INTEGER NOT NULL,
            UNIQUE (conversation_id, seq)
        );

        CREATE TABLE IF NOT EXISTS conversation_actions (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            turn_seq        INTEGER NOT NULL,
            actor           TEXT NOT NULL CHECK (actor IN ('agent','user')),
            kind            TEXT NOT NULL
                CHECK (kind IN ('create','edit','move','delete','reverse')),
            entity          TEXT NOT NULL CHECK (entity IN ('node','obligation','plan_step')),
            entity_id       BLOB NOT NULL,
            node_id         BLOB,
            mutation        TEXT NOT NULL,
            before          TEXT,
            after           TEXT,
            archive_id      BLOB,
            reverses        INTEGER REFERENCES conversation_actions(id),
            reversed_by     INTEGER REFERENCES conversation_actions(id),
            at              INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS conversation_actions_conv
            ON conversation_actions(conversation_id, id);
        CREATE INDEX IF NOT EXISTS conversation_actions_entity
            ON conversation_actions(entity_id);

        CREATE TABLE IF NOT EXISTS conversation_flags (
            conversation_id BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
            entity          TEXT NOT NULL CHECK (entity IN ('node','obligation','plan_step')),
            entity_id       BLOB NOT NULL,
            reason          TEXT NOT NULL,
            flagged_at      INTEGER NOT NULL,
            PRIMARY KEY (conversation_id, entity, entity_id)
        );
        ",
    )?;
    Ok(())
}

/// Collapse `agent_runs.runtime_status` from its old 5 values down to the
/// 2 the app actually writes now: `active` (was `starting`/`processing`/
/// `waiting`/`blocked`) and `not_running` (unchanged — the "done" state).
/// The finer-grained states now live only in `tod_agent::EngagementState`,
/// computed live and never persisted (nothing durable needs them: on a fresh
/// process start there's no live connection to ask, only "should tod try to
/// reconnect, or is this done").
///
/// A full table rebuild, not just a data `UPDATE`: SQLite can't narrow a
/// CHECK constraint in place, and the old constraint only permitted the 5
/// original values — so `'active'` has to come in via a new table, the same
/// rename-dance `migrate_v29_to_v30`'s agent_runs rebuild uses.
fn migrate_v32_to_v33(conn: &Connection) -> Result<()> {
    let rename = |from: &str, to: &str| -> Result<()> {
        conn.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to};"))?;
        Ok(())
    };
    conn.execute_batch(
        "
        PRAGMA foreign_keys=OFF;
        CREATE TABLE agent_runs_v33 (
            id TEXT PRIMARY KEY NOT NULL,
            node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            run_number INTEGER NOT NULL,
            runtime_status TEXT NOT NULL CHECK(runtime_status IN ('active', 'not_running')),
            started_at INTEGER NOT NULL,
            ended_at INTEGER,
            reconnect_pid INTEGER,
            reconnect_birth_token INTEGER,
            run_kind TEXT NOT NULL DEFAULT 'auto'
                CHECK(run_kind IN ('auto', 'interactive', 'terminal', 'implementation')),
            session_name TEXT,
            agent_session_id TEXT,
            platform TEXT,
            model TEXT,
            effort TEXT,
            location TEXT NOT NULL DEFAULT 'local_window',
            cached_transcript TEXT,
            transcript_fingerprint TEXT,
            UNIQUE(node_id, run_number)
        );
        INSERT INTO agent_runs_v33 (
            id, node_id, run_number, runtime_status, started_at, ended_at,
            reconnect_pid, reconnect_birth_token, run_kind, session_name, agent_session_id,
            platform, model, effort, location, cached_transcript, transcript_fingerprint
        )
        SELECT id, node_id, run_number,
               CASE WHEN runtime_status IN ('starting', 'processing', 'waiting', 'blocked')
                    THEN 'active' ELSE 'not_running' END,
               started_at, ended_at, reconnect_pid, reconnect_birth_token, run_kind,
               session_name, agent_session_id, platform, model, effort, location,
               cached_transcript, transcript_fingerprint
        FROM agent_runs;
        DROP INDEX IF EXISTS idx_agent_runs_node_id;
        DROP TABLE agent_runs;
        ",
    )?;
    rename("agent_runs_v33", "agent_runs")?;
    conn.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS idx_agent_runs_node_id ON agent_runs(node_id);
        PRAGMA foreign_keys=ON;
        ",
    )?;
    Ok(())
}

/// Drop `transcript_turns`: nothing has written or read it since
/// `cached_transcript` replaced turn-by-turn recording (agent runs now cache
/// their transcript once, on completion, fetched from the agent itself).
fn migrate_v31_to_v32(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_transcript_turns_run_id;
         DROP TABLE IF EXISTS transcript_turns;",
    )?;
    Ok(())
}

/// Cache a run's transcript on the row itself once it reaches `Done`, plus a
/// cheap fingerprint of the last thing seen (see `tod_agent::claude_transcript_fingerprint`)
/// so a later touch can tell "did this move since we cached it" without
/// re-fetching. Nothing populates these yet — this just adds the columns.
fn migrate_v30_to_v31(conn: &Connection) -> Result<()> {
    let has_column = |column: &str| -> Result<bool> {
        Ok(conn
            .prepare(&format!(
                "SELECT 1 FROM pragma_table_info('agent_runs') WHERE name = ?1"
            ))?
            .exists([column])?)
    };
    if !has_column("cached_transcript")? {
        conn.execute_batch("ALTER TABLE agent_runs ADD COLUMN cached_transcript TEXT;")?;
    }
    if !has_column("transcript_fingerprint")? {
        conn.execute_batch("ALTER TABLE agent_runs ADD COLUMN transcript_fingerprint TEXT;")?;
    }
    Ok(())
}

fn migrate_v28_to_v29(conn: &Connection) -> Result<()> {
    const NOW: &str = "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)";
    let table_exists = |name: &str| -> Result<bool> {
        Ok(conn
            .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?
            .exists([name])?)
    };
    let column_exists = |table: &str, column: &str| -> Result<bool> {
        Ok(conn
            .prepare(&format!(
                "SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"
            ))?
            .exists([column])?)
    };
    let has_configs = table_exists("agent_configs")?;
    let runs_need_rebuild = has_configs && column_exists("agent_runs", "agent_config_id")?;
    let shells_need_rebuild = has_configs && column_exists("shell_sessions", "agent_config_id")?;
    let has_notification_agents = table_exists("notification_agents")?;
    let interviews_need_rebuild = column_exists("interview_sessions", "agent_config_id")?;

    // Several rebuilt tables are FK parents or children; enforcement must be
    // off before the transaction opens (the pragma is a no-op inside one).
    conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    let tx = conn.unchecked_transaction()?;
    let rename = |from: &str, to: &str| -> Result<()> {
        tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
        tx.execute_batch(&format!("ALTER TABLE {from} RENAME TO {to};"))?;
        tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
        Ok(())
    };

    // ── 1. Capability CHECKs gain 'files' and 'ticket' ──
    tx.execute_batch(
        "
        CREATE TABLE node_capabilities_v29 (
            node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            capability  TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags', 'files', 'ticket')),
            enabled_at  INTEGER NOT NULL,
            PRIMARY KEY (node_id, capability)
        );
        INSERT INTO node_capabilities_v29 SELECT node_id, capability, enabled_at FROM node_capabilities;
        DROP TABLE node_capabilities;
        ",
    )?;
    rename("node_capabilities_v29", "node_capabilities")?;
    tx.execute_batch(
        "
        CREATE TABLE capability_archives_v29 (
            id              BLOB PRIMARY KEY NOT NULL,
            node_id         BLOB NOT NULL,
            capability      TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags', 'files', 'ticket')),
            archived_at     INTEGER NOT NULL,
            payload         TEXT NOT NULL
        );
        INSERT INTO capability_archives_v29 SELECT id, node_id, capability, archived_at, payload FROM capability_archives;
        DROP INDEX IF EXISTS idx_capability_archives_node;
        DROP TABLE capability_archives;
        ",
    )?;
    rename("capability_archives_v29", "capability_archives")?;
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_capability_archives_node ON capability_archives(node_id, archived_at);",
    )?;

    // ── 2. Files / Agent capability tables ──
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS node_files (
            node_id               BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            use_worktree          INTEGER NOT NULL DEFAULT 0,
            worktree_path         TEXT,
            worktree_lease_id     TEXT,
            worktree_lease_holder TEXT,
            updated_at            INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS node_agent (
            node_id     BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            platform    TEXT,
            model       TEXT,
            effort      TEXT,
            updated_at  INTEGER NOT NULL
        );
        ",
    )?;

    // ── 3. One config per node → node_files / node_agent / node_fields.repo ──
    if has_configs {
        tx.execute_batch(&format!(
            "
            CREATE TEMP TABLE v29_chosen_config AS
            SELECT node_id, work_directory, use_worktree, worktree_path, worktree_lease_id,
                   worktree_lease_holder, platform, model, effort
            FROM (
                SELECT c.*, ROW_NUMBER() OVER (
                    PARTITION BY c.node_id
                    ORDER BY (c.mode = 'interview'),
                             COALESCE((SELECT MAX(COALESCE(r.ended_at, r.started_at))
                                       FROM agent_runs r WHERE r.agent_config_id = c.id), 0) DESC,
                             c.created_at DESC
                ) AS rn
                FROM agent_configs c
                WHERE c.node_id IN (SELECT id FROM nodes)
            )
            WHERE rn = 1;

            INSERT OR IGNORE INTO node_files
                (node_id, use_worktree, worktree_path, worktree_lease_id, worktree_lease_holder, updated_at)
            SELECT node_id, use_worktree, NULLIF(TRIM(COALESCE(worktree_path, '')), ''),
                   worktree_lease_id, worktree_lease_holder, {NOW}
            FROM v29_chosen_config;

            INSERT OR IGNORE INTO node_agent (node_id, platform, model, effort, updated_at)
            SELECT node_id, platform, model, effort, {NOW} FROM v29_chosen_config;

            INSERT OR IGNORE INTO node_fields (node_id, linked_prs, updated_at)
            SELECT node_id, '[]', {NOW} FROM v29_chosen_config;

            UPDATE node_fields
            SET repo = (SELECT c.work_directory FROM v29_chosen_config c WHERE c.node_id = node_fields.node_id)
            WHERE COALESCE(TRIM(repo), '') = ''
              AND node_id IN (SELECT node_id FROM v29_chosen_config
                              WHERE COALESCE(TRIM(work_directory), '') != '');

            INSERT OR IGNORE INTO node_capabilities (node_id, capability, enabled_at)
            SELECT node_id, 'files', {NOW} FROM v29_chosen_config;

            DROP TABLE v29_chosen_config;
            "
        ))?;
    }

    // ── 4. Files / Ticket for existing Agent nodes ──
    // A store replayed from here after v78 has `ticket` in place of
    // `linked_issues`.
    let has_ticket = if column_exists("node_fields", "linked_issues")? {
        "nf.linked_issues != '[]'"
    } else {
        "nf.ticket IS NOT NULL"
    };
    tx.execute_batch(&format!(
        "
        INSERT OR IGNORE INTO node_capabilities (node_id, capability, enabled_at)
        SELECT nc.node_id, 'files', {NOW}
        FROM node_capabilities nc JOIN node_fields nf ON nf.node_id = nc.node_id
        WHERE nc.capability = 'agent' AND COALESCE(TRIM(nf.repo), '') != '';

        INSERT OR IGNORE INTO node_capabilities (node_id, capability, enabled_at)
        SELECT nc.node_id, 'ticket', {NOW}
        FROM node_capabilities nc JOIN node_fields nf ON nf.node_id = nc.node_id
        WHERE nc.capability = 'agent' AND ({has_ticket} OR nf.linked_prs != '[]');

        INSERT OR IGNORE INTO node_files (node_id, use_worktree, updated_at)
        SELECT node_id, 0, {NOW} FROM node_capabilities WHERE capability = 'files';

        INSERT OR IGNORE INTO node_agent (node_id, updated_at)
        SELECT node_id, {NOW} FROM node_capabilities WHERE capability = 'agent';

        INSERT OR IGNORE INTO node_fields (node_id, linked_prs, updated_at)
        SELECT node_id, '[]', {NOW} FROM node_capabilities WHERE capability IN ('files', 'ticket');
        "
    ))?;

    // ── 5. notification_agents → notification_runs (while runs still carry config ids) ──
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS notification_runs (
            notification_id TEXT NOT NULL REFERENCES notifications(id) ON DELETE CASCADE,
            agent_run_id    TEXT NOT NULL REFERENCES agent_runs(id) ON DELETE CASCADE,
            PRIMARY KEY (notification_id, agent_run_id)
        );
        ",
    )?;
    if has_notification_agents {
        if runs_need_rebuild && column_exists("notification_agents", "agent_config_id")? {
            tx.execute_batch(
                "
                INSERT OR IGNORE INTO notification_runs (notification_id, agent_run_id)
                SELECT na.notification_id,
                       (SELECT r.id FROM agent_runs r WHERE r.agent_config_id = na.agent_config_id
                        ORDER BY r.run_number DESC LIMIT 1)
                FROM notification_agents na
                WHERE EXISTS (SELECT 1 FROM agent_runs r WHERE r.agent_config_id = na.agent_config_id);
                ",
            )?;
        }
        tx.execute_batch("DROP TABLE notification_agents;")?;
    }

    // ── 6. agent_runs keyed by node ──
    if runs_need_rebuild {
        tx.execute_batch(
            "
            CREATE TABLE agent_runs_v29 (
                id TEXT PRIMARY KEY NOT NULL,
                node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                run_number INTEGER NOT NULL,
                runtime_status TEXT NOT NULL CHECK(runtime_status IN (
                    'starting', 'processing', 'waiting', 'blocked', 'not_running'
                )),
                started_at INTEGER NOT NULL,
                ended_at INTEGER,
                reconnect_pid INTEGER,
                reconnect_birth_token INTEGER,
                run_kind TEXT NOT NULL DEFAULT 'auto'
                    CHECK(run_kind IN ('auto', 'interactive', 'terminal', 'implementation')),
                session_name TEXT,
                agent_session_id TEXT,
                platform TEXT,
                model TEXT,
                effort TEXT,
                UNIQUE(node_id, run_number)
            );
            INSERT INTO agent_runs_v29 (
                id, node_id, run_number, runtime_status, started_at, ended_at,
                reconnect_pid, reconnect_birth_token, run_kind, session_name, agent_session_id,
                platform, model, effort
            )
            SELECT r.id, c.node_id,
                   ROW_NUMBER() OVER (PARTITION BY c.node_id ORDER BY r.started_at, r.id),
                   r.runtime_status, r.started_at, r.ended_at, r.reconnect_pid,
                   r.reconnect_birth_token, r.run_kind, r.session_name, r.agent_session_id,
                   c.platform, c.model, c.effort
            FROM agent_runs r
            JOIN agent_configs c ON c.id = r.agent_config_id
            WHERE c.node_id IN (SELECT id FROM nodes);
            DELETE FROM notification_runs WHERE agent_run_id NOT IN (SELECT id FROM agent_runs_v29);
            DROP INDEX IF EXISTS idx_agent_runs_config_id;
            DROP TABLE agent_runs;
            ",
        )?;
        rename("agent_runs_v29", "agent_runs")?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_agent_runs_node_id ON agent_runs(node_id);",
        )?;
    }

    // ── 7. shell_sessions keyed by node ──
    if shells_need_rebuild {
        tx.execute_batch(
            "
            CREATE TABLE shell_sessions_v29 (
                id TEXT PRIMARY KEY NOT NULL,
                node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                reconnect_pid INTEGER,
                reconnect_birth_token INTEGER,
                label_number INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO shell_sessions_v29 (id, node_id, reconnect_pid, reconnect_birth_token, label_number)
            SELECT s.id, c.node_id, s.reconnect_pid, s.reconnect_birth_token,
                   ROW_NUMBER() OVER (PARTITION BY c.node_id ORDER BY s.label_number, s.id)
            FROM shell_sessions s
            JOIN agent_configs c ON c.id = s.agent_config_id
            WHERE c.node_id IN (SELECT id FROM nodes);
            DROP INDEX IF EXISTS idx_shell_sessions_config_id;
            DROP TABLE shell_sessions;
            ",
        )?;
        rename("shell_sessions_v29", "shell_sessions")?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_shell_sessions_node_id ON shell_sessions(node_id);",
        )?;
    }

    // ── 8. interview_sessions without agent_config_id ──
    if interviews_need_rebuild {
        tx.execute_batch(
            "
            CREATE TABLE interview_sessions_v29 (
                id                   BLOB PRIMARY KEY NOT NULL,
                node_id              BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                display_name         TEXT NOT NULL,
                status               TEXT NOT NULL CHECK (status IN ('active', 'archived', 'complete')),
                phase                TEXT NOT NULL,
                session_id           TEXT,
                scratchpad_path      TEXT,
                created_at           INTEGER NOT NULL,
                updated_at           INTEGER NOT NULL,
                question_maker_state TEXT NOT NULL DEFAULT 'idle',
                exhausted_reason     TEXT
            );
            INSERT INTO interview_sessions_v29 (
                id, node_id, display_name, status, phase, session_id, scratchpad_path,
                created_at, updated_at, question_maker_state, exhausted_reason
            )
            SELECT id, node_id, display_name, status, phase, session_id, scratchpad_path,
                   created_at, updated_at, question_maker_state, exhausted_reason
            FROM interview_sessions;
            DROP INDEX IF EXISTS idx_interview_sessions_node;
            DROP TABLE interview_sessions;
            ",
        )?;
        rename("interview_sessions_v29", "interview_sessions")?;
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_interview_sessions_node ON interview_sessions(node_id, status);",
        )?;
    }

    // ── 9. Drop action configs ──
    if has_configs {
        tx.execute_batch(
            "
            DROP INDEX IF EXISTS idx_agent_configs_node_id;
            DROP TABLE agent_configs;
            ",
        )?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '29')",
        [],
    )?;
    tx.commit()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    Ok(())
}

/// Allow 'summary' as a `node_extra_content.content_type`. `tod-cli content set
/// --type summary` always accepted it, but the table refused every write, so no
/// node ever had one. Rebuilding the table drops its change-log triggers; they
/// are recreated as `migrate_v14_to_v15` defined them.
fn migrate_v27_to_v28(conn: &Connection) -> Result<()> {
    const NOW: &str = "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)";
    const ACTOR: &str = "COALESCE((SELECT actor FROM interview_actor WHERE id = 1), 'user')";
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(&format!(
        "
        CREATE TABLE node_extra_content_v28 (
            id           BLOB PRIMARY KEY NOT NULL,
            node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            content_type TEXT NOT NULL CHECK (content_type IN ('goal', 'design', 'plan', 'notes', 'details', 'summary')),
            body         TEXT NOT NULL DEFAULT '',
            updated_at   INTEGER NOT NULL,
            UNIQUE (node_id, content_type)
        );
        INSERT INTO node_extra_content_v28 (id, node_id, content_type, body, updated_at)
        SELECT id, node_id, content_type, body, updated_at FROM node_extra_content;
        DROP TABLE node_extra_content;
        ALTER TABLE node_extra_content_v28 RENAME TO node_extra_content;

        CREATE TRIGGER IF NOT EXISTS trg_ic_content_insert AFTER INSERT ON node_extra_content BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'content', NEW.id, 'insert', NULL, {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_content_update AFTER UPDATE ON node_extra_content
        WHEN OLD.body IS NOT NEW.body BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'content', NEW.id, 'update',
                CASE WHEN length(NEW.body) > length(OLD.body)
                        AND substr(NEW.body, 1, length(OLD.body)) = OLD.body
                    THEN 'append:' || length(CAST(OLD.body AS BLOB)) ELSE 'body' END,
                {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_content_delete AFTER DELETE ON node_extra_content BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (OLD.node_id, 'content', OLD.id, 'delete', NULL, {ACTOR}, {NOW});
        END;
        "
    ))?;
    tx.commit()?;
    Ok(())
}

/// Obligation deletes and edits keep the row they replaced: `interview_changes`
/// gains `prior`, the old row as JSON (everything but the ids, which the change
/// row already carries), so a deleted or reworded obligation can be restored
/// through `OutlineMutation::RestoreObligation`. Change-log trimming keeps these
/// rows for `OBLIGATION_SNAPSHOT_RETENTION_MS` (see `interview::trim_changes`).
fn migrate_v26_to_v27(conn: &Connection) -> Result<()> {
    const NOW: &str = "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)";
    const ACTOR: &str = "COALESCE((SELECT actor FROM interview_actor WHERE id = 1), 'user')";
    let has_prior: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('interview_changes') WHERE name = 'prior'")?
        .exists([])?;
    // The mark columns were dropped at v37; a replay against a newer store
    // must not name them, or every obligation edit would fail.
    let has_marks: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('node_obligations') WHERE name = 'provenance'")?
        .exists([])?;
    let marks = if has_marks {
        "'provenance', OLD.provenance,
                'attention', OLD.attention, 'attention_why', OLD.attention_why,"
    } else {
        ""
    };
    let prior = format!(
        "json_object(
                'kind', OLD.kind, 'ordinal', OLD.ordinal, 'section', OLD.section,
                'body', OLD.body, 'phase', OLD.phase, {marks}
                'visual_design_path', OLD.visual_design_path,
                'created_at', OLD.created_at, 'updated_at', OLD.updated_at)"
    );
    let tx = conn.unchecked_transaction()?;
    if !has_prior {
        tx.execute_batch("ALTER TABLE interview_changes ADD COLUMN prior TEXT;")?;
    }
    let triggers = format!(
        "
        DROP TRIGGER IF EXISTS trg_ic_obligation_update;
        DROP TRIGGER IF EXISTS trg_ic_obligation_delete;
        CREATE TRIGGER trg_ic_obligation_update AFTER UPDATE ON node_obligations
        WHEN OLD.node_id = NEW.node_id
            AND (OLD.body IS NOT NEW.body OR OLD.section IS NOT NEW.section OR OLD.kind IS NOT NEW.kind)
        BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at, prior)
            VALUES (NEW.node_id, 'obligation', NEW.id, 'update',
                rtrim(CASE WHEN OLD.body IS NOT NEW.body THEN 'body,' ELSE '' END
                    || CASE WHEN OLD.section IS NOT NEW.section THEN 'section,' ELSE '' END
                    || CASE WHEN OLD.kind IS NOT NEW.kind THEN 'kind,' ELSE '' END, ','),
                {ACTOR}, {NOW}, {prior});
        END;
        CREATE TRIGGER trg_ic_obligation_delete AFTER DELETE ON node_obligations BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at, prior)
            VALUES (OLD.node_id, 'obligation', OLD.id, 'delete', NULL, {ACTOR}, {NOW}, {prior});
        END;
        "
    );
    tx.execute_batch(&triggers)?;
    tx.commit()?;
    Ok(())
}

/// Columns `nodes` carries at v25. `migrate_v25_to_v26` refuses to rebuild the
/// table if it finds anything else, rather than silently dropping it the way
/// the original `migrate_v22_to_v23` dropped `managed`.
const NODES_V25_COLUMNS: [&str; 8] = [
    "id",
    "slug",
    "title",
    "kind",
    "ref_target_id",
    "created_at",
    "updated_at",
    "managed",
];

/// Reference nodes are gone — a node now points at another by writing
/// `[[slug]]` inline in obligation text, which needs no schema. Rebuilds
/// `nodes` without `kind` / `ref_target_id`: any existing reference node
/// simply becomes a normal node (same id, so its title, slug, children, and
/// every other row keyed on it are kept). `list_health_issues` only ever
/// recorded reference loops, so it goes too.
fn migrate_v25_to_v26(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('nodes')")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let has_kind = columns.iter().any(|c| c == "kind");
    if has_kind {
        if let Some(unknown) = columns
            .iter()
            .find(|c| !NODES_V25_COLUMNS.contains(&c.as_str()))
        {
            anyhow::bail!(
                "nodes has unexpected column `{unknown}`; refusing to rebuild it and drop that data"
            );
        }
        // Same FK constraint as migrate_v22_to_v23: `nodes` is referenced by
        // many tables, and the pragma is a no-op inside a transaction.
        conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    }
    let tx = conn.unchecked_transaction()?;
    if has_kind {
        tx.execute_batch(
            "
            CREATE TABLE nodes_v26 (
                id              BLOB PRIMARY KEY NOT NULL,
                slug            TEXT NOT NULL UNIQUE CHECK (length(slug) <= 40),
                title           TEXT NOT NULL,
                created_at      INTEGER NOT NULL,
                updated_at      INTEGER NOT NULL,
                managed         INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO nodes_v26 (id, slug, title, created_at, updated_at, managed)
                SELECT id, slug, title, created_at, updated_at, managed FROM nodes;
            DROP INDEX IF EXISTS idx_nodes_slug_folded;
            DROP INDEX IF EXISTS idx_nodes_ref_target;
            DROP TABLE nodes;
            ",
        )?;
        tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
        tx.execute_batch("ALTER TABLE nodes_v26 RENAME TO nodes;")?;
        tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
        tx.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_nodes_slug_folded ON nodes(lower(slug));",
        )?;
    }
    tx.execute_batch(
        "
        DROP INDEX IF EXISTS idx_list_health_open;
        DROP TABLE IF EXISTS list_health_issues;
        ",
    )?;
    tx.commit()?;
    if has_kind {
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    }
    Ok(())
}

/// Drafting (v3): obligation provenance and attention, the dump / choice /
/// change-summary record, and the `drafter` agent-session role. Every step
/// checks before it acts, so the migration is safe to run again under a
/// different version number.
fn migrate_v24_to_v25(conn: &Connection) -> Result<()> {
    let has_column = |table: &str, column: &str| -> Result<bool> {
        Ok(conn
            .prepare(&format!(
                "SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"
            ))?
            .exists([column])?)
    };
    let has_provenance = has_column("node_obligations", "provenance")?;
    let has_attention = has_column("node_obligations", "attention")?;
    let has_attention_why = has_column("node_obligations", "attention_why")?;
    let sessions_sql: String = conn.query_row(
        "SELECT COALESCE((SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'interview_agent_sessions'), '')",
        [],
        |row| row.get(0),
    )?;
    let rebuild_sessions = !sessions_sql.is_empty() && !sessions_sql.contains("'drafter'");

    let tx = conn.unchecked_transaction()?;
    if !has_provenance {
        tx.execute_batch(
            "ALTER TABLE node_obligations ADD COLUMN provenance TEXT NOT NULL DEFAULT 'agent'
                CHECK (provenance IN ('agent', 'user'));",
        )?;
    }
    if !has_attention {
        tx.execute_batch(
            "ALTER TABLE node_obligations ADD COLUMN attention TEXT
                CHECK (attention IN ('low', 'medium', 'high'));",
        )?;
    }
    if !has_attention_why {
        tx.execute_batch("ALTER TABLE node_obligations ADD COLUMN attention_why TEXT;")?;
    }
    if !has_provenance {
        tx.execute(
            "UPDATE node_obligations SET attention = 'medium', attention_why = ?1
             WHERE provenance = 'agent' AND attention IS NULL",
            ["Written before drafting v3"],
        )?;
    }
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS drafting_dumps (
            id              BLOB PRIMARY KEY NOT NULL,
            seq             INTEGER NOT NULL UNIQUE,
            target_node_id  BLOB REFERENCES nodes(id) ON DELETE SET NULL,
            body            TEXT NOT NULL,
            routing         TEXT,
            created_at      INTEGER NOT NULL,
            routed_at       INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_drafting_dumps_target
            ON drafting_dumps(target_node_id, routed_at);

        CREATE TABLE IF NOT EXISTS drafting_choices (
            id            BLOB PRIMARY KEY NOT NULL,
            node_id       BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            seq           INTEGER NOT NULL,
            phase         TEXT NOT NULL,
            context       TEXT,
            question      TEXT NOT NULL,
            options       TEXT NOT NULL,
            status        TEXT NOT NULL CHECK (status IN ('open', 'answered', 'delegated', 'withdrawn')),
            answer        INTEGER,
            created_at    INTEGER NOT NULL,
            answered_at   INTEGER,
            processed_at  INTEGER,
            UNIQUE (node_id, seq)
        );
        CREATE INDEX IF NOT EXISTS idx_drafting_choices_node
            ON drafting_choices(node_id, status, seq);

        CREATE TABLE IF NOT EXISTS drafting_summaries (
            id          BLOB PRIMARY KEY NOT NULL,
            node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            seq         INTEGER NOT NULL,
            body        TEXT NOT NULL,
            created_at  INTEGER NOT NULL,
            UNIQUE (node_id, seq)
        );

        CREATE TRIGGER IF NOT EXISTS trg_drafting_buildable_reset AFTER INSERT ON interview_changes
        WHEN NEW.entity = 'obligation' AND (NEW.fields IS NULL OR NEW.fields != 'provenance')
        BEGIN
            UPDATE node_gate_evaluations
               SET outcome = 'pending', detail = NULL,
                   evaluated_at = CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)
             WHERE node_id = NEW.node_id AND outcome != 'pending'
               AND criterion_id = (SELECT id FROM gate_criteria WHERE slug = 'design-planning.buildable');
        END;
        ",
    )?;
    if rebuild_sessions {
        tx.execute_batch(
            "
            CREATE TABLE interview_agent_sessions_v25 (
                id                    BLOB PRIMARY KEY NOT NULL,
                node_id               BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                interview_session_id  BLOB REFERENCES interview_sessions(id) ON DELETE SET NULL,
                phase                 TEXT NOT NULL,
                role                  TEXT NOT NULL CHECK (role IN ('question-maker', 'answer-processor', 'drafter')),
                lane                  INTEGER NOT NULL DEFAULT 0,
                agent_session_id      TEXT,
                synced_rev            INTEGER NOT NULL,
                est_tokens            INTEGER NOT NULL DEFAULT 0,
                snapshot_tokens       INTEGER NOT NULL DEFAULT 0,
                turns                 INTEGER NOT NULL DEFAULT 0,
                state                 TEXT NOT NULL CHECK (state IN ('live', 'retired')),
                created_at            INTEGER NOT NULL,
                last_turn_at          INTEGER
            );
            INSERT INTO interview_agent_sessions_v25
                SELECT id, node_id, interview_session_id, phase, role, lane, agent_session_id,
                       synced_rev, est_tokens, snapshot_tokens, turns, state, created_at, last_turn_at
                FROM interview_agent_sessions;
            DROP INDEX IF EXISTS idx_interview_agent_sessions_key;
            DROP TABLE interview_agent_sessions;
            ALTER TABLE interview_agent_sessions_v25 RENAME TO interview_agent_sessions;
            CREATE INDEX IF NOT EXISTS idx_interview_agent_sessions_key
                ON interview_agent_sessions(node_id, phase, role, state);
            ",
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Repairs stores that already ran the buggy original `migrate_v22_to_v23`,
/// which rebuilt `nodes` without carrying over the `managed` column added by
/// `migrate_v18_to_v19` — silently dropping it and breaking every query that
/// reads it (e.g. the generator/managed-node checks the tree view runs per
/// row, which made the whole node tree appear empty). Re-derives `managed`
/// from `managed_node_links`, which the buggy migration never touched, so no
/// data is lost beyond stores where the column was already gone before that
/// table could be consulted.
fn migrate_v23_to_v24(conn: &Connection) -> Result<()> {
    let has_managed: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('nodes') WHERE name = 'managed'")?
        .exists([])?;
    if has_managed {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("ALTER TABLE nodes ADD COLUMN managed INTEGER NOT NULL DEFAULT 0;")?;
    tx.execute_batch(
        "UPDATE nodes SET managed = 1
         WHERE id IN (SELECT node_id FROM managed_node_links);",
    )?;
    tx.commit()?;
    Ok(())
}

/// Slugs are now permanently immutable (assigned once at creation and never
/// regenerated on title/ticket changes, nor editable by the user), so the
/// `slug_manual` flag that used to distinguish "auto-derived" from
/// "user-overridden" slugs no longer means anything — drop the column.
fn migrate_v22_to_v23(conn: &Connection) -> Result<()> {
    let has_slug_manual: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('nodes') WHERE name = 'slug_manual'")?
        .exists([])?;
    if has_slug_manual {
        // `nodes` is the parent of several FK relationships (node_tags,
        // node_fields, node_capabilities, ...), so dropping and recreating
        // it must happen with FK enforcement off — and that pragma is a
        // documented no-op once a transaction is open, so it has to be set
        // on the connection before the transaction begins.
        conn.execute_batch("PRAGMA foreign_keys=OFF;")?;
    }
    let tx = conn.unchecked_transaction()?;
    if has_slug_manual {
        tx.execute_batch(
            "
            CREATE TABLE nodes_v23 (
                id              BLOB PRIMARY KEY NOT NULL,
                slug            TEXT NOT NULL UNIQUE CHECK (length(slug) <= 40),
                title           TEXT NOT NULL,
                kind            TEXT NOT NULL DEFAULT 'normal'
                                CHECK (kind IN ('normal', 'reference')),
                ref_target_id   BLOB REFERENCES nodes(id) ON DELETE RESTRICT,
                created_at      INTEGER NOT NULL,
                updated_at      INTEGER NOT NULL,
                managed         INTEGER NOT NULL DEFAULT 0,
                CHECK (
                    (kind = 'reference' AND ref_target_id IS NOT NULL)
                    OR (kind = 'normal' AND ref_target_id IS NULL)
                )
            );
            INSERT INTO nodes_v23 (id, slug, title, kind, ref_target_id, created_at, updated_at, managed)
                SELECT id, slug, title, kind, ref_target_id, created_at, updated_at, managed FROM nodes;
            DROP INDEX IF EXISTS idx_nodes_slug_folded;
            DROP INDEX IF EXISTS idx_nodes_ref_target;
            DROP TABLE nodes;
            ",
        )?;
        tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
        tx.execute_batch("ALTER TABLE nodes_v23 RENAME TO nodes;")?;
        tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
        tx.execute_batch(
            "
            CREATE UNIQUE INDEX IF NOT EXISTS idx_nodes_slug_folded ON nodes(lower(slug));
            CREATE INDEX IF NOT EXISTS idx_nodes_ref_target ON nodes(ref_target_id);
            ",
        )?;
    }
    tx.commit()?;
    if has_slug_manual {
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    }
    Ok(())
}

/// Move tags off the Agent capability's `node_fields` table onto their own
/// `node_tags` table, gated by a new standalone `Tags` capability — so a node
/// can carry tags independently of Agent. Nodes with non-empty tags today
/// get the Tags capability enabled so their tags stay visible after the move.
fn migrate_v21_to_v22(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;

    // ── 1. Rebuild node_capabilities / capability_archives CHECK to allow 'tags' ──
    tx.execute_batch(
        "
        CREATE TABLE node_capabilities_v22 (
            node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            capability  TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags')),
            enabled_at  INTEGER NOT NULL,
            PRIMARY KEY (node_id, capability)
        );
        INSERT INTO node_capabilities_v22 SELECT node_id, capability, enabled_at FROM node_capabilities;
        DROP TABLE node_capabilities;
        ",
    )?;
    tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
    tx.execute_batch("ALTER TABLE node_capabilities_v22 RENAME TO node_capabilities;")?;
    tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;

    tx.execute_batch(
        "
        CREATE TABLE capability_archives_v22 (
            id              BLOB PRIMARY KEY NOT NULL,
            node_id         BLOB NOT NULL,
            capability      TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator', 'tags')),
            archived_at     INTEGER NOT NULL,
            payload         TEXT NOT NULL
        );
        INSERT INTO capability_archives_v22 SELECT id, node_id, capability, archived_at, payload FROM capability_archives;
        DROP INDEX IF EXISTS idx_capability_archives_node;
        DROP TABLE capability_archives;
        ",
    )?;
    tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
    tx.execute_batch("ALTER TABLE capability_archives_v22 RENAME TO capability_archives;")?;
    tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_capability_archives_node ON capability_archives(node_id, archived_at);",
    )?;

    // ── 2. Create node_tags and migrate data out of node_fields.tags ──
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS node_tags (
            node_id     BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            tags        TEXT NOT NULL DEFAULT '[]',
            updated_at  INTEGER NOT NULL
        );
        ",
    )?;
    let has_tags_column: bool = tx
        .prepare("SELECT 1 FROM pragma_table_info('node_fields') WHERE name = 'tags'")?
        .exists([])?;
    if has_tags_column {
        tx.execute_batch(
            "INSERT INTO node_tags (node_id, tags, updated_at)
             SELECT node_id, tags, updated_at FROM node_fields;",
        )?;
        // Enable the Tags capability for every node whose migrated tags are non-empty.
        tx.execute_batch(
            "INSERT OR IGNORE INTO node_capabilities (node_id, capability, enabled_at)
             SELECT node_id, 'tags', updated_at FROM node_tags WHERE tags != '[]';",
        )?;

        // Rebuild node_fields without the tags column.
        tx.execute_batch(
            "
            CREATE TABLE node_fields_v22 (
                node_id         BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                repo            TEXT,
                branch          TEXT,
                notes           TEXT,
                linked_issues   TEXT NOT NULL DEFAULT '[]',
                linked_prs      TEXT NOT NULL DEFAULT '[]',
                updated_at      INTEGER NOT NULL
            );
            INSERT INTO node_fields_v22 (node_id, repo, branch, notes, linked_issues, linked_prs, updated_at)
                SELECT node_id, repo, branch, notes, linked_issues, linked_prs, updated_at FROM node_fields;
            DROP TABLE node_fields;
            ",
        )?;
        tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
        tx.execute_batch("ALTER TABLE node_fields_v22 RENAME TO node_fields;")?;
        tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
    }

    tx.commit()?;
    Ok(())
}

/// A failing gate row can carry `action: interview`, meaning the phase's
/// interview would resolve it — persist that alongside outcome/detail so any
/// consumer (not just the UI that rendered the reply) can tell a criterion
/// still needs an interview without re-parsing an agent reply.
fn migrate_v20_to_v21(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    // On a brand-new database, migrate_v2_to_v3 already created
    // node_gate_evaluations from the current OUTLINE_DDL, which bakes in the
    // `action` column — so this ALTER would be a duplicate-column error.
    let has_action: bool = tx
        .prepare("SELECT 1 FROM pragma_table_info('node_gate_evaluations') WHERE name = 'action'")?
        .exists([])?;
    if !has_action {
        tx.execute_batch(
            "ALTER TABLE node_gate_evaluations ADD COLUMN action TEXT NOT NULL DEFAULT 'none'
                CHECK(action IN ('none', 'interview'));",
        )?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '21')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Allow 'implementation' as a `run_kind` — the special, plan+obligation
/// seeded session launched only from the lifecycle panel's Active-phase
/// Implement button, one live at a time per config.
fn migrate_v19_to_v20(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        PRAGMA foreign_keys=OFF;
        CREATE TABLE agent_runs_v20 (
            id TEXT PRIMARY KEY NOT NULL,
            agent_config_id TEXT NOT NULL REFERENCES agent_configs(id) ON DELETE RESTRICT,
            run_number INTEGER NOT NULL,
            runtime_status TEXT NOT NULL CHECK(runtime_status IN (
                'starting', 'processing', 'waiting', 'blocked', 'not_running'
            )),
            started_at INTEGER NOT NULL,
            ended_at INTEGER,
            reconnect_pid INTEGER,
            reconnect_birth_token INTEGER,
            run_kind TEXT NOT NULL DEFAULT 'auto'
                CHECK(run_kind IN ('auto', 'interactive', 'terminal', 'implementation')),
            session_name TEXT,
            agent_session_id TEXT,
            UNIQUE(agent_config_id, run_number)
        );
        INSERT INTO agent_runs_v20 (
            id, agent_config_id, run_number, runtime_status, started_at, ended_at,
            reconnect_pid, reconnect_birth_token, run_kind, session_name, agent_session_id
        )
        SELECT
            id, agent_config_id, run_number, runtime_status, started_at, ended_at,
            reconnect_pid, reconnect_birth_token, run_kind, session_name, agent_session_id
        FROM agent_runs;
        DROP TABLE agent_runs;
        ALTER TABLE agent_runs_v20 RENAME TO agent_runs;
        CREATE INDEX IF NOT EXISTS idx_agent_runs_config_id ON agent_runs(agent_config_id);
        PRAGMA foreign_keys=ON;
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '20')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// One visual-design mockup (an HTML file path, relative to the data root)
/// per obligation — `NULL` means none. A structured column rather than the
/// earlier convention of scanning obligation bodies for marker text, so the
/// association is enforced (one column, one value) instead of a soft
/// string-matching convention.
fn migrate_v17_to_v18(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("ALTER TABLE node_obligations ADD COLUMN visual_design_path TEXT;")?;
    tx.commit()?;
    Ok(())
}

/// Generator tables: configuration per generator node, a managed/normal flag on
/// nodes, and data-source links for nodes copied out of a generator subtree.
///
/// Also rebuilds `node_capabilities` and `capability_archives` to expand their
/// CHECK constraints to include the new 'generator' capability value.
fn migrate_v18_to_v19(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;

    // ── 1. Rebuild node_capabilities with expanded CHECK ───────────────
    tx.execute_batch(
        "
        CREATE TABLE node_capabilities_v19 (
            node_id     BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            capability  TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator')),
            enabled_at  INTEGER NOT NULL,
            PRIMARY KEY (node_id, capability)
        );
        INSERT INTO node_capabilities_v19 SELECT node_id, capability, enabled_at FROM node_capabilities;
        DROP TABLE node_capabilities;
        ",
    )?;
    tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
    tx.execute_batch("ALTER TABLE node_capabilities_v19 RENAME TO node_capabilities;")?;
    tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;

    // ── 2. Rebuild capability_archives with expanded CHECK ─────────────
    tx.execute_batch(
        "
        CREATE TABLE capability_archives_v19 (
            id              BLOB PRIMARY KEY NOT NULL,
            node_id         BLOB NOT NULL,
            capability      TEXT NOT NULL CHECK (capability IN ('spec', 'lifecycle', 'agent', 'generator')),
            archived_at     INTEGER NOT NULL,
            payload         TEXT NOT NULL
        );
        INSERT INTO capability_archives_v19 SELECT id, node_id, capability, archived_at, payload FROM capability_archives;
        DROP INDEX IF EXISTS idx_capability_archives_node;
        DROP TABLE capability_archives;
        ",
    )?;
    tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
    tx.execute_batch("ALTER TABLE capability_archives_v19 RENAME TO capability_archives;")?;
    tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_capability_archives_node ON capability_archives(node_id, archived_at);",
    )?;

    // ── 3. Generator-specific tables ───────────────────────────────────
    tx.execute_batch(
        "
        -- Generator configuration: one row per generator-capable node.
        CREATE TABLE IF NOT EXISTS node_generator_config (
            node_id          BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            data_source_type TEXT NOT NULL,
            config_json      TEXT NOT NULL DEFAULT '{}',
            last_refresh_status TEXT CHECK (last_refresh_status IN ('success', 'error', 'in_progress')),
            last_refresh_error  TEXT,
            last_refresh_at     INTEGER
        );

        -- Flag to distinguish managed nodes (produced by a generator) from normal ones.
        -- 0 = normal, 1 = managed.
        ALTER TABLE nodes ADD COLUMN managed INTEGER NOT NULL DEFAULT 0;

        -- Data-source links for managed nodes and for nodes copied out of a generator subtree.
        -- Tracks which external item the node corresponds to, and which fields the user
        -- has modified (so refresh won't overwrite them).
        CREATE TABLE IF NOT EXISTS managed_node_links (
            node_id           BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            generator_node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            external_id       TEXT NOT NULL,
            source_type       TEXT NOT NULL,
            user_modified_fields TEXT NOT NULL DEFAULT '[]'
        );
        CREATE INDEX IF NOT EXISTS idx_managed_node_links_generator
            ON managed_node_links(generator_node_id);
        CREATE INDEX IF NOT EXISTS idx_managed_node_links_external_id
            ON managed_node_links(external_id);
        ",
    )?;
    tx.commit()?;
    Ok(())
}

/// Structured plan steps for the `planning` phase: an ordered-for-display set
/// of steps per node, a dependency DAG between them (execution order and
/// parallelism are derived from this, never from `ordinal`), and a
/// many-to-many link to the obligation(s) each step satisfies.
fn migrate_v16_to_v17(conn: &Connection) -> Result<()> {
    const NOW: &str = "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)";
    const ACTOR: &str = "COALESCE((SELECT actor FROM interview_actor WHERE id = 1), 'user')";
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS node_plan_steps (
            id           BLOB PRIMARY KEY NOT NULL,
            node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            ordinal      INTEGER NOT NULL,
            body         TEXT NOT NULL,
            status       TEXT NOT NULL CHECK (status IN
                             ('pending','ready','in_progress','implemented','verified','blocked')),
            created_at   INTEGER NOT NULL,
            updated_at   INTEGER NOT NULL,
            UNIQUE (node_id, ordinal)
        );
        CREATE INDEX IF NOT EXISTS idx_node_plan_steps_node ON node_plan_steps(node_id, ordinal);

        CREATE TABLE IF NOT EXISTS node_plan_step_deps (
            step_id            BLOB NOT NULL REFERENCES node_plan_steps(id) ON DELETE CASCADE,
            depends_on_step_id BLOB NOT NULL REFERENCES node_plan_steps(id) ON DELETE CASCADE,
            PRIMARY KEY (step_id, depends_on_step_id)
        );
        CREATE INDEX IF NOT EXISTS idx_node_plan_step_deps_depends_on
            ON node_plan_step_deps(depends_on_step_id);

        CREATE TABLE IF NOT EXISTS node_plan_step_obligations (
            step_id       BLOB NOT NULL REFERENCES node_plan_steps(id) ON DELETE CASCADE,
            obligation_id BLOB NOT NULL REFERENCES node_obligations(id) ON DELETE CASCADE,
            PRIMARY KEY (step_id, obligation_id)
        );
        CREATE INDEX IF NOT EXISTS idx_node_plan_step_obligations_obligation
            ON node_plan_step_obligations(obligation_id);
        ",
    )?;

    // interview_changes.entity is a closed CHECK-constrained set; SQLite can't
    // ALTER a CHECK, so rebuild the table with plan-step entities added.
    tx.execute_batch(
        "
        CREATE TABLE interview_changes_v17 (
            rev        INTEGER PRIMARY KEY AUTOINCREMENT,
            node_id    BLOB NOT NULL,
            entity     TEXT NOT NULL CHECK (entity IN
                           ('question', 'memory', 'obligation', 'content',
                            'plan_step', 'plan_step_dep', 'plan_step_obligation')),
            entity_id  BLOB NOT NULL,
            op         TEXT NOT NULL CHECK (op IN ('insert', 'update', 'delete')),
            fields     TEXT,
            actor      TEXT NOT NULL,
            at         INTEGER NOT NULL
        );
        ",
    )?;
    tx.execute_batch(
        "INSERT INTO interview_changes_v17 (rev, node_id, entity, entity_id, op, fields, actor, at)
            SELECT rev, node_id, entity, entity_id, op, fields, actor, at FROM interview_changes;",
    )?;
    tx.execute_batch("DROP TABLE interview_changes;")?;
    // Plain `ALTER TABLE RENAME` makes SQLite rewrite every trigger/view body
    // that references the renamed table, which here transiently reparses
    // triggers on OTHER tables that already reference the destination name
    // (`interview_changes`) against a schema where neither name resolves yet
    // — surfacing as a bogus "no such table: interview_changes" from an
    // unrelated trigger. `legacy_alter_table` skips that rewrite pass; safe
    // here since nothing needs the rewrite (only the table itself moves).
    tx.execute_batch("PRAGMA legacy_alter_table = ON;")?;
    tx.execute_batch("ALTER TABLE interview_changes_v17 RENAME TO interview_changes;")?;
    tx.execute_batch("PRAGMA legacy_alter_table = OFF;")?;
    tx.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS idx_interview_changes_node ON interview_changes(node_id, rev);
        CREATE INDEX IF NOT EXISTS idx_interview_changes_entity ON interview_changes(entity_id, rev);
        ",
    )?;

    let triggers = format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_ic_plan_step_insert AFTER INSERT ON node_plan_steps BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'plan_step', NEW.id, 'insert', NULL, {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_plan_step_update AFTER UPDATE ON node_plan_steps
        WHEN OLD.body IS NOT NEW.body OR OLD.status IS NOT NEW.status
        BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'plan_step', NEW.id, 'update',
                rtrim(CASE WHEN OLD.body IS NOT NEW.body THEN 'body,' ELSE '' END
                    || CASE WHEN OLD.status IS NOT NEW.status THEN 'status,' ELSE '' END, ','),
                {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_plan_step_delete AFTER DELETE ON node_plan_steps BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (OLD.node_id, 'plan_step', OLD.id, 'delete', NULL, {ACTOR}, {NOW});
        END;

        CREATE TRIGGER IF NOT EXISTS trg_ic_plan_step_dep_insert AFTER INSERT ON node_plan_step_deps BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            SELECT node_id, 'plan_step_dep', NEW.step_id, 'insert',
                   hex(NEW.step_id) || ':' || hex(NEW.depends_on_step_id), {ACTOR}, {NOW}
            FROM node_plan_steps WHERE id = NEW.step_id;
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_plan_step_dep_delete AFTER DELETE ON node_plan_step_deps BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            SELECT node_id, 'plan_step_dep', OLD.step_id, 'delete',
                   hex(OLD.step_id) || ':' || hex(OLD.depends_on_step_id), {ACTOR}, {NOW}
            FROM node_plan_steps WHERE id = OLD.step_id;
        END;

        CREATE TRIGGER IF NOT EXISTS trg_ic_plan_step_obligation_insert AFTER INSERT ON node_plan_step_obligations BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            SELECT node_id, 'plan_step_obligation', NEW.step_id, 'insert',
                   hex(NEW.step_id) || ':' || hex(NEW.obligation_id), {ACTOR}, {NOW}
            FROM node_plan_steps WHERE id = NEW.step_id;
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_plan_step_obligation_delete AFTER DELETE ON node_plan_step_obligations BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            SELECT node_id, 'plan_step_obligation', OLD.step_id, 'delete',
                   hex(OLD.step_id) || ':' || hex(OLD.obligation_id), {ACTOR}, {NOW}
            FROM node_plan_steps WHERE id = OLD.step_id;
        END;
        "
    );
    tx.execute_batch(&triggers)?;

    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '17')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Tag obligations with the lifecycle phase (requirements/design/planning)
/// that created them. Rows that predate this column default to `unknown`
/// (not folded into `requirements`) so they stay visibly distinct from
/// obligations a real phase actually produced.
fn migrate_v15_to_v16(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "ALTER TABLE node_obligations ADD COLUMN phase TEXT NOT NULL DEFAULT 'unknown';",
    )?;
    tx.commit()?;
    Ok(())
}

/// Interview data in the database: questions (queue + history), agent memory,
/// agent sessions, and a change log fed by triggers so interview agents can
/// receive only what changed since their last turn.
fn migrate_v14_to_v15(conn: &Connection) -> Result<()> {
    const NOW: &str = "CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER)";
    const ACTOR: &str = "COALESCE((SELECT actor FROM interview_actor WHERE id = 1), 'user')";
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS interview_questions (
            id                  BLOB PRIMARY KEY NOT NULL,
            node_id             BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            session_id          BLOB REFERENCES interview_sessions(id) ON DELETE SET NULL,
            seq                 INTEGER NOT NULL,
            phase               TEXT NOT NULL CHECK (phase IN ('requirements', 'design', 'planning')),
            author              TEXT NOT NULL CHECK (author IN ('question-maker', 'answer-processor', 'user')),
            status              TEXT NOT NULL CHECK (status IN ('open', 'answered', 'deferred', 'withdrawn')),
            covers              TEXT NOT NULL DEFAULT '[]',
            context             TEXT,
            question            TEXT,
            intent              TEXT,
            recommend           TEXT,
            options             TEXT NOT NULL DEFAULT '[]',
            proposal            TEXT,
            answer_option       INTEGER,
            answer_text         TEXT,
            answer_edited_text  TEXT,
            applied             TEXT,
            processed_at        INTEGER,
            processed_summary   TEXT,
            withdrawn_by        TEXT CHECK (withdrawn_by IN ('question-maker', 'answer-processor', 'user')),
            withdrawn_reason    TEXT,
            created_at          INTEGER NOT NULL,
            answered_at         INTEGER,
            updated_at          INTEGER NOT NULL,
            UNIQUE (node_id, seq)
        );
        CREATE INDEX IF NOT EXISTS idx_interview_questions_node
            ON interview_questions(node_id, status, seq);

        CREATE TABLE IF NOT EXISTS interview_memory (
            id           BLOB PRIMARY KEY NOT NULL,
            node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            seq          INTEGER NOT NULL,
            kind         TEXT NOT NULL CHECK (kind IN ('context', 'handoff', 'parked', 'plan')),
            phase        TEXT CHECK (phase IN ('requirements', 'design', 'planning')),
            status       TEXT NOT NULL CHECK (status IN ('open', 'done')),
            author       TEXT NOT NULL CHECK (author IN ('question-maker', 'answer-processor', 'user')),
            question_seq INTEGER,
            body         TEXT NOT NULL,
            created_at   INTEGER NOT NULL,
            updated_at   INTEGER NOT NULL,
            UNIQUE (node_id, seq)
        );
        CREATE INDEX IF NOT EXISTS idx_interview_memory_node
            ON interview_memory(node_id, kind, status);

        CREATE TABLE IF NOT EXISTS interview_changes (
            rev        INTEGER PRIMARY KEY AUTOINCREMENT,
            node_id    BLOB NOT NULL,
            entity     TEXT NOT NULL CHECK (entity IN ('question', 'memory', 'obligation', 'content')),
            entity_id  BLOB NOT NULL,
            op         TEXT NOT NULL CHECK (op IN ('insert', 'update', 'delete')),
            fields     TEXT,
            actor      TEXT NOT NULL,
            at         INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_interview_changes_node ON interview_changes(node_id, rev);
        CREATE INDEX IF NOT EXISTS idx_interview_changes_entity ON interview_changes(entity_id, rev);

        CREATE TABLE IF NOT EXISTS interview_agent_sessions (
            id                    BLOB PRIMARY KEY NOT NULL,
            node_id               BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            interview_session_id  BLOB REFERENCES interview_sessions(id) ON DELETE SET NULL,
            phase                 TEXT NOT NULL,
            role                  TEXT NOT NULL CHECK (role IN ('question-maker', 'answer-processor')),
            lane                  INTEGER NOT NULL DEFAULT 0,
            agent_session_id      TEXT,
            synced_rev            INTEGER NOT NULL,
            est_tokens            INTEGER NOT NULL DEFAULT 0,
            snapshot_tokens       INTEGER NOT NULL DEFAULT 0,
            turns                 INTEGER NOT NULL DEFAULT 0,
            state                 TEXT NOT NULL CHECK (state IN ('live', 'retired')),
            created_at            INTEGER NOT NULL,
            last_turn_at          INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_interview_agent_sessions_key
            ON interview_agent_sessions(node_id, phase, role, state);

        CREATE TABLE IF NOT EXISTS interview_actor (
            id     INTEGER PRIMARY KEY CHECK (id = 1),
            actor  TEXT NOT NULL
        );
        INSERT OR IGNORE INTO interview_actor (id, actor) VALUES (1, 'user');
        ",
    )?;

    let triggers = format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_ic_obligation_insert AFTER INSERT ON node_obligations BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'obligation', NEW.id, 'insert', NULL, {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_obligation_update AFTER UPDATE ON node_obligations
        WHEN OLD.node_id = NEW.node_id
            AND (OLD.body IS NOT NEW.body OR OLD.section IS NOT NEW.section OR OLD.kind IS NOT NEW.kind)
        BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'obligation', NEW.id, 'update',
                rtrim(CASE WHEN OLD.body IS NOT NEW.body THEN 'body,' ELSE '' END
                    || CASE WHEN OLD.section IS NOT NEW.section THEN 'section,' ELSE '' END
                    || CASE WHEN OLD.kind IS NOT NEW.kind THEN 'kind,' ELSE '' END, ','),
                {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_obligation_move AFTER UPDATE ON node_obligations
        WHEN OLD.node_id != NEW.node_id BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (OLD.node_id, 'obligation', OLD.id, 'delete', NULL, {ACTOR}, {NOW});
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'obligation', NEW.id, 'insert', NULL, {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_obligation_delete AFTER DELETE ON node_obligations BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (OLD.node_id, 'obligation', OLD.id, 'delete', NULL, {ACTOR}, {NOW});
        END;

        CREATE TRIGGER IF NOT EXISTS trg_ic_content_insert AFTER INSERT ON node_extra_content BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'content', NEW.id, 'insert', NULL, {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_content_update AFTER UPDATE ON node_extra_content
        WHEN OLD.body IS NOT NEW.body BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'content', NEW.id, 'update',
                CASE WHEN length(NEW.body) > length(OLD.body)
                        AND substr(NEW.body, 1, length(OLD.body)) = OLD.body
                    THEN 'append:' || length(CAST(OLD.body AS BLOB)) ELSE 'body' END,
                {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_content_delete AFTER DELETE ON node_extra_content BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (OLD.node_id, 'content', OLD.id, 'delete', NULL, {ACTOR}, {NOW});
        END;

        CREATE TRIGGER IF NOT EXISTS trg_ic_question_insert AFTER INSERT ON interview_questions BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'question', NEW.id, 'insert', NULL, {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_question_update AFTER UPDATE ON interview_questions
        WHEN OLD.status IS NOT NEW.status OR OLD.answer_option IS NOT NEW.answer_option
            OR OLD.answer_text IS NOT NEW.answer_text OR OLD.answer_edited_text IS NOT NEW.answer_edited_text
            OR OLD.applied IS NOT NEW.applied OR OLD.processed_summary IS NOT NEW.processed_summary
            OR OLD.withdrawn_reason IS NOT NEW.withdrawn_reason
        BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'question', NEW.id, 'update',
                rtrim(CASE WHEN OLD.status IS NOT NEW.status THEN 'status,' ELSE '' END
                    || CASE WHEN OLD.answer_option IS NOT NEW.answer_option
                            OR OLD.answer_text IS NOT NEW.answer_text
                            OR OLD.answer_edited_text IS NOT NEW.answer_edited_text THEN 'answer,' ELSE '' END
                    || CASE WHEN OLD.applied IS NOT NEW.applied THEN 'applied,' ELSE '' END
                    || CASE WHEN OLD.processed_summary IS NOT NEW.processed_summary THEN 'processed,' ELSE '' END
                    || CASE WHEN OLD.withdrawn_reason IS NOT NEW.withdrawn_reason THEN 'withdrawn,' ELSE '' END, ','),
                {ACTOR}, {NOW});
        END;

        CREATE TRIGGER IF NOT EXISTS trg_ic_memory_insert AFTER INSERT ON interview_memory BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'memory', NEW.id, 'insert', NULL, {ACTOR}, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_ic_memory_update AFTER UPDATE ON interview_memory
        WHEN OLD.body IS NOT NEW.body OR OLD.status IS NOT NEW.status BEGIN
            INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
            VALUES (NEW.node_id, 'memory', NEW.id, 'update',
                rtrim(CASE WHEN OLD.body IS NOT NEW.body THEN 'body,' ELSE '' END
                    || CASE WHEN OLD.status IS NOT NEW.status THEN 'status,' ELSE '' END, ','),
                {ACTOR}, {NOW});
        END;
        "
    );
    tx.execute_batch(&triggers)?;

    for (column, ddl) in [
        (
            "question_maker_state",
            "ALTER TABLE interview_sessions ADD COLUMN question_maker_state TEXT NOT NULL DEFAULT 'idle'",
        ),
        (
            "exhausted_reason",
            "ALTER TABLE interview_sessions ADD COLUMN exhausted_reason TEXT",
        ),
    ] {
        let exists: i64 = tx.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('interview_sessions') WHERE name = ?1",
            [column],
            |row| row.get(0),
        )?;
        if exists == 0 {
            tx.execute_batch(ddl)?;
        }
    }
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '15')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

fn migrate_v1_to_v2(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS _fleet_meta (
            key TEXT PRIMARY KEY NOT NULL,
            value TEXT NOT NULL
        );
        INSERT OR IGNORE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '2');
        ",
    )?;
    tx.commit()?;
    Ok(())
}

fn migrate_v2_to_v3(conn: &Connection) -> Result<()> {
    use crate::outline::ddl::OUTLINE_DDL;
    use crate::outline::uuid_blob::{now_ms, uuid_to_blob};
    use rusqlite::params;
    use uuid::Uuid;

    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(OUTLINE_DDL)?;

    // Migrate legacy tasks → nodes (if tasks table exists from v1/v2).
    let tasks_exist: i64 = tx.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='tasks'",
        [],
        |row| row.get(0),
    )?;

    if tasks_exist > 0 {
        let mut stmt = tx.prepare(
            "SELECT id, title, slug, lifecycle, repo, branch, notes, tags, linked_issues, linked_prs
             FROM tasks",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let now = now_ms();
        for (
            legacy_id,
            title,
            slug,
            lifecycle,
            repo,
            branch,
            notes,
            tags,
            linked_issues,
            linked_prs,
        ) in rows
        {
            let node_id = Uuid::new_v4();
            let blob = uuid_to_blob(node_id);
            tx.execute(
                "INSERT INTO nodes (id, slug, title, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![blob, slug, title, now],
            )?;
            tx.execute(
                "INSERT INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, 'agent', ?2)",
                params![blob, now],
            )?;
            tx.execute(
                "INSERT INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, 'lifecycle', ?2)",
                params![blob, now],
            )?;
            tx.execute(
                "INSERT INTO node_lifecycle (node_id, state, updated_at) VALUES (?1, ?2, ?3)",
                params![blob, lifecycle, now],
            )?;
            tx.execute(
                "INSERT INTO node_fields (node_id, repo, branch, notes, linked_issues, linked_prs, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![blob, repo, branch, notes, linked_issues, linked_prs, now],
            )?;
            tx.execute(
                "INSERT INTO node_tags (node_id, tags, updated_at) VALUES (?1, ?2, ?3)",
                params![blob, tags, now],
            )?;
            if tags != "[]" {
                tx.execute(
                    "INSERT INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, 'tags', ?2)",
                    params![blob, now],
                )?;
            }
            tx.execute(
                "INSERT INTO _legacy_task_node_map (legacy_task_id, node_id) VALUES (?1, ?2)",
                params![legacy_id, blob],
            )?;
        }

        // Rebuild agents with node_id FK.
        tx.execute_batch(
            "
            CREATE TABLE agents_v3 (
                id TEXT PRIMARY KEY NOT NULL,
                node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE RESTRICT,
                env_type TEXT NOT NULL CHECK(env_type IN ('local', 'devcontainer', 'micro_vm')),
                mode TEXT NOT NULL CHECK(mode IN ('agent', 'shell')),
                runtime_status TEXT NOT NULL CHECK(runtime_status IN (
                    'starting', 'processing', 'waiting', 'blocked', 'not_running'
                )),
                worktree_path TEXT,
                reconnect_pid INTEGER,
                reconnect_birth_token INTEGER
            );
            INSERT INTO agents_v3 (id, node_id, env_type, mode, runtime_status, worktree_path, reconnect_pid, reconnect_birth_token)
            SELECT a.id, m.node_id, a.env_type, a.mode, a.runtime_status, a.worktree_path, a.reconnect_pid, a.reconnect_birth_token
            FROM agents a
            INNER JOIN _legacy_task_node_map m ON a.task_id = m.legacy_task_id;
            DROP TABLE agents;
            ALTER TABLE agents_v3 RENAME TO agents;
            ",
        )?;

        // Rebuild notifications with related_node_id.
        tx.execute_batch(
            "
            CREATE TABLE notifications_v3 (
                id TEXT PRIMARY KEY NOT NULL,
                message TEXT NOT NULL,
                related_node_id BLOB REFERENCES nodes(id) ON DELETE SET NULL
            );
            INSERT INTO notifications_v3 (id, message, related_node_id)
            SELECT n.id, n.message, m.node_id
            FROM notifications n
            LEFT JOIN _legacy_task_node_map m ON n.related_task_id = m.legacy_task_id;
            DROP TABLE notifications;
            ALTER TABLE notifications_v3 RENAME TO notifications;
            ",
        )?;

        tx.execute_batch("DROP TABLE IF EXISTS tasks;")?;
    } else {
        // Fresh v3 path without legacy tasks: ensure agents table uses node_id if missing.
        let agents_has_node_id: i64 = tx.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('agents') WHERE name='node_id'",
            [],
            |row| row.get(0),
        )?;
        if agents_has_node_id == 0 {
            // agents table from v1 without tasks migration path — recreate empty agents with node_id.
            tx.execute_batch(
                "
                DROP TABLE IF EXISTS agents;
                CREATE TABLE agents (
                    id TEXT PRIMARY KEY NOT NULL,
                    node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE RESTRICT,
                    env_type TEXT NOT NULL CHECK(env_type IN ('local', 'devcontainer', 'micro_vm')),
                    mode TEXT NOT NULL CHECK(mode IN ('agent', 'shell')),
                    runtime_status TEXT NOT NULL CHECK(runtime_status IN (
                        'starting', 'processing', 'waiting', 'blocked', 'not_running'
                    )),
                    worktree_path TEXT,
                    reconnect_pid INTEGER,
                    reconnect_birth_token INTEGER
                );
                ",
            )?;
        }
    }

    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '3')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

fn migrate_v3_to_v4(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    // Outline trees allow duplicate display titles; slug remains globally unique.
    tx.execute_batch("DROP INDEX IF EXISTS idx_nodes_title_folded;")?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '4')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Split persistent agent configuration from ephemeral agent runs; rename `agents` → `agent_configs`.
fn migrate_v4_to_v5(conn: &Connection) -> Result<()> {
    let has_agents: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='agents'",
        [],
        |row| row.get(0),
    )?;
    if has_agents == 0 {
        conn.execute(
            "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '5')",
            [],
        )?;
        return Ok(());
    }

    let now_ms: i64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);

    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE agent_configs (
            id TEXT PRIMARY KEY NOT NULL,
            node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE RESTRICT,
            env_type TEXT NOT NULL CHECK(env_type IN ('local', 'devcontainer', 'micro_vm')),
            mode TEXT NOT NULL CHECK(mode IN ('agent', 'shell')),
            work_directory TEXT,
            use_worktree INTEGER NOT NULL DEFAULT 0,
            worktree_path TEXT,
            created_at INTEGER NOT NULL
        );
        ",
    )?;
    tx.execute(
        "INSERT INTO agent_configs (id, node_id, env_type, mode, work_directory, use_worktree, worktree_path, created_at)
         SELECT id, node_id, env_type, mode, NULL,
                CASE WHEN worktree_path IS NOT NULL AND worktree_path != '' THEN 1 ELSE 0 END,
                worktree_path, ?1
         FROM agents",
        rusqlite::params![now_ms],
    )?;
    tx.execute_batch(
        "
        CREATE TABLE agent_runs (
            id TEXT PRIMARY KEY NOT NULL,
            agent_config_id TEXT NOT NULL REFERENCES agent_configs(id) ON DELETE RESTRICT,
            run_number INTEGER NOT NULL,
            runtime_status TEXT NOT NULL CHECK(runtime_status IN (
                'starting', 'processing', 'waiting', 'blocked', 'not_running'
            )),
            started_at INTEGER NOT NULL,
            ended_at INTEGER,
            reconnect_pid INTEGER,
            reconnect_birth_token INTEGER,
            UNIQUE(agent_config_id, run_number)
        );
        ",
    )?;
    tx.execute(
        "INSERT INTO agent_runs (id, agent_config_id, run_number, runtime_status, started_at, ended_at, reconnect_pid, reconnect_birth_token)
         SELECT id || '-run-1', id, 1, runtime_status, ?1, NULL, reconnect_pid, reconnect_birth_token
         FROM agents",
        rusqlite::params![now_ms],
    )?;
    tx.execute_batch(
        "
        CREATE TABLE shell_sessions_v5 (
            id TEXT PRIMARY KEY NOT NULL,
            agent_config_id TEXT NOT NULL REFERENCES agent_configs(id) ON DELETE CASCADE,
            reconnect_pid INTEGER,
            reconnect_birth_token INTEGER
        );
        INSERT INTO shell_sessions_v5 (id, agent_config_id, reconnect_pid, reconnect_birth_token)
        SELECT id, agent_id, reconnect_pid, reconnect_birth_token FROM shell_sessions;
        DROP TABLE shell_sessions;
        ALTER TABLE shell_sessions_v5 RENAME TO shell_sessions;

        CREATE TABLE notification_agents_v5 (
            notification_id TEXT NOT NULL REFERENCES notifications(id) ON DELETE CASCADE,
            agent_config_id TEXT NOT NULL REFERENCES agent_configs(id) ON DELETE CASCADE,
            PRIMARY KEY (notification_id, agent_config_id)
        );
        INSERT INTO notification_agents_v5 (notification_id, agent_config_id)
        SELECT notification_id, agent_id FROM notification_agents;
        DROP TABLE notification_agents;
        ALTER TABLE notification_agents_v5 RENAME TO notification_agents;

        CREATE TABLE transcript_turns_v5 (
            id TEXT PRIMARY KEY NOT NULL,
            agent_run_id TEXT NOT NULL REFERENCES agent_runs(id) ON DELETE CASCADE,
            sequence INTEGER NOT NULL,
            kind TEXT NOT NULL CHECK(kind IN ('prompt', 'response')),
            prompt_status TEXT CHECK(
                prompt_status IS NULL
                OR prompt_status IN ('incomplete', 'interrupted', 'complete')
            ),
            content TEXT NOT NULL DEFAULT '',
            originating_prompt_id TEXT REFERENCES transcript_turns_v5(id) ON DELETE CASCADE,
            UNIQUE(agent_run_id, sequence),
            CHECK(
                (kind = 'response' AND prompt_status IS NULL)
                OR (kind = 'prompt' AND prompt_status IS NOT NULL)
            )
        );
        INSERT INTO transcript_turns_v5 (id, agent_run_id, sequence, kind, prompt_status, content, originating_prompt_id)
        SELECT t.id, a.id || '-run-1', t.sequence, t.kind, t.prompt_status, t.content, t.originating_prompt_id
        FROM transcript_turns t
        INNER JOIN agents a ON t.agent_id = a.id;
        DROP TABLE transcript_turns;
        ALTER TABLE transcript_turns_v5 RENAME TO transcript_turns;

        DROP TABLE agents;

        CREATE INDEX idx_agent_configs_node_id ON agent_configs(node_id);
        CREATE INDEX idx_agent_runs_config_id ON agent_runs(agent_config_id);
        CREATE INDEX idx_shell_sessions_config_id ON shell_sessions(agent_config_id);
        CREATE INDEX idx_transcript_turns_run_id ON transcript_turns(agent_run_id);
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '5')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Interview agent mode, Treehouse lease columns, interview session → agent config link.
fn migrate_v5_to_v6(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("PRAGMA foreign_keys=OFF;")?;
    tx.execute_batch(
        "
        CREATE TABLE agent_configs_v6 (
            id TEXT PRIMARY KEY NOT NULL,
            node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE RESTRICT,
            env_type TEXT NOT NULL CHECK(env_type IN ('local', 'devcontainer', 'micro_vm')),
            mode TEXT NOT NULL CHECK(mode IN ('agent', 'shell', 'interview')),
            work_directory TEXT,
            use_worktree INTEGER NOT NULL DEFAULT 0,
            worktree_path TEXT,
            worktree_lease_id TEXT,
            worktree_lease_holder TEXT,
            created_at INTEGER NOT NULL
        );
        INSERT INTO agent_configs_v6 (
            id, node_id, env_type, mode, work_directory, use_worktree, worktree_path,
            worktree_lease_id, worktree_lease_holder, created_at
        )
        SELECT id, node_id, env_type, mode, work_directory, use_worktree, worktree_path,
               NULL, NULL, created_at
        FROM agent_configs;
        DROP TABLE agent_configs;
        ALTER TABLE agent_configs_v6 RENAME TO agent_configs;
        CREATE INDEX IF NOT EXISTS idx_agent_configs_node_id ON agent_configs(node_id);
        ",
    )?;
    let has_col: i64 = tx.query_row(
        "SELECT COUNT(*) FROM pragma_table_info('interview_sessions') WHERE name = 'agent_config_id'",
        [],
        |row| row.get(0),
    )?;
    if has_col == 0 {
        tx.execute_batch(
            "ALTER TABLE interview_sessions ADD COLUMN agent_config_id TEXT REFERENCES agent_configs(id);",
        )?;
    }
    tx.execute_batch("PRAGMA foreign_keys=ON;")?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '6')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Subtree delete archives for undo / restore.
fn migrate_v6_to_v7(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS node_subtree_archives (
            id              BLOB PRIMARY KEY NOT NULL,
            root_node_id    BLOB NOT NULL,
            list_id         BLOB NOT NULL,
            archived_at     INTEGER NOT NULL,
            payload         TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_node_subtree_archives_root
            ON node_subtree_archives(root_node_id, archived_at);
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '7')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Per-config platform / model / effort for subsequent launches.
fn migrate_v10_to_v11(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        ALTER TABLE agent_configs ADD COLUMN platform TEXT NOT NULL DEFAULT 'claude'
            CHECK(platform IN ('cursor', 'claude'));
        ALTER TABLE agent_configs ADD COLUMN model TEXT NOT NULL DEFAULT 'auto';
        ALTER TABLE agent_configs ADD COLUMN effort TEXT NOT NULL DEFAULT 'auto';
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '11')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Terminal-launched CLI agents as `run_kind = 'terminal'` (PID-tracked like shells).
fn migrate_v11_to_v12(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        PRAGMA foreign_keys=OFF;
        CREATE TABLE agent_runs_v12 (
            id TEXT PRIMARY KEY NOT NULL,
            agent_config_id TEXT NOT NULL REFERENCES agent_configs(id) ON DELETE RESTRICT,
            run_number INTEGER NOT NULL,
            runtime_status TEXT NOT NULL CHECK(runtime_status IN (
                'starting', 'processing', 'waiting', 'blocked', 'not_running'
            )),
            started_at INTEGER NOT NULL,
            ended_at INTEGER,
            reconnect_pid INTEGER,
            reconnect_birth_token INTEGER,
            run_kind TEXT NOT NULL DEFAULT 'auto'
                CHECK(run_kind IN ('auto', 'interactive', 'terminal')),
            UNIQUE(agent_config_id, run_number)
        );
        INSERT INTO agent_runs_v12 (
            id, agent_config_id, run_number, runtime_status, started_at, ended_at,
            reconnect_pid, reconnect_birth_token, run_kind
        )
        SELECT
            id, agent_config_id, run_number, runtime_status, started_at, ended_at,
            reconnect_pid, reconnect_birth_token, run_kind
        FROM agent_runs;
        DROP TABLE agent_runs;
        ALTER TABLE agent_runs_v12 RENAME TO agent_runs;
        CREATE INDEX IF NOT EXISTS idx_agent_runs_config_id ON agent_runs(agent_config_id);
        PRAGMA foreign_keys=ON;
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '12')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Allow 'details' as a `node_extra_content.content_type` (imported ticket description).
fn migrate_v12_to_v13(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        PRAGMA foreign_keys=OFF;
        CREATE TABLE node_extra_content_v13 (
            id           BLOB PRIMARY KEY NOT NULL,
            node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            content_type TEXT NOT NULL CHECK (content_type IN ('goal', 'design', 'plan', 'notes', 'details')),
            body         TEXT NOT NULL DEFAULT '',
            updated_at   INTEGER NOT NULL,
            UNIQUE (node_id, content_type)
        );
        INSERT INTO node_extra_content_v13 (id, node_id, content_type, body, updated_at)
        SELECT id, node_id, content_type, body, updated_at FROM node_extra_content;
        DROP TABLE node_extra_content;
        ALTER TABLE node_extra_content_v13 RENAME TO node_extra_content;
        PRAGMA foreign_keys=ON;
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '13')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Interactive chat sessions: a human-readable name, and the agent-side session
/// id that lets a later process resume the conversation.
fn migrate_v13_to_v14(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        ALTER TABLE agent_runs ADD COLUMN session_name TEXT;
        ALTER TABLE agent_runs ADD COLUMN agent_session_id TEXT;
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '14')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Persistent shell display number per agent config (not renumbered when others close).
fn migrate_v9_to_v10(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        ALTER TABLE shell_sessions ADD COLUMN label_number INTEGER NOT NULL DEFAULT 0;
        WITH numbered AS (
            SELECT id, ROW_NUMBER() OVER (PARTITION BY agent_config_id ORDER BY id) AS n
            FROM shell_sessions
        )
        UPDATE shell_sessions
        SET label_number = (
            SELECT n FROM numbered WHERE numbered.id = shell_sessions.id
        );
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '10')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Gate criteria catalog + per-node evaluation rows.
fn migrate_v8_to_v9(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        ALTER TABLE agent_runs ADD COLUMN run_kind TEXT NOT NULL DEFAULT 'auto'
            CHECK(run_kind IN ('auto', 'interactive'));
        ",
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '9')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

fn migrate_v7_to_v8(conn: &Connection) -> Result<()> {
    use crate::outline::gate_criteria_seed::{GATE_CRITERIA_DDL, seed_gate_criteria};

    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(GATE_CRITERIA_DDL)?;
    seed_gate_criteria(&tx)?;
    tx.execute(
        "INSERT OR REPLACE INTO _fleet_meta (key, value) VALUES ('schema_epoch', '8')",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

fn bootstrap_v1(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE tasks (
            id TEXT PRIMARY KEY NOT NULL,
            title TEXT NOT NULL,
            slug TEXT NOT NULL UNIQUE,
            lifecycle TEXT NOT NULL CHECK(lifecycle IN (
                'proposed', 'design', 'planning', 'ready', 'active',
                'verifying', 'review', 'approved', 'merged', 'released', 'learn', 'done'
            )),
            repo TEXT,
            branch TEXT,
            notes TEXT,
            tags TEXT NOT NULL DEFAULT '[]',
            linked_issues TEXT NOT NULL DEFAULT '[]',
            linked_prs TEXT NOT NULL DEFAULT '[]'
        );
        CREATE UNIQUE INDEX idx_tasks_title_folded ON tasks(lower(title));

        CREATE TABLE agents (
            id TEXT PRIMARY KEY NOT NULL,
            task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE RESTRICT,
            env_type TEXT NOT NULL CHECK(env_type IN ('local', 'devcontainer', 'micro_vm')),
            mode TEXT NOT NULL CHECK(mode IN ('agent', 'shell')),
            runtime_status TEXT NOT NULL CHECK(runtime_status IN (
                'starting', 'processing', 'waiting', 'blocked', 'not_running'
            )),
            worktree_path TEXT,
            reconnect_pid INTEGER,
            reconnect_birth_token INTEGER
        );

        CREATE TABLE shell_sessions (
            id TEXT PRIMARY KEY NOT NULL,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            reconnect_pid INTEGER,
            reconnect_birth_token INTEGER
        );

        CREATE TABLE notifications (
            id TEXT PRIMARY KEY NOT NULL,
            message TEXT NOT NULL,
            related_task_id TEXT REFERENCES tasks(id) ON DELETE SET NULL
        );

        CREATE TABLE notification_agents (
            notification_id TEXT NOT NULL REFERENCES notifications(id) ON DELETE CASCADE,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            PRIMARY KEY (notification_id, agent_id)
        );

        CREATE TABLE transcript_turns (
            id TEXT PRIMARY KEY NOT NULL,
            agent_id TEXT NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
            sequence INTEGER NOT NULL,
            kind TEXT NOT NULL CHECK(kind IN ('prompt', 'response')),
            prompt_status TEXT CHECK(
                prompt_status IS NULL
                OR prompt_status IN ('incomplete', 'interrupted', 'complete')
            ),
            content TEXT NOT NULL DEFAULT '',
            originating_prompt_id TEXT REFERENCES transcript_turns(id) ON DELETE CASCADE,
            UNIQUE(agent_id, sequence),
            CHECK(
                (kind = 'response' AND prompt_status IS NULL)
                OR (kind = 'prompt' AND prompt_status IS NOT NULL)
            )
        );
        ",
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
pub fn install_v1_schema_for_test(conn: &Connection) -> Result<()> {
    bootstrap_v1(conn)?;
    conn.pragma_update(None, "user_version", 1)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{OptionalExtension, params};
    use std::fs;

    fn temp_db() -> (std::path::PathBuf, Connection) {
        let dir = tod_test_util::scratch_dir(format!("tod-fleet-schema-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tod.db");
        let conn = open_writer_connection(&path).unwrap();
        (dir, conn)
    }

    /// A read-only window refuses a data root this build would have to migrate
    /// or add tables to, saying how to upgrade it, and never changes the file.
    #[test]
    fn readable_as_is_names_an_old_schema_and_missing_tables() {
        let (dir, conn) = temp_db();
        let path = dir.join("tod.db");
        assert_eq!(check_readable_as_is(&path), Ok(()), "a current store reads as it is");
        conn.execute_batch("DROP TABLE watched_metrics").unwrap();
        let error = check_readable_as_is(&path).unwrap_err();
        assert!(error.contains("lacks tables") && error.contains("watched_metrics") && error.contains("without --read-only"), "{error}");
        conn.pragma_update(None, "user_version", CURRENT_USER_VERSION - 1).unwrap();
        let error = check_readable_as_is(&path).unwrap_err();
        assert_eq!(
            error,
            format!(
                "This data root is at schema {}; this build reads {CURRENT_USER_VERSION}. Open it once without --read-only (or restart tod-agentd) to upgrade it.",
                CURRENT_USER_VERSION - 1
            )
        );
        assert_eq!(peek_user_version(&path).unwrap(), CURRENT_USER_VERSION - 1, "checking changed nothing");
    }

    /// v158: a store whose `acts_in` CHECK predates `pr` is rebuilt to allow
    /// it, keeping every row, the rows that reference an obligation, and every
    /// index and trigger on the table; running it again changes nothing.
    #[test]
    fn obligations_are_rebuilt_so_acts_in_may_be_pr() {
        use crate::outline::repos::obligations::{ACTS_IN_CHECK, ACTS_IN_CHECK_V79, rebuild_with_check, widen_acts_in};
        use crate::outline::uuid_blob::uuid_to_blob;
        let (_dir, conn) = temp_db();
        let dependents = |conn: &Connection| -> Vec<(String, String)> {
            conn.prepare(
                "SELECT type, name FROM sqlite_master WHERE tbl_name = 'node_obligations' \
                 AND type IN ('index', 'trigger') ORDER BY type, name",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
        };
        let before = dependents(&conn);
        assert!(before.iter().any(|(_, n)| n == "trg_journey_node_obligations_insert"), "{before:?}");
        assert!(before.iter().any(|(_, n)| n == "idx_obligations_node"), "{before:?}");
        // The store as v157 left it.
        rebuild_with_check(&conn, ACTS_IN_CHECK, ACTS_IN_CHECK_V79).unwrap();
        assert_eq!(dependents(&conn), before);
        let node = uuid::Uuid::new_v4();
        let obligation = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at) VALUES (?1, 'n', 'N', 1, 1)",
            params![uuid_to_blob(node)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_obligations (id, node_id, kind, ordinal, body, phase, acts_in, created_at, updated_at, authority)
             VALUES (?1, ?2, 'requirement', 0, 'CI passes', 'design', 'verifying', 1, 2, 'user')",
            params![uuid_to_blob(obligation), uuid_to_blob(node)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO obligation_verdicts (node_id, obligation_id, status, evidence, created_at)
             VALUES (?1, ?2, 'failed', 'No CI run.', 3)",
            params![uuid_to_blob(node), uuid_to_blob(obligation)],
        )
        .unwrap();
        let set_pr = |conn: &Connection| {
            conn.execute(
                "UPDATE node_obligations SET acts_in = 'pr' WHERE id = ?1",
                params![uuid_to_blob(obligation)],
            )
        };
        assert!(set_pr(&conn).is_err(), "the v157 CHECK refuses `pr`");

        widen_acts_in(&conn).unwrap();
        widen_acts_in(&conn).unwrap();
        assert_eq!(dependents(&conn), before);
        let sql: String = conn
            .query_row("SELECT sql FROM sqlite_master WHERE name = 'node_obligations'", [], |row| row.get(0))
            .unwrap();
        assert!(sql.contains(ACTS_IN_CHECK), "{sql}");
        let row: (String, String, String, i64, i64) = conn
            .query_row(
                "SELECT body, phase, authority, created_at, updated_at FROM node_obligations WHERE id = ?1",
                params![uuid_to_blob(obligation)],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .unwrap();
        assert_eq!(row, ("CI passes".into(), "design".into(), "user".into(), 1, 2));
        set_pr(&conn).unwrap();
        assert!(
            conn.execute("UPDATE node_obligations SET acts_in = 'nowhere' WHERE id = ?1", params![uuid_to_blob(obligation)])
                .is_err()
        );
        // The verdict still references it, and the reference still holds.
        let fk: Vec<String> = conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(fk.is_empty(), "{fk:?}");
        let journaled: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM journey_changes WHERE tbl = 'node_obligations' AND op = 'update'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(journaled >= 1, "the journey trigger fires on the rebuilt table");
        conn.execute("DELETE FROM node_obligations WHERE id = ?1", params![uuid_to_blob(obligation)]).unwrap();
        let verdicts: i64 = conn.query_row("SELECT COUNT(*) FROM obligation_verdicts", [], |row| row.get(0)).unwrap();
        assert_eq!(verdicts, 0, "deleting the obligation still cascades to its verdicts");
    }

    #[test]
    fn current_main_store_can_add_the_linear_collection_cache() {
        let (dir, conn) = temp_db();
        conn.execute_batch(
            "DROP TABLE linear_collection_issues; DROP TABLE linear_collection_snapshot;",
        )
        .unwrap();
        drop(conn);

        let conn = open_writer_connection(&dir.join("tod.db")).unwrap();
        let collection = crate::linear_collection::assigned(&conn).unwrap();
        assert!(collection.issues.is_empty());
        assert_eq!(collection.checked_at, None);
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_USER_VERSION);
    }

    /// v117 replaces `severity` with the three scores, keeps every finding and
    /// its answer, lets a finding be `left`, and keeps the journey and sync
    /// triggers working on the rebuilt table.
    #[test]
    fn v117_scores_every_finding_from_its_severity_and_keeps_its_triggers() {
        use crate::outline::uuid_blob::uuid_to_blob;
        use rusqlite::params;
        let (_dir, conn) = temp_db();
        let node_id = uuid::Uuid::new_v4();
        crate::outline::repos::NodeRepo::new(&conn).create_with_id(node_id, "reviewed", "Reviewed").unwrap();
        // The table as it was at v116.
        conn.execute_batch("DROP TABLE review_findings;").unwrap();
        conn.execute_batch(crate::review::CREATE_TABLE_V116).unwrap();
        let ids: Vec<uuid::Uuid> = (0..3).map(|_| uuid::Uuid::new_v4()).collect();
        for (n, (id, severity, status)) in
            ids.iter().zip(["high", "medium", "low"]).zip(["open", "declined", "fixed"]).map(|((i, s), st)| (i, s, st)).enumerate()
        {
            conn.execute(
                "INSERT INTO review_findings (id, node_id, seq, severity, summary, status, response, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 'keep me', ?5, 'the answer', 1, 2)",
                params![uuid_to_blob(*id), uuid_to_blob(node_id), n as i64 + 1, severity, status],
            )
            .unwrap();
        }
        conn.pragma_update(None, "user_version", 116).unwrap();

        apply_migrations(&conn).unwrap();
        apply_migrations(&conn).unwrap();

        let rows: Vec<(String, String, String, String, String, Option<String>)> = conn
            .prepare("SELECT importance, impact, complexity, status, summary, response FROM review_findings ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let s = |a: &str, b: &str, c: &str, d: &str| (a.to_string(), b.to_string(), c.to_string(), d.to_string(), "keep me".to_string(), Some("the answer".to_string()));
        assert_eq!(
            rows,
            vec![
                s("blocker", "high", "simple", "open"),
                s("major", "medium", "simple", "declined"),
                s("minor", "low", "simple", "fixed"),
            ]
        );
        let has_severity: bool = conn
            .query_row("SELECT COUNT(*) > 0 FROM pragma_table_info('review_findings') WHERE name = 'severity'", [], |r| r.get(0))
            .unwrap();
        assert!(!has_severity);
        // `left` is a status now.
        conn.execute("UPDATE review_findings SET status = 'left', response = 'nit' WHERE id = ?1", params![uuid_to_blob(ids[0])]).unwrap();
        // The journey and sync triggers are on the new table.
        for trigger in ["trg_journey_review_findings_update", "trg_sync_review_findings_update"] {
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = ?1", params![trigger], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1, "{trigger} was lost");
        }
        let journaled: i64 = conn
            .query_row("SELECT COUNT(*) FROM journey_changes WHERE tbl = 'review_findings' AND op = 'update'", [], |r| r.get(0))
            .unwrap();
        assert!(journaled >= 1);
        let fk: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 0);
    }

    #[test]
    fn v114_removes_interview_history_and_keeps_obligation_archives() {
        let (_dir, conn) = temp_db();
        for table in ["interview_questions", "interview_memory", "interview_agent_sessions", "interview_transcripts", "interview_sessions"] {
            conn.execute_batch(&format!("CREATE TABLE {table} (body TEXT); INSERT INTO {table} VALUES ('old interview');")).unwrap();
        }
        conn.execute_batch("ALTER TABLE interview_agent_sessions ADD COLUMN agent_session_id TEXT;
            INSERT INTO interview_agent_sessions (body,agent_session_id) VALUES ('old', 'old-session');
            INSERT INTO agent_sessions (agent_session_id, started_at) VALUES ('old-session', 0);").unwrap();
        let archive_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        let node_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        let payload = r#"{"version":1,"rows":[{"table":"interview_transcripts","rows":[]},{"table":"node_obligations","rows":[]}]}"#;
        conn.execute("INSERT INTO capability_archives (id,node_id,capability,archived_at,payload) VALUES (?1,?2,'spec',0,?3)", params![archive_id, node_id, payload]).unwrap();
        let subtree_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        let subtree = serde_json::json!({"nodes": [{"capability_archives": [{"payload": payload}]}]});
        conn.execute("INSERT INTO node_subtree_archives (id, root_node_id, list_id, archived_at, payload) VALUES (?1, ?2, ?3, 0, ?4)", params![subtree_id, node_id, archive_id, subtree.to_string()]).unwrap();
        conn.execute("INSERT INTO journey_changes (node_id,tbl,row_id,op,at) VALUES (?1,'interview_transcripts','old','insert','0')", params![node_id]).unwrap();
        conn.execute("INSERT INTO interview_changes (node_id,entity,entity_id,op,actor,at,prior) VALUES (?1,'question',?2,'insert','user',0,NULL)", params![node_id, archive_id]).unwrap();
        conn.execute("INSERT INTO interview_changes (node_id,entity,entity_id,op,actor,at,prior) VALUES (?1,'obligation',?2,'delete','user',0,'{}')", params![node_id, archive_id]).unwrap();
        conn.pragma_update(None, "user_version", 113).unwrap();
        apply_migrations(&conn).unwrap();
        for table in ["interview_questions", "interview_memory", "interview_agent_sessions", "interview_transcripts", "interview_sessions"] {
            let exists: bool = conn.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1").unwrap().exists([table]).unwrap();
            assert!(!exists, "{table} was retained");
        }
        let payload: String = conn.query_row("SELECT payload FROM capability_archives WHERE id=?1", params![archive_id], |row| row.get(0)).unwrap();
        assert!(!payload.contains("interview_transcripts"));
        assert!(payload.contains("node_obligations"));
        let subtree: String = conn.query_row("SELECT payload FROM node_subtree_archives WHERE id=?1", params![subtree_id], |row| row.get(0)).unwrap();
        assert!(!subtree.contains("interview_transcripts"));
        assert!(subtree.contains("node_obligations"));
        let old: i64 = conn.query_row("SELECT COUNT(*) FROM journey_changes WHERE tbl='interview_transcripts'", [], |row| row.get(0)).unwrap();
        assert_eq!(old, 0);
        let obligation: i64 = conn.query_row("SELECT COUNT(*) FROM interview_changes WHERE entity='obligation' AND prior IS NOT NULL", [], |row| row.get(0)).unwrap();
        assert_eq!(obligation, 1);
        let session_count: i64 = conn.query_row("SELECT COUNT(*) FROM agent_sessions WHERE agent_session_id='old-session'", [], |row| row.get(0)).unwrap();
        assert_eq!(session_count, 0);
        let questions: i64 = conn.query_row("SELECT COUNT(*) FROM interview_changes WHERE entity='question'", [], |row| row.get(0)).unwrap();
        assert_eq!(questions, 0);
        apply_migrations(&conn).unwrap();
    }

    /// `conversations.skill_group` was added inside the v73 step, after
    /// stores had passed it: a store at the current version without the
    /// column must get it, or every conversation query and every sync slice
    /// of the table fails ("no such column: skill_group").
    #[test]
    fn a_store_past_v73_without_skill_group_gets_the_column() {
        let (dir, conn) = temp_db();
        // The sync triggers name the column; a store without it has none of them.
        let triggers: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'conversations'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for name in triggers {
            conn.execute_batch(&format!("DROP TRIGGER \"{name}\";")).unwrap();
        }
        conn.execute_batch("ALTER TABLE conversations DROP COLUMN skill_group;").unwrap();
        drop(conn);

        let conn = open_writer_connection(&dir.join("tod.db")).unwrap();
        let present = conn
            .prepare("SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'skill_group'")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(present);
        fs::remove_dir_all(dir).ok();
    }

    /// Put `nodes` (and `list_health_issues`) back in their pre-v26 shape,
    /// with `kind` / `ref_target_id`. A fresh store bootstraps without them
    /// now, but every real store older than v26 has them, and the migrations
    /// that ran against those stores read them. `extra_columns` is spliced
    /// into the column list (e.g. `", slug_manual INTEGER NOT NULL DEFAULT 0"`).
    fn install_legacy_nodes_table(conn: &Connection, extra_columns: &str) {
        conn.execute_batch(&format!(
            "
            PRAGMA foreign_keys=OFF;
            DROP INDEX IF EXISTS idx_nodes_slug_folded;
            DROP TABLE nodes;
            CREATE TABLE nodes (
                id              BLOB PRIMARY KEY NOT NULL,
                slug            TEXT NOT NULL UNIQUE CHECK (length(slug) <= 40),
                title           TEXT NOT NULL,
                kind            TEXT NOT NULL DEFAULT 'normal'
                                CHECK (kind IN ('normal', 'reference')),
                ref_target_id   BLOB REFERENCES nodes(id) ON DELETE RESTRICT,
                created_at      INTEGER NOT NULL,
                updated_at      INTEGER NOT NULL,
                managed         INTEGER NOT NULL DEFAULT 0{extra_columns},
                CHECK (
                    (kind = 'reference' AND ref_target_id IS NOT NULL)
                    OR (kind = 'normal' AND ref_target_id IS NULL)
                )
            );
            CREATE UNIQUE INDEX idx_nodes_slug_folded ON nodes(lower(slug));
            CREATE INDEX idx_nodes_ref_target ON nodes(ref_target_id);
            CREATE TABLE IF NOT EXISTS list_health_issues (
                id          BLOB PRIMARY KEY NOT NULL,
                list_id     BLOB NOT NULL REFERENCES lists(id) ON DELETE CASCADE,
                issue_type  TEXT NOT NULL CHECK (issue_type IN ('reference_loop')),
                detail      TEXT NOT NULL,
                detected_at INTEGER NOT NULL,
                cleared_at  INTEGER
            );
            CREATE INDEX IF NOT EXISTS idx_list_health_open
                ON list_health_issues(list_id) WHERE cleared_at IS NULL;
            PRAGMA foreign_keys=ON;
            "
        ))
        .unwrap();
    }

    #[test]
    fn migrate_v22_store_drops_slug_manual_and_turns_reference_nodes_into_normal_nodes() {
        // One legacy v22 store, replayed once, with the data of two rebuilds
        // of `nodes`.
        //
        // v22 -> v23: a node carrying a node_capabilities row (FK -> nodes)
        // plus the pre-v23 slug_manual column. Rebuilding `nodes` here
        // previously ran DROP TABLE nodes while foreign_keys enforcement was
        // still on, which SQLite refuses when another table
        // (node_capabilities) still references it.
        //
        // v25 -> v26: a reference node that has a child, a capability row, and
        // an open reference-loop health issue. After the migration the node
        // must be an ordinary node with its id, slug, title, child, and
        // capability intact — and `managed` must survive the rebuild.
        let (dir, conn) = temp_db();
        let slug_manual_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        install_legacy_nodes_table(&conn, ", slug_manual INTEGER NOT NULL DEFAULT 0");
        conn.execute(
            "INSERT INTO nodes (id, slug, title, kind, ref_target_id, created_at, updated_at, slug_manual)
             VALUES (?1, 'a-node', 'A Node', 'normal', NULL, 0, 0, 1)",
            params![slug_manual_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, 'lifecycle', 0)",
            params![slug_manual_id],
        )
        .unwrap();
        // Simulate a pre-existing dangling ref_target_id (orphaned reference
        // node) — the kind of real-world data inconsistency that would make
        // the INSERT into the rebuilt table fail its FK check if enforcement
        // stayed on during the rebuild.
        conn.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, kind, ref_target_id, created_at, updated_at, slug_manual)
             VALUES (?1, 'dangling-ref', 'Dangling Ref', 'reference', ?2, 0, 0, 0)",
            params![
                uuid::Uuid::new_v4().as_bytes().to_vec(),
                uuid::Uuid::new_v4().as_bytes().to_vec()
            ],
        )
        .unwrap();
        conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
        let list_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        let target_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        let ref_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        let child_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        conn.execute(
            "INSERT INTO lists (id, slug, title, created_at, updated_at) VALUES (?1, 'l', 'L', 0, 0)",
            params![list_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, kind, ref_target_id, created_at, updated_at, managed)
             VALUES (?1, 'target', 'Target', 'normal', NULL, 1, 2, 1)",
            params![target_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, kind, ref_target_id, created_at, updated_at, managed)
             VALUES (?1, 'ref-node', 'Ref Node', 'reference', ?2, 3, 4, 0)",
            params![ref_id, target_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, kind, ref_target_id, created_at, updated_at, managed)
             VALUES (?1, 'child', 'Child', 'normal', NULL, 0, 0, 0)",
            params![child_id],
        )
        .unwrap();
        for (node, parent, ordinal) in [
            (&target_id, None, 0),
            (&ref_id, None, 1),
            (&child_id, Some(&ref_id), 0),
        ] {
            conn.execute(
                "INSERT INTO outline_entries (node_id, list_id, parent_id, ordinal) VALUES (?1, ?2, ?3, ?4)",
                params![node, list_id, parent, ordinal],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, 'spec', 0)",
            params![ref_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO list_health_issues (id, list_id, issue_type, detail, detected_at)
             VALUES (?1, ?2, 'reference_loop', '[]', 0)",
            params![uuid::Uuid::new_v4().as_bytes().to_vec(), list_id],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 22).unwrap();
        drop(conn);

        let path = dir.join("tod.db");
        let conn = open_writer_connection(&path).unwrap();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_USER_VERSION);

        // v22 -> v23: the node with referencing child rows survives.
        let title: String = conn
            .query_row("SELECT title FROM nodes WHERE slug = 'a-node'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(title, "A Node", "v22 -> v23");

        // v25 -> v26: the reference node is a normal node, nothing lost. The
        // column list also shows `slug_manual` is gone.
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('nodes')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            columns,
            ["id", "slug", "title", "created_at", "updated_at", "managed"]
        );
        let (slug, title, created_at, updated_at): (String, String, i64, i64) = conn
            .query_row(
                "SELECT slug, title, created_at, updated_at FROM nodes WHERE id = ?1",
                params![ref_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            (slug.as_str(), title.as_str(), created_at, updated_at),
            ("ref-node", "Ref Node", 3, 4)
        );
        let child_parent: Vec<u8> = conn
            .query_row(
                "SELECT parent_id FROM outline_entries WHERE node_id = ?1",
                params![child_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(child_parent, ref_id);
        let caps: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM node_capabilities WHERE node_id = ?1",
                params![ref_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(caps, 1);
        let managed: i64 = conn
            .query_row(
                "SELECT managed FROM nodes WHERE slug = 'target'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(managed, 1);
        let health_tables: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('list_health_issues', 'idx_list_health_open', 'idx_nodes_ref_target')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(health_tables, 0);
        let fk_on: i64 = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(fk_on, 1);
        let fk_violations = conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(!fk_violations);
        let node = crate::outline::repos::NodeRepo::new(&conn)
            .get_by_slug("ref-node")
            .unwrap()
            .expect("reference node survives as a normal node");
        assert_eq!(node.title, "Ref Node");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migrate_v25_to_v26_refuses_to_drop_unknown_nodes_column() {
        let (dir, conn) = temp_db();
        install_legacy_nodes_table(&conn, ", surprise TEXT");
        conn.pragma_update(None, "user_version", 25).unwrap();
        let err = apply_migrations(&conn).unwrap_err();
        assert!(err.to_string().contains("surprise"), "{err}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migrate_v34_to_v35_drops_global_obligations() {
        let (_dir, conn) = temp_db();
        conn.execute_batch(
            "CREATE TABLE global_obligations (id BLOB PRIMARY KEY, body TEXT);
             INSERT INTO global_obligations VALUES (x'00', 'Follow a doc');",
        )
        .unwrap();
        migrate_v34_to_v35(&conn).unwrap();
        let exists = conn
            .prepare("SELECT 1 FROM sqlite_master WHERE name = 'global_obligations'")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(!exists);
    }

    #[test]
    fn migrate_v23_to_v24_restores_dropped_managed_column() {
        // Reproduces a store that already ran the buggy original
        // migrate_v22_to_v23 (nodes rebuilt without `managed`), which broke
        // every query selecting that column — including the per-row
        // generator/managed-node check the tree view runs, making the whole
        // node tree render empty. The node's managed_node_links row must
        // still be enough to recover its managed=1 state.
        let (dir, conn) = temp_db();
        let node_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        let generator_id = uuid::Uuid::new_v4().as_bytes().to_vec();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at, managed)
             VALUES (?1, 'managed-node', 'Managed Node', 0, 0, 1)",
            params![node_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at, managed)
             VALUES (?1, 'gen', 'Gen', 0, 0, 0)",
            params![generator_id],
        )
        .unwrap();
        // A current store has no `managed_node_links` (v78 folded it into
        // `node_fields.ticket`); put back the v19 table the repair reads.
        conn.execute_batch(
            "CREATE TABLE managed_node_links (
                node_id BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                generator_node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                external_id TEXT NOT NULL,
                source_type TEXT NOT NULL,
                user_modified_fields TEXT NOT NULL DEFAULT '[]'
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO managed_node_links (node_id, generator_node_id, external_id, source_type, user_modified_fields)
             VALUES (?1, ?2, 'ext-1', 'linear', '[]')",
            params![node_id, generator_id],
        )
        .unwrap();
        // Simulate the buggy migration's damage directly: drop `managed`
        // like the original migrate_v22_to_v23 did, and pin the store at v23
        // so recovery has to happen through migrate_v23_to_v24.
        conn.execute_batch(
            "
            PRAGMA foreign_keys=OFF;
            CREATE TABLE nodes_damaged (
                id BLOB PRIMARY KEY NOT NULL,
                slug TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'normal',
                ref_target_id BLOB,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            INSERT INTO nodes_damaged (id, slug, title, kind, ref_target_id, created_at, updated_at)
                SELECT id, slug, title, 'normal', NULL, created_at, updated_at FROM nodes;
            DROP TABLE nodes;
            ALTER TABLE nodes_damaged RENAME TO nodes;
            PRAGMA foreign_keys=ON;
            ",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 23).unwrap();
        drop(conn);

        let path = dir.join("tod.db");
        let conn = open_writer_connection(&path).unwrap();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_USER_VERSION);
        let managed: i64 = conn
            .query_row(
                "SELECT managed FROM nodes WHERE slug = 'managed-node'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(managed, 1);
        let unmanaged: i64 = conn
            .query_row("SELECT managed FROM nodes WHERE slug = 'gen'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(unmanaged, 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn bootstrap_sets_user_version_and_tables() {
        let (dir, conn) = temp_db();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_USER_VERSION);

        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(tables.contains(&"nodes".to_string()));
        assert!(tables.contains(&"lists".to_string()));
        assert!(tables.contains(&"outline_entries".to_string()));
        assert!(tables.contains(&"node_files".to_string()));
        assert!(tables.contains(&"node_agent".to_string()));
        assert!(tables.contains(&"agent_runs".to_string()));
        assert!(tables.contains(&"shell_sessions".to_string()));
        assert!(tables.contains(&"notifications".to_string()));
        assert!(tables.contains(&"notification_runs".to_string()));
        assert!(!tables.contains(&"agent_configs".to_string()));
        assert!(!tables.contains(&"notification_agents".to_string()));
        assert!(!tables.contains(&"transcript_turns".to_string()));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migrate_v28_to_v29_moves_action_configs_onto_nodes() {
        // A v28 store: one Agent node with two configs (a worktree agent config
        // and an interview config), runs on both, a shell on each, and a
        // notification about the agent config.
        let (dir, conn) = temp_db();
        conn.execute_batch(
            "
            PRAGMA foreign_keys=OFF;
            DROP TABLE notification_runs;
            DROP TABLE agent_runs;
            DROP TABLE shell_sessions;
            CREATE TABLE agent_configs (
                id TEXT PRIMARY KEY NOT NULL,
                node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE RESTRICT,
                env_type TEXT NOT NULL,
                mode TEXT NOT NULL,
                work_directory TEXT,
                use_worktree INTEGER NOT NULL DEFAULT 0,
                worktree_path TEXT,
                worktree_lease_id TEXT,
                worktree_lease_holder TEXT,
                created_at INTEGER NOT NULL,
                platform TEXT NOT NULL DEFAULT 'claude',
                model TEXT NOT NULL DEFAULT 'auto',
                effort TEXT NOT NULL DEFAULT 'auto'
            );
            CREATE TABLE agent_runs (
                id TEXT PRIMARY KEY NOT NULL,
                agent_config_id TEXT NOT NULL REFERENCES agent_configs(id) ON DELETE RESTRICT,
                run_number INTEGER NOT NULL,
                runtime_status TEXT NOT NULL,
                started_at INTEGER NOT NULL,
                ended_at INTEGER,
                reconnect_pid INTEGER,
                reconnect_birth_token INTEGER,
                run_kind TEXT NOT NULL DEFAULT 'auto',
                session_name TEXT,
                agent_session_id TEXT,
                UNIQUE(agent_config_id, run_number)
            );
            CREATE TABLE shell_sessions (
                id TEXT PRIMARY KEY NOT NULL,
                agent_config_id TEXT NOT NULL REFERENCES agent_configs(id) ON DELETE CASCADE,
                reconnect_pid INTEGER,
                reconnect_birth_token INTEGER,
                label_number INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE notification_agents (
                notification_id TEXT NOT NULL REFERENCES notifications(id) ON DELETE CASCADE,
                agent_config_id TEXT NOT NULL REFERENCES agent_configs(id) ON DELETE CASCADE,
                PRIMARY KEY (notification_id, agent_config_id)
            );
            PRAGMA foreign_keys=ON;
            ",
        )
        .unwrap();
        let node = uuid::Uuid::new_v4().as_bytes().to_vec();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at) VALUES (?1, 'n', 'N', 0, 0)",
            params![node],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_capabilities (node_id, capability, enabled_at) VALUES (?1, 'agent', 0)",
            params![node],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO agent_configs (id, node_id, env_type, mode, work_directory, use_worktree,
                 worktree_path, created_at, platform, model, effort)
             VALUES ('cfg-a', ?1, 'local', 'agent', '/repo', 1, '/wt', 1, 'cursor', 'gpt', 'high'),
                    ('cfg-i', ?1, 'local', 'interview', '/other', 0, NULL, 2, 'claude', 'auto', 'auto')",
            params![node],
        )
        .unwrap();
        conn.execute_batch(
            "
            INSERT INTO agent_runs (id, agent_config_id, run_number, runtime_status, started_at, run_kind)
            VALUES ('cfg-i-run-1', 'cfg-i', 1, 'not_running', 50, 'auto'),
                   ('cfg-a-run-1', 'cfg-a', 1, 'not_running', 10, 'auto'),
                   ('cfg-a-run-2', 'cfg-a', 2, 'waiting', 30, 'interactive');
            INSERT INTO shell_sessions (id, agent_config_id, label_number)
            VALUES ('shell-i', 'cfg-i', 1), ('shell-a', 'cfg-a', 1);
            INSERT INTO notifications (id, message) VALUES ('n1', 'look');
            INSERT INTO notification_agents (notification_id, agent_config_id) VALUES ('n1', 'cfg-a');
            ",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 28).unwrap();
        drop(conn);

        let path = dir.join("tod.db");
        let conn = open_writer_connection(&path).unwrap();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_USER_VERSION);

        let use_worktree: i64 = conn
            .query_row(
                "SELECT use_worktree FROM node_files WHERE node_id = ?1",
                params![node],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(use_worktree, 1);
        // v75 made the set-up worktree the node's location.
        let worktree_path: Option<String> = conn
            .query_row(
                "SELECT worktree_path FROM node_files_locations WHERE node_id = ?1",
                params![node],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(worktree_path.as_deref(), Some("/wt"));
        let (platform, model, effort): (String, String, String) = conn
            .query_row(
                "SELECT platform, model, effort FROM node_agent WHERE node_id = ?1",
                params![node],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (platform.as_str(), model.as_str(), effort.as_str()),
            ("cursor", "gpt", "high")
        );
        let repo: String = conn
            .query_row(
                "SELECT repo FROM node_fields WHERE node_id = ?1",
                params![node],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(repo, "/repo");
        let caps: Vec<String> = conn
            .prepare(
                "SELECT capability FROM node_capabilities WHERE node_id = ?1 ORDER BY capability",
            )
            .unwrap()
            .query_map(params![node], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(caps, ["agent", "files"]);

        let runs: Vec<(String, i64, Option<String>)> = conn
            .prepare("SELECT id, run_number, platform FROM agent_runs WHERE node_id = ?1 ORDER BY run_number")
            .unwrap()
            .query_map(params![node], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            runs,
            [
                ("cfg-a-run-1".to_string(), 1, Some("cursor".to_string())),
                ("cfg-a-run-2".to_string(), 2, Some("cursor".to_string())),
                ("cfg-i-run-1".to_string(), 3, Some("claude".to_string())),
            ]
        );
        let shells: Vec<(String, i64)> = conn
            .prepare("SELECT id, label_number FROM shell_sessions WHERE node_id = ?1 ORDER BY label_number")
            .unwrap()
            .query_map(params![node], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            shells,
            [("shell-a".to_string(), 1), ("shell-i".to_string(), 2)]
        );
        let notified_run: String = conn
            .query_row(
                "SELECT agent_run_id FROM notification_runs WHERE notification_id = 'n1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(notified_run, "cfg-a-run-2");

        let leftovers: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('agent_configs', 'notification_agents')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(leftovers, 0);
        let has_config_column = conn
            .prepare("SELECT 1 FROM pragma_table_info('interview_sessions') WHERE name = 'agent_config_id'")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(!has_config_column);
        let fk_violations = conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(!fk_violations);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn duplicate_node_titles_allowed() {
        let (dir, conn) = temp_db();
        let now = chrono::Utc::now().timestamp_millis();
        let id1 = uuid::Uuid::new_v4();
        let id2 = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id1.as_bytes().as_slice(), "alpha", "Alpha", now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id2.as_bytes().as_slice(), "alpha-2", "alpha", now],
        )
        .unwrap();

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn read_connection_is_query_only() {
        let (dir, _) = temp_db();
        let path = dir.join("tod.db");
        let read = open_read_connection(&path).unwrap();
        let err = read
            .execute(
                "INSERT INTO nodes (id, slug, title, created_at, updated_at)
                 VALUES (X'00', 'x', 'x', 0, 0)",
                [],
            )
            .unwrap_err();
        assert!(err.to_string().contains("readonly") || err.to_string().contains("query_only"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_summary_can_be_stored_and_its_change_is_logged() {
        let (dir, conn) = temp_db();
        let now = chrono::Utc::now().timestamp_millis();
        let node = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at) VALUES (?1, 'n', 'N', ?2, ?2)",
            params![node.as_bytes().as_slice(), now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_extra_content (id, node_id, content_type, body, updated_at)
             VALUES (?1, ?2, 'summary', 'What N covers.', ?3)",
            params![
                uuid::Uuid::new_v4().as_bytes().as_slice(),
                node.as_bytes().as_slice(),
                now
            ],
        )
        .unwrap();
        let logged: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM interview_changes WHERE entity = 'content' AND op = 'insert'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(logged, 1, "the rebuilt table keeps its change-log triggers");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn migrations_are_idempotent() {
        let (dir, conn) = temp_db();
        apply_migrations(&conn).unwrap();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_USER_VERSION);
        let _ = fs::remove_dir_all(dir);
    }

    /// A pull request `tod-cli pr open` recorded in `node_pr` becomes one of
    /// the node's links, after any it already had, with Ticket enabled.
    #[test]
    fn migrate_v75_to_v76_folds_node_pr_into_linked_prs() {
        let (dir, conn) = temp_db();
        apply_migrations(&conn).unwrap();
        let recorded = insert_node(&conn, "recorded");
        let both = insert_node(&conn, "both");
        conn.execute_batch(
            "CREATE TABLE node_pr (
                node_id BLOB PRIMARY KEY, owner TEXT NOT NULL, repo TEXT NOT NULL,
                pr_number INTEGER NOT NULL, url TEXT NOT NULL, created_at INTEGER NOT NULL
            );",
        )
        .unwrap();
        for (node, number) in [(recorded, 7), (both, 9)] {
            conn.execute(
                "INSERT INTO node_pr VALUES (?1, 'acme', 'app', ?2, ?3, 0)",
                params![
                    node.as_bytes().as_slice(),
                    number,
                    format!("https://github.com/acme/app/pull/{number}")
                ],
            )
            .unwrap();
        }
        crate::fleet::repos::task::TaskRepo::new(&conn)
            .update_linked_prs(
                &both.to_string(),
                &["https://github.com/acme/lib/pull/3".into(), "acme/app#9".into()],
            )
            .unwrap();
        conn.pragma_update(None, "user_version", 75).unwrap();
        apply_migrations(&conn).unwrap();

        let prs = crate::github::NodePrRepo::new(&conn);
        assert_eq!(
            prs.links(recorded).unwrap(),
            vec!["https://github.com/acme/app/pull/7".to_string()]
        );
        // Already linked (in another form), so not added twice.
        assert_eq!(
            prs.links(both).unwrap(),
            vec!["https://github.com/acme/lib/pull/3".to_string(), "acme/app#9".to_string()]
        );
        let nodes = crate::outline::repos::NodeRepo::new(&conn);
        assert!(nodes.list_capabilities(recorded).unwrap().contains(&crate::outline::Capability::Ticket));
        let table: bool = conn
            .prepare("SELECT 1 FROM sqlite_master WHERE name = 'node_pr'")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(!table, "node_pr is dropped");
        let _ = fs::remove_dir_all(dir);
    }

    /// The opening context moves to `conversation_openings` without being
    /// logged, the column goes, and a later update of the conversation no
    /// longer copies the context into the sync log.
    #[test]
    fn migrate_v96_to_v97_moves_the_opening_context_out_of_conversations() {
        use crate::conversation::{ConversationRepo, Focus, ProtocolKind};
        let (dir, conn) = temp_db();
        apply_migrations(&conn).unwrap();
        let node = insert_node(&conn, "talked");
        let repo = ConversationRepo::new(&conn);
        let opened = repo.create(Focus::Node(node), ProtocolKind::Outline, None, None, None).unwrap().id;
        let unopened = repo.create(Focus::Node(node), ProtocolKind::Outline, None, None, None).unwrap().id;
        let context = "the opening context ".repeat(500);
        // A v96 store: the column, and no `conversation_openings` (nor its
        // sync triggers).
        conn.execute_batch(
            "DROP TABLE conversation_openings;
             ALTER TABLE conversations ADD COLUMN opening_context TEXT;",
        )
        .unwrap();
        conn.execute(
            "UPDATE conversations SET opening_context = ?1 WHERE id = ?2",
            params![context, opened.as_bytes().as_slice()],
        )
        .unwrap();
        conn.execute_batch("DELETE FROM sync_changes;").unwrap();
        conn.pragma_update(None, "user_version", 96).unwrap();
        apply_migrations(&conn).unwrap();

        let repo = ConversationRepo::new(&conn);
        assert_eq!(repo.opening_context(opened).unwrap().as_deref(), Some(context.as_str()));
        assert!(repo.has_opening_context(opened).unwrap());
        assert_eq!(repo.opening_context(unopened).unwrap(), None);
        let column: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('conversations') WHERE name = 'opening_context'")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(!column, "the column is dropped");
        // (Step 161 logs the relationship starters this store already held.)
        let logged: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_changes WHERE tbl NOT IN ('relationship_types', 'relationship_state', 'tag_effects', 'item_links')", [], |r| r.get(0))
            .unwrap();
        assert_eq!(logged, 0, "the copy is not logged");

        repo.set_agent_session(opened, Some("session"), None).unwrap();
        let old_row: String = conn
            .query_row(
                "SELECT old_row FROM sync_changes WHERE tbl = 'conversations' AND op = 'update'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!old_row.contains("the opening context"), "{old_row}");
        // Recording it again with the same text writes nothing.
        repo.set_opening_context(opened, &context).unwrap();
        let openings: i64 = conn
            .query_row("SELECT COUNT(*) FROM sync_changes WHERE tbl = 'conversation_openings'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(openings, 0);
        repo.set_opening_context(unopened, "first").unwrap();
        assert_eq!(repo.opening_context(unopened).unwrap().as_deref(), Some("first"));
        assert!(repo.set_opening_context(uuid::Uuid::new_v4(), "nobody").is_err());
        let _ = fs::remove_dir_all(dir);
    }

    /// A node with several tickets keeps the first and notes the rest; each
    /// `managed_node_links` row gives its node the link's id as a ticket
    /// (unless it has one) and its user-modified fields. Running it again
    /// changes nothing.
    #[test]
    fn migrate_v77_to_v78_makes_one_ticket_per_node_and_folds_links() {
        let (dir, conn) = temp_db();
        let several = insert_node(&conn, "several");
        let managed = insert_node(&conn, "managed");
        let copy = insert_node(&conn, "copy");
        let generator = insert_node(&conn, "generator");
        // Back to the v76 shape: `linked_issues`, and the links table.
        conn.execute_batch(
            "ALTER TABLE node_fields ADD COLUMN linked_issues TEXT NOT NULL DEFAULT '[]';
             CREATE TABLE managed_node_links (
                node_id BLOB PRIMARY KEY NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                generator_node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                external_id TEXT NOT NULL,
                source_type TEXT NOT NULL,
                user_modified_fields TEXT NOT NULL DEFAULT '[]'
             );",
        )
        .unwrap();
        conn.execute("UPDATE nodes SET managed = 1 WHERE id = ?1", params![managed.as_bytes().as_slice()])
            .unwrap();
        for (node, issues) in [(several, r#"["ENG-1", "ENG-2", " ENG-3 ", "ENG-1"]"#), (copy, r#"["ENG-7"]"#)] {
            conn.execute(
                "INSERT INTO node_fields (node_id, linked_issues, linked_prs, updated_at)
                 VALUES (?1, ?2, '[]', 0)",
                params![node.as_bytes().as_slice(), issues],
            )
            .unwrap();
        }
        for (node, external_id, modified) in [(managed, "EXT-5", r#"["title"]"#), (copy, "OTHER-1", r#"["body"]"#)] {
            conn.execute(
                "INSERT INTO managed_node_links VALUES (?1, ?2, ?3, 'linear', ?4)",
                params![
                    node.as_bytes().as_slice(),
                    generator.as_bytes().as_slice(),
                    external_id,
                    modified
                ],
            )
            .unwrap();
        }
        conn.pragma_update(None, "user_version", 76).unwrap();
        apply_migrations(&conn).unwrap();
        // Idempotent: a second run notes nothing twice.
        conn.pragma_update(None, "user_version", 77).unwrap();
        apply_migrations(&conn).unwrap();

        let fields = |node: uuid::Uuid| -> (Option<String>, String) {
            conn.query_row(
                "SELECT ticket, ticket_modified_fields FROM node_fields WHERE node_id = ?1",
                params![node.as_bytes().as_slice()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
        };
        assert_eq!(fields(several), (Some("ENG-1".into()), "[]".into()));
        let notes = crate::fleet::repos::task::TaskRepo::new(&conn).notes(several).unwrap();
        let texts: Vec<_> = notes.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(texts, vec!["Related tickets: ENG-2, ENG-3"]);
        // A managed node had no ticket of its own: its link's id is it.
        assert_eq!(fields(managed), (Some("EXT-5".into()), r#"["title"]"#.into()));
        // A copy keeps the ticket it shows, and its edited fields.
        assert_eq!(fields(copy), (Some("ENG-7".into()), r#"["body"]"#.into()));

        let exists = |sql: &str| conn.prepare(sql).unwrap().exists([]).unwrap();
        assert!(!exists("SELECT 1 FROM sqlite_master WHERE name = 'managed_node_links'"));
        assert!(!exists("SELECT 1 FROM pragma_table_info('node_fields') WHERE name = 'linked_issues'"));
        assert!(exists("SELECT 1 FROM sqlite_master WHERE name = 'idx_node_fields_ticket'"));
        assert!(
            exists("SELECT 1 FROM sqlite_master WHERE name = 'trg_sync_node_fields_update'"),
            "the sync triggers dropped for the column come back"
        );
        let _ = fs::remove_dir_all(dir);
    }

    fn insert_node(conn: &Connection, slug: &str) -> uuid::Uuid {
        let now = chrono::Utc::now().timestamp_millis();
        let node = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at) VALUES (?1, ?2, ?2, ?3, ?3)",
            params![node.as_bytes().as_slice(), slug, now],
        )
        .unwrap();
        node
    }

    fn content(conn: &Connection, node: uuid::Uuid, ty: &str) -> Option<(String, i64)> {
        conn.query_row(
            "SELECT body, stale FROM node_extra_content WHERE node_id = ?1 AND content_type = ?2",
            params![node.as_bytes().as_slice(), ty],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .unwrap()
    }

    #[test]
    fn v48_allows_metadata_and_keeps_rows_stale_marks_and_triggers() {
        let (dir, conn) = temp_db();
        let node = insert_node(&conn, "generated");
        // Back to the v47 table, which refused 'metadata'.
        conn.execute_batch(
            "
            DROP TABLE node_extra_content;
            CREATE TABLE node_extra_content (
                id           BLOB PRIMARY KEY NOT NULL,
                node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                content_type TEXT NOT NULL CHECK (content_type IN ('design', 'plan', 'notes', 'details', 'summary')),
                body         TEXT NOT NULL DEFAULT '',
                updated_at   INTEGER NOT NULL,
                stale        INTEGER NOT NULL DEFAULT 0,
                UNIQUE (node_id, content_type)
            );
            PRAGMA user_version = 47;
            ",
        )
        .unwrap();
        let put = |ty: &str, body: &str, stale: i64| {
            conn.execute(
                "INSERT INTO node_extra_content (id, node_id, content_type, body, updated_at, stale)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5)",
                params![
                    uuid::Uuid::new_v4().as_bytes().as_slice(),
                    node.as_bytes().as_slice(),
                    ty,
                    body,
                    stale
                ],
            )
        };
        put("details", "Ticket text.", 0).unwrap();
        put("summary", "What it covers.", 1).unwrap();
        assert!(put("metadata", "{}", 0).is_err(), "v47 refuses metadata");

        apply_migrations(&conn).unwrap();

        assert_eq!(
            content(&conn, node, "details").unwrap(),
            ("Ticket text.".to_string(), 0)
        );
        assert_eq!(
            content(&conn, node, "summary").unwrap(),
            ("What it covers.".to_string(), 1),
            "a stale mark survives the rebuild"
        );
        put("metadata", r#"{"priority":1}"#, 0).unwrap();
        assert!(content(&conn, node, "metadata").is_some());

        // The staleness trigger defined on the table came back with it.
        conn.execute(
            "UPDATE node_extra_content SET stale = 0 WHERE content_type = 'summary'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE node_extra_content SET body = 'Edited.' WHERE content_type = 'details'",
            [],
        )
        .unwrap();
        assert_eq!(content(&conn, node, "summary").unwrap().1, 1);
        let logged: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM interview_changes
                 WHERE entity = 'content' AND op = 'update' AND fields = 'body'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(logged, 1, "the change-log triggers came back too");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn v34_merges_goals_into_details_and_drops_them() {
        let (dir, conn) = temp_db();
        let only_goal = insert_node(&conn, "only-goal");
        let both = insert_node(&conn, "both");
        let repeated = insert_node(&conn, "repeated");
        // Back to the v33 table, which still allowed 'goal'.
        conn.execute_batch(
            "
            DROP TABLE node_extra_content;
            CREATE TABLE node_extra_content (
                id           BLOB PRIMARY KEY NOT NULL,
                node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                content_type TEXT NOT NULL CHECK (content_type IN ('goal', 'design', 'plan', 'notes', 'details', 'summary')),
                body         TEXT NOT NULL DEFAULT '',
                updated_at   INTEGER NOT NULL,
                UNIQUE (node_id, content_type)
            );
            PRAGMA user_version = 33;
            ",
        )
        .unwrap();
        let put = |node: uuid::Uuid, ty: &str, body: &str| {
            conn.execute(
                "INSERT INTO node_extra_content (id, node_id, content_type, body, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 0)",
                params![
                    uuid::Uuid::new_v4().as_bytes().as_slice(),
                    node.as_bytes().as_slice(),
                    ty,
                    body
                ],
            )
            .unwrap();
        };
        put(only_goal, "goal", "Ship it.");
        put(both, "goal", "Ship it.");
        put(both, "details", "Ticket text.");
        put(repeated, "goal", "Ship it.");
        put(repeated, "details", "We must Ship it. soon");

        apply_migrations(&conn).unwrap();

        assert_eq!(content(&conn, only_goal, "details").unwrap().0, "Ship it.");
        assert_eq!(
            content(&conn, both, "details").unwrap().0,
            "Ship it.\n\nTicket text."
        );
        assert_eq!(
            content(&conn, repeated, "details").unwrap().0,
            "We must Ship it. soon"
        );
        let goals: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM node_extra_content WHERE content_type = 'goal'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(goals, 0);
        let _ = fs::remove_dir_all(dir);
    }

    /// A store the conversation branch wrote before merging main claims v35
    /// but never ran main's v34: it has `conversations` and a goal-era
    /// `node_extra_content` without `stale`. It is wound back so main's v34
    /// still runs.
    #[test]
    fn a_pre_merge_conversation_store_still_gets_mains_v34() {
        let (dir, conn) = temp_db();
        let node = insert_node(&conn, "n");
        conn.execute_batch(
            "
            DROP TABLE node_extra_content;
            CREATE TABLE node_extra_content (
                id           BLOB PRIMARY KEY NOT NULL,
                node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                content_type TEXT NOT NULL CHECK (content_type IN ('goal', 'design', 'plan', 'notes', 'details', 'summary')),
                body         TEXT NOT NULL DEFAULT '',
                updated_at   INTEGER NOT NULL,
                UNIQUE (node_id, content_type)
            );
            PRAGMA user_version = 35;
            ",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_extra_content (id, node_id, content_type, body, updated_at)
             VALUES (?1, ?2, 'goal', 'Ship it.', 0)",
            params![
                uuid::Uuid::new_v4().as_bytes().as_slice(),
                node.as_bytes().as_slice()
            ],
        )
        .unwrap();

        apply_migrations(&conn).unwrap();

        assert_eq!(content(&conn, node, "details").unwrap().0, "Ship it.");
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_USER_VERSION);
        let conversations: bool = conn
            .prepare("SELECT 1 FROM sqlite_master WHERE name = 'conversations'")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(conversations);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_summary_goes_stale_when_its_details_or_obligations_change() {
        let (dir, conn) = temp_db();
        let node = insert_node(&conn, "n");
        let repo = crate::outline::repos::NodeRepo::new(&conn);
        let stale = || content(&conn, node, "summary").unwrap().1 == 1;

        repo.set_extra_content(node, "summary", "What N covers.").unwrap();
        assert!(!stale());
        repo.set_extra_content(node, "details", "More about N.").unwrap();
        assert!(stale(), "writing details marks it");

        repo.set_extra_content(node, "summary", "What N covers now.").unwrap();
        assert!(!stale(), "rewriting the summary clears it");
        repo.set_extra_content(node, "details", "More about N.").unwrap();
        assert!(!stale(), "an unchanged body is no change");

        let obligation = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO node_obligations (id, node_id, kind, ordinal, body, created_at, updated_at)
             VALUES (?1, ?2, 'requirement', 0, 'Must work.', 0, 0)",
            params![obligation.as_bytes().as_slice(), node.as_bytes().as_slice()],
        )
        .unwrap();
        assert!(stale(), "adding an obligation marks it");

        repo.set_extra_content(node, "summary", "What N covers now.").unwrap();
        conn.execute(
            "UPDATE node_obligations SET updated_at = 5 WHERE id = ?1",
            params![obligation.as_bytes().as_slice()],
        )
        .unwrap();
        assert!(!stale(), "a timestamp-only update is no change");
        conn.execute(
            "DELETE FROM node_obligations WHERE id = ?1",
            params![obligation.as_bytes().as_slice()],
        )
        .unwrap();
        assert!(stale(), "deleting an obligation marks it");
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod plan_step_migration_tests {
    use super::*;
    use crate::outline::repos::PlanStepRepo;
    use crate::outline::uuid_blob::uuid_to_blob;
    use std::fs;

    fn temp_db() -> (std::path::PathBuf, Connection) {
        let dir =
            tod_test_util::scratch_dir(format!("tod-plan-step-schema-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tod.db");
        let conn = open_writer_connection(&path).unwrap();
        (dir, conn)
    }

    /// Regression test for a real SQLite quirk: rebuilding `interview_changes`
    /// (dropping it and renaming a replacement into place, to add plan-step
    /// entities to its CHECK constraint) makes ALTER TABLE RENAME rewrite
    /// every trigger body referencing the table, which transiently reparses
    /// unrelated triggers (e.g. `trg_ic_obligation_insert`) against a schema
    /// where neither the old nor new name resolves yet — surfacing as a bogus
    /// "no such table: interview_changes". `PRAGMA legacy_alter_table=ON`
    /// around the rename avoids the rewrite pass entirely.
    #[test]
    fn plan_step_tables_and_triggers_survive_fresh_bootstrap() {
        let (dir, conn) = temp_db();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        for expected in [
            "node_plan_steps",
            "node_plan_step_deps",
            "node_plan_step_obligations",
            "interview_changes",
        ] {
            assert!(
                tables.contains(&expected.to_string()),
                "missing table {expected}"
            );
        }

        // An obligation insert (the trigger that broke during development)
        // must still record an interview_changes row after the rebuild.
        let node_id = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at)
             VALUES (?1, 'x', 'x', 0, 0)",
            rusqlite::params![uuid_to_blob(node_id)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_obligations (id, node_id, kind, ordinal, section, body, phase, created_at, updated_at)
             VALUES (?1, ?2, 'requirement', 1, NULL, 'x', 'requirements', 0, 0)",
            rusqlite::params![uuid_to_blob(uuid::Uuid::new_v4()), uuid_to_blob(node_id)],
        )
        .unwrap();
        let changes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM interview_changes WHERE entity = 'obligation'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(changes, 1);

        // A plan step insert must also record an interview_changes row.
        let repo = PlanStepRepo::new(&conn);
        let step_id = uuid::Uuid::new_v4();
        repo.insert_at(step_id, node_id, 0, "do the thing").unwrap();
        let plan_changes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM interview_changes WHERE entity = 'plan_step'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(plan_changes, 1);

        let _ = fs::remove_dir_all(dir);
    }

    /// A v26 store — no `prior` column, the original obligation triggers —
    /// upgrades so deletes and edits keep the old row.
    #[test]
    fn v27_upgrade_keeps_prior_obligation_rows() {
        let (dir, conn) = temp_db();
        conn.execute_batch(
            "
            DROP TRIGGER trg_ic_obligation_update;
            DROP TRIGGER trg_ic_obligation_delete;
            ALTER TABLE interview_changes DROP COLUMN prior;
            CREATE TRIGGER trg_ic_obligation_delete AFTER DELETE ON node_obligations BEGIN
                INSERT INTO interview_changes (node_id, entity, entity_id, op, fields, actor, at)
                VALUES (OLD.node_id, 'obligation', OLD.id, 'delete', NULL, 'user', 0);
            END;
            PRAGMA user_version = 26;
            ",
        )
        .unwrap();
        apply_migrations(&conn).unwrap();
        // Running the step again (as under a renumbered version) is harmless.
        migrate_v26_to_v27(&conn).unwrap();

        let node_id = uuid::Uuid::new_v4();
        let obligation_id = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at)
             VALUES (?1, 'x', 'x', 0, 0)",
            rusqlite::params![uuid_to_blob(node_id)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_obligations (id, node_id, kind, ordinal, section, body, phase, created_at, updated_at)
             VALUES (?1, ?2, 'constraint', 1, 'S', 'before', 'design', 0, 0)",
            rusqlite::params![uuid_to_blob(obligation_id), uuid_to_blob(node_id)],
        )
        .unwrap();
        conn.execute(
            "UPDATE node_obligations SET body = 'after' WHERE id = ?1",
            rusqlite::params![uuid_to_blob(obligation_id)],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM node_obligations WHERE id = ?1",
            rusqlite::params![uuid_to_blob(obligation_id)],
        )
        .unwrap();
        let priors: Vec<(String, String)> = conn
            .prepare(
                "SELECT op, json_extract(prior, '$.body') FROM interview_changes
                 WHERE entity = 'obligation' AND prior IS NOT NULL ORDER BY rev",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            priors,
            vec![
                ("update".into(), "before".into()),
                ("delete".into(), "after".into())
            ]
        );
        let _ = fs::remove_dir_all(dir);
    }

    /// A v35 store (main before the conversation view) — drafting tables, obligation mark columns, and the
    /// change-log triggers that read them — upgrades with its obligations and
    /// change log intact and nothing left naming the dropped columns.
    /// v41 widens `node_plan_steps.status` to `partial` and adds `note`,
    /// keeping every row and the table's own indexes and triggers.
    #[test]
    fn v41_adds_partial_and_note_to_plan_steps() {
        use rusqlite::params;
        let (dir, conn) = temp_db();
        let dependents = |conn: &Connection| -> Vec<String> {
            conn.prepare(
                "SELECT type || ' ' || name FROM sqlite_master
                 WHERE tbl_name = 'node_plan_steps' AND type IN ('index', 'trigger')
                   AND sql IS NOT NULL ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
        };
        let before = dependents(&conn);
        let dependent_sql: Vec<String> = conn
            .prepare(
                "SELECT sql FROM sqlite_master
                 WHERE tbl_name = 'node_plan_steps' AND type IN ('index', 'trigger')
                   AND sql IS NOT NULL",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        // Put the table back in its v40 shape, dependents and all.
        conn.execute_batch(
            "
            PRAGMA foreign_keys=OFF;
            DROP TABLE node_plan_steps;
            CREATE TABLE node_plan_steps (
                id           BLOB PRIMARY KEY NOT NULL,
                node_id      BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                ordinal      INTEGER NOT NULL,
                body         TEXT NOT NULL,
                status       TEXT NOT NULL CHECK (status IN
                                 ('pending','ready','in_progress','implemented','verified','blocked')),
                created_at   INTEGER NOT NULL,
                updated_at   INTEGER NOT NULL,
                UNIQUE (node_id, ordinal)
            );
            PRAGMA foreign_keys=ON;
            ",
        )
        .unwrap();
        // The sync triggers read every column, `phase` (v77) among them:
        // they come back below, as `sync::install` puts them back after
        // migrating.
        for sql in dependent_sql.iter().filter(|sql| !sql.contains("phase")) {
            conn.execute_batch(sql).unwrap();
        }
        let node_id = uuid::Uuid::new_v4();
        let step_id = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at)
             VALUES (?1, 'x', 'x', 0, 0)",
            params![uuid_to_blob(node_id)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_plan_steps (id, node_id, ordinal, body, status, created_at, updated_at)
             VALUES (?1, ?2, 1, 'keep me', 'blocked', 3, 4)",
            params![uuid_to_blob(step_id), uuid_to_blob(node_id)],
        )
        .unwrap();

        migrate_v40_to_v41(&conn).unwrap();
        // Running it again is harmless.
        migrate_v40_to_v41(&conn).unwrap();
        migrate_v41_to_v42(&conn).unwrap();
        migrate_v41_to_v42(&conn).unwrap();
        ensure_plan_step_phase(&conn).unwrap();
        crate::sync::install(&conn).unwrap();

        assert_eq!(dependents(&conn), before);
        let row: (String, String, Option<String>) = conn
            .query_row(
                "SELECT body, status, note FROM node_plan_steps WHERE id = ?1",
                params![uuid_to_blob(step_id)],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("keep me".into(), "blocked".into(), None));
        conn.execute(
            "UPDATE node_plan_steps SET status = 'partial', note = 'needs a key' WHERE id = ?1",
            params![uuid_to_blob(step_id)],
        )
        .unwrap();

        // v43: `failed`, and the note history seeded from each step's note.
        migrate_v42_to_v43(&conn).unwrap();
        migrate_v42_to_v43(&conn).unwrap();
        // v43 rebuilt the table as it was then; v77 adds `phase` back.
        ensure_plan_step_phase(&conn).unwrap();
        ensure_plan_step_phase(&conn).unwrap();
        assert_eq!(dependents(&conn), before);
        let history: Vec<(String, String)> = conn
            .prepare("SELECT status, body FROM node_plan_step_notes WHERE step_id = ?1")
            .unwrap()
            .query_map(params![uuid_to_blob(step_id)], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(history, vec![("partial".into(), "needs a key".into())]);
        conn.execute(
            "UPDATE node_plan_steps SET status = 'failed' WHERE id = ?1",
            params![uuid_to_blob(step_id)],
        )
        .unwrap();
        let fk_problems: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(fk_problems, 0);
        let foreign_keys: i64 = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(foreign_keys, 1);
        drop(conn);
        let _ = fs::remove_dir_all(dir);
    }

    /// v46 lets a finding be `rejected`, keeping every finding and response
    /// that is already there.
    #[test]
    fn v46_lets_a_finding_be_rejected() {
        use crate::outline::uuid_blob::uuid_to_blob;
        use rusqlite::params;
        let (dir, conn) = temp_db();
        let node_id = uuid::Uuid::new_v4();
        let finding_id = uuid::Uuid::new_v4();
        // Put the table back in its v44 shape.
        conn.execute_batch(
            "DROP TABLE review_findings;
             CREATE TABLE review_findings (
                 id BLOB PRIMARY KEY NOT NULL,
                 node_id BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
                 conversation_id BLOB REFERENCES conversations(id) ON DELETE SET NULL,
                 seq INTEGER NOT NULL,
                 severity TEXT NOT NULL CHECK (severity IN ('high','medium','low')),
                 file TEXT, line INTEGER, summary TEXT NOT NULL, detail TEXT,
                 status TEXT NOT NULL DEFAULT 'open'
                     CHECK (status IN ('open','fixed','out_of_scope','declined')),
                 response TEXT,
                 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
                 UNIQUE (node_id, seq)
             );
             CREATE INDEX idx_review_findings_node ON review_findings(node_id, seq);",
        )
        .unwrap();
        crate::outline::repos::NodeRepo::new(&conn)
            .create_with_id(node_id, "reviewed", "Reviewed")
            .unwrap();
        conn.execute(
            "INSERT INTO review_findings (id, node_id, seq, severity, summary, status, response,
                                          created_at, updated_at)
             VALUES (?1, ?2, 1, 'high', 'keep me', 'declined', 'not worth it', 1, 2)",
            params![uuid_to_blob(finding_id), uuid_to_blob(node_id)],
        )
        .unwrap();

        migrate_v45_to_v46(&conn).unwrap();
        migrate_v45_to_v46(&conn).unwrap();

        let row: (String, String, Option<String>) = conn
            .query_row(
                "SELECT summary, status, response FROM review_findings WHERE id = ?1",
                params![uuid_to_blob(finding_id)],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            ("keep me".into(), "declined".into(), Some("not worth it".into()))
        );
        conn.execute(
            "UPDATE review_findings SET status = 'rejected' WHERE id = ?1",
            params![uuid_to_blob(finding_id)],
        )
        .unwrap();
        let index: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'idx_review_findings_node'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(index, 1);
        let foreign_keys: i64 = conn
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert_eq!(foreign_keys, 1);
        drop(conn);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn v37_upgrade_drops_drafting_and_obligation_marks() {
        use rusqlite::params;
        let (dir, conn) = temp_db();
        // Rebuild the v35 shape on top of the fresh store.
        migrate_v24_to_v25(&conn).unwrap();
        migrate_v26_to_v27(&conn).unwrap();
        conn.pragma_update(None, "user_version", 35).unwrap();
        let node_id = uuid::Uuid::new_v4();
        let obligation_id = uuid::Uuid::new_v4();
        let session_id = uuid::Uuid::new_v4();
        conn.execute(
            "INSERT INTO nodes (id, slug, title, created_at, updated_at)
             VALUES (?1, 'x', 'x', 0, 0)",
            params![uuid_to_blob(node_id)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO node_obligations (id, node_id, kind, ordinal, section, body, phase,
                 visual_design_path, created_at, updated_at, provenance, attention, attention_why)
             VALUES (?1, ?2, 'constraint', 1, 'S', 'keep me', 'design', 'm.html', 7, 8,
                 'agent', 'high', 'unsure')",
            params![uuid_to_blob(obligation_id), uuid_to_blob(node_id)],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO drafting_dumps (id, seq, body, created_at) VALUES (?1, 1, 'dump', 0)",
            params![uuid_to_blob(uuid::Uuid::new_v4())],
        )
        .unwrap();
        conn.execute_batch("CREATE TABLE interview_agent_sessions (id BLOB, node_id BLOB, phase TEXT, role TEXT, synced_rev INTEGER, state TEXT, created_at INTEGER, agent_session_id TEXT)").unwrap();
        conn.execute(
            "INSERT INTO interview_agent_sessions
                 (id, node_id, phase, role, synced_rev, state, created_at)
             VALUES (?1, ?2, 'design', 'drafter', 0, 'live', 0)",
            params![uuid_to_blob(session_id), uuid_to_blob(node_id)],
        )
        .unwrap();
        let mark_refs = |conn: &Connection| -> Vec<String> {
            conn.prepare(
                "SELECT type || ' ' || name FROM sqlite_master
                 WHERE sql LIKE '%provenance%' OR sql LIKE '%attention%' OR name LIKE '%drafting%'
                 ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
        };
        assert!(
            mark_refs(&conn).len() >= 5,
            "the v35 fixture should carry the old schema: {:?}",
            mark_refs(&conn)
        );

        migrate_v36_to_v37(&conn).unwrap();
        migrate_v36_to_v37(&conn).unwrap();
        let state: String = conn.query_row("SELECT state FROM interview_agent_sessions WHERE id = ?1", params![uuid_to_blob(session_id)], |r| r.get(0)).unwrap();
        assert_eq!(state, "retired");
        assert!(conn.prepare("SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='trg_buildable_reset'").unwrap().exists([]).unwrap());
        apply_migrations(&conn).unwrap();
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_USER_VERSION);

        assert!(mark_refs(&conn).is_empty(), "{:?}", mark_refs(&conn));
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('node_obligations')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        for column in OBLIGATION_MARK_COLUMNS {
            assert!(!columns.iter().any(|c| c == column), "{column} survived");
        }
        let fk_problems: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(fk_problems, 0);

        // The obligation is intact.
        let row: (
            String,
            String,
            i64,
            Option<String>,
            String,
            Option<String>,
            i64,
        ) = conn
            .query_row(
                "SELECT kind, body, ordinal, section, phase, visual_design_path, created_at
                 FROM node_obligations WHERE id = ?1",
                params![uuid_to_blob(obligation_id)],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            row,
            (
                "constraint".into(),
                "keep me".into(),
                1,
                Some("S".into()),
                "design".into(),
                Some("m.html".into()),
                7
            )
        );
        // The change-log triggers still fire; the later certification migration removes the buildable trigger.
        let triggers: Vec<String> = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name IN (
                 'trg_ic_obligation_insert', 'trg_ic_obligation_update',
                 'trg_ic_obligation_move', 'trg_ic_obligation_delete', 'trg_buildable_reset')
                 ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(triggers.len(), 4, "{triggers:?}");
        conn.execute(
            "UPDATE node_obligations SET body = 'changed' WHERE id = ?1",
            params![uuid_to_blob(obligation_id)],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM node_obligations WHERE id = ?1",
            params![uuid_to_blob(obligation_id)],
        )
        .unwrap();
        let priors: Vec<(String, String)> = conn
            .prepare(
                "SELECT op, json_extract(prior, '$.body') FROM interview_changes
                 WHERE entity = 'obligation' AND prior IS NOT NULL ORDER BY rev",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            priors,
            vec![
                ("update".into(), "keep me".into()),
                ("delete".into(), "changed".into())
            ]
        );
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod reclaim_tests {
    use super::*;

    #[test]
    fn free_space_is_vacuumed_only_past_the_threshold() {
        let dir = tod_test_util::scratch_dir(format!("tod-reclaim-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("t.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v BLOB);").unwrap();
        for _ in 0..40 {
            conn.execute("INSERT INTO t (v) VALUES (zeroblob(100000))", []).unwrap();
        }
        conn.execute("DELETE FROM t", []).unwrap();
        drop(conn);
        let size = |p: &Path| std::fs::metadata(p).unwrap().len();
        let before = size(&db);
        assert!(before > 3_000_000);
        // Below the threshold: left alone.
        assert_eq!(reclaim_free_space(&db, 100_000_000).unwrap(), None);
        assert_eq!(size(&db), before);
        let reclaimed = reclaim_free_space(&db, 1_000_000).unwrap().expect("vacuumed");
        assert!(reclaimed > 3_000_000, "{reclaimed}");
        assert!(size(&db) < before / 2);
        // Nothing left to give back.
        assert_eq!(reclaim_free_space(&db, 1_000_000).unwrap(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn vacuum_on_a_short_disk_is_refused_naming_path_free_and_needed() {
        let dir = tod_test_util::scratch_dir(format!("tod-reclaim-short-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("t.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v BLOB);").unwrap();
        for _ in 0..40 {
            conn.execute("INSERT INTO t (v) VALUES (zeroblob(100000))", []).unwrap();
        }
        conn.execute("DELETE FROM t", []).unwrap();
        drop(conn);
        let before = std::fs::metadata(&db).unwrap().len();
        let err = reclaim_free_space_with(&db, 1_000_000, &|_| Ok(1234)).unwrap_err().to_string();
        assert!(err.contains(&db.display().to_string()), "{err}");
        assert!(err.contains("1234 bytes free") && err.contains("bytes needed"), "{err}");
        assert_eq!(std::fs::metadata(&db).unwrap().len(), before, "must not vacuum");
        // A reading that fails is an error, not a pass.
        let err = reclaim_free_space_with(&db, 1_000_000, &|_| Err(std::io::Error::other("boom"))).unwrap_err();
        assert!(err.to_string().contains("could not read the free space"), "{err:#}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod node_worked_migration_tests {
    use super::*;

    #[test]
    fn an_existing_database_gets_node_worked_and_node_branch_starts() {
        let dir = tod_test_util::scratch_dir(format!("tod-node-worked-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = open_writer_connection(&dir.join("tod.db")).unwrap();
        conn.execute_batch("DROP TABLE node_worked; DROP TABLE node_branch_starts;").unwrap();
        apply_migrations(&conn).unwrap();
        for table in ["node_worked", "node_branch_starts"] {
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1, "{table} missing after migrating an existing database");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
