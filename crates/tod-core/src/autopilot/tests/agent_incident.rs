//! Incidents on the agent-turn path (`doc/lifecycle/incidents.md`), through the
//! real autopilot: a turn that fails with a signature shared by other nodes
//! (the agent's login rejected) parks the node on the incident instead of
//! retrying or asking the user; a second node failing the same way opens one;
//! a probe that goes through releases the parked nodes, staggered.

use super::*;
use crate::incident;
use tod_store::incidents::{self, Op, Passed};

const AUTH: &str = "ACP error: Failed to authenticate. API Error: 401 invalid x-api-key";
const BARE_WEEKLY_QUOTA: &str =
    r#"ACP error -32603: Internal error: You've hit your weekly limit · resets 10am (UTC) ({"errorKind":"rate_limit"})"#;
const BARE_FIVE_HOUR_QUOTA: &str =
    r#"ACP error -32603: Internal error: You've hit your 5-hour limit · resets 8:10pm (UTC) ({"errorKind":"rate_limit"})"#;

/// A second node a run can be made on, in the same fleet and workspace.
fn pilot_node(fx: &Fixture, title: &str) -> Uuid {
    let list_id = fx.fleet.list_outline_lists().unwrap()[0].id;
    let node = Uuid::new_v4();
    fx.fleet
        .enqueue_outline(OutlineMutation::CreateNode {
            node_id: Some(node),
            list_id,
            parent_id: None,
            anchor_id: None,
            position: tod_store::outline::CreatePosition::Below,
            title: title.into(),
        })
        .unwrap();
    fx.fleet
        .enqueue_outline(OutlineMutation::EnableCapabilities {
            node_id: node,
            capabilities: vec![Capability::Files, Capability::Lifecycle],
        })
        .unwrap();
    fx.fleet.enqueue_outline(OutlineMutation::SetLifecycle { node_id: node, state: "proposed".into() }).unwrap();
    fx.fleet.writer().flush().unwrap();
    tod_store::fleet::places::pick_matching(
        &fx.fleet,
        &node.to_string(),
        &tod_store::fleet::FilesPlace {
            repo: Some(fx.root.join("workspace").display().to_string()),
            use_worktree: false,
            ..Default::default()
        },
    )
    .unwrap();
    fx.fleet.writer().flush().unwrap();
    node
}

fn node_pilot(fx: &Fixture, node: Uuid) -> Autopilot {
    Autopilot::new(config(fx), node, Budget::default())
        .unwrap()
        .with_poll_interval(Duration::ZERO)
        .with_housekeeping_gap(Duration::ZERO)
}

fn run_node(fx: &Fixture, node: Uuid, agent: &mut FakeAgent) -> Outcome {
    node_pilot(fx, node).run(&fx.fleet, agent).unwrap()
}

fn open_incidents(fx: &Fixture) -> Vec<incidents::Incident> {
    fx.fleet.read(|conn| incidents::list_open(conn)).unwrap()
}

fn pending_for(fx: &Fixture, node: Uuid) -> usize {
    fx.fleet.read(|conn| Ok(DecisionRepo::new(conn).list_pending_for_node(node)?)).unwrap().len()
}

fn pass(fx: &Fixture, now: i64) -> Passed {
    serde_json::from_value(fx.fleet.interview("autopilot", InterviewCommand::Incident(Op::Pass { now })).unwrap()).unwrap()
}

fn waiting_what(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Waiting { what, .. } => what.clone(),
        other => panic!("expected a wait, got {other:?}"),
    }
}

fn exhaust_codex(fx: &Fixture, reset_at_ms: i64) {
    crate::conversation::quota::remember(
        fx.fleet.paths().root(),
        AgentPlatform::OpenAi,
        &crate::conversation::quota::UsageLimit { reset_at_ms, parsed: true },
        state::now_ms(),
    ).unwrap();
}

#[test]
fn claude_quota_waits_until_the_structured_reset_on_start_and_on_turn_failure() {
    let reset_secs = chrono::Utc::now().timestamp() + 3600;
    let error = format!(
        r#"ACP error -32603: Internal error: You've hit your 5-hour limit ({{"errorKind":"rate_limit","rateLimit":{{"resetsAt":{reset_secs}}}}})"#
    );
    for (supervised, start_failure) in [(false, true), (true, false)] {
        let fx = setup();
        retire_outside_criteria(&fx);
        let mut agent = FakeAgent::new(&fx.fleet);
        if start_failure {
            agent.send_error = Some(error.clone());
        } else {
            exhaust_codex(&fx, reset_secs * 1000 + 60_000);
            agent.fail_turns = Some(error.clone());
        }
        let mut pilot = node_pilot(&fx, fx.node);
        if supervised {
            pilot = pilot.with_external_wait_scheduler();
        }
        let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
        assert!(matches!(&outcome, Outcome::Waiting { due_at_ms, .. } if *due_at_ms == reset_secs * 1000), "{outcome:?}");
        let waits = fx
            .fleet
            .read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node))
            .unwrap();
        assert_eq!(
            waits.iter().find(|wait| wait.kind == tod_store::waits::KIND_UNTIL).map(|wait| wait.due_at),
            supervised.then_some(reset_secs * 1000),
        );
        assert_eq!(pending_for(&fx, fx.node), 0);
    }
}

#[test]
fn an_unclassified_acp_429_still_uses_the_incident_retry() {
    incident::set_enabled(true);
    let fx = setup();
    retire_outside_criteria(&fx);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_turns = Some(r#"ACP error -32603: Too many requests ({"errorKind":"rate_limit"})"#.into());
    let outcome = run_node(&fx, fx.node, &mut agent);
    assert!(waiting_what(&outcome).contains("1 of 3 retries"), "{outcome:?}");
    assert_eq!(pending_for(&fx, fx.node), 0);
    incident::set_enabled(false);
}

#[test]
fn a_bare_weekly_quota_checks_daily_on_local_start_and_supervised_turn_failure() {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    for supervised in [false, true] {
        let fx = setup();
        retire_outside_criteria(&fx);
        let mut agent = FakeAgent::new(&fx.fleet);
        let mut pilot = node_pilot(&fx, fx.node);
        if supervised {
            pilot = pilot.with_external_wait_scheduler();
            exhaust_codex(&fx, state::now_ms() + 2 * DAY_MS);
            agent.fail_turns = Some(BARE_WEEKLY_QUOTA.into());
        } else {
            agent.send_error = Some(BARE_WEEKLY_QUOTA.into());
        }
        let before = state::now_ms();
        let outcome = pilot.run(&fx.fleet, &mut agent).unwrap();
        let due = outcome.acp_quota_due_at().expect("provider timer");
        assert!((before + DAY_MS..=state::now_ms() + DAY_MS).contains(&due), "{outcome:?}");
        assert!(waiting_what(&outcome).contains("checking daily"), "{outcome:?}");
        let waits = fx
            .fleet
            .read(|conn| tod_store::waits::WaitRepo::new(conn).list_pending_for_node(fx.node))
            .unwrap();
        assert_eq!(
            waits.iter().find(|wait| wait.kind == tod_store::waits::KIND_UNTIL).map(|wait| wait.due_at),
            supervised.then_some(due),
        );
        assert_eq!(node_pilot(&fx, fx.node).state().acp_quota_retries.weekly, 1);
        assert_eq!(pending_for(&fx, fx.node), 0);
    }
}

/// Gap 167: Claude is at its limit and the fallback model is one OpenAI
/// refuses. Every node parks on the one incident (no launch, no retry, no
/// stop for the user), the incident probes when Claude is back, and then the
/// nodes resume.
#[test]
fn a_refused_failover_model_parks_every_node_on_one_incident_and_resumes_at_the_reset() {
    incident::set_enabled(true);
    let fx = setup();
    retire_outside_criteria(&fx);
    let others = [pilot_node(&fx, "Second"), pilot_node(&fx, "Third")];
    let now = state::now_ms();
    let reset = now + 1_500;
    crate::conversation::quota::remember(
        fx.fleet.paths().root(),
        AgentPlatform::Claude,
        &crate::conversation::quota::UsageLimit { reset_at_ms: reset, parsed: true },
        now,
    ).unwrap();
    for model in ["tier:opus", "tier:sonnet", "tier:haiku", "tier:fable"] {
        crate::conversation::quota::refuse(fx.fleet.paths().root(), AgentPlatform::OpenAi, model, now).unwrap();
    }
    let mut agent = FakeAgent::new(&fx.fleet);
    for node in [fx.node, others[0], others[1]] {
        let outcome = run_node(&fx, node, &mut agent);
        assert!(waiting_what(&outcome).contains("parked on an incident"), "{outcome:?}");
        assert_eq!(pending_for(&fx, node), 0, "no request, no stop for the user");
    }
    assert_eq!(agent.turns, 0, "a refused model is never launched");
    let open = open_incidents(&fx);
    assert_eq!(open.len(), 1, "{open:?}");
    assert!(open[0].signature.starts_with("provider:not_offered:openai:model:"), "{}", open[0].signature);
    assert!(open[0].summary.contains("does not offer model"), "{}", open[0].summary);
    assert_eq!(open[0].next_probe_at, Some(reset), "the probe waits for the reset");

    // Before the reset the tick starts no probe; after it, one node resumes.
    assert!(pass(&fx, reset - 1).resumed.is_empty());
    std::thread::sleep(Duration::from_millis(1_600));
    let probe = pass(&fx, state::now_ms());
    assert_eq!(probe.resumed.len(), 1, "{probe:?}");
    let outcome = run_node(&fx, probe.resumed[0], &mut agent);
    assert!(!waiting_what_or_empty(&outcome).contains("parked on an incident"), "{outcome:?}");
    assert!(agent.turns > 0, "the resumed node runs on Claude again");
    incident::set_enabled(false);
}

fn waiting_what_or_empty(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Waiting { what, .. } => what.clone(),
        _ => String::new(),
    }
}

#[test]
fn two_exhausted_providers_schedule_the_earliest_reset_before_launch() {
    let fx = setup();
    let now = state::now_ms();
    let codex_reset = now + 60_000;
    exhaust_codex(&fx, codex_reset);
    crate::conversation::quota::remember(
        fx.fleet.paths().root(),
        AgentPlatform::Claude,
        &crate::conversation::quota::UsageLimit { reset_at_ms: now + 120_000, parsed: true },
        now,
    ).unwrap();

    let mut agent = FakeAgent::new(&fx.fleet);
    let outcome = run_node(&fx, fx.node, &mut agent);
    assert_eq!(outcome.acp_quota_due_at(), Some(codex_reset));
    assert_eq!(agent.turns, 0);
}

#[test]
fn quota_retries_survive_restart_and_stop_at_each_windows_own_limit() {
    const HOUR_MS: i64 = 60 * 60 * 1000;
    let fx = setup();
    // Restore the checkpoint before each probe without waiting actual hours.
    // Changing the active window never replenishes the other window's count.
    for (error, retries, delay_ms) in [(BARE_FIVE_HOUR_QUOTA, 5, HOUR_MS), (BARE_WEEKLY_QUOTA, 7, 24 * HOUR_MS)] {
        for _ in 0..retries {
            let mut pilot = node_pilot(&fx, fx.node);
            let before = state::now_ms();
            let outcome = pilot.agent_failed(&fx.fleet, error.into()).unwrap();
            let due = outcome.acp_quota_due_at().expect("provider timer");
            assert!((before + delay_ms..=state::now_ms() + delay_ms).contains(&due), "{outcome:?}");
            pilot.finish(outcome).unwrap();
        }
        let mut restored = node_pilot(&fx, fx.node);
        let outcome = restored.agent_failed(&fx.fleet, error.into()).unwrap();
        assert!(matches!(outcome, Outcome::NeedsHuman { reason: NeedsHuman::AgentFailed { .. } }), "{outcome:?}");
    }
    let mut restored = node_pilot(&fx, fx.node);
    let failure = restored.agent_failed(&fx.fleet, BARE_FIVE_HOUR_QUOTA.into()).unwrap();
    assert!(matches!(failure, Outcome::NeedsHuman { reason: NeedsHuman::AgentFailed { .. } }));
    restored.finish(failure).unwrap();
    restored.user_go_on(&fx.fleet).unwrap();
    assert!(restored.agent_failed(&fx.fleet, BARE_FIVE_HOUR_QUOTA.into()).unwrap().acp_quota_due_at().is_some());
}

#[test]
fn a_failing_agent_login_parks_at_once_and_a_second_node_joins_one_incident() {
    incident::set_enabled(true);
    let fx = setup();
    retire_outside_criteria(&fx);
    let other = pilot_node(&fx, "Second");
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_turns = Some(AUTH.into());

    // The agent's login is the cause every node shares: the first sighting
    // opens the incident and parks (gap 157), with no retries.
    let first = run_node(&fx, fx.node, &mut agent);
    assert!(waiting_what(&first).contains("parked on an incident"), "{first:?}");
    assert_eq!(open_incidents(&fx).len(), 1);
    assert_eq!(pending_for(&fx, fx.node), 0);

    // A second node failing the same way joins it.
    let second = run_node(&fx, other, &mut agent);
    let what = waiting_what(&second);
    assert!(what.contains("parked on an incident") && what.contains("2 nodes"), "{what}");
    let open = open_incidents(&fx);
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].signature, "auth:agent");
    assert!(incident::parking(&fx.fleet, fx.node).unwrap().is_some(), "the first node is parked too");
    assert_eq!(pending_for(&fx, other), 0, "no request from the node: the incident asks once");

    // The first node no longer starts a session: the turn count stays put.
    let turns = agent.turns;
    let again = run_node(&fx, fx.node, &mut agent);
    assert!(waiting_what(&again).contains("parked on an incident"), "{again:?}");
    assert_eq!(agent.turns, turns, "a parked node costs no session");
    assert_eq!(pending_for(&fx, fx.node), 0);

    // The one request is the incident's, made by the daemon's tick.
    for _ in 0..3 {
        incident::tick(&fx.fleet).unwrap();
    }
    let asked: Vec<_> = fx.fleet.read(|conn| DecisionRepo::new(conn).list_pending_by_protocol(incident::PROTOCOL)).unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    incident::set_enabled(false);
}

#[test]
fn a_node_failing_an_agent_turn_parks_at_once_on_an_open_incident() {
    incident::set_enabled(true);
    let fx = setup();
    retire_outside_criteria(&fx);
    // Two other nodes made the incident.
    let (a, b) = (pilot_node(&fx, "A"), pilot_node(&fx, "B"));
    for node in [a, b] {
        incident::observe(&fx.fleet, node, tod_store::incident_class::Source::Agent, "an agent turn", AUTH).unwrap();
    }
    assert_eq!(open_incidents(&fx).len(), 1);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_turns = Some(AUTH.into());
    let outcome = run_node(&fx, fx.node, &mut agent);
    let what = waiting_what(&outcome);
    assert!(what.contains("parked on an incident") && what.contains("3 nodes"), "{what}");
    assert!(!what.contains("retries"), "{what}");
    assert_eq!(pending_for(&fx, fx.node), 0, "no request");
    assert_eq!(open_incidents(&fx).len(), 1, "joined, not a second incident");
    // Not "waiting on a retry": nothing is timed to run it again but the incident.
    assert_eq!(agent.turns, 1);
    incident::set_enabled(false);
}

/// A turn the provider cannot even start (its login rejected at launch) is the
/// same shared failure as one that fails while running.
#[test]
fn a_turn_that_cannot_be_started_parks_like_one_that_fails_running() {
    incident::set_enabled(true);
    let fx = setup();
    retire_outside_criteria(&fx);
    let (a, b) = (pilot_node(&fx, "A"), pilot_node(&fx, "B"));
    for node in [a, b] {
        incident::observe(&fx.fleet, node, tod_store::incident_class::Source::Agent, "an agent turn", AUTH).unwrap();
    }
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.send_error = Some(AUTH.into());
    let outcome = run_node(&fx, fx.node, &mut agent);
    assert!(waiting_what(&outcome).contains("parked on an incident"), "{outcome:?}");
    assert_eq!(pending_for(&fx, fx.node), 0);
    incident::set_enabled(false);
}

#[test]
fn a_work_failure_of_an_agent_turn_is_never_parked() {
    incident::set_enabled(true);
    let fx = setup();
    retire_outside_criteria(&fx);
    let other = pilot_node(&fx, "Second");
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_turns = Some("error[E0308]: mismatched types".into());
    for node in [fx.node, other] {
        let outcome = run_node(&fx, node, &mut agent);
        assert!(matches!(&outcome, Outcome::NeedsHuman { reason: NeedsHuman::AgentFailed { .. } }), "{outcome:?}");
    }
    assert!(open_incidents(&fx).is_empty());
    incident::set_enabled(false);
}

#[test]
fn an_agent_filed_broken_request_with_the_incident_s_error_parks_the_node_and_files_nothing() {
    incident::set_enabled(true);
    let fx = setup();
    retire_outside_criteria(&fx);
    let (a, b) = (pilot_node(&fx, "A"), pilot_node(&fx, "B"));
    let tool = "tod-cli: the database is locked (code 5) while writing the outline";
    for node in [a, b] {
        incident::observe(&fx.fleet, node, tod_store::incident_class::Source::Tool, "tod-cli", tool).unwrap();
    }
    assert_eq!(open_incidents(&fx).len(), 1);
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.broken_ask = Some(tool.into());
    let result = agent.broken_ask_result.clone();
    let outcome = run_node(&fx, fx.node, &mut agent);
    let result = result.lock().unwrap().clone().expect("the agent asked");
    assert!(result.get("parked_on").is_some(), "refused as a known incident: {result}");
    assert_eq!(pending_for(&fx, fx.node), 0, "no request was filed");
    let what = waiting_what(&outcome);
    assert!(what.contains("parked on an incident"), "{what}");
    assert!(incident::parking(&fx.fleet, fx.node).unwrap().is_some());
    incident::set_enabled(false);
}

#[test]
fn a_probe_that_goes_through_resumes_the_parked_nodes_one_after_another() {
    incident::set_enabled(true);
    let fx = setup();
    retire_outside_criteria(&fx);
    let other = pilot_node(&fx, "Second");
    let third = pilot_node(&fx, "Third");
    let mut agent = FakeAgent::new(&fx.fleet);
    agent.fail_turns = Some(AUTH.into());
    run_node(&fx, fx.node, &mut agent);
    run_node(&fx, other, &mut agent);
    incident::observe(&fx.fleet, third, tod_store::incident_class::Source::Agent, "an agent turn", AUTH).unwrap();
    assert_eq!(incident::parking(&fx.fleet, third).unwrap().expect("parked").parked_nodes, 3);

    // Before the probe is due nothing is released.
    let now = chrono::Utc::now().timestamp_millis();
    assert!(pass(&fx, now).resumed.is_empty());

    // The probe is one parked node, released to run its own operation.
    let t0 = now + 3 * 60 * 1000;
    let probe = pass(&fx, t0).resumed;
    assert_eq!(probe.len(), 1, "{probe:?}");
    let released: Vec<Uuid> =
        serde_json::from_value(fx.fleet.interview("autopilot", InterviewCommand::Incident(Op::TakeReleased { now: t0 })).unwrap()).unwrap();
    assert_eq!(released, probe);
    assert!(probe[0] == fx.node || probe[0] == other, "a node whose own run can be repeated: {probe:?}");

    // Its agent works now: the run goes on past the turn that failed.
    let mut healthy = FakeAgent::new(&fx.fleet);
    let outcome = run_node(&fx, probe[0], &mut healthy);
    assert!(healthy.turns > 0, "{outcome:?}");
    if let Outcome::Waiting { what, .. } = &outcome {
        assert!(!what.contains("parked on an incident"), "{what}");
    }
    assert!(incident::parking(&fx.fleet, probe[0]).unwrap().is_none());

    // The probe's own success (a real look at GitHub on its way) or, failing
    // that, the grace without a verdict resolves the incident; the other two
    // are then released one stagger apart, not together.
    if !open_incidents(&fx).is_empty() {
        let resolved = pass(&fx, t0 + incidents::PROBE_GRACE_MS + 1);
        assert_eq!(resolved.resolved.len(), 1, "{resolved:?}");
    }
    assert!(open_incidents(&fx).is_empty());
    let due: Vec<i64> = fx
        .fleet
        .read(|conn| {
            let mut stmt = conn.prepare("SELECT release_at FROM incident_nodes WHERE release_at IS NOT NULL ORDER BY release_at")?;
            Ok(stmt.query_map([], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    assert_eq!(due.len(), 2, "the two nodes still parked: {due:?}");
    assert_eq!(due[1] - due[0], incidents::RELEASE_STAGGER_MS, "{due:?}");
    let first = pass(&fx, due[0]);
    assert_eq!(first.resumed.len(), 1, "{first:?}");
    let next = pass(&fx, due[1]);
    assert_eq!(next.resumed.len(), 1, "the next a stagger later: {next:?}");
    assert_ne!(next.resumed[0], first.resumed[0]);
    for node in [fx.node, other, third] {
        assert!(incident::parking(&fx.fleet, node).unwrap().is_none(), "{node} still parked");
    }
    incident::set_enabled(false);
}

const GIT_DROPPED: &str = "refresh the remote refs of /home/vscode/w/flagship (git fetch origin): git fetch --quiet --no-recurse-submodules origin failed: Connection to github.com closed by remote host.\nfatal: Could not read from remote repository.";

/// Shepherd gap 135: one dropped connection to github.com stopped a node
/// `failed` for the user. It waits and looks again, with the error named; only
/// an outage that outlasts every wait is the user's; a refusal never waits.
#[test]
fn a_git_connection_that_drops_waits_for_a_retry_and_a_refusal_fails_at_once() {
    for enabled in [true, false] {
        incident::set_enabled(enabled);
        let fx = setup();
        let mut pilot = node_pilot(&fx, fx.node);
        for attempt in 1..=5 {
            let outcome = pilot.git_transport_failed(&fx.fleet, &anyhow::anyhow!(GIT_DROPPED)).unwrap();
            let what = waiting_what(&outcome);
            assert!(what.contains("closed by remote host") && what.contains(&format!("{attempt} of 5")), "{what}");
        }
        let end = pilot.git_transport_failed(&fx.fleet, &anyhow::anyhow!(GIT_DROPPED));
        assert!(end.unwrap_err().to_string().contains("closed by remote host"));
        incident::set_enabled(false);
    }
    for refused in [
        "git fetch origin failed: git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
        "git fetch origin failed: ERROR: Repository not found.\nfatal: Could not read from remote repository.",
    ] {
        assert!(super::super::git_transport_error(&anyhow::anyhow!(refused)).is_none(), "{refused}");
    }
    assert!(super::super::git_transport_error(&anyhow::anyhow!(GIT_DROPPED)).is_some());
}

/// A turn that fails because git could not reach the remote (the node's files,
/// or guidance selection) waits too, and classifies as service_down for the agent source.
#[test]
fn an_agent_turn_or_guidance_failure_from_a_dropped_git_connection_waits() {
    use tod_store::incident_class::{Kind, Source, classify};
    let c = classify(Source::Agent, GIT_DROPPED);
    assert_eq!((c.kind, c.signature.as_str()), (Kind::ServiceDown, "service_down:github"));
    let fx = setup();
    let mut pilot = node_pilot(&fx, fx.node);
    let outcome = pilot.agent_failed(&fx.fleet, GIT_DROPPED.into()).unwrap();
    assert!(waiting_what(&outcome).contains("closed by remote host"), "{outcome:?}");
    let outcome = pilot.guidance_failed(&fx.fleet, anyhow::anyhow!(GIT_DROPPED)).unwrap();
    assert!(waiting_what(&outcome).contains("2 of 5"), "{outcome:?}");
    // A refusal is the node's own failure at once.
    let refused = pilot
        .guidance_failed(&fx.fleet, anyhow::anyhow!("git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository."))
        .unwrap();
    assert!(matches!(refused, Outcome::NeedsHuman { reason: NeedsHuman::AgentFailed { .. } }), "{refused:?}");
}
