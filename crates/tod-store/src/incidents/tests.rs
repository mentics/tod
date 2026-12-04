use super::*;
use crate::decisions::{Brief, DecisionRepo, NewDecision, REASON_BROKEN};
use crate::fleet::schema;
use crate::outline::repos::NodeRepo;

const AUTH: &str = "GitHub rejected the token (HTTP 401): it is expired, revoked, or mistyped";
const MIN: i64 = 60_000;

fn setup(nodes: usize) -> (std::path::PathBuf, Connection, Vec<Uuid>) {
    let dir = tod_test_util::scratch_dir(format!("tod-incidents-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
    let ids: Vec<Uuid> = (0..nodes)
        .map(|i| {
            let id = Uuid::new_v4();
            NodeRepo::new(&conn).create_with_id(id, &format!("n{i}"), &format!("n{i}")).unwrap();
            id
        })
        .collect();
    (dir, conn, ids)
}

fn fail(conn: &Connection, node: Uuid, error: &str, now: i64) -> Observed {
    observe(conn, node, Source::Github, "reading the pull request", error, now).unwrap()
}

#[test]
fn a_work_failure_never_opens_or_parks() {
    let (_dir, conn, n) = setup(2);
    for node in &n {
        let seen = observe(&conn, *node, Source::Agent, "a turn", "error[E0308]: mismatched types", 1_000).unwrap();
        assert_eq!(seen.verdict, Verdict::None);
    }
    assert!(list_all(&conn).unwrap().is_empty());
}

#[test]
fn the_first_node_retries_and_the_second_within_the_window_opens_one_incident_covering_both() {
    let (_dir, conn, n) = setup(3);
    let first = fail(&conn, n[0], AUTH, 0);
    assert_eq!((first.verdict, first.attempt), (Verdict::Retry, 1));
    // The same node again is still only a retry.
    assert_eq!(fail(&conn, n[0], AUTH, MIN).verdict, Verdict::Retry);

    let second = fail(&conn, n[1], AUTH, 2 * MIN);
    assert_eq!(second.verdict, Verdict::Parked);
    assert!(second.opened);
    let incident = second.incident.unwrap();
    assert_eq!((incident.kind, incident.signature.as_str()), (Kind::Auth, "auth:github"));
    let held: Vec<Uuid> =
        members(&conn, incident.id).unwrap().into_iter().filter(|m| m.parked()).map(|m| m.node_id).collect();
    assert!(held.contains(&n[0]) && held.contains(&n[1]));

    // A third node parks on it at once: no retry, nothing opened.
    let third = fail(&conn, n[2], AUTH, 3 * MIN);
    assert_eq!(third.verdict, Verdict::Parked);
    assert!(!third.opened);
    assert_eq!(list_open(&conn).unwrap().len(), 1);
    let parking = parking_of(&conn, n[2]).unwrap().unwrap();
    assert_eq!(parking.parked_nodes, 3);
    assert_eq!(parking.who(), "GitHub auth failing, 3 nodes");
}

#[test]
fn a_second_node_after_the_window_is_a_fresh_first_sighting() {
    let (_dir, conn, n) = setup(2);
    fail(&conn, n[0], AUTH, 0);
    let late = fail(&conn, n[1], AUTH, WINDOW_MS + MIN);
    assert_eq!(late.verdict, Verdict::Retry);
    assert!(list_open(&conn).unwrap().is_empty());
}

#[test]
fn a_failed_probe_backs_off_and_a_successful_one_resolves_and_releases_staggered() {
    let (_dir, conn, n) = setup(3);
    fail(&conn, n[0], AUTH, 0);
    let id = fail(&conn, n[1], AUTH, 0).incident.unwrap().id;
    fail(&conn, n[2], AUTH, 0);

    // Nothing is probed before the first interval.
    assert!(pass(&conn, MIN).unwrap().resumed.is_empty());
    let passed = pass(&conn, PROBE_FIRST_MS).unwrap();
    assert_eq!(passed.resumed.len(), 1);
    let probe = passed.resumed[0];
    assert_eq!(get(&conn, id).unwrap().unwrap().probe_node, Some(probe));
    assert_eq!(take_released(&conn, PROBE_FIRST_MS).unwrap(), vec![probe]);
    assert!(take_released(&conn, PROBE_FIRST_MS).unwrap().is_empty(), "taken once");

    // The probe failed again: parked, one attempt counted, the next later.
    let again = fail(&conn, probe, AUTH, PROBE_FIRST_MS + 1_000);
    assert_eq!(again.verdict, Verdict::Parked);
    let incident = get(&conn, id).unwrap().unwrap();
    assert_eq!((incident.probe_attempts, incident.probe_node), (1, None));
    assert_eq!(incident.next_probe_at, Some(PROBE_FIRST_MS + 1_000 + probe_backoff_ms(1)));
    assert!(probe_backoff_ms(1) > PROBE_FIRST_MS);

    // The next probe goes to a node that has not been probed, and succeeds.
    let at = incident.next_probe_at.unwrap();
    let passed = pass(&conn, at).unwrap();
    let second_probe = passed.resumed[0];
    assert_ne!(second_probe, probe);
    node_ok(&conn, second_probe, at + 1_000).unwrap();
    let incident = get(&conn, id).unwrap().unwrap();
    assert_eq!(incident.status, STATUS_RESOLVED);

    // The two still parked come back one stagger apart, not together.
    let mut resumed = Vec::new();
    let mut now = at + 1_000;
    for _ in 0..3 {
        resumed.push(pass(&conn, now).unwrap().resumed);
        now += RELEASE_STAGGER_MS;
    }
    let lens: Vec<usize> = resumed.iter().map(Vec::len).collect();
    assert_eq!(lens.iter().sum::<usize>(), 2, "{lens:?}");
    assert!(lens.iter().all(|l| *l <= 1), "released one at a time: {lens:?}");
    assert!(parking_for_nodes(&conn, &n).unwrap().is_empty());
}

#[test]
fn a_probe_that_does_not_park_again_within_the_grace_resolves_the_incident() {
    let (_dir, conn, n) = setup(2);
    fail(&conn, n[0], AUTH, 0);
    let id = fail(&conn, n[1], AUTH, 0).incident.unwrap().id;
    pass(&conn, PROBE_FIRST_MS).unwrap();
    assert!(get(&conn, id).unwrap().unwrap().is_open());
    let passed = pass(&conn, PROBE_FIRST_MS + PROBE_GRACE_MS).unwrap();
    assert_eq!(passed.resolved, vec![id]);
    assert_eq!(get(&conn, id).unwrap().unwrap().status, STATUS_RESOLVED);
}

fn in_cloud(conn: &Connection, nodes: &[Uuid]) {
    for node in nodes {
        crate::cloud_nodes::upsert(conn, *node, "node-sandbox", "alice", 1).unwrap();
    }
}

#[test]
fn a_cloud_probe_gets_the_longer_grace_before_it_counts_as_succeeded() {
    let (_dir, conn, n) = setup(2);
    in_cloud(&conn, &n);
    fail(&conn, n[0], AUTH, 0);
    let id = fail(&conn, n[1], AUTH, 0).incident.unwrap().id;
    pass(&conn, PROBE_FIRST_MS).unwrap();
    // The local grace is not enough: the sandbox has to wake and look.
    let early = pass(&conn, PROBE_FIRST_MS + PROBE_GRACE_MS).unwrap();
    assert!(early.resolved.is_empty(), "{early:?}");
    let late = pass(&conn, PROBE_FIRST_MS + CLOUD_PROBE_GRACE_MS).unwrap();
    assert_eq!(late.resolved, vec![id]);
}

#[test]
fn an_incident_only_cloud_nodes_have_asks_the_user_instead_of_starting_an_investigation() {
    let (_dir, conn, n) = setup(2);
    in_cloud(&conn, &n);
    let down = "GitHub is unavailable (HTTP 503)";
    fail(&conn, n[0], down, 0);
    let id = fail(&conn, n[1], down, 0).incident.unwrap().id;
    let early = pass(&conn, PROBE_FIRST_MS).unwrap();
    observe(&conn, early.resumed[0], Source::Github, "reading the pull request", down, PROBE_FIRST_MS + 1).unwrap();
    let late = pass(&conn, ESCALATE_AFTER_MS + 1).unwrap();
    assert_eq!(late.requests.len(), 1, "a sandbox has no local autopilot to investigate: {late:?}");
    assert_eq!(late.requests[0].0, id);
    assert!(late.investigations.is_empty());
}

#[test]
fn an_incident_with_a_local_node_is_represented_by_it_not_by_a_sandbox() {
    let (_dir, conn, n) = setup(3);
    in_cloud(&conn, &n[..2]);
    fail(&conn, n[0], AUTH, 0);
    fail(&conn, n[1], AUTH, 0);
    fail(&conn, n[2], AUTH, 10);
    let first = pass(&conn, 1_000).unwrap();
    assert_eq!(first.requests[0].1, n[2]);
}

#[test]
fn an_auth_incident_is_escalated_once_with_one_representative() {
    let (_dir, conn, n) = setup(3);
    fail(&conn, n[0], AUTH, 0);
    let id = fail(&conn, n[1], AUTH, 0).incident.unwrap().id;
    fail(&conn, n[2], AUTH, 0);
    let first = pass(&conn, 1_000).unwrap();
    assert_eq!(first.requests.len(), 1);
    assert_eq!(first.requests[0].0, id);
    assert_eq!(first.requests[0].1, n[0], "the longest-parked node represents it");
    // Not again, however often the daemon ticks.
    for t in [2_000, 3_000, 60_000] {
        assert!(pass(&conn, t).unwrap().requests.is_empty());
    }
}

#[test]
fn an_incident_that_may_clear_itself_is_escalated_to_an_investigation_only_after_a_while() {
    let (_dir, conn, n) = setup(2);
    let down = "GitHub is unavailable (HTTP 503)";
    fail(&conn, n[0], down, 0);
    let id = fail(&conn, n[1], down, 0).incident.unwrap().id;
    assert_eq!(get(&conn, id).unwrap().unwrap().kind, Kind::ServiceDown);
    // Probes go on, no escalation yet.
    let early = pass(&conn, PROBE_FIRST_MS).unwrap();
    assert!(early.investigations.is_empty() && early.requests.is_empty());
    assert!(get(&conn, id).unwrap().unwrap().escalated_at.is_none());
    // The probe failed; after the threshold the incident is claimed once.
    let probe = early.resumed[0];
    observe(&conn, probe, Source::Github, "reading the pull request", down, PROBE_FIRST_MS + 1).unwrap();
    let late = pass(&conn, ESCALATE_AFTER_MS + 1).unwrap();
    assert!(late.requests.is_empty(), "an investigation, not a request to the user");
    let claimed = get(&conn, id).unwrap().unwrap();
    assert!(claimed.escalated_at.is_some() && claimed.escalation_node.is_some());
    // The claimed node is released as the probe so its autopilot runs the session.
    let (incident, node) = *late.investigations.first().expect("the investigation was handed to its node");
    assert_eq!(incident, id);
    assert_eq!(investigation_for(&conn, node).unwrap().unwrap().id, id);
    run_op(&conn, &Op::RecordInvestigation { incident: id, conversation: Uuid::new_v4() }).unwrap();
    assert!(investigation_for(&conn, node).unwrap().is_none());
    assert_eq!(get(&conn, id).unwrap().unwrap().status, STATUS_INVESTIGATING);
}

#[test]
fn a_node_that_proceeds_on_its_own_is_unparked_and_forgotten() {
    let (_dir, conn, n) = setup(3);
    fail(&conn, n[0], AUTH, 0);
    fail(&conn, n[1], AUTH, 0);
    node_ok(&conn, n[0], 1_000).unwrap();
    assert!(parking_of(&conn, n[0]).unwrap().is_none());
    assert!(parking_of(&conn, n[1]).unwrap().is_some());
    // Its sighting is gone too: a later failure of another node starts over.
    fail(&conn, n[2], "GitHub is unavailable (HTTP 502)", 2_000);
    node_ok(&conn, n[2], 3_000).unwrap();
    assert_eq!(fail(&conn, n[0], "GitHub is unavailable (HTTP 502)", 4_000).verdict, Verdict::Retry);
}

fn ask_broken(conn: &Connection, node: Uuid, error: &str, now: i64) -> Option<JoinedIncident> {
    let decision = NewDecision {
        question: "Tool broken".into(),
        reason: REASON_BROKEN.into(),
        guard_reask: true,
        brief: Brief { need: "fix".into(), error: error.into(), ..Default::default() },
        ..Default::default()
    };
    attach_request(conn, node, None, None, &decision, now).unwrap()
}

#[test]
fn an_agent_filed_broken_request_joins_an_incident_instead_of_filing() {
    let (_dir, conn, n) = setup(3);
    let error = "tod-cli: database is locked (pid 4411)";
    // The first is filed (a sighting is noted); the second opens the incident.
    assert!(ask_broken(&conn, n[0], error, 0).is_none());
    let decision = DecisionRepo::new(&conn)
        .create(
            n[0],
            None,
            None,
            &NewDecision {
                question: "Tool broken".into(),
                reason: REASON_BROKEN.into(),
                brief: Brief { need: "fix".into(), error: error.into(), ..Default::default() },
                ..Default::default()
            },
        )
        .unwrap();
    note_request(&conn, n[0], decision.id).unwrap();
    let joined = ask_broken(&conn, n[1], "tod-cli: database is locked (pid 98)", MIN).expect("opened by the second node");
    assert!(joined.message.contains("known incident"));
    let incident = list_open(&conn).unwrap().remove(0);
    assert_eq!(incident.kind, Kind::ToolBroken);
    assert_eq!(incident.escalation_decision, Some(decision.id), "the first node's request is the incident's one");
    // A third matches the open incident; no new request, no second escalation.
    assert!(ask_broken(&conn, n[2], "tod-cli: database is locked (pid 7)", 2 * MIN).is_some());
    assert!(pass(&conn, 3 * MIN).unwrap().requests.is_empty());
    // Work that is not an incident's cause is filed as usual.
    assert!(ask_broken(&conn, n[2], "the design says X but the code says Y", 4 * MIN).is_none());
}

#[test]
fn the_same_bot_silent_on_several_nodes_is_one_notice_that_parks_nothing_and_expires() {
    let (_dir, conn, n) = setup(3);
    let sig = "service_down:bot-silent:greptile";
    assert!(notice(&conn, n[0], sig, "greptile silent on several pull requests", "PR 1", 0).unwrap().incident.is_none());
    let opened = notice(&conn, n[1], sig, "greptile silent on several pull requests", "PR 2", MIN).unwrap();
    assert!(opened.opened);
    let id = opened.incident.unwrap().id;
    assert!(get(&conn, id).unwrap().unwrap().notice);
    // A third is added to it, not a new one.
    assert!(!notice(&conn, n[2], sig, "greptile silent on several pull requests", "PR 3", 2 * MIN).unwrap().opened);
    assert_eq!(members(&conn, id).unwrap().len(), 3);
    // Nothing is parked, probed or resumed.
    assert!(parking_for_nodes(&conn, &n).unwrap().is_empty());
    assert!(pass(&conn, 10 * MIN).unwrap().resumed.is_empty());
    assert!(take_released(&conn, 10 * MIN).unwrap().is_empty());
    pass(&conn, 2 * MIN + NOTICE_EXPIRES_MS + 1).unwrap();
    assert_eq!(get(&conn, id).unwrap().unwrap().status, STATUS_RESOLVED);
}

fn container(name: &str, started: Option<i64>) -> EnvironmentSeen {
    EnvironmentSeen {
        kind: "container".into(),
        name: name.into(),
        started_at_ms: started,
        start_unknown: started.is_none().then(|| "docker inspect failed".to_string()),
    }
}

const AGENT_AUTH: &str = "ACP error: Failed to authenticate. API Error: 401 invalid x-api-key";

#[test]
fn auth_failures_are_measured_per_environment_with_the_time_since_it_started() {
    let (_dir, conn, n) = setup(3);
    let start = 1_000 * MIN;
    let env = container("workspace-dev-app-1", Some(start));
    // The agent's login opens the incident on the first sighting (gap 157).
    let first = observe_in(&conn, n[0], Source::Agent, "an agent turn", AGENT_AUTH, start + 2 * MIN, Some(&env)).unwrap();
    assert!(first.opened);
    // The second joins it.
    let second = observe_in(&conn, n[1], Source::Agent, "an agent turn", AGENT_AUTH, start + 5 * MIN, Some(&env)).unwrap();
    assert_eq!(second.verdict, Verdict::Parked);
    // Much later, in an environment whose start could not be read.
    let other = container("other-dev", None);
    observe_in(&conn, n[2], Source::Agent, "an agent turn", AGENT_AUTH, start + 600 * MIN, Some(&other)).unwrap();
    // A work failure is not an auth failure.
    observe_in(&conn, n[2], Source::Agent, "a turn", "error[E0308]: mismatched types", start, Some(&env)).unwrap();

    let by = auth_by_environment(&conn, None).unwrap();
    assert_eq!(by.len(), 2);
    let a = &by["container:workspace-dev-app-1"];
    assert_eq!(
        (a.failures, a.in_incident, a.within_restart_window, a.start_unknown, a.latest_age_secs),
        (2, 2, 2, 0, Some(300))
    );
    let b = &by["container:other-dev"];
    // The incident was already open, so this one parks on it too.
    assert_eq!((b.failures, b.in_incident, b.within_restart_window, b.start_unknown, b.latest_age_secs), (1, 1, 0, 1, None));

    // It shows in the stats the CLI prints.
    let stats = crate::lesson_stats::compute(&conn, None).unwrap();
    assert_eq!(stats.incidents.auth_by_environment["container:workspace-dev-app-1"].within_restart_window, 2);
    let text = stats.render();
    assert!(text.contains("container:workspace-dev-app-1: 2 failure(s), 2 in an incident, 2 within the window"), "{text}");

    // `since` leaves out the old ones.
    assert_eq!(auth_by_environment(&conn, Some(start + 100 * MIN)).unwrap().len(), 1);
}

#[test]
fn an_auth_failure_with_no_environment_is_counted_as_unknown() {
    let (_dir, conn, n) = setup(1);
    observe(&conn, n[0], Source::Agent, "an agent turn", AGENT_AUTH, 5).unwrap();
    let by = auth_by_environment(&conn, None).unwrap();
    // Nothing resolved an environment: unknown, with the reason, never read in
    // the writer.
    let (key, a) = by.iter().next().unwrap();
    assert!(key.starts_with("unknown:"), "{key}");
    assert_eq!((a.failures, a.start_unknown), (1, 1));
}

#[test]
fn an_auth_failure_in_an_agent_filed_request_is_measured_too() {
    let (_dir, conn, n) = setup(2);
    let start = 1_000 * MIN;
    let env = container("workspace-dev-app-1", Some(start));
    // The request path, with the environment given: no incident yet.
    let seen = observe_request_in(&conn, n[0], None, "asking the user", AUTH, start + 3 * MIN, Some(&env)).unwrap();
    assert_eq!(seen.verdict, Verdict::Retry);
    // A second node's request opens the incident; none was resolved for it.
    let seen = observe_request(&conn, n[1], None, "asking the user", AUTH, start + 4 * MIN).unwrap();
    assert!(seen.opened);
    let by = auth_by_environment(&conn, None).unwrap();
    let a = &by["container:workspace-dev-app-1"];
    assert_eq!((a.failures, a.in_incident, a.within_restart_window, a.latest_age_secs), (1, 0, 1, Some(180)));
    let unknown = by.iter().find(|(k, _)| k.starts_with("unknown:")).unwrap().1;
    assert_eq!((unknown.failures, unknown.in_incident, unknown.start_unknown), (1, 1, 1));
}

#[test]
fn login_texts_filed_as_requests_park_and_are_measured() {
    use crate::decisions::{Brief, NewDecision, REASON_ACCESS};
    assert!(request_needs_environment(REASON_ACCESS, "Invalid API key · Please run /login"));
    assert!(!request_needs_environment(REASON_ACCESS, "error[E0308]: mismatched types"));
    assert!(!request_needs_environment("intent", "Invalid API key · Please run /login"));
    let (_dir, conn, n) = setup(2);
    let ask = |node: Uuid, error: &str, now: i64| {
        let decision = NewDecision {
            question: "Sign in?".into(),
            reason: REASON_ACCESS.into(),
            guard_reask: true,
            brief: Brief { error: error.into(), ..Default::default() },
            environment: Some(container("workspace-dev-app-1", Some(0))),
            ..Default::default()
        };
        attach_request(&conn, node, None, None, &decision, now).unwrap()
    };
    // The Claude text, then Codex's: one signature, so the second opens the
    // incident and is told it is parked.
    assert!(ask(n[0], "Invalid API key · Please run /login", MIN).is_none());
    assert!(ask(n[1], "Codex: you are not signed in. Run `codex login`", 2 * MIN).is_some());
    let a = &auth_by_environment(&conn, None).unwrap()["container:workspace-dev-app-1"];
    assert_eq!((a.failures, a.in_incident, a.within_restart_window), (2, 1, 2));
}

#[test]
fn three_nodes_reporting_a_postgres_reset_on_different_hosts_are_one_incident() {
    let (_dir, conn, n) = setup(3);
    let kb = r#"psql: error: connection to server at "prod-kb-rds.example.amazonaws.com" (10.200.111.161), port 5432 failed: server closed the connection unexpectedly"#;
    let platform = r#"psql: error: connection to server at "prod-monolith-replica-rds.example.amazonaws.com" (10.200.100.136), port 5432 failed: server closed the connection unexpectedly. This probably means the server terminated abnormally before or while processing the request."#;
    assert!(ask_broken(&conn, n[0], kb, 0).is_none(), "the first is filed");
    let joined = ask_broken(&conn, n[1], platform, 5 * MIN).expect("the second opens the incident");
    assert_eq!(joined.parked_nodes, 2);
    let third = ask_broken(&conn, n[2], kb, 10 * MIN).expect("the third joins it");
    assert_eq!(third.id, joined.id);
    assert!(parking_of(&conn, n[2]).unwrap().is_some());
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM incidents", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 1);
}

// Gap 157: the agent's login stays an open incident, its nodes parked, until a
// turn of a probe node finishes. Four live incidents resolved about five
// minutes after opening with zero probes while the CLI was still signed out.
mod agent_login {
    use super::*;
    use crate::decisions::REASON_ACCESS;

    const SIGNED_OUT: &str = "Claude Code is not signed in on this machine. In a terminal, run `claude` and sign in with `/login`, then send again. (ACP: Authentication required)";

    fn agent_fail(conn: &Connection, node: Uuid, now: i64) -> Observed {
        observe(conn, node, Source::Agent, "an agent turn", SIGNED_OUT, now).unwrap()
    }

    /// An open `auth:agent` incident over two nodes, escalated with its request.
    pub(super) fn open(conn: &Connection, n: &[Uuid]) -> (Uuid, Uuid) {
        let first = agent_fail(conn, n[0], 0);
        assert_eq!(first.verdict, Verdict::Parked, "one node's sign-in failure is the cause");
        let id = first.incident.unwrap().id;
        assert_eq!(agent_fail(conn, n[1], 0).verdict, Verdict::Parked);
        let decision = DecisionRepo::new(conn)
            .create(
                n[0],
                None,
                Some(PROTOCOL),
                &NewDecision {
                    question: "sign in".into(),
                    reason: REASON_ACCESS.into(),
                    brief: Brief { need: "sign in".into(), ..Default::default() },
                    ..Default::default()
                },
            )
            .unwrap();
        conn.execute(
            "UPDATE incidents SET escalated_at = 1, escalation_node = ?2, escalation_decision = ?3 WHERE id = ?1",
            params![uuid_to_blob(id), uuid_to_blob(n[0]), uuid_to_blob(decision.id)],
        )
        .unwrap();
        (id, decision.id)
    }

    #[test]
    fn a_probe_that_never_reached_the_agent_does_not_resolve_and_the_nodes_stay_parked() {
        let (_dir, conn, n) = setup(2);
        let (id, _) = open(&conn, &n);
        let at = PROBE_FIRST_MS;
        let probe = pass(&conn, at).unwrap().resumed[0];
        // Nothing runs the probe: well past the five-minute point it is open.
        let later = at + PROBE_GRACE_MS + 2 * MIN;
        let passed = pass(&conn, later).unwrap();
        assert!(passed.resolved.is_empty(), "{passed:?}");
        let incident = get(&conn, id).unwrap().unwrap();
        assert!(incident.is_open());
        assert_eq!(incident.probe_attempts, 1, "an inconclusive probe is a failed probe");
        let held = parking_for_nodes(&conn, &n).unwrap();
        assert_eq!(held.len(), 2, "both nodes are parked, none failed");
        assert!(members(&conn, id).unwrap().iter().all(|m| m.parked()), "{probe}");
        // Far later still, and many passes on: still open.
        for k in 1..20 {
            pass(&conn, later + k * 10 * MIN).unwrap();
        }
        assert!(get(&conn, id).unwrap().unwrap().is_open());
    }

    #[test]
    fn an_agent_turn_that_finished_resolves_it_and_the_nodes_resume() {
        let (_dir, conn, n) = setup(2);
        let (id, _) = open(&conn, &n);
        let probe = pass(&conn, PROBE_FIRST_MS).unwrap().resumed[0];
        let other = if probe == n[0] { n[1] } else { n[0] };
        // A GitHub read going through is none either.
        node_ok(&conn, probe, PROBE_FIRST_MS + 2).unwrap();
        assert!(get(&conn, id).unwrap().unwrap().is_open());

        assert_eq!(agent_ok(&conn, probe, PROBE_FIRST_MS + 3).unwrap(), vec![id]);
        assert_eq!(get(&conn, id).unwrap().unwrap().status, STATUS_RESOLVED);
        let mut resumed = vec![];
        let mut now = PROBE_FIRST_MS + 3;
        for _ in 0..3 {
            resumed.extend(pass(&conn, now).unwrap().resumed);
            now += RELEASE_STAGGER_MS;
        }
        assert_eq!(resumed, vec![other]);
        assert!(parking_for_nodes(&conn, &n).unwrap().is_empty());
    }

    #[test]
    fn another_local_nodes_finished_turn_resolves_it() {
        let (_dir, conn, n) = setup(3);
        let (id, _) = agent_login::open(&conn, &n[..2]);
        assert_eq!(agent_ok(&conn, n[2], MIN).unwrap(), vec![id]);
        assert_eq!(get(&conn, id).unwrap().unwrap().status, STATUS_RESOLVED);
    }

    #[test]
    fn a_probe_whose_turn_runs_past_the_grace_is_not_timed_out_and_resolves_when_it_finishes() {
        let (_dir, conn, n) = setup(2);
        let (id, _) = open(&conn, &n);
        let at = PROBE_FIRST_MS;
        let probe = pass(&conn, at).unwrap().resumed[0];
        crate::activity::ActivityRepo::new(&conn).start(Uuid::new_v4(), probe, "implement", "daemon", at).unwrap();
        // Past the grace, the lease still live: not reparked.
        let t = at + PROBE_GRACE_MS + 1_000;
        crate::activity::ActivityRepo::new(&conn).list_for_nodes(&[probe]).unwrap().iter().for_each(|l| {
            crate::activity::ActivityRepo::new(&conn).beat(l.id, t).unwrap();
        });
        pass(&conn, t).unwrap();
        let incident = get(&conn, id).unwrap().unwrap();
        assert_eq!((incident.probe_node, incident.probe_attempts), (Some(probe), 0));
        assert_eq!(agent_ok(&conn, probe, t + MIN).unwrap(), vec![id]);
        assert_eq!(get(&conn, id).unwrap().unwrap().status, STATUS_RESOLVED);
    }

    #[test]
    fn the_backoff_of_failed_probes_never_passes_thirty_minutes() {
        let (_dir, conn, n) = setup(2);
        let (id, _) = open(&conn, &n);
        let mut now = PROBE_FIRST_MS;
        for _ in 0..8 {
            pass(&conn, now).unwrap();
            now += PROBE_GRACE_MS;
            pass(&conn, now).unwrap();
            let i = get(&conn, id).unwrap().unwrap();
            assert!(i.next_probe_at.unwrap() - now <= PROBE_MAX_MS, "{i:?}");
            now = i.next_probe_at.unwrap();
        }
    }

    #[test]
    fn a_withdrawn_or_answered_request_is_not_a_proof_and_a_withdrawn_one_is_asked_again() {
        let (_dir, conn, n) = setup(2);
        let (id, decision) = open(&conn, &n);
        // The deploy sweep withdrew the request: no probe starts at once, and
        // the one request is claimed again by the next pass.
        DecisionRepo::new(&conn).withdraw(decision).unwrap();
        let passed = pass(&conn, MIN).unwrap();
        assert!(passed.resumed.is_empty(), "a withdrawn request is not 'done': {passed:?}");
        let incident = get(&conn, id).unwrap().unwrap();
        assert!(incident.is_open() && incident.probe_node.is_none());
        assert!(passed.requests.iter().any(|(i, _)| *i == id), "asked again: {passed:?}");

        // Answered "done": probe at once, but it resolves only on proof.
        let (_dir, conn, n) = setup(2);
        let (id, decision) = open(&conn, &n);
        DecisionRepo::new(&conn).answer(decision, None, Some("done"), "user").unwrap();
        let passed = pass(&conn, MIN).unwrap();
        assert_eq!(passed.resumed.len(), 1, "probed at once");
        assert!(passed.resolved.is_empty());
        pass(&conn, MIN + PROBE_GRACE_MS + MIN).unwrap();
        assert!(get(&conn, id).unwrap().unwrap().is_open(), "a quiet probe proves nothing");
        let probe = get(&conn, id).unwrap().unwrap();
        assert!(probe.probe_attempts >= 1);
    }

    #[test]
    fn nodes_already_failed_with_the_sign_in_text_come_under_the_open_incident() {
        let (_dir, conn, n) = setup(3);
        let (id, _) = agent_login::open(&conn, &n[..2]);
        crate::run_state::set(
            &conn,
            n[2],
            &crate::run_state::Draft {
                phase: crate::run_state::Phase::Stopped,
                reason_kind: "failed".into(),
                reason_text: format!("the agent's turn failed: {SIGNED_OUT}. Run it again to retry"),
                resumable_by: "you".into(),
            },
            "local",
            1,
        )
        .unwrap();
        let passed = pass(&conn, MIN).unwrap();
        assert_eq!(passed.adopted.iter().map(|(n, _)| *n).collect::<Vec<_>>(), vec![n[2]]);
        let kept = get(&conn, id).unwrap().unwrap().samples;
        assert!(kept.iter().any(|s| s.node == n[2] && s.error.contains("not signed in")), "the original error survives: {kept:?}");
        assert_eq!(parking_of(&conn, n[2]).unwrap().unwrap().incident_id, id);
        assert!(pass(&conn, 2 * MIN).unwrap().adopted.is_empty(), "adopted once");
    }
}

const NOT_OFFERED_UNTIL: &str = "OpenAI does not offer model `gpt-5.6-sol` for this session (it refused it before); no failover to it until Claude is back|1796346596366";

/// 2026-12-04: a refusal that lasts until Claude's limit resets was
/// investigated, and the session asked a person to "confirm the reset".
#[test]
fn an_incident_only_time_ends_is_never_escalated_and_no_request_is_taken_for_it() {
    let (_dir, conn, n) = setup(2);
    let seen = observe(&conn, n[0], Source::Agent, "an agent turn", NOT_OFFERED_UNTIL, 0).unwrap();
    assert_eq!(seen.verdict, Verdict::Parked);
    let id = seen.incident.unwrap().id;
    assert!(waits_on_time(&get(&conn, id).unwrap().unwrap()));
    // A session that was already claimed cannot file the request either.
    conn.execute(
        "UPDATE incidents SET escalation_node = ?2 WHERE id = ?1",
        params![uuid_to_blob(id), uuid_to_blob(n[0])],
    )
    .unwrap();
    let refusal = refuse_time_request(&conn, n[0], 0).unwrap().expect("refused");
    assert!(refusal.contains("only when time passes"), "{refusal}");
    assert!(refuse_time_request(&conn, n[1], 0).unwrap().is_none());
    conn.execute("UPDATE incidents SET escalation_node = NULL WHERE id = ?1", params![uuid_to_blob(id)]).unwrap();

    // However long it lasts, the daemon's pass never claims it.
    let passed = pass(&conn, 2 * ESCALATE_AFTER_MS).unwrap();
    assert!(passed.requests.is_empty() && passed.investigations.is_empty());
    let incident = get(&conn, id).unwrap().unwrap();
    assert!(incident.escalated_at.is_none() && incident.escalation_node.is_none());
}

#[test]
fn a_refusal_with_no_reset_in_it_is_still_investigated() {
    let (_dir, conn, n) = setup(1);
    let error = "OpenAI does not offer model `gpt-5.6-sol` for this session";
    let id = observe(&conn, n[0], Source::Agent, "an agent turn", error, 0).unwrap().incident.unwrap().id;
    assert!(!waits_on_time(&get(&conn, id).unwrap().unwrap()));
}

fn incident_request(conn: &Connection, node: Uuid, question: &str) -> Uuid {
    DecisionRepo::new(conn)
        .create(
            node,
            None,
            Some(PROTOCOL),
            &NewDecision {
                question: question.into(),
                reason: REASON_BROKEN.into(),
                brief: Brief { need: question.into(), ..Default::default() },
                ..Default::default()
            },
        )
        .unwrap()
        .id
}

/// ENG-2504: the investigation's own request (the incident's
/// `escalation_decision` was null) stayed pending after the incident resolved.
#[test]
fn resolving_withdraws_a_request_the_investigation_filed() {
    let (_dir, conn, n) = setup(3);
    let (id, _) = agent_login::open(&conn, &n[..2]);
    conn.execute("UPDATE incidents SET escalation_decision = NULL WHERE id = ?1", params![uuid_to_blob(id)]).unwrap();
    let orphan = incident_request(&conn, n[0], "confirm the reset?");
    // Another node's request of the same protocol is not this incident's.
    let other = incident_request(&conn, n[2], "someone else's");
    resolve(&conn, id, MIN).unwrap();
    let repo = DecisionRepo::new(&conn);
    assert_eq!(repo.get(orphan).unwrap().unwrap().status, crate::decisions::DECISION_WITHDRAWN);
    assert_eq!(repo.get(other).unwrap().unwrap().status, crate::decisions::DECISION_PENDING);
}

/// The marker is built by the real producer, not retyped here.
#[test]
fn the_marker_waits_on_time_reads_is_the_one_the_producer_writes() {
    let (_dir, conn, n) = setup(1);
    let error = format!(
        "OpenAI does not offer model `gpt-5.6-sol` for this session (it refused it before); no failover to it until {}",
        back_clause("Claude", Some(1796346596366))
    );
    let id = observe(&conn, n[0], Source::Agent, "an agent turn", &error, 0).unwrap().incident.unwrap().id;
    assert!(waits_on_time(&get(&conn, id).unwrap().unwrap()));
    assert_eq!(recorded_reset(&get(&conn, id).unwrap().unwrap()), Some(1796346596366));
}

#[test]
fn a_time_only_incident_far_past_its_reset_is_escalated_after_all() {
    let (_dir, conn, n) = setup(2);
    let id = observe(&conn, n[0], Source::Agent, "an agent turn", NOT_OFFERED_UNTIL, 0).unwrap().incident.unwrap().id;
    let reset = 1796346596366;
    assert!(waits_on_time_at(&get(&conn, id).unwrap().unwrap(), reset));
    assert!(!escalation_due(&get(&conn, id).unwrap().unwrap(), reset));
    let late = reset + TIME_ONLY_GRACE_MS + 1;
    assert!(!waits_on_time_at(&get(&conn, id).unwrap().unwrap(), late));
    pass(&conn, late).unwrap();
    assert!(get(&conn, id).unwrap().unwrap().escalated_at.is_some(), "escalated once past its reset");
}

#[test]
fn a_rate_limit_with_no_reset_is_escalated_after_a_day() {
    let (_dir, conn, n) = setup(2);
    let bare = r#"ACP error -32603: Internal error: rate limited ({"errorKind":"rate_limit"})"#;
    observe(&conn, n[0], Source::Agent, "an agent turn", bare, 0).unwrap();
    let id = observe(&conn, n[1], Source::Agent, "an agent turn", bare, 0).unwrap().incident.unwrap().id;
    assert!(!escalation_due(&get(&conn, id).unwrap().unwrap(), TIME_ONLY_MAX_MS - 1));
    pass(&conn, TIME_ONLY_MAX_MS + 1).unwrap();
    assert!(get(&conn, id).unwrap().unwrap().escalated_at.is_some());
}

#[test]
fn a_request_the_first_node_filed_for_a_time_only_cause_is_not_adopted() {
    let (_dir, conn, n) = setup(2);
    let bare = r#"ACP error -32603: Internal error: rate limited ({"errorKind":"rate_limit"})"#;
    let first = observe(&conn, n[0], Source::Agent, "an agent turn", bare, 0).unwrap();
    assert_eq!(first.verdict, Verdict::Retry);
    let request = incident_request(&conn, n[0], "confirm the reset?");
    conn.execute(
        "UPDATE incident_sightings SET decision_id = ?2 WHERE node_id = ?1",
        params![uuid_to_blob(n[0]), uuid_to_blob(request)],
    )
    .unwrap();
    let second = observe(&conn, n[1], Source::Agent, "an agent turn", bare, MIN).unwrap();
    let incident = second.incident.unwrap();
    assert!(incident.escalation_decision.is_none() && incident.escalated_at.is_none());
    assert_eq!(
        DecisionRepo::new(&conn).get(request).unwrap().unwrap().status,
        crate::decisions::DECISION_WITHDRAWN
    );
}

fn notes_of(conn: &Connection, node: Uuid) -> Vec<crate::node_timeline::TimelineEntry> {
    crate::node_timeline::TimelineRepo::new(conn)
        .list(node)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == crate::node_timeline::KIND_NOTE && e.title.contains("withdrawn"))
        .collect()
}

#[test]
fn resolving_one_incident_leaves_another_incidents_request_on_the_same_node_and_notes_its_own() {
    let (_dir, conn, n) = setup(2);
    // Two incidents sharing one escalation node.
    let (a, a_request) = agent_login::open(&conn, &n);
    let b = Uuid::new_v4();
    conn.execute(
        "INSERT INTO incidents (id, signature, kind, summary, status, first_seen, last_seen) VALUES (?1, 'auth:other', 'auth', 'other', 'open', 0, 0)",
        params![uuid_to_blob(b)],
    )
    .unwrap();
    let b_request = incident_request(&conn, n[0], "b's request");
    conn.execute(
        "UPDATE incidents SET escalation_node = ?2, escalation_decision = ?3 WHERE id = ?1",
        params![uuid_to_blob(b), uuid_to_blob(n[0]), uuid_to_blob(b_request)],
    )
    .unwrap();
    let orphan = incident_request(&conn, n[0], "a's investigation request");
    resolve(&conn, a, MIN).unwrap();
    let repo = DecisionRepo::new(&conn);
    assert_eq!(repo.get(b_request).unwrap().unwrap().status, crate::decisions::DECISION_PENDING);
    assert_eq!(repo.get(a_request).unwrap().unwrap().status, crate::decisions::DECISION_WITHDRAWN);
    assert_eq!(repo.get(orphan).unwrap().unwrap().status, crate::decisions::DECISION_WITHDRAWN);
    // The withdrawn orphan is named on the node, with the incident that ended it.
    let notes = notes_of(&conn, n[0]);
    let short = crate::interview::short_id(orphan);
    assert!(
        notes.iter().any(|e| e.title.contains(&short) && e.title.contains(&crate::interview::short_id(a))),
        "{notes:?}"
    );
    assert!(!notes.iter().any(|e| e.title.contains(&crate::interview::short_id(b_request))), "{notes:?}");
    // The incident's own escalation request is noted too.
    assert!(notes.iter().any(|e| e.title.contains(&crate::interview::short_id(a_request))), "{notes:?}");
}

#[test]
fn an_already_answered_request_is_untouched_by_the_resolve() {
    let (_dir, conn, n) = setup(2);
    let (id, _) = agent_login::open(&conn, &n);
    let answered = incident_request(&conn, n[0], "already answered");
    DecisionRepo::new(&conn).answer(answered, None, Some("done"), "user").unwrap();
    resolve(&conn, id, MIN).unwrap();
    assert_eq!(
        DecisionRepo::new(&conn).get(answered).unwrap().unwrap().status,
        crate::decisions::DECISION_ANSWERED
    );
    assert!(!notes_of(&conn, n[0]).iter().any(|e| e.title.contains(&crate::interview::short_id(answered))));
}

#[test]
fn a_time_only_withdrawal_at_opening_is_noted_on_the_node() {
    let (_dir, conn, n) = setup(2);
    let bare = r#"ACP error -32603: Internal error: rate limited ({"errorKind":"rate_limit"})"#;
    observe(&conn, n[0], Source::Agent, "an agent turn", bare, 0).unwrap();
    let request = incident_request(&conn, n[0], "confirm the reset?");
    conn.execute(
        "UPDATE incident_sightings SET decision_id = ?2 WHERE node_id = ?1",
        params![uuid_to_blob(n[0]), uuid_to_blob(request)],
    )
    .unwrap();
    observe(&conn, n[1], Source::Agent, "an agent turn", bare, MIN).unwrap();
    let notes = notes_of(&conn, n[0]);
    assert!(notes.iter().any(|e| e.title.contains(&crate::interview::short_id(request)) && e.title.contains("only when time passes")), "{notes:?}");
}
