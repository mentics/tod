use super::*;
use crate::fleet::schema;
use crate::incidents::observe_request;
use crate::outline::repos::NodeRepo;

const MIN: i64 = 60_000;

fn setup(nodes: usize) -> (std::path::PathBuf, Connection, Vec<Uuid>) {
    let dir = tod_test_util::scratch_dir(format!("tod-misses-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
    let ids = (0..nodes)
        .map(|i| {
            let id = Uuid::new_v4();
            NodeRepo::new(&conn).create_with_id(id, &format!("n{i}"), &format!("n{i}")).unwrap();
            id
        })
        .collect();
    (dir, conn, ids)
}

fn ask(conn: &Connection, node: Uuid, error: &str, now: i64) {
    observe_request(conn, node, None, "a request", error, now).unwrap();
}

const HOSTS: [&str; 3] = [
    "frobnicator wire failed against db1.prod.example.com (10.0.0.5): socket closed by peer",
    "frobnicator wire failed against db2.prod.example.com (10.0.7.9): socket closed by peer, retry 3",
    "frobnicator wire failed against replica.internal (172.16.4.2): socket closed by peer at 0xdeadbeef",
];

#[test]
fn singleton_signatures_differing_only_in_host_or_ip_are_one_suspected_miss() {
    let (_d, conn, n) = setup(3);
    for (i, text) in HOSTS.iter().enumerate() {
        ask(&conn, n[i], text, i as i64 * MIN);
    }
    // Their signatures differ, so no incident opened.
    assert!(crate::incidents::list_all(&conn).unwrap().is_empty());
    let misses = suspected_misses(&conn, 0).unwrap();
    assert_eq!(misses.len(), 1, "{misses:?}");
    assert_eq!((misses[0].count, misses[0].nodes.len(), misses[0].signatures.len()), (3, 3, 3));
    assert!(misses[0].sample.contains("frobnicator"));
}

#[test]
fn unrelated_texts_are_not_grouped() {
    let (_d, conn, n) = setup(3);
    ask(&conn, n[0], "the linker could not find libfoo for target x", 0);
    ask(&conn, n[1], "permission to the staging bucket was refused outright", MIN);
    ask(&conn, n[2], "frobnicator wire failed against db1.prod.example.com", 2 * MIN);
    assert!(suspected_misses(&conn, 0).unwrap().is_empty());
}

#[test]
fn the_stats_count_sightings_and_render_the_new_lines() {
    let (_d, conn, n) = setup(3);
    for (i, text) in HOSTS.iter().enumerate() {
        ask(&conn, n[i], text, 10 * MIN + i as i64 * MIN);
    }
    let now = 4 * 3_600_000;
    let s = stats(&conn, 0, now).unwrap();
    assert_eq!((s.total, s.signatures, s.single_node_signatures), (3, 3, 3));
    assert_eq!(s.by_kind.get("tool_broken"), Some(&3));
    assert_eq!(s.by_hours_ago.get(&3), Some(&3));
    let text = crate::lesson_stats::compute(&conn, Some(0)).unwrap().render();
    assert!(text.contains("Classifier sightings"), "{text}");
    assert!(text.contains("seen on one node only"), "{text}");
    assert!(text.contains("Suspected classifier misses"), "{text}");
    assert!(text.contains("frobnicator wire failed against"), "{text}");
}

#[test]
fn a_lesson_is_written_once_per_group_key() {
    let (_d, conn, n) = setup(3);
    for (i, text) in HOSTS.iter().enumerate() {
        ask(&conn, n[i], text, i as i64 * MIN);
    }
    assert_eq!(file_lessons(&conn, 5 * MIN).unwrap(), 1);
    assert_eq!(file_lessons(&conn, 6 * MIN).unwrap(), 0);
    let key = suspected_misses(&conn, 0).unwrap()[0].key();
    assert!(crate::lessons::by_event(&conn, &key).unwrap().is_some());
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM improvement_lessons", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn the_prefix_keeps_the_meaningful_words_of_a_connection_failure() {
    assert_eq!(
        normalise_prefix("could not connect to server: Connection refused"),
        "could not connect to server connection refused"
    );
}

#[test]
fn the_prefix_masks_numbers_hosts_paths_and_ids() {
    assert_eq!(
        normalise_prefix("Error: connect to db1.example.com 10.0.0.5 /var/x failed"),
        normalise_prefix("error: connect to db9.other.net 10.9.9.9 /tmp/y failed")
    );
}

#[test]
fn the_prefix_masks_single_label_hosts_but_not_ordinary_words() {
    assert_eq!(
        normalise_prefix(r#"connection to server at "db" failed"#),
        normalise_prefix(r#"connection to server at "postgres" failed"#)
    );
    assert_eq!(normalise_prefix("could not reach host=db now"), normalise_prefix("could not reach host=cache now"));
    assert_eq!(normalise_prefix("dial db:5432 refused"), normalise_prefix("dial redis:6379 refused"));
    assert_eq!(normalise_prefix("dial tcp://db/x refused"), normalise_prefix("dial tcp://cache/x refused"));
    // Ordinary words stay.
    assert_eq!(normalise_prefix("failed to connect to server"), "failed to connect to server");
    assert_eq!(normalise_prefix("the linker could not find libfoo"), "the linker could not find libfoo");
    assert_ne!(normalise_prefix("socket closed by peer"), normalise_prefix("socket opened by peer"));
}

#[test]
fn every_observed_failure_is_logged_and_non_parking_kinds_never_open_incidents() {
    use crate::incident_class::Source;
    let (_d, conn, n) = setup(3);
    crate::incidents::observe(&conn, n[0], Source::Agent, "turn", "the linker could not find libfoo for target x", 0).unwrap();
    ask(&conn, n[1], "the linker could not find libfoo for target y", MIN);
    crate::incidents::observe(&conn, n[2], Source::Other, "checks", "The runner has received a shutdown signal.", 2 * MIN)
        .unwrap();
    let s = stats(&conn, 0, 3 * MIN).unwrap();
    assert_eq!(s.total, 3, "{s:?}");
    assert!(s.by_kind.contains_key("work") && s.by_kind.contains_key("ci_infra"), "{s:?}");
    assert!(crate::incidents::list_all(&conn).unwrap().is_empty());
    // `work` is keyed by its text, never by an empty signature.
    let empty: i64 =
        conn.query_row("SELECT COUNT(*) FROM incident_sighting_log WHERE signature = ''", [], |r| r.get(0)).unwrap();
    assert_eq!(empty, 0);
}
