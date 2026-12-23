//! Cross-node incidents, the policy half (`doc/lifecycle/incidents.md`): the
//! store (`tod_store::incidents`) says whether a node's failure is another
//! node's cause too; this module is what the autopilot, the daemon and the
//! status bar call, and what escalates once per incident.
//!
//! Incidents are the local daemon's: it switches this on at startup
//! ([`set_enabled`]), and until then every observation says "not an
//! incident", so the callers' own retry ladder runs as before. A cloud
//! supervisor never parks by itself (its node is alone in its sandbox and
//! has no fleet to compare with); it switches on [`set_cloud_reporting`]
//! instead, and what it sees goes to the daemon as a report, which holds the
//! node in its sandbox when an incident parks it ([`cloud`]).

use tod_store::outline::DisplayTitle as _;
use std::sync::atomic::{AtomicBool, Ordering};

pub mod board;
pub mod cloud;
pub mod environment;

use anyhow::Result;
use tod_store::decisions::{Brief, NewDecision, REASON_ACCESS};
use tod_store::fleet::FleetStore;
use tod_store::incident_class::{Down, Kind, Source};
use tod_store::incident_class;
use tod_store::incidents::{self, EnvironmentSeen, Incident, Observed, Op, Parking, Passed, Verdict};
use tod_store::interview::InterviewCommand;
use uuid::Uuid;

/// The `protocol` of the one request an incident makes, and of its
/// investigation session.
pub const PROTOCOL: &str = incidents::PROTOCOL;

const ACTOR: &str = "autopilot";

/// How long a parked node's wait lasts when nothing wakes it sooner: the
/// daemon's tick releases it when the incident resolves, so this is only the
/// fallback that keeps a parked node from reading as overdue.
pub const PARKED_FALLBACK_MS: i64 = 6 * 60 * 60 * 1000;

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Turns incident handling on for this process (the daemon does, at startup).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

static CLOUD_REPORTING: AtomicBool = AtomicBool::new(false);

/// Makes this process a cloud supervisor for incidents: what it observes is
/// written to the node's problem directory for the daemon ([`cloud`]) rather
/// than recorded here.
pub fn set_cloud_reporting(on: bool) {
    CLOUD_REPORTING.store(on, Ordering::SeqCst);
}

pub fn cloud_reporting() -> bool {
    CLOUD_REPORTING.load(Ordering::SeqCst)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn write(fleet: &FleetStore, op: Op) -> Result<serde_json::Value> {
    fleet.interview(ACTOR, InterviewCommand::Incident(op)).map_err(|e| anyhow::anyhow!("{e}"))
}

fn none() -> Observed {
    Observed { verdict: Verdict::None, attempt: 0, incident: None, opened: false }
}

/// `node` failed `operation` with `error`, seen at `source`. The verdict says
/// whether to retry as before, or that the node is parked on an incident.
pub fn observe(fleet: &FleetStore, node: Uuid, source: Source, operation: &str, error: &str) -> Result<Observed> {
    if cloud_reporting() {
        return Ok(cloud::report_failure(&tod_problems::node_dir(), node, source, operation, error));
    }
    if !enabled() {
        return Ok(none());
    }
    observe_unchecked(fleet, node, source, operation, error)
}

/// [`observe`] without the process's switch: the daemon's ingest of a cloud
/// node's report, which may arrive through a client of the daemon's store.
pub(crate) fn observe_unchecked(
    fleet: &FleetStore,
    node: Uuid,
    source: Source,
    operation: &str,
    error: &str,
) -> Result<Observed> {
    // Where the node's agent runs is read only for a failure that is an auth
    // one (a `docker inspect`), and only to measure it.
    let environment = (incident_class::classify(source, error).kind == Kind::Auth).then(|| environment_of(fleet, node));
    let value = write(
        fleet,
        Op::Observe {
            node,
            source,
            operation: operation.to_string(),
            error: error.to_string(),
            now: now_ms(),
            environment,
        },
    )?;
    Ok(serde_json::from_value(value)?)
}

/// The environment `node`'s agent runs in and when it last started, for the
/// per-environment auth measure (`incidents::auth_by_environment`). A failure
/// to read the location, or the start time, is recorded as such: never
/// guessed, never dropped.
fn environment_of(fleet: &FleetStore, node: Uuid) -> EnvironmentSeen {
    let files = match fleet.resolve_files_for_node(&node.to_string()) {
        Ok(files) => files,
        Err(e) => {
            let why = format!("could not resolve the node's files: {e:#}");
            return EnvironmentSeen { kind: "unknown".into(), name: why.clone(), started_at_ms: None, start_unknown: Some(why) };
        }
    };
    let cwd = files
        .as_ref()
        .and_then(|f| f.ready_directory())
        .unwrap_or_else(|| tod_store::fleet::Workdir::host(fleet.paths().root()));
    let (kind, name) = tod_store::fleet::dev_container::environment_label(files.as_ref(), &cwd);
    incidents::environment_seen(kind, name, tod_agent::devcontainer::started_at_ms)
}


/// A look at GitHub failed with `error`: logged by class and operation
/// (`tod-cli lessons stats`). Always on this machine's store, whatever the
/// incident switch says; a failure to write it is an error, not dropped.
pub fn record_github_look_failure(fleet: &FleetStore, node: Uuid, operation: &str, error: &str) -> Result<()> {
    write(
        fleet,
        Op::GithubLookFailure { node, operation: operation.to_string(), error: error.to_string(), now: now_ms() },
    )?;
    Ok(())
}

/// `node`'s operation went through: it is no longer parked, and if it was
/// the incident's probe, the incident is resolved.
pub fn node_ok(fleet: &FleetStore, node: Uuid) -> Result<()> {
    if cloud_reporting() {
        cloud::report_ok(&tod_problems::node_dir(), node);
        return Ok(());
    }
    if !enabled() {
        return Ok(());
    }
    node_ok_unchecked(fleet, node)
}

pub(crate) fn node_ok_unchecked(fleet: &FleetStore, node: Uuid) -> Result<()> {
    write(fleet, Op::NodeOk { node, now: now_ms() })?;
    Ok(())
}

/// An agent turn of `node` finished without an error: the proof that ends a
/// parked agent-login incident (`tod_store::incidents::agent_ok`). A cloud
/// supervisor's turn is not reported (its probe keeps the grace).
pub fn agent_ok(fleet: &FleetStore, node: Uuid) -> Result<()> {
    if cloud_reporting() || !enabled() {
        return Ok(());
    }
    write(fleet, Op::AgentOk { node, now: now_ms() })?;
    Ok(())
}

/// A cause that parks nothing was seen on `node` (a review bot silent): one
/// notice for all the nodes it affects.
pub fn notice(fleet: &FleetStore, node: Uuid, signature: &str, summary: &str, detail: &str) -> Result<()> {
    if !enabled() {
        return Ok(());
    }
    write(
        fleet,
        Op::Notice {
            node,
            signature: signature.to_string(),
            summary: summary.to_string(),
            detail: detail.to_string(),
            now: now_ms(),
        },
    )?;
    Ok(())
}

/// Not before `at` is `incident`'s next probe worth making.
pub fn defer_probe(fleet: &FleetStore, incident: Uuid, at: i64) -> Result<()> {
    write(fleet, Op::DeferProbe { incident, at })?;
    Ok(())
}

/// What parks `node` now, if anything.
pub fn parking(fleet: &FleetStore, node: Uuid) -> Result<Option<Parking>> {
    if !enabled() {
        return Ok(None);
    }
    parking_unchecked(fleet, node)
}

pub(crate) fn parking_unchecked(fleet: &FleetStore, node: Uuid) -> Result<Option<Parking>> {
    fleet.read(|conn| incidents::parking_of(conn, node))
}

/// What a parked node's run says it is waiting for.
pub fn parked_text(parking: &Parking) -> String {
    format!("parked on an incident: {} (checked again as it is probed)", parking.who())
}

/// The wait a parked run ends as.
pub fn parked_outcome(parking: &Parking) -> crate::autopilot::Outcome {
    crate::autopilot::Outcome::Waiting { what: parked_text(parking), due_at_ms: now_ms() + PARKED_FALLBACK_MS }
}

/// The text of the refusal an agent-filed request gets when its node is
/// parked: names the incident.
pub fn refusal(parking: &Parking) -> String {
    format!(
        "this node is parked on incident {} ({}); it resumes by itself when that is fixed. Do not ask again.",
        parking.incident_id, parking.who()
    )
}

/// The command that fixes `incident`, where there is exactly one.
fn fix_command(signature: &str) -> String {
    match Down::of_signature(signature) {
        Some(Down::Container(name)) => format!("docker start {name}"),
        Some(Down::NoAnswer(Some(name))) => format!("docker restart {name}"),
        _ if signature == "auth:aws" => "aws sso login".into(),
        _ => String::new(),
    }
}

fn need_text(incident: &Incident) -> String {
    match Down::of_signature(&incident.signature) {
        Some(Down::Docker) => return "Docker running on this machine".into(),
        Some(Down::Container(name)) => return format!("Dev container {name} running"),
        Some(Down::NoAnswer(None)) => return "Docker answering on this machine (restart it if it is stuck)".into(),
        Some(Down::NoAnswer(Some(name))) => return format!("Dev container {name} answering (restart it if it is stuck)"),
        Some(Down::Program { program, container: None }) => {
            return format!("{program} installed on this machine, or its path set in Settings");
        }
        Some(Down::Program { program, container: Some(c) }) => {
            return format!("{program} on the PATH in dev container {c}, or its path set in the location (Locations)");
        }
        None => {}
    }
    match incident.signature.as_str() {
        "auth:github" => "A working GitHub token (Settings, GitHub)".to_string(),
        "auth:blaxel" => "A working Blaxel API key (Settings, Cloud sandboxes)".to_string(),
        "auth:agent" => "The agent signed in again".to_string(),
        "auth:aws" => "A fresh AWS login".to_string(),
        _ => format!("{} fixed", incident.summary),
    }
}

/// The one request an `auth` or `environment` incident makes, for one
/// representative node.
pub fn auth_decision(incident: &Incident, nodes: &[(Uuid, String)]) -> NewDecision {
    let error = incident.samples.first().map(|s| s.error.clone()).unwrap_or_default();
    let mut tried: Vec<String> = vec![format!(
        "{} node{} parked on it and are waiting; each stops trying until this is fixed.",
        nodes.len(),
        if nodes.len() == 1 { " is" } else { "s are" }
    )];
    tried.extend(nodes.iter().take(12).map(|(id, name)| format!("{name} ({id})")));
    if nodes.len() > 12 {
        tried.push(format!("and {} more", nodes.len() - 12));
    }
    NewDecision {
        question: format!("{}: {}", incident.summary, need_text(incident)),
        options: tod_store::decisions::DEFAULT_BRIEF_OPTIONS.iter().map(|s| s.to_string()).collect(),
        reason: REASON_ACCESS.to_string(),
        brief: Brief {
            need: need_text(incident),
            command: fix_command(&incident.signature),
            error,
            tried,
            after: if incident.kind == Kind::Environment {
                "tod looks again at once, and every minute by itself; when it works, all of them resume, a few at a time."
            } else {
                "tod probes one parked node again; when it works, all of them resume, a few at a time."
            }
            .to_string(),
        },
        ..Default::default()
    }
}

/// Asks the user the one question of an `auth` incident, on `node`.
pub fn escalate_request(fleet: &FleetStore, incident_id: Uuid, node: Uuid) -> Result<Option<Uuid>> {
    let Some((incident, members)) =
        fleet.read(|conn| Ok(incidents::get(conn, incident_id)?.map(|i| (i, incidents::members(conn, incident_id).unwrap_or_default()))))?
    else {
        return Ok(None);
    };
    let nodes: Vec<(Uuid, String)> = fleet.read(|conn| {
        let repo = tod_store::outline::repos::NodeRepo::new(conn);
        Ok(members
            .iter()
            .filter(|m| m.parked())
            .map(|m| (m.node_id, repo.get(m.node_id).ok().flatten().map(|n| n.display_title()).unwrap_or_else(|| m.node_id.to_string())))
            .collect())
    })?;
    let made = fleet
        .interview(
            ACTOR,
            InterviewCommand::AskDecision {
                node_id: node,
                conversation_id: None,
                protocol: Some(PROTOCOL.to_string()),
                decision: auth_decision(&incident, &nodes),
            },
        )
        .map_err(|e| anyhow::anyhow!("{e}"));
    match made {
        Ok(value) => {
            let id = value["id"].as_str().and_then(|s| Uuid::parse_str(s).ok());
            if let Some(decision) = id {
                write(fleet, Op::RecordEscalation { incident: incident_id, decision })?;
            }
            Ok(id)
        }
        Err(err) => {
            // The claim is released, so the next tick tries again; the error
            // is the caller's to report.
            write(fleet, Op::ClearEscalation { incident: incident_id })?;
            Err(err)
        }
    }
}

/// The daemon's tick: expire, probe, release, escalate. Returns what it
/// started, for the caller to log.
pub fn tick(fleet: &FleetStore) -> Result<Passed> {
    if !enabled() {
        return Ok(Passed::default());
    }
    let value = write(fleet, Op::Pass { now: now_ms() })?;
    let passed: Passed = serde_json::from_value(value)?;
    for (incident, node) in &passed.requests {
        // One failed request is retried by the next tick (its claim is released).
        if let Err(err) = escalate_request(fleet, *incident, *node) {
            tracing::warn!(%incident, %node, "an incident's request could not be made: {err:#}");
        }
    }
    // Nodes stopped as failures of this very cause are parked under the
    // incident now: their run reads as a wait, not a failed stop.
    for (node, original) in &passed.adopted {
        // Only while nothing has moved the node since the pass adopted it: still
        // parked, and its run state still the failed stop it was.
        let still_stopped = fleet
            .read(|conn| tod_store::run_state::get(conn, *node))?
            .is_some_and(|row| row.phase == tod_store::run_state::Phase::Stopped && row.reason_text == *original);
        if !still_stopped {
            continue;
        }
        if let Some(parking) = parking_unchecked(fleet, *node)? {
            crate::run_state::record(
                fleet,
                *node,
                crate::run_state::waiting_outside(&format!("{}. It had stopped: {original}", parked_text(&parking))),
                crate::run_state::LOCAL_WRITER,
            )?;
        }
    }
    Ok(passed)
}

/// The nodes resumed and not yet started: the daemon starts each.
pub fn take_released(fleet: &FleetStore) -> Result<Vec<Uuid>> {
    if !enabled() {
        return Ok(Vec::new());
    }
    let value = write(fleet, Op::TakeReleased { now: now_ms() })?;
    Ok(serde_json::from_value(value)?)
}

/// A resumed node could not be started: it is parked again.
pub fn repark(fleet: &FleetStore, node: Uuid) -> Result<()> {
    write(fleet, Op::Repark { node, now: now_ms() })?;
    Ok(())
}

/// The incident whose investigation `node`'s autopilot owes.
pub fn investigation_owed(fleet: &FleetStore, node: Uuid) -> Result<Option<Incident>> {
    if !enabled() {
        return Ok(None);
    }
    fleet.read(|conn| incidents::investigation_for(conn, node))
}

/// Whether a failure of this kind is one an incident can hold.
pub fn parks(kind: Kind) -> bool {
    kind.parks()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod environment_tests {
    use super::*;

    #[test]
    fn a_containers_start_is_read_and_a_failed_read_is_recorded_as_unknown() {
        let seen = incidents::environment_seen("container", "workspace-dev-app-1".into(), |c| {
            assert_eq!(c, "workspace-dev-app-1");
            Ok(42)
        });
        assert_eq!((seen.kind.as_str(), seen.started_at_ms, seen.start_unknown), ("container", Some(42), None));

        let seen = incidents::environment_seen("container", "gone".into(), |_| anyhow::bail!("No container named `gone`"));
        assert_eq!(seen.started_at_ms, None);
        assert!(seen.start_unknown.unwrap().contains("No container named"));

        let seen = incidents::environment_seen("host", "this machine".into(), |_| panic!("the host is not inspected"));
        assert_eq!((seen.started_at_ms, seen.key()), (None, "host:this machine".to_string()));
    }
}
