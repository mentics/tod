//! Starting, finding, replacing, and stopping the daemon, with the real
//! binary.

use std::path::{Path, PathBuf};
use tod_agentd_client::client::{self, DaemonNewer, Identity};
use tod_agentd_client::{Command, Paths};

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_tod-agentd"))
}

/// Stops the daemon and removes its root when a test ends, even by panic: a
/// daemon outlives its parent by design, so a failed assert would leak it.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        stop(&self.0);
    }
}

fn root(name: &str) -> (PathBuf, Cleanup) {
    let dir = tod_test_util::scratch_dir(format!("tod-agentd-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // A database that is there already (a copy under nextest), so no daemon
    // spends seconds of CPU on every migration first.
    drop(tod_store::fleet::schema::open_writer_connection(&dir.join("tod.db")).unwrap());
    (dir.clone(), Cleanup(dir))
}

fn build(stamp: &str, built_at: u64) -> Identity {
    Identity { stamp: stamp.into(), built_at }
}

fn stop(root: &Path) {
    let _ = client::quit(root);
    let _ = std::fs::remove_dir_all(root);
}

/// One root through a daemon's whole life, with two daemon starts in all.
#[test]
fn launches_start_reuse_keep_replace_and_quit_one_daemon() {
    let (root, _cleanup) = root("life");
    let paths = Paths::new(&root);
    let me = build("aaaa", 100);

    // Step "stale info file": the file a dead daemon left is not a daemon.
    std::fs::create_dir_all(paths.dir()).unwrap();
    let stale = tod_agentd_client::Info {
        pid: 1,
        port: 9, // nothing listens
        token: "x".into(),
        stamp: "dead".into(),
        built_at: 1,
        protocol: tod_agentd_client::PROTOCOL,
    };
    std::fs::write(paths.info(), serde_json::to_vec(&stale).unwrap()).unwrap();
    assert!(client::connect(&paths).is_none(), "stale info file: nothing answers");

    // Step "concurrent launches": four at once, over the stale file, start
    // exactly one daemon.
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let (root, me) = (root.clone(), me.clone());
            std::thread::spawn(move || client::ensure_running_as(&root, &exe(), &me).unwrap())
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let pids: std::collections::HashSet<_> = results.iter().map(|r| r.info.pid).collect();
    assert_eq!(pids.len(), 1, "concurrent launches: one daemon: {results:?}");
    assert_eq!(results.iter().filter(|r| r.started).count(), 1, "concurrent launches: one start: {results:?}");
    assert!(results.iter().all(|r| !r.restarted), "concurrent launches: nothing replaced: {results:?}");
    let first = results.iter().find(|r| r.started).unwrap().clone();
    assert_ne!(first.info.pid, 1, "concurrent launches: not the stale file's daemon");

    // Step "relaunch": the same build finds the one running, and it answers.
    let second = client::ensure_running_as(&root, &exe(), &me).unwrap();
    assert!(!second.started && !second.restarted, "relaunch: {second:?}");
    assert_eq!(first.info.pid, second.info.pid, "relaunch: same daemon");
    assert_eq!(first.info.token, second.info.token, "relaunch: same token");
    let mut connection = client::connect(&paths).expect("relaunch: it answers");
    connection.request(Command::Ping).expect("relaunch: ping");
    drop(connection);

    // Step "older build": a newer daemon is left alone.
    let err = client::ensure_running_as(&root, &exe(), &build("old1", 50)).unwrap_err();
    let newer = err.downcast_ref::<DaemonNewer>().expect("older build: DaemonNewer");
    assert_eq!(newer.0.pid, first.info.pid, "older build: names the running daemon");
    // Still the same daemon, still answering.
    let mut connection = client::connect(&paths).expect("older build: still answering");
    assert_eq!(connection.info.pid, first.info.pid, "older build: still the same daemon");
    connection.request(Command::Ping).expect("older build: ping");
    drop(connection);

    // Step "newer build": the older daemon is drained and replaced.
    let new = client::ensure_running_as(&root, &exe(), &build("new1", 200)).unwrap();
    assert!(new.restarted, "newer build: {new:?}");
    assert_ne!(first.info.pid, new.info.pid, "newer build: another process");
    assert_eq!(new.info.stamp, "new1", "newer build: its stamp");

    // Step "quit": stops it once; then there is nothing to stop.
    assert!(client::quit(&root).unwrap(), "quit: stopped the daemon");
    assert!(client::connect(&paths).is_none(), "quit: nothing answers");
    assert!(!client::quit(&root).unwrap(), "quit: nothing left to stop");
}
