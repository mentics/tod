//! Re-examining a request whose cause a deploy may have removed.
//!
//! A request an agent files because something tod provides was broken (a tool
//! missing, a command failing: reason `broken`, `access`, `capability`) says
//! nothing about which build it was filed under, and the autopilot stops on any
//! pending decision, so the agent never runs again to find the cause gone: the
//! user had to answer "Fixed, try again" by hand (ENG-3152, ENG-2924, ENG-3358:
//! `db-query: aws CLI not found`, still pending after the db-query shim
//! shipped).
//!
//! When the daemon starts on a build, every such request filed before that
//! build was made is withdrawn and the node's agent runs again; if the cause
//! still holds it asks again, and that new request is dated after the build, so
//! each build re-examines a request at most once. A request that asks the user
//! for a judgment (intent, risk, a missing rule, a conflict, anything other),
//! the stop questions about failures, a budget or a sleeping sandbox, and the
//! bot-silence and permission requests are left alone: a deploy changes none of
//! their causes. So is a request whose text says the cause is outside tod and a
//! person's to clear ([`github_tool_request::needs_a_person`]: an expired
//! login or refresh token, a change in another repository awaiting review or
//! merge): withdrawing those made the agent file the same request again at
//! every deploy under a new id and a new "waiting since" (gap 150). Only a request on a node whose run will start again is
//! withdrawn ([`run_will_continue`]): on a stopped (budget, failed), paused or
//! never-started node nothing would ask again, and the request, often one only
//! the user can answer (an expired SSO login), would be lost (gap 118). The configuration stop question (`supervisor:config`, "Fixed,
//! try again") is re-examined: withdrawing it is what that answer does.
//!
//! Run by `tod-agentd` at its first reconcile; the measure is
//! [`pending_older_than`] (requests older than the build that should have
//! cleared them), which the daemon logs.

use crate::{github_tool_request, stop_questions};
use anyhow::Result;
use tod_store::decisions::{Decision, DecisionRepo, REASON_ACCESS, REASON_BROKEN, REASON_CAPABILITY};
use tod_store::fleet::{FleetMutation, FleetStore};
use tod_store::interview::InterviewCommand;
use tod_store::node_timeline::{KIND_NOTE, TimelineEntry};

const ACTOR: &str = "autopilot";
pub const NOTE_TITLE: &str = "Request re-examined after a deploy";

/// Whether a deploy can have removed the cause of `decision`.
pub fn cause_can_be_fixed_by_a_deploy(decision: &Decision) -> bool {
    match decision.protocol.as_deref() {
        Some(stop_questions::CONFIG) => true,
        Some(p) if stop_questions::is_kind(Some(p)) => false,
        Some(p) if p == crate::bot_silence::PROTOCOL || p == crate::permission::PROTOCOL => false,
        // A claim that a failing check is not the change's (reason `broken`)
        // is a judgment about CI, which a deploy does not change: withdrawing
        // it sent the agent back to a failure it had already explained, and
        // two turns that changed nothing stopped the run `pr_stuck` (gap 73).
        // The autopilot withdraws it itself once the check stops failing the
        // same way ([`crate::check_unrelated`]).
        Some(p) if p == crate::check_unrelated::PROTOCOL => false,
        // A person's expired login or a change in another repository awaiting
        // their review is not something tod provides: a deploy cannot fix it,
        // and withdrawing it only made the agent file it again under a new id
        // and a new "waiting since" (gap 150: ENG-3294, ENG-2287).
        _ if github_tool_request::needs_a_person(&github_tool_request::request_text(decision)) => false,
        _ => [REASON_BROKEN, REASON_ACCESS, REASON_CAPABILITY].contains(&decision.reason.as_str()),
    }
}

/// Whether withdrawing a request on `node` makes its run start again, which is
/// the only thing that asks the request again if its cause still holds: the
/// run is waiting on a request (the daemon's tick continues it once none is
/// pending), or is starting or working (it carries on). A run that is stopped
/// (budget, failure, the user's stop), paused, done, or was never started has
/// nobody to ask again, so the request is the user's only way in (gap 118:
/// the AWS SSO login request of a node stopped on its budget was withdrawn and
/// never asked again).
fn run_will_continue(fleet: &FleetStore, node: uuid::Uuid) -> Result<bool> {
    use tod_store::run_state::Phase;
    Ok(match fleet.read(|conn| tod_store::run_state::get(conn, node))? {
        None => false,
        Some(row) => match row.phase {
            Phase::Starting | Phase::Working => true,
            Phase::Waiting => row.reason_kind == crate::run_state::kind::REQUEST,
            Phase::Stopped | Phase::Done => false,
        },
    })
}

/// The pending requests filed before `built_at_ms` whose cause a deploy can
/// remove, on nodes whose run will start again to ask them again. This is the
/// one place every deploy-time withdrawal passes through.
pub fn pending_older_than(fleet: &FleetStore, built_at_ms: i64) -> Result<Vec<Decision>> {
    let all = fleet.read(|conn| DecisionRepo::new(conn).list_pending())?;
    let mut out = Vec::new();
    let mut will_continue: std::collections::HashMap<uuid::Uuid, bool> = std::collections::HashMap::new();
    for d in all.into_iter().filter(|d| d.created_at < built_at_ms && cause_can_be_fixed_by_a_deploy(d)) {
        let go = match will_continue.get(&d.node_id) {
            Some(go) => *go,
            None => {
                let go = run_will_continue(fleet, d.node_id)?;
                will_continue.insert(d.node_id, go);
                go
            }
        };
        if go {
            out.push(d);
        }
    }
    Ok(out)
}

/// Withdraw [`pending_older_than`] and say so on each node's activity. Returns
/// the withdrawn requests; a failure on one is returned after the rest were
/// tried.
pub fn sweep(fleet: &FleetStore, built_at_ms: i64) -> Result<Vec<Decision>> {
    let stale = pending_older_than(fleet, built_at_ms)?;
    let mut done = Vec::new();
    let mut errors = Vec::new();
    for d in stale {
        match withdraw_one(fleet, &d) {
            Ok(()) => done.push(d),
            Err(err) => errors.push(format!("{}: {err:#}", tod_store::interview::short_id(d.id))),
        }
    }
    if errors.is_empty() {
        Ok(done)
    } else {
        anyhow::bail!("could not re-examine {} request(s): {}", errors.len(), errors.join("; "))
    }
}

/// How often the daemon looks again at requests that say a GitHub read failed
/// (gap 146: a rate limit that reset within the hour left its request pending
/// eight hours). Every tick would be a GitHub call per request.
pub const GITHUB_RECHECK_EVERY_MS: i64 = 12 * 60 * 1000;

pub const GITHUB_NOTE_TITLE: &str = "Request withdrawn: GitHub reads work again";

/// The pull request of `decision` if it is a request whose cause is a GitHub
/// read failing that tod can check by reading that pull request itself. A
/// credential's failure (401, SSO, a scope) is never one
/// ([`github_tool_request::classify`] refuses it), and neither is a request
/// that names no pull request, a stop question, or one of tod's own kinds.
pub fn github_cause(decision: &Decision) -> Option<github_tool_request::Target> {
    if ![REASON_BROKEN, REASON_ACCESS].contains(&decision.reason.as_str()) {
        return None;
    }
    let p = decision.protocol.as_deref();
    if stop_questions::is_kind(p)
        || matches!(p, Some(x) if x == crate::bot_silence::PROTOCOL || x == crate::permission::PROTOCOL || x == crate::check_unrelated::PROTOCOL)
    {
        return None;
    }
    let text = github_tool_request::request_text(decision);
    github_tool_request::target(&text)
}

/// What [`sweep_github`] did: the requests withdrawn, and why each probe that
/// failed did (gap 149), so a re-check that keeps failing (no GitHub
/// credential, a 401 on tod's own token) is visible. Sorted, so the daemon can
/// log an unchanged set once.
#[derive(Debug, Default)]
pub struct GithubSweep {
    pub withdrawn: Vec<Decision>,
    /// One line per request left pending: its id, the pull request, the reason.
    pub unreadable: Vec<String>,
}

/// Withdraw each pending request whose cause is a GitHub read, once `probe`
/// (tod's own read of the pull request it names; never an agent) succeeds, so
/// it is not rate limited and not failing. The node's run continues as for an
/// answered request: a run waiting on the request has nothing left to wait on
/// and the daemon's tick continues it. Returns the withdrawn requests; a
/// failure on one is returned after the rest were tried. A probe that fails
/// leaves the request pending, to be looked at again next time.
pub fn sweep_github(
    fleet: &FleetStore,
    probe: &dyn Fn(&github_tool_request::Target) -> Result<(), String>,
) -> Result<GithubSweep> {
    let pending = fleet.read(|conn| DecisionRepo::new(conn).list_pending())?;
    let mut done = Vec::new();
    let mut errors = Vec::new();
    let mut unreadable = Vec::new();
    for d in pending {
        let Some(target) = github_cause(&d) else { continue };
        if let Err(reason) = probe(&target) {
            unreadable.push(format!("{} ({target}): {reason}", tod_store::interview::short_id(d.id)));
            continue;
        }
        let detail = format!(
            "The request \"{}\" named a failing GitHub read. tod's own read of {target} now succeeds and is not rate limited, \
             so it was withdrawn and the run continues; the agent asks again if it still cannot read it.",
            d.question
        );
        match withdraw_with(fleet, &d, GITHUB_NOTE_TITLE, detail) {
            Ok(()) => done.push(d),
            Err(err) => errors.push(format!("{}: {err:#}", tod_store::interview::short_id(d.id))),
        }
    }
    unreadable.sort();
    if errors.is_empty() {
        Ok(GithubSweep { withdrawn: done, unreadable })
    } else {
        anyhow::bail!("could not withdraw {} request(s) whose GitHub cause cleared: {}", errors.len(), errors.join("; "))
    }
}

fn withdraw_one(fleet: &FleetStore, d: &Decision) -> Result<()> {
    let detail = format!(
        "The request \"{}\" was filed before this build of tod and its cause may be fixed; \
         it was withdrawn and the agent runs again, and asks again if it still holds.",
        d.question
    );
    withdraw_with(fleet, d, NOTE_TITLE, detail)
}

fn withdraw_with(fleet: &FleetStore, d: &Decision, title: &str, detail: String) -> Result<()> {
    fleet.interview(ACTOR, InterviewCommand::WithdrawDecision { decision_id: d.id })?;
    fleet.enqueue(FleetMutation::RecordTimeline(Box::new(TimelineEntry::new(
        d.node_id, KIND_NOTE, "", title, false, detail,
    ))))?;
    fleet.writer().flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tod_store::decisions::NewDecision;
    use tod_store::run_state::{Draft, Phase};
    use tod_store::outline::{CreatePosition, OutlineMutation};
    use uuid::Uuid;

    fn later() -> i64 {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        now.as_millis() as i64 + 60_000
    }

    fn fleet_with_node() -> (Arc<FleetStore>, Uuid) {
        let root = tod_test_util::scratch_dir(format!("decision-recheck-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = Arc::new(FleetStore::open(&root).unwrap());
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let node = Uuid::new_v4();
        fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Node".into(),
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        (fleet, node)
    }

    fn ask(fleet: &FleetStore, node: Uuid, reason: &str, protocol: &str) -> Uuid {
        let reply = fleet
            .interview(
                "test",
                InterviewCommand::AskDecision {
                    node_id: node,
                    conversation_id: None,
                    protocol: Some(protocol.to_string()),
                    decision: NewDecision {
                        question: format!("{reason} in {protocol}"),
                        reason: reason.into(),
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        reply["id"].as_str().unwrap().parse().unwrap()
    }

    fn record_run(fleet: &FleetStore, node: Uuid, phase: Phase, kind: &str) {
        let draft = Draft {
            phase,
            reason_kind: kind.into(),
            reason_text: kind.into(),
            resumable_by: tod_store::run_state::RESUMABLE_BY_YOU.into(),
        };
        crate::run_state::record(fleet, node, draft, "test").unwrap();
    }

    /// The run is stopped on a request, as the autopilot leaves it: it starts
    /// again when the request is gone.
    fn waits_on_request(fleet: &FleetStore, node: Uuid) {
        record_run(fleet, node, Phase::Waiting, crate::run_state::kind::REQUEST);
    }

    fn pending(fleet: &FleetStore) -> Vec<Uuid> {
        fleet.read(|c| Ok(DecisionRepo::new(c).list_pending()?.into_iter().map(|d| d.id).collect())).unwrap()
    }

    #[test]
    fn a_broken_request_filed_before_the_build_is_withdrawn_once() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let stale = ask(&fleet, node, REASON_BROKEN, "implement");
        let config = ask(&fleet, node, "other", stop_questions::CONFIG);
        let mut ids: Vec<Uuid> = sweep(&fleet, later()).unwrap().iter().map(|d| d.id).collect();
        ids.sort();
        let mut want = vec![stale, config];
        want.sort();
        assert_eq!(ids, want);
        assert!(pending(&fleet).is_empty());
        assert!(sweep(&fleet, later()).unwrap().is_empty());
    }

    #[test]
    fn only_causes_a_deploy_can_fix_are_re_examined_and_only_when_older_than_the_build() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let broken = ask(&fleet, node, REASON_BROKEN, "implement");
        let intent = ask(&fleet, node, "intent", "implement");
        let risk = ask(&fleet, node, "risk", "implement");
        let budget = ask(&fleet, node, REASON_BROKEN, stop_questions::BUDGET);
        let bot = ask(&fleet, node, REASON_BROKEN, crate::bot_silence::PROTOCOL);
        let permission = ask(&fleet, node, REASON_ACCESS, crate::permission::PROTOCOL);
        // Gap 73: a claim that a failing check is not the change's is `broken`
        // too, but a deploy cannot change CI: withdrawing it sent the agent
        // back to a failure it had explained, into a no-change stop.
        let unrelated = ask(&fleet, node, REASON_BROKEN, crate::check_unrelated::PROTOCOL);
        // A build older than every request: nothing predates it.
        assert!(sweep(&fleet, 1).unwrap().is_empty());
        let done: Vec<Uuid> = sweep(&fleet, later()).unwrap().into_iter().map(|d| d.id).collect();
        assert_eq!(done, vec![broken]);
        let left = pending(&fleet);
        for id in [intent, risk, budget, bot, permission, unrelated] {
            assert!(left.contains(&id), "{id} should still be pending");
        }
    }

    /// Gap 118: a node stopped on its budget (or failed, paused, stopped by
    /// the user, or never started) has no run to ask again, so withdrawing
    /// its access request only lost the one thing only the user could do.
    #[test]
    fn a_request_on_a_node_whose_run_will_not_start_again_stays_pending() {
        use crate::run_state::kind;
        for (phase, why) in [
            (Phase::Stopped, kind::BUDGET),
            (Phase::Stopped, kind::FAILED),
            (Phase::Stopped, kind::PAUSED),
            (Phase::Stopped, kind::STOPPED_NOW),
            (Phase::Done, kind::DONE),
        ] {
            let (fleet, node) = fleet_with_node();
            record_run(&fleet, node, phase, why);
            let access = ask(&fleet, node, REASON_ACCESS, "verify");
            assert!(sweep(&fleet, later()).unwrap().is_empty(), "{why}");
            assert_eq!(pending(&fleet), vec![access], "{why}");
        }
        // Never started: no run row at all.
        let (fleet, node) = fleet_with_node();
        let access = ask(&fleet, node, REASON_ACCESS, "verify");
        assert!(sweep(&fleet, later()).unwrap().is_empty());
        assert_eq!(pending(&fleet), vec![access]);
    }

    /// A node whose run waits on the request (or is working) is run again
    /// when the request is withdrawn, so it is re-examined as before.
    #[test]
    fn a_request_on_a_node_whose_run_continues_is_still_withdrawn() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let access = ask(&fleet, node, REASON_ACCESS, "verify");
        let done: Vec<Uuid> = sweep(&fleet, later()).unwrap().into_iter().map(|d| d.id).collect();
        assert_eq!(done, vec![access]);
        let (fleet, node) = fleet_with_node();
        record_run(&fleet, node, Phase::Working, crate::run_state::kind::WORKING);
        ask(&fleet, node, REASON_ACCESS, "verify");
        assert_eq!(sweep(&fleet, later()).unwrap().len(), 1);
    }

    /// Gap 150: requests only a person can clear were withdrawn at every deploy
    /// and re-filed under a new id; a missing tod tool still is re-examined.
    #[test]
    fn a_request_whose_cause_is_outside_tod_is_not_withdrawn_by_a_deploy() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let login = ask_text(
            &fleet,
            node,
            REASON_ACCESS,
            "A fresh Flagship prod login for the test user (joel+synthetic@cofactr.com): the stored refresh token expired 2026-11-26",
        );
        let merge = ask_text(&fleet, node, REASON_BROKEN, "digikey-api cannot authenticate to prod-kb; it needs kb#2914 merged");
        let tool = ask_text(&fleet, node, REASON_BROKEN, "db-query: aws CLI not found");
        // A merged PR beside a tod tool fault is still the tool's.
        let released = ask_text(
            &fleet,
            node,
            REASON_ACCESS,
            "Release step needs prod access I don't have. The PR (Cofactr/kb#2845) is merged. got: 'db-query: aws CLI not found (required for prod-kb IAM auth)'",
        );
        let status = ask_text(&fleet, node, REASON_BROKEN, "tod-cli pr status fails on a merged PR");
        let mut done: Vec<Uuid> = sweep(&fleet, later()).unwrap().into_iter().map(|d| d.id).collect();
        done.sort();
        let mut want = vec![tool, released, status];
        want.sort();
        assert_eq!(done, want);
        let left = pending(&fleet);
        assert!(left.contains(&login) && left.contains(&merge), "{left:?}");
    }

    fn ask_text(fleet: &FleetStore, node: Uuid, reason: &str, question: &str) -> Uuid {
        let reply = fleet
            .interview(
                "test",
                InterviewCommand::AskDecision {
                    node_id: node,
                    conversation_id: None,
                    protocol: Some("implement".to_string()),
                    decision: NewDecision { question: question.into(), reason: reason.into(), ..Default::default() },
                },
            )
            .unwrap();
        reply["id"].as_str().unwrap().parse().unwrap()
    }

    const RATE: &str = "gh run view 123 failed: HTTP 403: API rate limit exceeded for user ID 5 (https://api.github.com/repos/Cofactr/x/actions/runs/123); \
        I need Cofactr/x pull request 42 checks";

    fn readable(_: &github_tool_request::Target) -> Result<(), String> {
        Ok(())
    }
    fn unreadable(_: &github_tool_request::Target) -> Result<(), String> {
        Err("API rate limit exceeded".into())
    }

    /// Gap 149: a probe that fails keeps the request pending and says why.
    #[test]
    fn a_failing_probe_is_reported_not_dropped() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let id = ask_text(&fleet, node, REASON_BROKEN, RATE);
        let probe = |_: &github_tool_request::Target| Err::<(), _>("no GitHub credential is configured".to_string());
        let sweep = sweep_github(&fleet, &probe).unwrap();
        assert!(sweep.withdrawn.is_empty());
        assert_eq!(pending(&fleet), vec![id]);
        assert_eq!(sweep.unreadable.len(), 1, "{sweep:?}");
        assert!(sweep.unreadable[0].contains("no GitHub credential is configured"), "{sweep:?}");
        assert!(sweep.unreadable[0].contains(&tod_store::interview::short_id(id)), "{sweep:?}");
    }

    /// Gap 146: a rate-limited request stayed pending eight hours after the
    /// limit reset. Once tod itself reads the pull request it is withdrawn,
    /// noted on the Activity, and the run it held continues.
    #[test]
    fn a_rate_limited_request_is_withdrawn_once_tod_reads_the_pull_request_and_the_run_continues() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let id = ask_text(&fleet, node, REASON_BROKEN, RATE);
        assert!(sweep_github(&fleet, &unreadable).unwrap().withdrawn.is_empty(), "still rate limited for tod too");
        assert_eq!(pending(&fleet), vec![id]);
        assert!(crate::run_state::stale_request_waits(&fleet).unwrap().is_empty());
        let done = sweep_github(&fleet, &readable).unwrap().withdrawn;
        assert_eq!(done.iter().map(|d| d.id).collect::<Vec<_>>(), vec![id]);
        assert!(pending(&fleet).is_empty());
        let notes = fleet.read(|c| Ok(tod_store::node_timeline::TimelineRepo::new(c).list(node)?)).unwrap();
        assert!(notes.iter().any(|e| e.title == GITHUB_NOTE_TITLE && e.detail.contains("rate limit")), "{notes:?}");
        // The run waited on that request: now it has none, and the daemon's tick continues it.
        let stale = crate::run_state::stale_request_waits(&fleet).unwrap();
        assert_eq!(stale.iter().map(|w| w.node).collect::<Vec<_>>(), vec![node]);
    }

    #[test]
    fn a_credential_request_is_never_withdrawn() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let texts = [
            "gh pr view 42 -R Cofactr/x failed: HTTP 401 Bad credentials",
            "GitHub: Resource protected by organization SAML enforcement; authorize the token for Cofactr/x pull request 42",
            "GitHub API rate limit exceeded for 1.2.3.4. Authenticated requests get a higher rate limit. Cofactr/x pull request 42",
        ];
        for t in texts {
            ask_text(&fleet, node, REASON_ACCESS, t);
        }
        assert!(sweep_github(&fleet, &readable).unwrap().withdrawn.is_empty());
        assert_eq!(pending(&fleet).len(), 3);
    }

    #[test]
    fn a_request_tod_cannot_check_is_left_alone() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        // A 404 that names no resource, a judgment, a provider's limit, a stop question.
        ask_text(&fleet, node, REASON_BROKEN, "gh failed: HTTP 404 Not Found from api.github.com");
        ask_text(&fleet, node, "intent", RATE);
        ask_text(&fleet, node, REASON_BROKEN, "The Anthropic API rate limit was hit while GitHub Cofactr/x pull request 42 was read");
        ask(&fleet, node, REASON_BROKEN, stop_questions::BUDGET);
        let probed = std::cell::Cell::new(0);
        let probe = |_: &github_tool_request::Target| {
            probed.set(probed.get() + 1);
            Ok(())
        };
        assert!(sweep_github(&fleet, &probe).unwrap().withdrawn.is_empty());
        assert_eq!(probed.get(), 0, "nothing to check, nothing read");
        assert_eq!(pending(&fleet).len(), 4);
    }

    /// `GET /rate_limit` as GitHub answers it, for a probe that decides as the
    /// daemon's does.
    fn rate_limit_probe(core: (i64, i64), now: i64) -> impl Fn(&github_tool_request::Target) -> Result<(), String> {
        move |t| match t {
            github_tool_request::Target::RateLimit { graphql } => {
                let v = serde_json::json!({"resources": {
                    "core": {"limit": 5000, "remaining": core.0, "reset": core.1},
                    "graphql": {"limit": 5000, "remaining": 100, "reset": core.1}}});
                let limits = tod_store::github::RateLimits::from_json(&v).unwrap();
                github_tool_request::rate_limits_clear(&limits, *graphql, now)
            }
            other => panic!("only the rate limit is read: {other:?}"),
        }
    }

    /// ENG-3094's own request: `gh run view` rate limited, no pull request
    /// named. Kept while `/rate_limit` shows nothing left before the reset,
    /// withdrawn once it has requests again or the reset has passed.
    #[test]
    fn a_rate_limit_naming_no_pull_request_is_withdrawn_once_rate_limit_shows_room() {
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let id = ask_text(
            &fleet,
            node,
            REASON_BROKEN,
            "gh run view 123 failed: HTTP 403: API rate limit exceeded for user ID 5 (https://api.github.com/repos/Cofactr/x/actions/runs/123)",
        );
        assert!(sweep_github(&fleet, &rate_limit_probe((0, 2_000), 1_000)).unwrap().withdrawn.is_empty(), "exhausted before reset");
        assert_eq!(pending(&fleet), vec![id]);
        let done = sweep_github(&fleet, &rate_limit_probe((4_000, 2_000), 1_000)).unwrap().withdrawn;
        assert_eq!(done.len(), 1);
        assert!(pending(&fleet).is_empty());
        let notes = fleet.read(|c| Ok(tod_store::node_timeline::TimelineRepo::new(c).list(node)?)).unwrap();
        assert!(notes.iter().any(|e| e.title == GITHUB_NOTE_TITLE), "{notes:?}");
        // The reset passing alone clears it too.
        let id2 = ask_text(&fleet, node, REASON_BROKEN, "gh run view 5: API rate limit exceeded (api.github.com)");
        assert_eq!(sweep_github(&fleet, &rate_limit_probe((0, 900), 1_000)).unwrap().withdrawn[0].id, id2);
    }

    #[test]
    fn the_graphql_quota_counts_only_when_the_request_names_graphql() {
        use tod_store::github::{Quota, RateLimits};
        let limits = RateLimits { core: Quota { remaining: 10, reset: 2_000 }, graphql: Some(Quota { remaining: 0, reset: 2_000 }) };
        assert!(github_tool_request::rate_limits_clear(&limits, false, 1_000).is_ok());
        assert!(github_tool_request::rate_limits_clear(&limits, true, 1_000).is_err());
        assert!(github_tool_request::rate_limits_clear(&limits, true, 2_000).is_ok());
    }

    /// A 404 on a run (no pull request named) is withdrawn once tod reads the
    /// run itself; a repository-only one once tod reads the repository.
    #[test]
    fn a_run_or_repository_404_is_withdrawn_once_tod_reads_it() {
        use github_tool_request::Target;
        let (fleet, node) = fleet_with_node();
        waits_on_request(&fleet, node);
        let run = ask_text(&fleet, node, REASON_BROKEN, "gh run view 777 -R Cofactr/x: HTTP 404 Not Found (api.github.com)");
        let repo = ask_text(&fleet, node, REASON_ACCESS, "GitHub returned 404 for https://github.com/Cofactr/y");
        let seen = std::cell::RefCell::new(Vec::new());
        let probe = |t: &Target| {
            seen.borrow_mut().push(t.clone());
            Err("still 404".to_string())
        };
        assert!(sweep_github(&fleet, &probe).unwrap().withdrawn.is_empty());
        assert_eq!(pending(&fleet).len(), 2);
        let seen = seen.into_inner();
        assert!(seen.contains(&Target::Run { owner: "Cofactr".into(), repo: "x".into(), run_id: 777 }), "{seen:?}");
        assert!(seen.contains(&Target::Repo { owner: "Cofactr".into(), repo: "y".into() }), "{seen:?}");
        let mut ids: Vec<Uuid> = sweep_github(&fleet, &readable).unwrap().withdrawn.iter().map(|d| d.id).collect();
        ids.sort();
        let mut want = vec![run, repo];
        want.sort();
        assert_eq!(ids, want);
        assert!(pending(&fleet).is_empty());
    }
}
