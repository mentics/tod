//! Which step moves a node along its lifecycle next: the one the lifecycle
//! panel and the conversation view both show as the primary button.
//!
//! Decided from what is stored — plan-step statuses, verification's verdicts,
//! review findings — never from what the UI remembers doing. A change to the
//! code after verification (a fix, a reimplementation) reopens the verdicts it
//! invalidates (`PlanStepRepo::reopen_verification`), so "verify again" shows
//! up here as unchecked work, the same as never having verified.
//!
//! The gate check is only ever the recommendation once nothing earlier is
//! owed: running it before then only reports what this already knows. In a
//! state worked by the generic phase agent (`crate::phase`), that means the
//! gate already passes; until then the phase agent works, or an independent
//! evaluator judges what it did.

use crate::conversation::review::review_recorded_done;
use crate::lifecycle::flow::{self, WorkAction};
use crate::phase::{EvidenceAudit, PhaseStanding, PhaseStep, evidence_audit, has_phase_agent};
use anyhow::Result;
use rusqlite::Connection;
use tod_store::outline::repos::PlanStepRepo;
use tod_store::outline::repos::plan_steps::{
    PHASE_ACTIVE,
    STATUS_FAILED, STATUS_IMPLEMENTED, STATUS_VERIFIED, needs_user,
};
use tod_store::review::ReviewRepo;
use tod_store::verification::VerdictRepo;
use uuid::Uuid;

/// Where a node's work stands, as far as choosing its next step goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Standing {
    pub lifecycle: String,
    pub plan_steps: usize,
    /// Plan steps implementation has not closed yet (not `implemented`,
    /// `verified`, or handed back to the user).
    pub steps_open: usize,
    /// Plan steps handed back to the user (`partial` / `blocked`).
    pub steps_need_user: usize,
    /// Plan steps verification has not ruled on: neither `verified` nor
    /// `failed` (including ones reopened since).
    pub steps_unchecked: usize,
    pub steps_failed: usize,
    /// Own obligations with no current verdict (never checked, or reopened).
    pub obligations_unchecked: usize,
    pub obligations_failed: usize,
    /// In `review`: the review recorded itself done.
    pub review_done: bool,
    /// In `review`: the latest review came back clean (`review_passed`).
    pub review_clean: bool,
    /// Review findings nobody has answered.
    pub open_findings: usize,
    /// In a state the generic phase agent works: what it does next.
    pub phase: Option<PhaseStep>,
    /// In such a state: changes whenever the phase's inputs or events do
    /// (`PhaseStanding::marker`), so a phase step that did something does
    /// not read as one that did nothing.
    pub phase_marker: String,
    /// In `verifying`: where the independent audit of verification's
    /// evidence stands (`crate::phase::evidence_audit`).
    pub evidence: EvidenceAudit,
}

/// The recommended next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextStep {
    /// Implementation has open plan steps.
    Implement,
    /// Verification owes a verdict: something was never checked, or the code
    /// changed since it was.
    Verify,
    /// Verification is complete and failed: back to `active` to fix it.
    FixFailed,
    /// The code review has not finished, or findings were fixed since the
    /// last one and it has to look again.
    Review,
    /// The review's findings need answers.
    Fix,
    /// Nothing earlier is owed: check the gate (or advance, once it passed).
    GateCheck,
    /// The state's phase agent has work to do (`crate::phase`).
    Phase,
    /// The phase agent recorded its phase ready, or verification finished
    /// with its evidence not yet audited: an independent session judges it.
    Evaluate,
}

impl Standing {
    /// Read `node_id`'s standing from the store. `lifecycle` is its current
    /// state.
    pub fn load(conn: &Connection, node_id: Uuid, lifecycle: &str) -> Result<Self> {
        // Implementation's steps, and any later phase's once the node has
        // reached it; the rest are not due yet.
        let steps: Vec<_> = PlanStepRepo::new(conn)
            .list_for_node(node_id)?
            .into_iter()
            .filter(|s| s.phase == PHASE_ACTIVE || s.due_by(lifecycle))
            .collect();
        let standings: Vec<_> = VerdictRepo::new(conn)
            .standings(node_id)?
            .into_iter()
            .filter(|s| s.phase == PHASE_ACTIVE || s.due_by(lifecycle))
            .collect();
        let reviewing = flow::find_phase(lifecycle).is_some_and(|phase| phase.cycle.is_some());
        let open_findings = if reviewing {
            ReviewRepo::new(conn)
                .list_for_node(node_id)?
                .iter()
                .filter(|f| f.is_open())
                .count()
        } else {
            0
        };
        let phase = if has_phase_agent(lifecycle) {
            Some(PhaseStanding::load(conn, node_id, lifecycle)?)
        } else {
            None
        };
        let evidence = if lifecycle == "verifying" {
            evidence_audit(conn, node_id)?
        } else {
            EvidenceAudit::NotNeeded
        };
        Ok(Self {
            evidence,
            phase: phase.as_ref().map(PhaseStanding::step),
            phase_marker: phase.map(|p| p.marker).unwrap_or_default(),
            lifecycle: lifecycle.to_string(),
            plan_steps: steps.len(),
            steps_open: steps
                .iter()
                .filter(|s| {
                    !matches!(s.status.as_str(), STATUS_IMPLEMENTED | STATUS_VERIFIED)
                        && !needs_user(&s.status)
                })
                .count(),
            steps_need_user: steps.iter().filter(|s| needs_user(&s.status)).count(),
            steps_unchecked: steps
                .iter()
                .filter(|s| s.status != STATUS_VERIFIED && s.status != STATUS_FAILED)
                .count(),
            steps_failed: steps.iter().filter(|s| s.status == STATUS_FAILED).count(),
            obligations_unchecked: standings.iter().filter(|s| s.needs_verdict()).count(),
            obligations_failed: standings.iter().filter(|s| s.is_failed()).count(),
            review_done: reviewing && review_recorded_done(conn, node_id)?,
            review_clean: reviewing && crate::conversation::review::review_passed(conn, node_id)?,
            open_findings,
        })
    }

    /// What verification still owes a verdict on.
    pub fn unverified(&self) -> usize {
        self.steps_unchecked + self.obligations_unchecked
    }

    /// Whether verification has to run (again) before the gate can pass.
    pub fn verification_due(&self) -> bool {
        self.lifecycle == "verifying"
            && (self.unverified() > 0
                // A failed obligation with no failed step to carry it back
                // is verification's to finish, not implementation's.
                || (self.obligations_failed > 0 && self.steps_failed == 0)
                // The evidence evaluator sent the evidence back.
                || self.evidence == EvidenceAudit::Rejected)
    }
}

/// The step to recommend for `standing`. `None` when there is nothing the app
/// can recommend: a node with no plan to implement, or steps waiting on the
/// user.
pub fn next_step(standing: &Standing) -> Option<NextStep> {
    if let Some(cycle) = flow::find_phase(&standing.lifecycle).and_then(|phase| phase.cycle) {
        return Some(match cycle.next(standing.review_done, standing.open_findings > 0, standing.review_clean) {
            Some(WorkAction::Review) => NextStep::Review,
            Some(WorkAction::Fix) => NextStep::Fix,
            None => NextStep::GateCheck,
        });
    }
    match standing.lifecycle.as_str() {
        "active" if standing.plan_steps == 0 => None,
        "active" if standing.steps_open > 0 => Some(NextStep::Implement),
        "active" if standing.steps_need_user > 0 => None,
        "verifying"
            if standing.plan_steps == 0
                && standing.obligations_unchecked == 0
                && standing.evidence.settled() =>
        {
            Some(NextStep::GateCheck)
        }
        "verifying" if standing.verification_due() => Some(NextStep::Verify),
        state if state == flow::FAILED_VERIFICATION.from && standing.steps_failed > 0 => Some(NextStep::FixFailed),
        // Verification is done and nothing failed: its evidence is audited
        // before the gate (independent evaluation on).
        "verifying" if standing.evidence == EvidenceAudit::Due => Some(NextStep::Evaluate),
        _ => match standing.phase {
            Some(PhaseStep::Work) => Some(NextStep::Phase),
            Some(PhaseStep::Evaluate) => Some(NextStep::Evaluate),
            Some(PhaseStep::Gate) | None => Some(NextStep::GateCheck),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::fleet::schema;
    use tod_store::outline::repos::{NodeRepo, ObligationRepo};

    fn standing(lifecycle: &str) -> Standing {
        Standing {
            lifecycle: lifecycle.to_string(),
            plan_steps: 2,
            ..Standing::default()
        }
    }

    #[test]
    fn active_implements_until_the_plan_is_done() {
        let mut s = standing("active");
        s.steps_open = 1;
        assert_eq!(next_step(&s), Some(NextStep::Implement));
        s.steps_open = 0;
        assert_eq!(next_step(&s), Some(NextStep::GateCheck));
        s.steps_need_user = 1;
        assert_eq!(next_step(&s), None);
        assert_eq!(
            next_step(&Standing {
                plan_steps: 0,
                ..standing("active")
            }),
            None
        );
    }

    #[test]
    fn verifying_recommends_the_gate_only_once_everything_is_verified() {
        let mut s = standing("verifying");
        s.steps_unchecked = 2;
        s.obligations_unchecked = 1;
        assert_eq!(next_step(&s), Some(NextStep::Verify));
        s.steps_unchecked = 0;
        // One obligation still owed a verdict: verify, not the gate.
        assert_eq!(next_step(&s), Some(NextStep::Verify));
        s.obligations_unchecked = 0;
        assert_eq!(next_step(&s), Some(NextStep::GateCheck));
    }

    /// What the fix reported by users came down to: after a gate check's
    /// finding was fixed, the verdicts earned against the old code are
    /// reopened, and verification — not the gate check — comes next.
    #[test]
    fn a_reopened_verification_recommends_verify_over_the_gate() {
        let mut s = standing("verifying");
        assert_eq!(next_step(&s), Some(NextStep::GateCheck));
        // A fix reopened both steps and the obligation.
        s.steps_unchecked = 2;
        s.obligations_unchecked = 1;
        assert!(s.verification_due());
        assert_eq!(next_step(&s), Some(NextStep::Verify));
    }

    /// With independent evaluation on, finished verification is audited
    /// before the gate; a rejection sends verification back to work.
    #[test]
    fn verifying_evidence_is_audited_before_the_gate() {
        let mut s = standing("verifying");
        s.evidence = EvidenceAudit::Due;
        assert_eq!(next_step(&s), Some(NextStep::Evaluate));
        // Not while verification still owes a verdict.
        s.obligations_unchecked = 1;
        assert_eq!(next_step(&s), Some(NextStep::Verify));
        s.obligations_unchecked = 0;
        s.evidence = EvidenceAudit::Rejected;
        assert!(s.verification_due());
        assert_eq!(next_step(&s), Some(NextStep::Verify));
        s.evidence = EvidenceAudit::Certified;
        assert_eq!(next_step(&s), Some(NextStep::GateCheck));
        // A node with no plan is audited too.
        let mut s = Standing {
            plan_steps: 0,
            evidence: EvidenceAudit::Due,
            ..standing("verifying")
        };
        assert_eq!(next_step(&s), Some(NextStep::Evaluate));
        s.evidence = EvidenceAudit::NotNeeded;
        assert_eq!(next_step(&s), Some(NextStep::GateCheck));
    }

    #[test]
    fn a_finished_verification_that_failed_goes_back_to_fix_it() {
        let mut s = standing("verifying");
        s.steps_failed = 1;
        s.obligations_failed = 1;
        assert_eq!(next_step(&s), Some(NextStep::FixFailed));
        // ...but not while anything is still unchecked.
        s.steps_unchecked = 1;
        assert_eq!(next_step(&s), Some(NextStep::Verify));
    }

    #[test]
    fn a_failed_obligation_with_no_failed_step_is_verifications_to_finish() {
        let mut s = standing("verifying");
        s.obligations_failed = 1;
        assert_eq!(next_step(&s), Some(NextStep::Verify));
    }

    #[test]
    fn a_node_without_a_plan_verifies_its_obligations_then_checks_the_gate() {
        let mut s = Standing {
            plan_steps: 0,
            ..standing("verifying")
        };
        assert_eq!(next_step(&s), Some(NextStep::GateCheck));
        s.obligations_unchecked = 1;
        assert_eq!(next_step(&s), Some(NextStep::Verify));
    }

    #[test]
    fn review_then_fix_then_the_gate() {
        let mut s = standing("review");
        assert_eq!(next_step(&s), Some(NextStep::Review));
        s.review_done = true;
        s.open_findings = 1;
        assert_eq!(next_step(&s), Some(NextStep::Fix));
        // The fixer answered them all: the review looks again, it does not
        // take the fixer's word.
        s.open_findings = 0;
        assert_eq!(next_step(&s), Some(NextStep::Review));
        // Only a review that found nothing standing moves the node on.
        s.review_clean = true;
        assert_eq!(next_step(&s), Some(NextStep::GateCheck));
    }

    #[test]
    fn a_phase_state_works_then_is_evaluated_then_checks_the_gate() {
        let mut s = standing("design");
        s.phase = Some(PhaseStep::Work);
        assert_eq!(next_step(&s), Some(NextStep::Phase));
        s.phase = Some(PhaseStep::Evaluate);
        assert_eq!(next_step(&s), Some(NextStep::Evaluate));
        s.phase = Some(PhaseStep::Gate);
        assert_eq!(next_step(&s), Some(NextStep::GateCheck));
    }

    /// The standing comes from the store: a fix reopening verification turns
    /// a node ready for its gate into one that needs verifying.
    #[test]
    fn loads_from_the_store_and_follows_a_reopened_verification() {
        let dir = tod_test_util::scratch_dir(format!("tod-lifecycle-next-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn)
            .create_with_id(node, "fixed", "Fixed")
            .unwrap();
        let obligation = Uuid::new_v4();
        ObligationRepo::new(&conn)
            .insert_at(
                obligation,
                node,
                "requirement",
                usize::MAX,
                None,
                "Works",
                "requirements",
            )
            .unwrap();
        let steps = PlanStepRepo::new(&conn);
        let step = Uuid::new_v4();
        steps.insert_at(step, node, 0, "Build it").unwrap();
        steps
            .update_status(step, STATUS_VERIFIED, None, None)
            .unwrap();
        VerdictRepo::new(&conn)
            .record(node, obligation, None, "verified", "Saw it work.", &tod_store::verification::VerdictHow::method("live"))
            .unwrap();

        let before = Standing::load(&conn, node, "verifying").unwrap();
        assert_eq!(before.unverified(), 0);
        // Verified, so the evidence goes to the independent evaluator.
        assert_eq!(next_step(&before), Some(NextStep::Evaluate));

        steps
            .reopen_verification(node, "A fix changed it.")
            .unwrap();
        let after = Standing::load(&conn, node, "verifying").unwrap();
        assert_eq!((after.steps_unchecked, after.obligations_unchecked), (1, 1));
        assert_eq!(next_step(&after), Some(NextStep::Verify));
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }
    /// Gap 161: the gate rejects a `static` verdict on an obligation that is
    /// not code-only, so Verify, not the gate, must be what runs next. It
    /// recommended the gate, which failed forever with nothing to work on.
    #[test]
    fn a_static_verdict_on_a_live_obligation_sends_verify_back_not_the_gate() {
        let dir = tod_test_util::scratch_dir(format!("tod-lifecycle-next-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(node, "stat", "Static").unwrap();
        let obligation = Uuid::new_v4();
        ObligationRepo::new(&conn)
            .insert_at(obligation, node, "requirement", usize::MAX, None, "Works", "requirements")
            .unwrap();
        let verdicts = VerdictRepo::new(&conn);
        verdicts
            .record(node, obligation, None, "verified", "Read the code.", &tod_store::verification::VerdictHow::method("static"))
            .unwrap();
        let standing = Standing::load(&conn, node, "verifying").unwrap();
        assert_eq!(standing.obligations_unchecked, 1, "the gate rejects it, so it is owed a verdict");
        assert_eq!(next_step(&standing), Some(NextStep::Verify));
        // The gate and the decision now agree: a live verdict settles both.
        verdicts
            .record(node, obligation, None, "verified", "Ran it.", &tod_store::verification::VerdictHow::method("live"))
            .unwrap();
        let standing = Standing::load(&conn, node, "verifying").unwrap();
        assert_eq!(standing.obligations_unchecked, 0);
        assert_ne!(next_step(&standing), Some(NextStep::Verify));
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Gap 204: an obligation the verifier cannot check in its environment is
    /// recorded `blocked`, not `failed`. One access request covers every
    /// obligation blocked on the same need; no plan step reopens, nothing goes
    /// back to implementation (`FixFailed`), and the failed count the loop
    /// guard reads stays zero.
    #[test]
    fn a_blocked_obligation_files_one_access_request_and_never_fails() {
        let dir = tod_test_util::scratch_dir(format!("tod-lifecycle-next-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = schema::open_writer_connection(&dir.join("tod.db")).unwrap();
        let node = Uuid::new_v4();
        NodeRepo::new(&conn).create_with_id(node, "blk", "Blocked").unwrap();
        let obligations: Vec<Uuid> = ["one", "two"]
            .iter()
            .map(|body| {
                let id = Uuid::new_v4();
                ObligationRepo::new(&conn)
                    .insert_at(id, node, "requirement", usize::MAX, None, body, "requirements")
                    .unwrap();
                id
            })
            .collect();
        let steps = PlanStepRepo::new(&conn);
        let step = Uuid::new_v4();
        steps.insert_at(step, node, 0, "Build it").unwrap();
        steps.update_status(step, STATUS_VERIFIED, None, None).unwrap();
        let verdicts = VerdictRepo::new(&conn);
        // A stale failure from an earlier round must not survive the block.
        verdicts
            .record(node, obligations[0], None, "failed", "No prod copy here.", &tod_store::verification::VerdictHow::default())
            .unwrap();

        let need = "A read-only prod-identity DB copy and a DigiKey API key";
        let (first, filed) = verdicts
            .block(node, obligations[0], None, need, "", "Tried psql: no host", "")
            .unwrap();
        assert!(filed);
        assert_eq!(first.reason, "access");
        // The same obligation again, and a second one on the same need
        // (different spacing and case), join the one request.
        let (again, filed) = verdicts.block(node, obligations[0], None, need, "", "Again", "").unwrap();
        assert!(!filed && again.id == first.id);
        let (joined, filed) = verdicts
            .block(node, obligations[1], None, &need.to_uppercase().replace(' ', "  "), "", "Same", "")
            .unwrap();
        assert!(!filed && joined.id == first.id);
        let open = tod_store::decisions::DecisionRepo::new(&conn).list_open_for_node(node).unwrap();
        assert_eq!(open.len(), 1, "exactly one access request");
        assert_eq!(open[0].evidence.len(), 2);

        let standing = Standing::load(&conn, node, "verifying").unwrap();
        assert_eq!(standing.obligations_failed, 0);
        assert_eq!(standing.obligations_unchecked, 0, "held by the request, not owed to Verify");
        assert_eq!(standing.steps_failed, 0);
        assert_eq!(standing.steps_unchecked, 0, "no plan step reopened");
        assert!(!standing.verification_due());
        assert_ne!(next_step(&standing), Some(NextStep::FixFailed));
        assert_ne!(next_step(&standing), Some(NextStep::Verify));
        let latest = verdicts.latest_for_node(node).unwrap();
        assert!(!latest[&obligations[0]].is_failed());

        // The user answers: the obligation is owed a verdict again.
        tod_store::decisions::DecisionRepo::new(&conn).answer(first.id, Some(1), None, "user").unwrap();
        let standing = Standing::load(&conn, node, "verifying").unwrap();
        assert_eq!(standing.obligations_unchecked, 2);
        assert_eq!(next_step(&standing), Some(NextStep::Verify));
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }
}
