//! Obligations that act in `pr` (`tod_store::outline::ACTS_IN_PR`): only the
//! pull request's own CI checks on its current head can show them true
//! ("the x86_64 and aarch64 jobs pass for the pushed head"). No agent rules
//! on them: verification may not push a branch that has a pull request, so
//! it could never see those checks run on its head.
//!
//! tod does it itself. The `pr-approved.ci-obligations` criterion
//! (`gate::derived`) holds the node in `pr_review` until every check on each
//! linked pull request's head has completed and none fails, and the
//! babysitter ([`record_verdicts`]) records a `verified` verdict for each such
//! obligation once a head is all green, naming the head and every check.
//! Failing checks are the PR agent's work already, so a failure records
//! nothing. A check the user or tod waived as not the change's
//! (`crate::check_unrelated`) does not count as failing.

use anyhow::Result;
use rusqlite::Connection;
use tod_store::fleet::FleetStore;
use tod_store::outline::{ACTS_IN_PR, NodeObligation, ObligationRepo};
use uuid::Uuid;

use crate::pr_readiness::{Assessment, LivePr};
use tod_store::settings::UnrelatedStanding;

/// The node's own obligations that act in `pr`.
pub fn pr_obligations(conn: &Connection, node: Uuid) -> Result<Vec<NodeObligation>> {
    Ok(ObligationRepo::new(conn)
        .list_for_node(node)?
        .into_iter()
        .filter(|o| o.acts_in == ACTS_IN_PR)
        .collect())
}

/// Where one pull request's checks stand on its head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CiStanding {
    /// Already merged: its checks no longer decide anything here.
    Merged,
    /// GitHub gave no head commit, so no check can be tied to one.
    NoHead,
    /// The head has no checks at all: nothing can show the obligation true.
    NoChecks { head: String },
    /// Some check has not finished.
    Running { head: String, checks: Vec<String> },
    /// Some check failed, and nobody waived it as not the change's.
    Failing { head: String, checks: Vec<String> },
    /// Every check completed, and none fails apart from waived ones.
    Green { head: String, results: Vec<(String, String)>, waived: Vec<String> },
}

/// A check run's result that is not a finished one.
fn unfinished(result: &str) -> bool {
    matches!(result, "pending" | "queued" | "in_progress" | "waiting" | "requested" | "expected")
}

/// Where `a`'s checks stand.
pub fn standing(a: &Assessment) -> CiStanding {
    if a.merged {
        return CiStanding::Merged;
    }
    let Some(head) = a.head_sha.clone().filter(|h| !h.is_empty()) else {
        return CiStanding::NoHead;
    };
    if a.checks.is_none() {
        return CiStanding::NoChecks { head };
    }
    if a.checks_running {
        let checks: Vec<String> =
            a.check_results.iter().filter(|(_, r)| unfinished(r)).map(|(n, _)| n.clone()).collect();
        return CiStanding::Running { head, checks };
    }
    let waived_check = |c: &str| a.check_standing(c) == Some(UnrelatedStanding::Waived);
    let failing: Vec<String> = a.failing_checks.iter().filter(|c| !waived_check(c)).cloned().collect();
    if !failing.is_empty() || (a.checks.as_deref() == Some("failure") && a.failing_checks.is_empty()) {
        // A failure GitHub named nothing for is never waived.
        let checks = if failing.is_empty() { vec!["(a check GitHub did not name)".to_string()] } else { failing };
        return CiStanding::Failing { head, checks };
    }
    let waived = a.failing_checks.clone();
    CiStanding::Green { head, results: a.check_results.clone(), waived }
}

/// The first seven characters of a commit.
fn short(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// `name (result), ...`, with a waived check said to be waived.
fn describe_results(results: &[(String, String)], waived: &[String]) -> String {
    if results.is_empty() {
        return "no check named".to_string();
    }
    results
        .iter()
        .map(|(name, result)| {
            if waived.iter().any(|w| w.eq_ignore_ascii_case(name)) {
                format!("{name} ({result}, waived as not this change's)")
            } else {
                format!("{name} ({result})")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `[id] body; ...` for `obligations`.
pub fn list(obligations: &[NodeObligation]) -> String {
    obligations
        .iter()
        .map(|o| format!("[{}] {}", tod_store::interview::short_id(o.id), o.body))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The gate's verdict over the assessed pull requests (`(url, assessment)`),
/// for `obligations` (the node's own that act in `pr`): `Ok` with what passed,
/// or `Err` with why not.
pub fn judge(obligations: &[NodeObligation], assessed: &[(String, Assessment)]) -> std::result::Result<String, String> {
    if obligations.is_empty() {
        return Ok("No obligation of this node acts in pr.".to_string());
    }
    let mut passed = Vec::new();
    let mut not = Vec::new();
    for (url, a) in assessed {
        match standing(a) {
            CiStanding::Merged => passed.push(format!("{url} is already merged.")),
            CiStanding::NoHead => not.push(format!("GitHub gave no head commit for {url}, so no check can be tied to it.")),
            CiStanding::NoChecks { head } => {
                not.push(format!("{url} has no checks on its head {}: nothing shows these true.", short(&head)))
            }
            CiStanding::Running { head, checks } => not.push(format!(
                "{url}: still running on {}: {}.",
                short(&head),
                if checks.is_empty() { "a check".to_string() } else { checks.join(", ") }
            )),
            CiStanding::Failing { head, checks } => {
                not.push(format!("{url}: failing on {}: {}.", short(&head), checks.join(", ")))
            }
            CiStanding::Green { head, results, waived } => passed.push(format!(
                "{url}: every check passed on {}: {}.",
                short(&head),
                describe_results(&results, &waived)
            )),
        }
    }
    if !not.is_empty() {
        return Err(format!(
            "Obligations that act in pr are shown only by the pull request's checks on its current head: {}. {}",
            list(obligations),
            not.join(" ")
        ));
    }
    Ok(passed.join(" "))
}

/// The `ran` a verdict from `live`'s checks records: which heads it read.
/// Two verdicts with the same `ran` are from the same heads.
fn ran(live: &[LivePr]) -> String {
    let heads: Vec<String> = live
        .iter()
        .map(|p| format!("{}@{}", crate::pr_readiness::pr_label(&p.pr), p.assessment.head_sha.as_deref().unwrap_or("")))
        .collect();
    format!("pull request checks at {}", heads.join(", "))
}

/// Record a `verified` verdict, as tod, for each of the node's own
/// obligations that act in `pr`, when every linked pull request (`live`,
/// read this round) is all green on its head; one whose latest verdict is
/// already verified from these same heads is left alone, so a verdict is
/// recorded once per head. Nothing is recorded while a check runs or fails,
/// or for a merged pull request. Returns how many were recorded.
pub fn record_verdicts(fleet: &FleetStore, node: Uuid, live: &[LivePr], phase: &str) -> Result<usize> {
    use tod_store::interview::InterviewCommand;
    use tod_store::verification::{METHOD_LIVE, VERDICT_VERIFIED, VerdictRepo};
    if live.is_empty() {
        return Ok(0);
    }
    let obligations = fleet.read(|conn| pr_obligations(conn, node))?;
    if obligations.is_empty() {
        return Ok(0);
    }
    let mut evidence = Vec::new();
    for p in live {
        match standing(&p.assessment) {
            CiStanding::Green { head, results, waived } => evidence.push(format!(
                "{} at {head}: {}",
                crate::pr_readiness::pr_label(&p.pr),
                describe_results(&results, &waived)
            )),
            _ => return Ok(0),
        }
    }
    let ran = ran(live);
    let latest = fleet.read(|conn| Ok(VerdictRepo::new(conn).latest_for_node(node)?))?;
    let owed: Vec<&NodeObligation> = obligations
        .iter()
        .filter(|o| {
            latest.get(&o.id).is_none_or(|v| !(v.is_verified() && v.ran.as_deref() == Some(ran.as_str())))
        })
        .collect();
    if owed.is_empty() {
        return Ok(0);
    }
    let evidence = format!(
        "tod read the pull request's checks: every one completed and none failed. {}",
        evidence.join("; ")
    );
    for o in &owed {
        fleet.interview(
            "autopilot",
            InterviewCommand::RecordObligationVerdict {
                node_id: node,
                obligation_id: o.id,
                conversation_id: None,
                status: VERDICT_VERIFIED.to_string(),
                evidence: evidence.clone(),
                method: Some(METHOD_LIVE.to_string()),
                ran: Some(ran.clone()),
            },
        )?;
    }
    let owed: Vec<NodeObligation> = owed.into_iter().cloned().collect();
    let title = format!("Verified from the pull request's checks: {}", list(&owed));
    let entry = tod_store::node_timeline::TimelineEntry::new(
        node,
        tod_store::node_timeline::KIND_NOTE,
        phase,
        title,
        false,
        evidence,
    );
    fleet.enqueue(tod_store::fleet::FleetMutation::RecordTimeline(Box::new(entry)))?;
    fleet.writer().flush()?;
    tracing::info!(%node, recorded = owed.len(), %ran, "verified obligations that act in pr from the pull request's checks");
    Ok(owed.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pr_readiness::PrFeed;
    use std::sync::{Arc, Mutex};
    use tod_store::fleet::FleetMutation;
    use tod_store::github::{PrSnapshot, PrStatus};
    use tod_store::outline::repos::gate::PR_APPROVED_CI_OBLIGATIONS_SLUG;
    use tod_store::outline::{Capability, CreatePosition, GateCriterion, OUTCOME_FAIL, OUTCOME_PASS, OutlineMutation};
    use tod_store::settings::{PrReadinessSettings, UnrelatedCheck};

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

    fn status(checks: Option<&str>, results: &[(&str, &str)], failing: &[&str]) -> PrStatus {
        PrStatus {
            checks: checks.map(str::to_string),
            check_results: results.iter().map(|(n, r)| (n.to_string(), r.to_string())).collect(),
            failing_checks: failing.iter().map(|c| c.to_string()).collect(),
            checks_running: results.iter().any(|(_, r)| unfinished(r)),
            head_sha: Some(HEAD.into()),
            head_committed_at: Some("2026-12-01T10:00:00Z".into()),
            open: true,
            ..Default::default()
        }
    }

    fn snapshot(status: PrStatus) -> PrSnapshot {
        PrSnapshot { status, threads: Vec::new(), comments: Vec::new(), reviews: Vec::new() }
    }

    fn assess(status: PrStatus) -> Assessment {
        Assessment::of(&snapshot(status), &PrReadinessSettings::default(), chrono::Utc::now())
    }

    const GREEN: &[(&str, &str)] = &[("build (x86_64)", "success"), ("build (aarch64)", "success")];

    #[test]
    fn checks_stand_green_running_failing_or_absent() {
        assert!(matches!(standing(&assess(status(Some("success"), GREEN, &[]))), CiStanding::Green { .. }));
        assert_eq!(
            standing(&assess(status(Some("pending"), &[("build (x86_64)", "success"), ("build (aarch64)", "in_progress")], &[]))),
            CiStanding::Running { head: HEAD.into(), checks: vec!["build (aarch64)".into()] }
        );
        assert_eq!(
            standing(&assess(status(Some("failure"), &[("build (x86_64)", "success"), ("build (aarch64)", "failure")], &["build (aarch64)"]))),
            CiStanding::Failing { head: HEAD.into(), checks: vec!["build (aarch64)".into()] }
        );
        assert_eq!(standing(&assess(status(None, &[], &[]))), CiStanding::NoChecks { head: HEAD.into() });
        let mut merged = status(Some("failure"), &[], &["x"]);
        merged.merged = true;
        assert_eq!(standing(&assess(merged)), CiStanding::Merged);
    }

    /// A check the user or tod waived as not the change's does not fail it.
    #[test]
    fn a_waived_check_does_not_count_as_failing() {
        let a = assess(status(Some("failure"), &[("build", "success"), ("flaky", "failure")], &["flaky"])).with_unrelated(
            "o/r#1",
            &[UnrelatedCheck {
                pr: "o/r#1".into(),
                check: "flaky".into(),
                head: HEAD.into(),
                signature: String::new(),
                standing: UnrelatedStanding::Waived,
                at: 0,
            }],
        );
        let CiStanding::Green { waived, .. } = standing(&a) else { panic!("{:?}", standing(&a)) };
        assert_eq!(waived, ["flaky"]);
    }

    struct Feed(Mutex<PrStatus>);
    impl PrFeed for Feed {
        fn snapshot(&self, _pr: &tod_store::github::NodePr) -> Result<PrSnapshot, String> {
            Ok(snapshot(self.0.lock().unwrap().clone()))
        }
    }

    struct Fx {
        _dir: tempfile::TempDir,
        fleet: FleetStore,
        node: Uuid,
        obligation: Uuid,
        feed: Arc<Feed>,
    }

    impl Drop for Fx {
        fn drop(&mut self) {
            crate::pr_readiness::set_feed_override(None);
        }
    }

    /// A node with one requirement and a linked pull request whose checks
    /// the test sets.
    fn fixture(acts_in: &str) -> Fx {
        let dir = tempfile::Builder::new().prefix("tod-ci-obligations-").tempdir().unwrap();
        let fleet = FleetStore::open(dir.path()).unwrap();
        fleet.enqueue_outline(OutlineMutation::CreateList { slug: "t".into(), title: "T".into() }).unwrap();
        fleet.writer().flush().unwrap();
        let list_id = fleet.list_outline_lists().unwrap()[0].id;
        let node = Uuid::new_v4();
        let obligation = Uuid::new_v4();
        for m in [
            OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "N".into(),
            },
            OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Spec, Capability::Ticket] },
            OutlineMutation::CreateObligation {
                obligation_id: Some(obligation),
                node_id: node,
                kind: "requirement".into(),
                after_id: None,
                before: false,
                section: None,
                body: "The x86_64 and aarch64 jobs pass".into(),
                phase: "design".into(),
            },
            OutlineMutation::UpdateObligationActsIn { obligation_id: obligation, acts_in: acts_in.into(), reason: None },
        ] {
            fleet.enqueue_outline(m).unwrap();
            fleet.writer().flush().unwrap();
            fleet.reload_if_stale().ok();
        }
        fleet
            .enqueue(FleetMutation::UpdateTaskLinkedPrs {
                id: node.to_string(),
                linked_prs: vec!["https://github.com/o/r/pull/1".into()],
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        fleet.reload_if_stale().ok();
        let feed = Arc::new(Feed(Mutex::new(status(Some("success"), GREEN, &[]))));
        crate::pr_readiness::set_feed_override(Some(feed.clone()));
        Fx { _dir: dir, fleet, node, obligation, feed }
    }

    fn gate(fx: &Fx) -> crate::gate::derived::DerivedOutcome {
        let criterion = GateCriterion {
            id: Uuid::new_v4(),
            from_state: "pr_review".into(),
            to_state: "approved".into(),
            slug: PR_APPROVED_CI_OBLIGATIONS_SLUG.into(),
            label: "l".into(),
            sort_order: 1,
            active: true,
        };
        fx.fleet
            .read(|conn| crate::gate::derived::evaluate_derived_criterion(conn, fx.node, &criterion))
            .unwrap()
            .expect("the app answers it")
    }

    fn set(fx: &Fx, status: PrStatus) {
        *fx.feed.0.lock().unwrap() = status;
    }

    #[test]
    fn the_gate_passes_with_no_pr_obligation_without_reading_github() {
        let fx = fixture("active");
        set(&fx, status(Some("failure"), &[("build", "failure")], &["build"]));
        let outcome = gate(&fx);
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
    }

    #[test]
    fn the_gate_reads_the_checks_on_the_head() {
        let fx = fixture("pr");
        let outcome = gate(&fx);
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{:?}", outcome.detail);
        assert!(outcome.detail.contains("build (aarch64) (success)"), "{}", outcome.detail);

        set(&fx, status(Some("pending"), &[("build (x86_64)", "success"), ("build (aarch64)", "queued")], &[]));
        let outcome = gate(&fx);
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("still running") && outcome.detail.contains("build (aarch64)"), "{}", outcome.detail);
        assert!(outcome.detail.contains("The x86_64 and aarch64 jobs pass"), "names the obligation: {}", outcome.detail);

        set(&fx, status(Some("failure"), &[("build (x86_64)", "failure"), ("build (aarch64)", "success")], &["build (x86_64)"]));
        let outcome = gate(&fx);
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("failing") && outcome.detail.contains("build (x86_64)"), "{}", outcome.detail);

        set(&fx, status(None, &[], &[]));
        let outcome = gate(&fx);
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("no checks"), "{}", outcome.detail);
    }

    fn live(fx: &Fx) -> Vec<LivePr> {
        let prs = fx.fleet.read(|conn| Ok(tod_store::github::NodePrRepo::new(conn).read(fx.node)?.prs)).unwrap();
        crate::pr_readiness::live(fx.feed.as_ref(), &prs, &PrReadinessSettings::default()).unwrap()
    }

    fn verdicts(fx: &Fx) -> Vec<tod_store::verification::ObligationVerdict> {
        fx.fleet
            .read(|conn| Ok(tod_store::verification::VerdictRepo::new(conn).history_for_node(fx.node)?))
            .unwrap()
            .into_iter()
            .filter(|v| v.obligation_id == fx.obligation)
            .collect()
    }

    /// Once per green head: none while a check runs or fails, one naming the
    /// head and every check, none again for the same head, a new one for a
    /// new head.
    #[test]
    fn tod_verifies_a_pr_obligation_once_per_green_head() {
        let fx = fixture("pr");
        set(&fx, status(Some("pending"), &[("build (x86_64)", "success"), ("build (aarch64)", "in_progress")], &[]));
        assert_eq!(record_verdicts(&fx.fleet, fx.node, &live(&fx), "pr_review").unwrap(), 0);
        set(&fx, status(Some("failure"), &[("build (x86_64)", "failure")], &["build (x86_64)"]));
        assert_eq!(record_verdicts(&fx.fleet, fx.node, &live(&fx), "pr_review").unwrap(), 0);
        assert!(verdicts(&fx).is_empty());

        set(&fx, status(Some("success"), GREEN, &[]));
        assert_eq!(record_verdicts(&fx.fleet, fx.node, &live(&fx), "pr_review").unwrap(), 1);
        let v = verdicts(&fx);
        assert_eq!(v.len(), 1);
        assert!(v[0].is_verified());
        assert_eq!(v[0].method.as_deref(), Some("live"));
        assert!(v[0].evidence.contains(HEAD) && v[0].evidence.contains("build (aarch64) (success)"), "{}", v[0].evidence);
        assert_eq!(record_verdicts(&fx.fleet, fx.node, &live(&fx), "pr_review").unwrap(), 0, "same head");

        let mut moved = status(Some("success"), GREEN, &[]);
        moved.head_sha = Some("fedcba9876543210fedcba9876543210fedcba98".into());
        set(&fx, moved);
        assert_eq!(record_verdicts(&fx.fleet, fx.node, &live(&fx), "pr_review").unwrap(), 1, "a new head");
        assert_eq!(verdicts(&fx).len(), 2);
    }

    #[test]
    fn an_obligation_acting_elsewhere_gets_no_verdict_from_ci() {
        let fx = fixture("verifying");
        assert_eq!(record_verdicts(&fx.fleet, fx.node, &live(&fx), "pr_review").unwrap(), 0);
        assert!(verdicts(&fx).is_empty());
    }
}
