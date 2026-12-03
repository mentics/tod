//! Gap 164: `tod-cli verdicts list --unchecked` lists what the gate still owes
//! a verdict, including a `verified` one by a method that did not exercise the
//! running work on an obligation that is not code-only.

use std::path::Path;
use std::process::Command;
use tod_store::fleet::{FleetPaths, FleetStore, schema};
use tod_store::outline::repos::{NodeRepo, ObligationRepo};
use tod_store::verification::{VerdictHow, VerdictRepo};
use uuid::Uuid;

fn cli(root: &Path, node: Uuid, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_tod-cli"))
        .arg("--data-root")
        .arg(root)
        .args(args)
        .env("TOD_NO_DAEMON", "1")
        .env_remove("TOD_DATA_ROOT")
        .env("TOD_IMPLEMENT_NODE", node.to_string())
        .output()
        .expect("run tod-cli");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim_end().to_string()
}

#[test]
fn unchecked_lists_a_static_verdict_on_a_live_obligation() {
    let root = tod_test_util::scratch_dir("tod-cli-verdicts");
    let node = Uuid::new_v4();
    let (statically, live) = (Uuid::new_v4(), Uuid::new_v4());
    {
        drop(FleetStore::open(&root).unwrap());
        let conn = schema::open_writer_connection(FleetPaths::new(&root).unwrap().db()).unwrap();
        NodeRepo::new(&conn).create_with_id(node, "node", "Node").unwrap();
        let obligations = ObligationRepo::new(&conn);
        for (id, body) in [(statically, "Shows the export"), (live, "Saves the file")] {
            obligations.insert_at(id, node, "requirement", usize::MAX, None, body, "requirements").unwrap();
        }
        let verdicts = VerdictRepo::new(&conn);
        verdicts.record(node, statically, None, "verified", "Read it.", &VerdictHow::method("static")).unwrap();
        verdicts.record(node, live, None, "verified", "Ran it.", &VerdictHow::method("live")).unwrap();
    }
    let node_arg = node.to_string();
    let listed = cli(&root, node, &["verdicts", "list", "--node", &node_arg, "--unchecked"]);
    assert!(listed.contains("Shows the export"), "{listed}");
    assert!(!listed.contains("Saves the file"), "{listed}");
}
