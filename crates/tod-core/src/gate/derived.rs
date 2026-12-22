//! Gate criteria the app answers itself from stored data, with no agent turn.
//!
//! A gate-check agent isn't shown the data these depend on, so sending them to
//! it only invites a guess — it once passed "has an action config" by pointing
//! at the node's plan steps. The caller records these as `derived` evaluations
//! and leaves them out of the agent's criteria.

use anyhow::Result;
use rusqlite::Connection;
use tod_store::fleet::node_actions::{
    FilesDirectory, resolve_agent_for_node, resolve_files_for_node,
};
use tod_store::fleet::{FleetMutation, FleetStore};
use tod_store::interview::short_id;
use tod_store::outline::repos::PlanStepRepo;
#[cfg(test)]
use tod_store::outline::repos::NodeRepo;
use tod_store::outline::repos::plan_steps::{STATUS_FAILED, STATUS_IMPLEMENTED, STATUS_VERIFIED};
use tod_store::outline::repos::obligations::KIND_REQUIREMENT;
use tod_store::github::{NodePr, NodePrRepo};
use tod_store::outline::{
    ACTIVE_VERIFYING_PLAN_IMPLEMENTED_SLUG, GateCriterion, OUTCOME_FAIL, OUTCOME_PASS, PLANNING_READY_REQUIREMENTS_TRACEABLE_SLUG,
    READY_ACTIVE_ACTION_CONFIG_SLUG,
    REVIEW_APPROVED_FINDINGS_ANSWERED_SLUG, REVIEW_APPROVED_REVIEW_DONE_SLUG,
    VERIFYING_REVIEW_EVIDENCE_CERTIFIED_SLUG, VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG,
    VERIFYING_REVIEW_PLAN_VERIFIED_SLUG, VERIFYING_REVIEW_PREREQUISITES_RELEASED_SLUG,
};

pub use tod_store::outline::{
    APPROVED_MERGED_PR_MERGED_SLUG, PR_APPROVED_MERGEABLE_SLUG, PR_PR_DRAFT_PHASE_CERTIFIED_SLUG,
    PR_PR_DRAFT_PR_OPEN_SLUG, PR_PR_REVIEW_OWN_REVIEW_SLUG, PR_PR_REVIEW_READY_SLUG, PR_PR_REVIEW_REVIEWER_SLUG,
};
use tod_store::outline::{
    PR_APPROVED_CI_OBLIGATIONS_SLUG, PR_APPROVED_REVIEW_CURRENT_SLUG, PR_APPROVED_REVIEW_SCORE_SLUG, PR_APPROVED_THREADS_RESOLVED_SLUG,
    PR_APPROVED_UP_TO_DATE_SLUG,
};
use tod_store::outline::{
    DERIVED_CRITERION_SLUGS, DESIGN_PLANNING_PHASE_CERTIFIED_SLUG, LEARN_DONE_LEARN_RECORDED_SLUG,
    MERGED_RELEASED_PHASE_CERTIFIED_SLUG, MERGED_RELEASED_PLAN_VERIFIED_SLUG,
    PLANNING_READY_PHASE_CERTIFIED_SLUG, PROPOSED_DESIGN_HAS_REQUIREMENTS_SLUG,
    PROPOSED_DESIGN_PHASE_CERTIFIED_SLUG, RELEASED_LEARN_PHASE_CERTIFIED_SLUG,
    RELEASED_LEARN_PLAN_VERIFIED_SLUG,
};
use tod_store::phase::{CertificateStatus, PhaseRepo};
use tod_store::review::ReviewRepo;
use tod_store::verification::{ObligationStanding, VerdictRepo};
use uuid::Uuid;

/// The app's verdict on one derived criterion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedOutcome {
    /// `OUTCOME_PASS` or `OUTCOME_FAIL`.
    pub outcome: &'static str,
    pub detail: String,
}

/// Whether the app answers the criterion with this slug itself. Every active
/// criterion does: the seed retires the rest.
pub fn is_derived_slug(slug: &str) -> bool {
    DERIVED_CRITERION_SLUGS.contains(&slug)
}

/// Evaluate `criterion` for `node_id` directly, or `None` when it needs an
/// agent's judgement.
pub fn evaluate_derived_criterion(
    conn: &Connection,
    node_id: Uuid,
    criterion: &GateCriterion,
) -> Result<Option<DerivedOutcome>> {
    match criterion.slug.as_str() {
        PLANNING_READY_REQUIREMENTS_TRACEABLE_SLUG => {
            requirements_traceable_outcome(conn, node_id).map(Some)
        }
        READY_ACTIVE_ACTION_CONFIG_SLUG => implementation_setup_outcome(conn, node_id).map(Some),
        ACTIVE_VERIFYING_PLAN_IMPLEMENTED_SLUG => plan_implemented_outcome(conn, node_id).map(Some),
        VERIFYING_REVIEW_PREREQUISITES_RELEASED_SLUG => {
            let blocks = crate::node_block::blockers_of(conn, node_id)?;
            Ok(Some(match crate::node_block::pending_detail(&blocks) {
                Some(detail) => fail(detail),
                None => pass("All task prerequisites released."),
            }))
        }
        VERIFYING_REVIEW_PLAN_VERIFIED_SLUG => {
            plan_verified_outcome(conn, node_id, "verifying").map(Some)
        }
        MERGED_RELEASED_PLAN_VERIFIED_SLUG => {
            plan_verified_outcome(conn, node_id, "merged").map(Some)
        }
        RELEASED_LEARN_PLAN_VERIFIED_SLUG => {
            plan_verified_outcome(conn, node_id, "released").map(Some)
        }
        VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG => {
            obligations_verified_outcome(conn, node_id).map(Some)
        }
        VERIFYING_REVIEW_EVIDENCE_CERTIFIED_SLUG => {
            evidence_certified_outcome(conn, node_id).map(Some)
        }
        REVIEW_APPROVED_REVIEW_DONE_SLUG => review_done_outcome(conn, node_id).map(Some),
        REVIEW_APPROVED_FINDINGS_ANSWERED_SLUG => {
            findings_answered_outcome(conn, node_id).map(Some)
        }
        PR_PR_DRAFT_PR_OPEN_SLUG => pr_open_outcome(conn, node_id).map(Some),
        PR_PR_DRAFT_PHASE_CERTIFIED_SLUG => pr_certified_outcome(conn, node_id).map(Some),
        PR_PR_REVIEW_READY_SLUG => pr_ready_for_review_outcome(conn, node_id).map(Some),
        PR_PR_REVIEW_REVIEWER_SLUG => pr_reviewer_outcome(conn, node_id).map(Some),
        PR_PR_REVIEW_OWN_REVIEW_SLUG => own_review_outcome(conn, node_id).map(Some),
        PR_APPROVED_MERGEABLE_SLUG => pr_mergeable_outcome(conn, node_id).map(Some),
        APPROVED_MERGED_PR_MERGED_SLUG => pr_merged_outcome(conn, node_id).map(Some),
        PR_APPROVED_UP_TO_DATE_SLUG => pr_readiness_outcome(conn, node_id, Readiness::UpToDate).map(Some),
        PR_APPROVED_THREADS_RESOLVED_SLUG => {
            pr_readiness_outcome(conn, node_id, Readiness::ThreadsResolved).map(Some)
        }
        PR_APPROVED_REVIEW_CURRENT_SLUG => {
            pr_readiness_outcome(conn, node_id, Readiness::ReviewCurrent).map(Some)
        }
        PR_APPROVED_REVIEW_SCORE_SLUG => pr_readiness_outcome(conn, node_id, Readiness::ReviewScore).map(Some),
        PR_APPROVED_CI_OBLIGATIONS_SLUG => ci_obligations_outcome(conn, node_id).map(Some),
        PROPOSED_DESIGN_HAS_REQUIREMENTS_SLUG => has_requirements_outcome(conn, node_id).map(Some),
        PROPOSED_DESIGN_PHASE_CERTIFIED_SLUG => {
            phase_certified_outcome(conn, node_id, "proposed").map(Some)
        }
        DESIGN_PLANNING_PHASE_CERTIFIED_SLUG => {
            phase_certified_outcome(conn, node_id, "design").map(Some)
        }
        PLANNING_READY_PHASE_CERTIFIED_SLUG => {
            phase_certified_outcome(conn, node_id, "planning").map(Some)
        }
        MERGED_RELEASED_PHASE_CERTIFIED_SLUG => {
            phase_certified_outcome(conn, node_id, "merged").map(Some)
        }
        RELEASED_LEARN_PHASE_CERTIFIED_SLUG => {
            phase_certified_outcome(conn, node_id, "released").map(Some)
        }
        LEARN_DONE_LEARN_RECORDED_SLUG => learn_recorded_outcome(conn, node_id).map(Some),
        _ => Ok(None),
    }
}

/// Give the node's Files capability the branch `branch_template` makes when
/// it has none, so the `ready` → `active` check that requires one always finds it.
/// The slug is the node's own, even when Files is inherited from an ancestor.
/// When each node gets its own worktree or sandbox, the branch is the node's
/// own too; otherwise it goes on the Files it shares.
pub fn generate_missing_branch(fleet: &FleetStore, node_id: Uuid, branch_template: &str) -> Result<()> {
    fleet.reload_if_stale().ok();
    let Some(files) = fleet.resolve_files_for_node(&node_id.to_string())? else {
        return Ok(());
    };
    if files.branch().is_some() {
        return Ok(());
    }
    let branch = tod_store::fleet::provision::branch_from_template(fleet, &node_id.to_string(), branch_template)?;
    let id = if files.per_node() {
        files.node_id
    } else {
        files.source_node_id
    };
    fleet.enqueue(FleetMutation::UpdateTaskBranch {
        id,
        branch: Some(branch),
    })?;
    fleet.writer().flush()?;
    fleet.reload_if_stale().ok();
    Ok(())
}

fn fail(detail: impl Into<String>) -> DerivedOutcome {
    DerivedOutcome {
        outcome: OUTCOME_FAIL,
        detail: detail.into(),
    }
}

fn pass(detail: impl Into<String>) -> DerivedOutcome {
    DerivedOutcome {
        outcome: OUTCOME_PASS,
        detail: detail.into(),
    }
}

/// A node leaves `proposed` only with something concrete to do: at least one
/// requirement of its own (or one it chose to implement from a product
/// definition, `tod_store::implements`).
pub(crate) fn has_requirements_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let count = tod_store::implements::owed_obligations(conn, node_id)?
        .iter()
        .filter(|o| o.kind == KIND_REQUIREMENT)
        .count();
    Ok(match count {
        0 => fail("The node has no requirements of its own."),
        1 => pass("1 requirement."),
        n => pass(format!("{n} requirements.")),
    })
}

/// A current certificate for the `state` phase (`tod_store::phase`): recorded
/// in this stay, over inputs that have not changed since.
fn phase_certified_outcome(conn: &Connection, node_id: Uuid, state: &str) -> Result<DerivedOutcome> {
    Ok(match PhaseRepo::new(conn).certificate_status(node_id, state)? {
        CertificateStatus::Current(event) => pass(format!(
            "Certified ({}): {}",
            event.certifier,
            event.body.lines().next().unwrap_or_default()
        )),
        CertificateStatus::None => fail("not certified"),
        CertificateStatus::Stale { changed, .. } => {
            fail(stale_certificate_detail(&changed))
        }
    })
}

/// The `pr` phase's certificate, which a pull request merged in this stay makes
/// needless: there is no draft left for an agent to open or certify.
fn pr_certified_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let certified = phase_certified_outcome(conn, node_id, "pr")?;
    if certified.outcome == OUTCOME_PASS {
        return Ok(certified);
    }
    Ok(match crate::merged_prs::look(conn, node_id, "pr")? {
        crate::merged_prs::Merge::Merged(what) => pass(format!("{what} Nothing is left to certify.")),
        crate::merged_prs::Merge::Unsettled => certified,
        crate::merged_prs::Merge::Unreadable(why) => fail(format!("{}; {why}", certified.detail)),
    })
}

/// Why a certificate no longer counts. `changed` can be empty when the inputs
/// differ in a way the certificate's snapshot cannot describe; the line must
/// still say something, not end in "stale: ".
fn stale_certificate_detail(changed: &[String]) -> String {
    if changed.is_empty() {
        "certificate is stale: what it covers changed since it was recorded".to_string()
    } else {
        format!("certificate is stale: {}", changed.join("; "))
    }
}

/// The learn phase recorded its retrospective (`tod-cli learn record`) in
/// the node's current stay in `learn`.
fn learn_recorded_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let since = PhaseRepo::new(conn).stay_started_at(node_id)?.unwrap_or(0);
    let recorded: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM learn_drafts WHERE node_id = ?1 AND at >= ?2)",
        rusqlite::params![node_id.as_bytes().to_vec(), since],
        |row| row.get(0),
    )?;
    Ok(if recorded {
        pass("Retrospective recorded.")
    } else {
        fail("No retrospective recorded for this pass — `tod-cli learn record`.")
    })
}

/// Implementation needs an Agent and a ready Files directory, each on the node
/// or inherited from the nearest ancestor that has the capability.
pub(crate) fn implementation_setup_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let node_id = node_id.to_string();
    let Some(agent) = resolve_agent_for_node(conn, &node_id)? else {
        return Ok(fail(
            "No Agent capability on this node or an ancestor — enable it (E in the task list) \
             before starting implementation.",
        ));
    };
    let Some(files) = resolve_files_for_node(conn, &node_id)? else {
        return Ok(fail(
            "No Files capability on this node or an ancestor — enable it and set a workspace \
             directory before starting implementation.",
        ));
    };
    if files.branch().is_none() {
        return Ok(fail(format!(
            "Files on \"{}\" has no branch — set one before starting implementation.",
            files.source_title
        )));
    }
    let directory = match files.directory() {
        FilesDirectory::Ready(path) => path,
        // Made when implementation first needs it.
        FilesDirectory::NotMade => {
            return Ok(DerivedOutcome {
                outcome: OUTCOME_PASS,
                detail: format!(
                    "Agent from \"{}\"; Files from \"{}\" ({}), made when implementation starts",
                    agent.source_title,
                    files.source_title,
                    files.describe_recipe()
                ),
            });
        }
        FilesDirectory::Missing(reason) => {
            return Ok(fail(format!(
                "Files on \"{}\": {reason}",
                files.source_title
            )));
        }
    };
    Ok(DerivedOutcome {
        outcome: OUTCOME_PASS,
        detail: format!(
            "Agent from \"{}\"; Files from \"{}\" in {}",
            agent.source_title,
            files.source_title,
            directory
        ),
    })
}

/// Every requirement of the node that plan steps deliver is satisfied by at
/// least one of them. A requirement added after planning (say, in a
/// conversation) has no step yet, so this is what sends the node back through
/// planning for it. Which requirements those are is their `acts_in`: one that
/// acts in `design` is carried out by design obligations and one that acts in
/// `verifying` only needs checking (`NodeObligation::needs_plan_step`).
pub(crate) fn requirements_traceable_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let requirements: Vec<_> = tod_store::implements::owed_obligations(conn, node_id)?
        .into_iter()
        .filter(|o| o.kind == KIND_REQUIREMENT && o.needs_plan_step())
        .collect();
    let steps = PlanStepRepo::new(conn);
    let mut unplanned = Vec::new();
    for requirement in &requirements {
        if steps.list_steps_for_obligation(requirement.id)?.is_empty() {
            unplanned.push(format!("[{}] {}", short_id(requirement.id), requirement.body));
        }
    }
    if unplanned.is_empty() {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: match requirements.len() {
                0 => "This node has no requirements of its own to plan for.".into(),
                n => format!("All {n} requirements are satisfied by a plan step."),
            },
        });
    }
    Ok(fail(format!(
        "{} of {} requirements have no plan step satisfying them: {}. Add or extend plan steps to cover them.",
        unplanned.len(),
        requirements.len(),
        unplanned.join("; ")
    )))
}

/// No `active` plan step still open. Whether the work behind an
/// `implemented` step is real is verification's question, not this gate's: a
/// step verification fails goes back to open, and this gate is what sends it
/// through again. A later phase's steps wait for that phase.
pub(crate) fn plan_implemented_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let steps: Vec<_> = PlanStepRepo::new(conn)
        .list_for_node(node_id)?
        .into_iter()
        .filter(|s| s.due_by("active"))
        .collect();
    if steps.is_empty() {
        return Ok(fail("This node has no plan steps to implement."));
    }
    let open: Vec<String> = steps
        .iter()
        .filter(|s| s.status != STATUS_IMPLEMENTED && s.status != STATUS_VERIFIED)
        .map(|s| format!("[{}] {} ({})", short_id(s.id), s.body, s.status))
        .collect();
    if open.is_empty() {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: format!("All {} plan steps implemented.", steps.len()),
        });
    }
    Ok(fail(format!(
        "{} of {} plan steps not implemented yet: {}. Run Implement to finish them.",
        open.len(),
        steps.len(),
        open.join("; ")
    )))
}

/// Every plan step due by `state` `verified`. Verification records its
/// verdict on each step, so a `failed` one is a finding that has to be done
/// again, and any other status is a step nobody has checked yet. In
/// `verifying` a node must have steps; in `merged` and `released`, where
/// steps are the exception, one with none of that phase passes. There, the
/// obligations only that phase's steps deliver must be verified too, since
/// no `verifying` came after them.
fn plan_verified_outcome(conn: &Connection, node_id: Uuid, state: &str) -> Result<DerivedOutcome> {
    let steps: Vec<_> = PlanStepRepo::new(conn)
        .list_for_node(node_id)?
        .into_iter()
        .filter(|s| s.due_by(state))
        .collect();
    let owed_obligations: Vec<String> = if state == "verifying" {
        Vec::new()
    } else {
        VerdictRepo::new(conn)
            .standings(node_id)?
            .into_iter()
            .filter(|s| s.phase == state && !s.is_verified())
            .map(|s| format!("[{}] {}", short_id(s.obligation.id), s.obligation.body))
            .collect()
    };
    // Steps and obligations of a later phase are the exception: a node with
    // neither in this one has nothing to do here.
    if state != "verifying"
        && owed_obligations.is_empty()
        && !steps.iter().any(|s| s.phase == state)
    {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: format!("Nothing belongs to the {} phase.", tod_store::settings::lifecycle_display_name(&state)),
        });
    }
    if state == "verifying" && steps.is_empty() {
        return Ok(fail(
            "This node has no plan steps, so nothing traces to a verified step.",
        ));
    }
    let line =
        |step: &tod_store::outline::PlanStep| format!("[{}] {}", short_id(step.id), step.body);
    let failed: Vec<String> = steps
        .iter()
        .filter(|s| s.status == STATUS_FAILED)
        .map(line)
        .collect();
    let unchecked: Vec<String> = steps
        .iter()
        .filter(|s| s.status != STATUS_FAILED && s.status != STATUS_VERIFIED)
        .map(line)
        .collect();
    if failed.is_empty() && unchecked.is_empty() && owed_obligations.is_empty() {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: format!("All {} plan steps verified.", steps.len()),
        });
    }
    let mut parts = Vec::new();
    if !failed.is_empty() {
        let redo = if state == "verifying" {
            "Move the node back to active and implement again".to_string()
        } else {
            format!("Run the {} phase again", tod_store::settings::lifecycle_display_name(&state))
        };
        parts.push(format!(
            "{} failed verification: {}. {redo} — each failed step's note says what to fix.",
            failed.len(),
            failed.join("; ")
        ));
    }
    if !unchecked.is_empty() {
        parts.push(format!(
            "{} not verified yet: {}.",
            unchecked.len(),
            unchecked.join("; ")
        ));
    }
    if !owed_obligations.is_empty() {
        parts.push(format!(
            "{} obligation(s) the {state} phase delivers not verified yet: {}.",
            owed_obligations.len(),
            owed_obligations.join("; ")
        ));
    }
    Ok(fail(parts.join(" ")))
}

/// Every obligation of the node `verified`. This is the criterion that says
/// the work does what was asked: a plan whose every step checks out can still
/// miss a requirement, or add up to something that does not run. A node with
/// no obligations of its own passes — there is nothing it promised. One that
/// only a later phase's step delivers is checked in that phase instead
/// (see [`plan_verified_outcome`]).
///
/// A `verified` verdict counts only if its method could show the obligation
/// holds: `unit` and `static` show what the code's author believed, so they
/// verify only an obligation marked code-only; a live one needs `live` or
/// `local-data` (`tod_store::verification::method_proves_live`).
fn obligations_verified_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let standings: Vec<_> = VerdictRepo::new(conn)
        .standings(node_id)?
        .into_iter()
        .filter(|s| s.due_by("verifying"))
        .collect();
    let line = |s: &ObligationStanding| {
        format!("[{}] {}", short_id(s.obligation.id), s.obligation.body)
    };
    let failed: Vec<String> = standings.iter().filter(|s| s.is_failed()).map(line).collect();
    let unchecked: Vec<String> = standings
        .iter()
        .filter(|s| s.is_unchecked())
        .map(|s| match &s.blocked_on {
            Some(need) => format!("{} (waiting on your access request: {need})", line(s)),
            None => line(s),
        })
        .collect();
    let not_live: Vec<String> = standings
        .iter()
        .filter(|s| s.is_unproven_live())
        .filter_map(|s| {
            let verdict = s.verdict.as_ref()?;
            match verdict.method.as_deref() {
                Some(method) => Some(format!("{} (verified by `{method}`)", line(s))),
                None => Some(format!("{} (verified with no method)", line(s))),
            }
        })
        .collect();
    if failed.is_empty() && unchecked.is_empty() && not_live.is_empty() {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: match standings.len() {
                0 => "This node has no obligations of its own to verify.".into(),
                n => format!("All {n} obligations verified."),
            },
        });
    }
    let mut parts = Vec::new();
    if !failed.is_empty() {
        parts.push(format!(
            "{} failed verification: {}. Move the node back to active and implement \
             again — each verdict's evidence says what was seen.",
            failed.len(),
            failed.join("; ")
        ));
    }
    if !unchecked.is_empty() {
        parts.push(format!(
            "{} not verified yet: {}. Run Verify.",
            unchecked.len(),
            unchecked.join("; ")
        ));
    }
    if !not_live.is_empty() {
        parts.push(format!(
            "{} verified without exercising the running work: {}. A unit test or reading \
             the code is not evidence for a live obligation: verify it `live` or with \
             `local-data`, or have it marked code-only in design.",
            not_live.len(),
            not_live.join("; ")
        ));
    }
    Ok(fail(parts.join(" ")))
}

/// With independent evaluation on, an independent evaluator certified
/// verification's evidence (`tod_store::phase::VERIFYING`), and no obligation
/// or verdict changed since.
fn evidence_certified_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    use crate::phase::{EvidenceAudit, evidence_audit};
    use tod_store::phase::VERIFYING;
    if !crate::phase::independent_evaluation_at(conn) {
        return Ok(pass("Independent evaluation is off: verification's evidence is not audited."));
    }
    Ok(match evidence_audit(conn, node_id)? {
        EvidenceAudit::NotNeeded => pass("No obligation is owed a verdict here: nothing to audit."),
        EvidenceAudit::Certified => phase_certified_outcome(conn, node_id, VERIFYING)?,
        EvidenceAudit::Rejected => fail(
            "the evidence evaluator sent the evidence back; verification has its fixes to make",
        ),
        EvidenceAudit::Due => match PhaseRepo::new(conn).certificate_status(node_id, VERIFYING)? {
            CertificateStatus::Stale { changed, .. } => fail(stale_certificate_detail(&changed)),
            _ => fail("the evidence evaluator has not audited verification's evidence yet"),
        },
    })
}

/// The node's latest review recorded itself finished and came back clean.
/// Fixing what an earlier review found does not satisfy this: only a review
/// of the fixed change can.
fn review_done_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    if crate::conversation::review::review_passed(conn, node_id)? {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: "The latest review recorded itself finished and found nothing standing.".into(),
        });
    }
    if crate::conversation::review::review_recorded_done(conn, node_id)? {
        return Ok(fail(
            "The latest review recorded findings, so it has not cleared the change: run Review \
             again. The node moves on only when a review of the current change finds nothing.",
        ));
    }
    Ok(fail(
        "No finished code review — run Review from this panel and let it record the \
         review finished.",
    ))
}

/// No finding still `open`: each is fixed, out of scope, declined, or
/// rejected. A node with no findings passes — whether it was reviewed at all
/// is the other criterion's question.
fn findings_answered_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let findings = ReviewRepo::new(conn).list_for_node(node_id)?;
    let open: Vec<String> = findings
        .iter()
        .filter(|f| f.is_open())
        .map(|f| format!("[{}] {}", short_id(f.id), f.summary))
        .collect();
    if open.is_empty() {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: match findings.len() {
                0 => "No review findings.".into(),
                1 => "The one review finding is answered.".into(),
                n => format!("All {n} review findings answered."),
            },
        });
    }
    Ok(fail(format!(
        "{} of {} review findings still open: {}. Resolve them with Fix, or answer each \
         from its status in the findings pane — fixed, out of scope, declined, or rejected.",
        open.len(),
        findings.len(),
        open.join("; ")
    )))
}

// The connection identifies the credential root. Use the same provider as
// the PR watcher so a snapshot source can drive both readiness and the gate.
fn github_feed(conn: &Connection) -> Option<std::sync::Arc<dyn crate::pr_readiness::PrFeed>> {
    let data_root = std::path::Path::new(conn.path()?).parent()?;
    crate::pr_readiness::feed_for(data_root)
}

/// The node's linked pull requests (the Ticket capability's links), or why
/// the gate cannot check them: none linked, a link that names no pull
/// request, or no GitHub token.
fn linked_prs(
    conn: &Connection,
    node_id: Uuid,
) -> Result<std::result::Result<(Vec<NodePr>, std::sync::Arc<dyn crate::pr_readiness::PrFeed>), DerivedOutcome>> {
    let links = NodePrRepo::new(conn).read(node_id)?;
    if let Some(link) = links.unrecognized.first() {
        return Ok(Err(fail(format!(
            "The pull request link `{link}` does not say which pull request it is —              give its URL (https://github.com/<owner>/<repo>/pull/<number>) or              <owner>/<repo>#<number>."
        ))));
    }
    if links.prs.is_empty() {
        return Ok(Err(fail(
            "No pull request is linked to this node — link one in its Ticket settings,              or open one with `tod-cli pr open` from the `pr` state.",
        )));
    }
    let Some(github) = github_feed(conn) else {
        return Ok(Err(fail(
            "No GitHub token configured — see `tod-cli secrets` — cannot check PR status.",
        )));
    };
    Ok(Ok((links.prs, github)))
}

/// tod's own code review in `pr_draft` is clear on the linked pull requests'
/// current heads ([`crate::pr_draft_review::gate`]). Passes without reading
/// GitHub when the review steps are off.
fn own_review_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    if !crate::pr_draft_review::enabled(conn, node_id)? {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: "The lifecycle config does not include the review steps in `pr_draft`.".to_string(),
        });
    }
    let (prs, github) = match linked_prs(conn, node_id)? {
        Ok(found) => found,
        Err(outcome) => return Ok(outcome),
    };
    let mut heads = std::collections::BTreeMap::new();
    let mut merged = Vec::new();
    for pr in &prs {
        let snapshot = match github.snapshot(pr) {
            Ok(snapshot) => snapshot,
            Err(err) => return Ok(fail(format!("Could not read {}: {err}", pr.url))),
        };
        // A merged pull request owes no review (gap 212).
        if snapshot.status.merged {
            merged.push(pr.url.clone());
            continue;
        }
        if let Some(sha) = snapshot.status.head_sha {
            heads.insert(crate::pr_readiness::pr_label(pr), sha);
        }
    }
    if merged.len() == prs.len() {
        return Ok(DerivedOutcome {
            outcome: OUTCOME_PASS,
            detail: format!("{} already merged: tod's review has nothing left to cover.", merged.join(", ")),
        });
    }
    Ok(match crate::pr_draft_review::gate(conn, node_id, &heads)? {
        Ok(detail) => DerivedOutcome { outcome: OUTCOME_PASS, detail },
        Err(why) => fail(why),
    })
}

/// Fails when the node pushed a branch to a repository it has a pull request
/// in that has no pull request of its own ([`crate::pr_readiness::unlinked_branches`]),
/// naming each so the `pr` agent opens and links it.
fn unlinked_branches_failure(conn: &Connection, node_id: Uuid, prs: &[NodePr]) -> Result<Option<DerivedOutcome>> {
    let Some(prefix) = crate::pr_readiness::node_branch_prefix(conn, node_id)? else {
        return Ok(None);
    };
    let Some(feed) = github_feed(conn) else {
        return Ok(None);
    };
    let others = crate::pr_readiness::branches_of_other_nodes(conn, node_id)?;
    Ok(match crate::pr_readiness::unlinked_branches(feed.as_ref(), prs, &prefix, &others) {
        Ok(found) if found.is_empty() => None,
        Ok(found) => {
            let names: Vec<String> = found.iter().map(|(repo, branch)| format!("{repo}:{branch}")).collect();
            Some(fail(
                crate::pr_readiness::branches_without_pr_line(&names).trim_start_matches("- ").trim_end().to_string(),
            ))
        }
        Err(err) => Some(fail(format!("Could not look for pushed branches without a pull request: {err}"))),
    })
}

/// Every linked PR is open (a draft is what `pr` opens) or already merged:
/// the `pr → pr_draft` check that the agent's pull request exists.
fn pr_open_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let (prs, github) = match linked_prs(conn, node_id)? {
        Ok(found) => found,
        Err(outcome) => return Ok(outcome),
    };
    let mut passed = Vec::new();
    for pr in &prs {
        let status = match github.status(pr) {
            Ok(status) => status,
            Err(err) => return Ok(fail(format!("Could not read {}: {err}", pr.url))),
        };
        match pr_open(&pr.url, &status) {
            Ok(line) => passed.push(line),
            Err(why) => return Ok(fail(why)),
        }
    }
    if let Some(outcome) = unlinked_branches_failure(conn, node_id, &prs)? {
        return Ok(outcome);
    }
    Ok(DerivedOutcome {
        outcome: OUTCOME_PASS,
        detail: passed.join(" "),
    })
}

/// Why `status` is not an open (or merged) pull request, or what it is.
pub(crate) fn pr_open(url: &str, status: &tod_store::github::PrStatus) -> std::result::Result<String, String> {
    if status.merged {
        Ok(format!("{url} is already merged."))
    } else if !status.open {
        Err(format!("{url} is closed: reopen it, or open another with `tod-cli pr open`."))
    } else if status.draft {
        Ok(format!("{url} is open as a draft."))
    } else {
        Ok(format!("{url} is open."))
    }
}

/// Why `status` is not ready for a person to review, or what says it is.
pub(crate) fn ready_for_review(url: &str, status: &tod_store::github::PrStatus) -> std::result::Result<String, String> {
    if status.merged {
        Ok(format!("{url} is already merged."))
    } else if !status.open {
        Err(format!("{url} is closed."))
    } else if status.draft {
        Err(format!("{url} is still a draft: mark it ready for review."))
    } else {
        Ok(format!("{url} is open for review."))
    }
}

/// Whether a person is on the PR as reviewer: one GitHub still has a review
/// requested from, or one who has already reviewed (GitHub stops listing a
/// reviewer once they have). A bot's review does not count, and neither does
/// `own_login`'s: tod posts its own code review as that account, which is no
/// person looking at the pull request.
pub(crate) fn has_reviewer(
    url: &str,
    own_login: &str,
    status: &tod_store::github::PrStatus,
    reviews: &[tod_store::github::PrReview],
) -> std::result::Result<String, String> {
    if status.merged {
        return Ok(format!("{url} is already merged."));
    }
    let requested = requested_people(status, own_login);
    if !requested.is_empty() {
        return Ok(format!("{url}: review requested from {}.", requested.join(", ")));
    }
    match reviews
        .iter()
        .filter_map(|r| r.author.as_deref())
        .find(|author| is_person(author, own_login))
    {
        Some(author) => Ok(format!("{url} has been reviewed by {author}.")),
        None => Err(format!("{url} has no reviewer: request one.")),
    }
}

/// Whether `login` is a person: not a bot and not tod's own account
/// (GitHub logins ignore case).
fn is_person(login: &str, own_login: &str) -> bool {
    !login.ends_with("[bot]") && !login.eq_ignore_ascii_case(own_login)
}

/// The people GitHub still has a review requested from.
fn requested_people<'a>(status: &'a tod_store::github::PrStatus, own_login: &str) -> Vec<&'a str> {
    status
        .reviewers
        .iter()
        .map(String::as_str)
        .filter(|login| is_person(login, own_login))
        .collect()
}

/// Every linked PR is open and out of draft: the `pr` state opens it as a
/// draft, and a person marks it ready for review.
fn pr_ready_for_review_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let (prs, github) = match linked_prs(conn, node_id)? {
        Ok(found) => found,
        Err(outcome) => return Ok(outcome),
    };
    let mut passed = Vec::new();
    for pr in &prs {
        let status = match github.status(pr) {
            Ok(status) => status,
            Err(err) => return Ok(fail(format!("Could not read {}: {err}", pr.url))),
        };
        match ready_for_review(&pr.url, &status) {
            Ok(line) => passed.push(line),
            Err(why) => return Ok(fail(why)),
        }
    }
    if let Some(outcome) = unlinked_branches_failure(conn, node_id, &prs)? {
        return Ok(outcome);
    }
    Ok(DerivedOutcome {
        outcome: OUTCOME_PASS,
        detail: passed.join(" "),
    })
}

/// Every linked PR has a person on it as reviewer ([`has_reviewer`]).
fn pr_reviewer_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let (prs, github) = match linked_prs(conn, node_id)? {
        Ok(found) => found,
        Err(outcome) => return Ok(outcome),
    };
    let own_login = match github.viewer_login() {
        Ok(login) => login,
        Err(err) => {
            return Ok(fail(format!(
                "Could not learn which GitHub account tod posts as, so tod's own review cannot be told from a person's: {err}"
            )))
        }
    };
    let mut passed = Vec::new();
    for pr in &prs {
        let status = match github.status(pr) {
            Ok(status) => status,
            Err(err) => return Ok(fail(format!("Could not read {}: {err}", pr.url))),
        };
        // Reviews are only read when no person is requested.
        let reviews = if status.merged || !requested_people(&status, &own_login).is_empty() {
            Vec::new()
        } else {
            match github.reviews(pr) {
                Ok(reviews) => reviews,
                Err(err) => return Ok(fail(format!("Could not read the reviews of {}: {err}", pr.url))),
            }
        };
        match has_reviewer(&pr.url, &own_login, &status, &reviews) {
            Ok(line) => passed.push(line),
            Err(why) => return Ok(fail(why)),
        }
    }
    Ok(DerivedOutcome {
        outcome: OUTCOME_PASS,
        detail: passed.join(" "),
    })
}

/// Every linked PR is mergeable: GitHub's own `mergeable_state` is
/// `"clean"` — meaning this repo's actual branch protection rules (required
/// reviews, required checks) are satisfied and there's no conflict — or it
/// is already merged. No PR linked yet is a fail — the `pr` state's agent
/// hasn't finished its job.
fn pr_mergeable_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let (prs, github) = match linked_prs(conn, node_id)? {
        Ok(found) => found,
        Err(outcome) => return Ok(outcome),
    };
    let mut passed = Vec::new();
    for pr in &prs {
        let status = match github.status(pr) {
            Ok(status) => status,
            Err(err) => return Ok(fail(format!("Could not read {}: {err}", pr.url))),
        };
        if status.merged {
            passed.push(format!("{} is already merged.", pr.url));
        } else if status.mergeable_state.as_deref() == Some("clean") {
            passed.push(format!("{} is mergeable.", pr.url));
        } else if status.mergeable_state.as_deref() == Some("unstable")
            && waived_checks_only(conn, node_id, pr, &status)?
        {
            // GitHub says `unstable` for a failing check that is not
            // required: the user said to carry on without each one that
            // fails (`crate::check_unrelated`), so nothing else holds it.
            passed.push(format!(
                "{} is mergeable apart from {}, which you said to carry on without.",
                pr.url,
                status.failing_checks.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ")
            ));
        } else {
            return Ok(fail(format!(
                "{} is not mergeable yet (state: {}).",
                pr.url,
                status.mergeable_state.as_deref().unwrap_or("unknown")
            )));
        }
    }
    Ok(DerivedOutcome {
        outcome: OUTCOME_PASS,
        detail: passed.join(" "),
    })
}

/// Whether every check failing on `pr` is one the user told `node` to carry
/// on without ([`crate::check_unrelated`]), and none is still running.
fn waived_checks_only(
    conn: &Connection,
    node_id: Uuid,
    pr: &tod_store::github::NodePr,
    status: &tod_store::github::PrStatus,
) -> Result<bool> {
    if status.checks.as_deref() != Some("failure") || status.checks_running {
        return Ok(false);
    }
    let standings = crate::check_unrelated::standings(conn, node_id)?;
    let settings = tod_store::PrReadinessSettings { unrelated_checks: standings, ..Default::default() };
    Ok(crate::check_unrelated::all_waived(
        &settings,
        &crate::pr_readiness::pr_label(pr),
        status.head_sha.as_deref().unwrap_or_default(),
        &status.failing_checks,
        &status.failing_signatures,
    ))
}

/// Which of the readiness criteria to answer (`doc/lifecycle/pr-readiness.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Readiness {
    UpToDate,
    ThreadsResolved,
    ReviewCurrent,
    ReviewScore,
}

/// The project's PR readiness settings, from the data root beside `conn`'s
/// database. A database with no data root beside it, or settings that cannot
/// be read, are an error (the criterion then fails naming it), never "no bots".
fn readiness_settings(conn: &Connection) -> std::result::Result<tod_store::PrReadinessSettings, String> {
    let db_path = conn.path().ok_or("the database has no path, so the project's settings cannot be found")?;
    let data_root = std::path::Path::new(db_path)
        .parent()
        .ok_or("the database has no folder, so the project's settings cannot be found")?;
    tod_store::TodSettings::load(&tod_store::TodPaths::at(data_root))
        .map(|settings| settings.pr_readiness)
        .map_err(|err| format!("the project's settings cannot be used for the pull request: {err:#}"))
}

/// One readiness criterion over every linked PR.
fn pr_readiness_outcome(conn: &Connection, node_id: Uuid, which: Readiness) -> Result<DerivedOutcome> {
    Ok(match assessed_prs(conn, node_id, true)? {
        Ok(assessed) => readiness_outcome(which, &assessed),
        Err(outcome) => outcome,
    })
}

/// Every linked PR read and assessed (`(url, assessment)`), or the failed
/// outcome that says why not. With `own_review_head`, a head that tod's own
/// review cannot be tied to fails it ([`crate::pr_readiness::own_review_head_missing`]).
fn assessed_prs(
    conn: &Connection,
    node_id: Uuid,
    own_review_head: bool,
) -> Result<std::result::Result<Vec<(String, crate::pr_readiness::Assessment)>, DerivedOutcome>> {
    let (prs, github) = match linked_prs(conn, node_id)? {
        Ok(found) => found,
        Err(outcome) => return Ok(Err(outcome)),
    };
    // A bot the user said to go on without is not required.
    let configured = match readiness_settings(conn) {
        Ok(settings) => settings,
        Err(err) => return Ok(Err(fail(err))),
    };
    let settings = crate::bot_silence::settings_for_node(conn, node_id, configured)?;
    let now = chrono::Utc::now();
    let mut assessed = Vec::new();
    for pr in &prs {
        let snapshot = match github.snapshot(pr) {
            Ok(snapshot) => snapshot,
            Err(err) => return Ok(Err(fail(format!("Could not read {}: {err}", pr.url)))),
        };
        if own_review_head && let Some(why) = crate::pr_readiness::own_review_head_missing(&snapshot, &settings) {
            return Ok(Err(fail(format!("{}: {why}", pr.url))));
        }
        let assessment = match crate::pr_readiness::assess(github.as_ref(), pr, &snapshot, &settings, now) {
            Ok(assessment) => assessment,
            Err(err) => return Ok(Err(fail(format!("Could not compare the bot's review with the head: {err}")))),
        };
        assessed.push((pr.url.clone(), assessment));
    }
    Ok(Ok(assessed))
}

/// The node's own obligations that act in `pr` are shown by the pull
/// requests' checks on their current heads: every check completed and none
/// fails (a waived one does not count). Passes, reading nothing, when the
/// node has none (`crate::ci_obligations`).
fn ci_obligations_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let obligations = crate::ci_obligations::pr_obligations(conn, node_id)?;
    if obligations.is_empty() {
        return Ok(pass("No obligation of this node acts in pr."));
    }
    let assessed = match assessed_prs(conn, node_id, false)? {
        Ok(assessed) => assessed,
        Err(outcome) => {
            return Ok(fail(format!(
                "{} Obligations that act in pr wait on it: {}.",
                outcome.detail,
                crate::ci_obligations::list(&obligations)
            )));
        }
    };
    Ok(match crate::ci_obligations::judge(&obligations, &assessed) {
        Ok(detail) => pass(detail),
        Err(detail) => fail(detail),
    })
}

/// What the up-to-date criterion says of a pull request that is only behind
/// its base (no conflict): `Autopilot::up_to_date_net` tells it from a conflict
/// by this, since tod merges the base in itself for the one and not the other.
pub const BEHIND_DETAIL: &str = "is behind its base branch.";

/// [`pr_readiness_outcome`] over assessments already made.
fn readiness_outcome(which: Readiness, assessed: &[(String, crate::pr_readiness::Assessment)]) -> DerivedOutcome {
    use crate::pr_readiness::BotStanding;
    let mut passed = Vec::new();
    for (url, a) in assessed {
        if a.merged {
            passed.push(format!("{url} is already merged."));
            continue;
        }
        match which {
            Readiness::UpToDate => {
                if a.conflicted() {
                    return fail(format!("{url} conflicts with its base branch."));
                }
                if a.behind() {
                    return fail(format!("{url} {BEHIND_DETAIL}"));
                }
                passed.push(format!("{url} is up to date with its base."));
            }
            Readiness::ThreadsResolved => {
                if !a.open_threads.is_empty() {
                    let n = a.open_threads.len();
                    return fail(format!("{url} has {n} unresolved review thread{}.", if n == 1 { "" } else { "s" }));
                }
                passed.push(format!("{url} has no unresolved review threads."));
            }
            Readiness::ReviewCurrent => {
                for r in &a.bots {
                    if !matches!(r.standing, BotStanding::Current { .. }) {
                        return fail(format!("{} has not reviewed the current head of {url}.", r.settings.name));
                    }
                }
                passed.push(format!("{url}: every review bot has reviewed the current head."));
            }
            Readiness::ReviewScore => {
                for r in &a.bots {
                    match r.standing {
                        BotStanding::Current { score } if score >= r.settings.min_score => {}
                        BotStanding::Current { score } => {
                            return fail(format!(
                                "{} scored {url} {score}/5, under the {}/5 needed.",
                                r.settings.name, r.settings.min_score
                            ));
                        }
                        _ => {
                            return fail(format!("{} has not reviewed the current head of {url}.", r.settings.name));
                        }
                    }
                }
                passed.push(format!("{url}: review scores meet the threshold."));
            }
        }
    }
    pass(passed.join(" "))
}

/// Every linked PR has actually been merged.
fn pr_merged_outcome(conn: &Connection, node_id: Uuid) -> Result<DerivedOutcome> {
    let (prs, github) = match linked_prs(conn, node_id)? {
        Ok(found) => found,
        Err(outcome) => return Ok(outcome),
    };
    let mut passed = Vec::new();
    for pr in &prs {
        let status = match github.status(pr) {
            Ok(status) => status,
            Err(err) => return Ok(fail(format!("Could not read {}: {err}", pr.url))),
        };
        if !status.merged {
            return Ok(fail(format!("{} is not merged yet.", pr.url)));
        }
        passed.push(format!("{} is merged.", pr.url));
    }
    Ok(DerivedOutcome {
        outcome: OUTCOME_PASS,
        detail: passed.join(" "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tod_store::outline::repos::ObligationRepo;

    #[test]
    fn a_stale_certificate_with_nothing_describable_still_says_why() {
        assert_eq!(
            stale_certificate_detail(&[]),
            "certificate is stale: what it covers changed since it was recorded"
        );
        assert_eq!(
            stale_certificate_detail(&["a".into(), "b".into()]),
            "certificate is stale: a; b"
        );
    }

    use tod_store::fleet::{FleetMutation, FleetStore};
    use tod_store::outline::{Capability, CreatePosition, OutlineMutation};

    /// The directory comes first so a caller's `(_dir, store, node)` drops the
    /// store before the directory is removed.
    fn store_with_node() -> (tempfile::TempDir, FleetStore, Uuid) {
        let dir = tempfile::Builder::new()
            .prefix("tod-gate-derived-")
            .tempdir()
            .unwrap();
        let store = FleetStore::open(dir.path()).unwrap();
        store
            .enqueue_outline(OutlineMutation::CreateList {
                slug: "t".into(),
                title: "T".into(),
            })
            .unwrap();
        store.writer().flush().unwrap();
        let list_id = store.list_outline_lists().unwrap()[0].id;
        let node = Uuid::new_v4();
        store
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Ready node".into(),
            })
            .unwrap();
        store.writer().flush().unwrap();
        (dir, store, node)
    }

    fn enable(store: &FleetStore, node: Uuid, caps: Vec<Capability>) {
        store
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: caps,
            })
            .unwrap();
        store.writer().flush().unwrap();
        store.reload_if_stale().ok();
    }

    fn set_repo(store: &FleetStore, node: Uuid, repo: &str) {
        tod_store::fleet::places::pick_matching(
            store,
            &node.to_string(),
            &tod_store::fleet::FilesPlace { repo: Some(repo.into()), ..Default::default() },
        )
        .unwrap();
    }

    fn criterion(slug: &str) -> GateCriterion {
        GateCriterion {
            id: Uuid::new_v4(),
            from_state: "ready".into(),
            to_state: "active".into(),
            slug: slug.into(),
            label: "label".into(),
            sort_order: 1,
            active: true,
        }
    }

    fn evaluate(store: &FleetStore, node: Uuid, slug: &str) -> Option<DerivedOutcome> {
        store
            .read(|conn| evaluate_derived_criterion(conn, node, &criterion(slug)))
            .unwrap()
    }

    /// The PR gates read the Ticket capability's links, which the user sets
    /// in the task editor: a link set there is the node's pull request.
    #[test]
    fn pr_gates_read_the_linked_pull_requests() {
        let (_dir, store, node) = store_with_node();
        let merged = |store: &FleetStore| store.read(|conn| pr_merged_outcome(conn, node)).unwrap();
        let outcome = merged(&store);
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("No pull request is linked"), "{}", outcome.detail);

        enable(&store, node, vec![Capability::Ticket]);
        let link = |links: &[&str]| {
            store
                .enqueue(FleetMutation::UpdateTaskLinkedPrs {
                    id: node.to_string(),
                    linked_prs: links.iter().map(|l| l.to_string()).collect(),
                })
                .unwrap();
            store.writer().flush().unwrap();
            store.reload_if_stale().ok();
        };
        link(&["#42"]);
        let outcome = merged(&store);
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("`#42`"), "{}", outcome.detail);

        // A link the gate can follow gets as far as asking GitHub.
        link(&["https://github.com/acme/app/pull/42"]);
        let outcome = merged(&store);
        assert!(!outcome.detail.contains("No pull request"), "{}", outcome.detail);
        assert!(!outcome.detail.contains("`#42`"), "{}", outcome.detail);
    }

    #[test]
    fn fails_without_agent() {
        let (_dir, store, node) = store_with_node();
        let outcome = evaluate(&store, node, READY_ACTIVE_ACTION_CONFIG_SLUG).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
    }

    #[test]
    fn agent_without_files_fails() {
        let (_dir, store, node) = store_with_node();
        enable(&store, node, vec![Capability::Agent]);
        let outcome = evaluate(&store, node, READY_ACTIVE_ACTION_CONFIG_SLUG).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("Files"), "{}", outcome.detail);
    }

    #[test]
    fn files_without_a_directory_fails() {
        let (_dir, store, node) = store_with_node();
        enable(&store, node, vec![Capability::Agent, Capability::Files]);
        let outcome = evaluate(&store, node, READY_ACTIVE_ACTION_CONFIG_SLUG).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
    }

    #[test]
    fn passes_with_agent_and_a_ready_directory() {
        let (_dir, store, node) = store_with_node();
        enable(&store, node, vec![Capability::Agent, Capability::Files]);
        let dir = std::env::temp_dir();
        set_repo(&store, node, &dir.to_string_lossy());
        let outcome = evaluate(&store, node, READY_ACTIVE_ACTION_CONFIG_SLUG).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "no branch");
        assert!(outcome.detail.contains("branch"), "{}", outcome.detail);
        generate_missing_branch(&store, node, tod_store::branch_name::DEFAULT_BRANCH_TEMPLATE).unwrap();
        let slug = store
            .read(|conn| Ok(NodeRepo::new(conn).get(node)?))
            .unwrap()
            .unwrap()
            .slug;
        let files = store.resolve_files_for_node(&node.to_string()).unwrap().unwrap();
        assert_eq!(files.branch(), Some(format!("task/{slug}").as_str()));
        let outcome = evaluate(&store, node, READY_ACTIVE_ACTION_CONFIG_SLUG).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
        assert!(outcome.detail.contains("Ready node"), "{}", outcome.detail);
    }

    /// Two plan steps on `node`, with the given statuses (a note on `failed`).
    fn plan(store: &FleetStore, node: Uuid, statuses: [&str; 2]) -> Vec<Uuid> {
        enable(store, node, vec![Capability::Spec]);
        let ids: Vec<Uuid> = statuses.iter().map(|_| Uuid::new_v4()).collect();
        for (n, (id, status)) in ids.iter().zip(statuses).enumerate() {
            store
                .enqueue_outline(OutlineMutation::CreatePlanStep {
                    step_id: Some(*id),
                    node_id: node,
                    after_id: None,
                    before: false,
                    body: format!("Step {n}"),
                })
                .unwrap();
            store
                .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                    step_id: *id,
                    status: status.into(),
                    note: (status == STATUS_FAILED).then(|| "Empty input panics".into()),
                    reason: None,
                })
                .unwrap();
        }
        store.writer().flush().unwrap();
        ids
    }

    #[test]
    fn a_plan_leaves_active_once_no_step_is_open() {
        let slug = ACTIVE_VERIFYING_PLAN_IMPLEMENTED_SLUG;
        let (_dir, store, node) = store_with_node();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "no plan steps");

        plan(&store, node, [STATUS_IMPLEMENTED, STATUS_VERIFIED]);
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);

        let (_dir, store, node) = store_with_node();
        plan(&store, node, [STATUS_IMPLEMENTED, STATUS_FAILED]);
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(
            outcome.detail.contains("1 of 2 plan steps not implemented"),
            "{}",
            outcome.detail
        );
    }

    /// Verified steps are not enough: each obligation has to have been
    /// exercised and found to hold, and reimplementing reopens it.
    /// Where an obligation acts, not where it was introduced, decides what the
    /// gates ask of it.
    #[test]
    fn gates_follow_where_an_obligation_acts() {
        let (_dir, store, node) = store_with_node();
        enable(&store, node, vec![Capability::Spec]);
        let add = |body: &str, acts_in: &str| {
            let id = Uuid::new_v4();
            store
                .enqueue_outline(OutlineMutation::CreateObligation {
                    obligation_id: Some(id),
                    node_id: node,
                    kind: "requirement".into(),
                    after_id: None,
                    before: false,
                    section: None,
                    body: body.into(),
                    phase: "requirements".into(),
                })
                .unwrap();
            store
                .enqueue_outline(OutlineMutation::UpdateObligationActsIn {
                    obligation_id: id,
                    acts_in: acts_in.into(),
                    reason: None,
                })
                .unwrap();
            store.writer().flush().unwrap();
            id
        };
        let trace = PLANNING_READY_REQUIREMENTS_TRACEABLE_SLUG;
        let verified = VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG;

        // Only checked, or carried out by the design work: no step delivers
        // them, and design ones are not ruled on directly.
        add("Watch the sync under load", "verifying");
        add("Sync is reliable", "design");
        let outcome = evaluate(&store, node, trace).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
        let outcome = evaluate(&store, node, verified).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "the verifying one is owed");
        assert!(outcome.detail.contains("1 not verified yet"), "{}", outcome.detail);

        // One that acts in `pr` needs no step and is not verification's: the
        // pull request's checks show it (`crate::ci_obligations`).
        add("The aarch64 job passes on the head", "pr");
        let outcome = evaluate(&store, node, trace).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
        let outcome = evaluate(&store, node, verified).unwrap();
        assert!(outcome.detail.contains("1 not verified yet"), "only the verifying one: {}", outcome.detail);
        assert!(!outcome.detail.contains("aarch64"), "{}", outcome.detail);

        // One that acts in `released` waits for the release, and needs a step.
        let released = add("Backfill ran in prod", "released");
        let outcome = evaluate(&store, node, trace).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "{}", outcome.detail);
        assert!(outcome.detail.contains("Backfill ran in prod"), "{}", outcome.detail);
        let outcome = evaluate(&store, node, verified).unwrap();
        assert!(outcome.detail.contains("1 not verified yet"), "{}", outcome.detail);
        let outcome = evaluate(&store, node, RELEASED_LEARN_PLAN_VERIFIED_SLUG).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "owed in the released phase");
        assert!(outcome.detail.contains("Backfill ran in prod"), "{}", outcome.detail);

        // Acting in `active` is the default and is traced like before.
        let built = add("Tickets sync", "active");
        let outcome = evaluate(&store, node, trace).unwrap();
        assert!(outcome.detail.contains("Tickets sync"), "{}", outcome.detail);
        let _ = (released, built);
    }

    #[test]
    fn verification_passes_only_when_every_obligation_is_verified() {
        let slug = VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG;
        let (_dir, store, node) = store_with_node();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "nothing promised");

        let steps = plan(&store, node, [STATUS_VERIFIED, STATUS_VERIFIED]);
        let obligation = Uuid::new_v4();
        store
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(obligation),
                node_id: node,
                kind: "requirement".into(),
                after_id: None,
                before: false,
                section: None,
                body: "Tickets sync from Linear".into(),
                phase: "requirements".into(),
            })
            .unwrap();
        store.writer().flush().unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("1 not verified yet"), "{}", outcome.detail);

        let rule = |status: &str| {
            store
                .writer()
                .execute_interview(
                    "test",
                    tod_store::interview::InterviewCommand::RecordObligationVerdict {
                        node_id: node,
                        obligation_id: obligation,
                        conversation_id: None,
                        status: status.into(),
                        evidence: "Drove the app and looked.".into(),
                        method: Some("live".into()),
                        ran: None,
                    },
                )
                .unwrap();
        };
        rule("failed");
        let outcome = evaluate(&store, node, slug).unwrap();
        assert!(outcome.detail.contains("1 failed verification"), "{}", outcome.detail);
        rule("verified");
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);

        store
            .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: steps[0],
                status: STATUS_IMPLEMENTED.into(),
                note: None,
                reason: None,
            })
            .unwrap();
        store.writer().flush().unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "reimplemented since");
    }

    /// A node in `verifying` with one obligation, and a writer connection.
    fn verifying_node_with_obligation() -> (tempfile::TempDir, FleetStore, Uuid, Uuid, Connection) {
        let (dir, store, node) = store_with_node();
        let conn = writer_conn(&store);
        NodeRepo::new(&conn).set_lifecycle(node, "verifying").unwrap();
        let obligation = Uuid::new_v4();
        ObligationRepo::new(&conn)
            .insert_at(obligation, node, "requirement", 0, None, "Tickets sync", "requirements")
            .unwrap();
        (dir, store, node, obligation, conn)
    }

    fn record_verdict(conn: &Connection, node: Uuid, obligation: Uuid, method: &str) {
        tod_store::verification::VerdictRepo::new(conn)
            .record(
                node,
                obligation,
                None,
                "verified",
                "Ran the sync: 3 tickets listed.",
                &tod_store::verification::VerdictHow::method(method),
            )
            .unwrap();
    }

    /// A unit test or reading the code does not verify a live obligation;
    /// it does verify one marked code-only.
    #[test]
    fn a_live_obligation_is_not_verified_by_a_unit_test() {
        let slug = VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG;
        let (_dir, store, node, obligation, conn) = verifying_node_with_obligation();
        for method in ["unit", "static"] {
            record_verdict(&conn, node, obligation, method);
            let outcome = evaluate(&store, node, slug).unwrap();
            assert_eq!(outcome.outcome, OUTCOME_FAIL, "{method}");
            assert!(
                outcome.detail.contains("Tickets sync")
                    && outcome.detail.contains(&format!("verified by `{method}`"))
                    && outcome.detail.contains("code-only"),
                "{}",
                outcome.detail
            );
        }
        ObligationRepo::new(&conn)
            .update_code_only(obligation, Some("a pure function"))
            .unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
        ObligationRepo::new(&conn).update_code_only(obligation, None).unwrap();
        record_verdict(&conn, node, obligation, "local-data");
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
    }

    /// With independent evaluation on (the default), the gate needs the
    /// evidence evaluator's current certificate: a rejection fails it, and
    /// a verdict recorded after the certificate makes it stale.
    #[test]
    fn verification_evidence_needs_a_current_independent_certificate() {
        use tod_store::phase::{
            CERTIFIER_INDEPENDENT, PHASE_CERTIFY, PHASE_REJECT, PhaseRepo, VERIFYING,
        };
        let slug = VERIFYING_REVIEW_EVIDENCE_CERTIFIED_SLUG;
        let (_dir, store, node, obligation, conn) = verifying_node_with_obligation();
        record_verdict(&conn, node, obligation, "live");
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("not audited"), "{}", outcome.detail);

        // Events are ordered by millisecond timestamps: keep them apart.
        std::thread::sleep(std::time::Duration::from_millis(3));
        let phases = PhaseRepo::new(&conn);
        phases
            .record(node, VERIFYING, PHASE_REJECT, None, CERTIFIER_INDEPENDENT, r#"["no replay"]"#)
            .unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("sent the evidence back"), "{}", outcome.detail);
        assert_eq!(
            store.read(|c| crate::phase::evidence_fixes(c, node)).unwrap(),
            ["no replay"]
        );

        // Events are ordered by millisecond timestamps: keep them apart.
        std::thread::sleep(std::time::Duration::from_millis(3));
        // Verification answers it; the evaluator certifies.
        record_verdict(&conn, node, obligation, "live");
        assert_eq!(
            store.read(|c| crate::phase::evidence_audit(c, node)).unwrap(),
            crate::phase::EvidenceAudit::Due
        );
        // Events are ordered by millisecond timestamps: keep them apart.
        std::thread::sleep(std::time::Duration::from_millis(3));
        phases
            .record(node, VERIFYING, PHASE_CERTIFY, None, CERTIFIER_INDEPENDENT, "Live run shown.")
            .unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);

        // Events are ordered by millisecond timestamps: keep them apart.
        std::thread::sleep(std::time::Duration::from_millis(3));
        // A changed verdict makes the certificate stale.
        record_verdict(&conn, node, obligation, "local-data");
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("stale"), "{}", outcome.detail);
    }

    /// Verification never certifies its own evidence, and `verifying` is
    /// never recorded ready.
    #[test]
    fn verification_does_not_certify_its_own_evidence() {
        use tod_store::phase::{CERTIFIER_SELF, PHASE_CERTIFY, PHASE_READY, PhaseRepo, VERIFYING, CERTIFIER_INDEPENDENT};
        let (_dir, _store, node, obligation, conn) = verifying_node_with_obligation();
        record_verdict(&conn, node, obligation, "live");
        let phases = PhaseRepo::new(&conn);
        assert!(phases.record(node, VERIFYING, PHASE_CERTIFY, None, CERTIFIER_SELF, "Done.").is_err());
        assert!(phases.record(node, VERIFYING, PHASE_READY, None, CERTIFIER_INDEPENDENT, "").is_err());
    }

    #[test]
    fn a_plan_passes_verification_only_when_every_step_is_verified() {
        let slug = VERIFYING_REVIEW_PLAN_VERIFIED_SLUG;
        let (_dir, store, node) = store_with_node();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "no plan steps");

        plan(&store, node, [STATUS_VERIFIED, STATUS_VERIFIED]);
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);

        let (_dir, store, node) = store_with_node();
        let ids = plan(&store, node, [STATUS_FAILED, "implemented"]);
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(
            outcome.detail.contains("1 failed verification"),
            "{}",
            outcome.detail
        );
        assert!(
            outcome.detail.contains(&short_id(ids[0])),
            "{}",
            outcome.detail
        );
        assert!(
            outcome.detail.contains("back to active"),
            "{}",
            outcome.detail
        );
        assert!(
            outcome.detail.contains("1 not verified yet"),
            "{}",
            outcome.detail
        );
    }

    #[test]
    fn approval_needs_a_finished_review_and_every_finding_answered() {
        use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
        use tod_store::review::{FINDING_DECLINED, NewFinding};

        let done = REVIEW_APPROVED_REVIEW_DONE_SLUG;
        let answered = REVIEW_APPROVED_FINDINGS_ANSWERED_SLUG;
        let (_dir, store, node) = store_with_node();
        let conn = tod_store::fleet::schema::open_writer_connection(store.writer().db_path())
            .unwrap();

        // Never reviewed: not done, and nothing to answer.
        assert_eq!(evaluate(&store, node, done).unwrap().outcome, OUTCOME_FAIL);
        assert_eq!(
            evaluate(&store, node, answered).unwrap().outcome,
            OUTCOME_PASS
        );

        // The review runs and records a finding, but has not finished.
        let conversations = ConversationRepo::new(&conn);
        let conversation = conversations
            .create(Focus::Node(node), ProtocolKind::Review, None, None, None)
            .unwrap();
        let finding = ReviewRepo::new(&conn)
            .add(
                node,
                Some(conversation.id),
                &NewFinding {
                    importance: "major".into(), impact: "medium".into(), complexity: "simple".into(),
                    file: Some("src/lib.rs".into()),
                    line: Some(3),
                    summary: "Unchecked unwrap".into(),
                    detail: None,
                    root_cause: None,
                    rule: None,
                },
            )
            .unwrap();
        assert_eq!(evaluate(&store, node, done).unwrap().outcome, OUTCOME_FAIL);
        let outcome = evaluate(&store, node, answered).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("1 of 1"), "{}", outcome.detail);
        assert!(
            outcome.detail.contains(&short_id(finding.id)),
            "{}",
            outcome.detail
        );

        // It finishes, and the finding is answered.
        conversations
            .append_turn(conversation.id, tod_store::conversation::TurnRole::User, "Review")
            .unwrap();
        conversations
            .record_report(
                conversation.id,
                &crate::conversation::review::done_report(),
            )
            .unwrap();
        ReviewRepo::new(&conn)
            .respond(finding.id, FINDING_DECLINED, Some("Input is validated upstream"))
            .unwrap();
        assert_eq!(evaluate(&store, node, done).unwrap().outcome, OUTCOME_PASS);
        let outcome = evaluate(&store, node, answered).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
    }

    /// The fix agent's `fixed` is a claim: only a later review that finds
    /// nothing clears the node.
    #[test]
    fn a_fixed_finding_needs_another_review_to_clear_the_node() {
        use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind, TurnRole};
        use tod_store::review::{FINDING_FIXED, NewFinding};

        let done = REVIEW_APPROVED_REVIEW_DONE_SLUG;
        let (_dir, store, node) = store_with_node();
        let conn = writer_conn(&store);
        let conversations = ConversationRepo::new(&conn);
        let finish = |id: Uuid| {
            conversations.append_turn(id, TurnRole::User, "Review").unwrap();
            conversations.record_report(id, &crate::conversation::review::done_report()).unwrap();
        };
        let first = conversations.create(Focus::Node(node), ProtocolKind::Review, None, None, None).unwrap();
        let finding = ReviewRepo::new(&conn)
            .add(
                node,
                Some(first.id),
                &NewFinding { importance: "blocker".into(), impact: "high".into(), complexity: "simple".into(), summary: "Panics on empty input".into(), ..Default::default() },
            )
            .unwrap();
        finish(first.id);
        // Done, but with a finding open.
        assert_eq!(evaluate(&store, node, done).unwrap().outcome, OUTCOME_FAIL);
        // The fixer answers it `fixed`: still not clear.
        ReviewRepo::new(&conn).respond(finding.id, FINDING_FIXED, Some("guarded in lib.rs")).unwrap();
        let outcome = evaluate(&store, node, done).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("run Review again"), "{}", outcome.detail);
        // A new review of the fixed change records nothing: now it is clear.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let second = conversations.create(Focus::Node(node), ProtocolKind::Review, None, None, None).unwrap();
        assert_eq!(evaluate(&store, node, done).unwrap().outcome, OUTCOME_FAIL, "not finished yet");
        finish(second.id);
        assert_eq!(evaluate(&store, node, done).unwrap().outcome, OUTCOME_PASS);
    }

    #[test]
    fn planning_needs_a_step_satisfying_every_requirement() {
        let slug = PLANNING_READY_REQUIREMENTS_TRACEABLE_SLUG;
        let (_dir, store, node) = store_with_node();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "nothing required");

        let steps = plan(&store, node, [tod_store::outline::repos::plan_steps::STATUS_PENDING; 2]);
        let requirement = Uuid::new_v4();
        store
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(requirement),
                node_id: node,
                kind: "requirement".into(),
                after_id: None,
                before: false,
                section: None,
                body: "Filters are added from a searchable dropdown".into(),
                phase: "design".into(),
            })
            .unwrap();
        store.writer().flush().unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert!(outcome.detail.contains("searchable dropdown"), "{}", outcome.detail);

        store
            .enqueue_outline(OutlineMutation::LinkPlanStepObligation {
                step_id: steps[0],
                obligation_id: requirement,
            })
            .unwrap();
        store.writer().flush().unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
    }

    fn writer_conn(store: &FleetStore) -> Connection {
        tod_store::fleet::schema::open_writer_connection(store.writer().db_path()).unwrap()
    }

    #[test]
    fn leaving_proposed_needs_a_requirement_of_its_own() {
        let slug = PROPOSED_DESIGN_HAS_REQUIREMENTS_SLUG;
        let (_dir, store, node) = store_with_node();
        assert_eq!(evaluate(&store, node, slug).unwrap().outcome, OUTCOME_FAIL);
        let conn = writer_conn(&store);
        ObligationRepo::new(&conn)
            .insert_at(Uuid::new_v4(), node, "constraint", 0, None, "No new deps", "design")
            .unwrap();
        assert_eq!(evaluate(&store, node, slug).unwrap().outcome, OUTCOME_FAIL);
        ObligationRepo::new(&conn)
            .insert_at(Uuid::new_v4(), node, "requirement", 0, None, "Export to CSV", "design")
            .unwrap();
        assert_eq!(evaluate(&store, node, slug).unwrap().outcome, OUTCOME_PASS);
    }

    #[test]
    fn phase_certified_passes_only_while_the_certificate_is_current() {
        use tod_store::phase::{CERTIFIER_USER, PHASE_CERTIFY};
        let slug = DESIGN_PLANNING_PHASE_CERTIFIED_SLUG;
        let (_dir, store, node) = store_with_node();
        let conn = writer_conn(&store);
        NodeRepo::new(&conn).set_lifecycle(node, "design").unwrap();
        let obligation = Uuid::new_v4();
        ObligationRepo::new(&conn)
            .insert_at(obligation, node, "requirement", 0, None, "Export to CSV", "design")
            .unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!((outcome.outcome, outcome.detail.as_str()), (OUTCOME_FAIL, "not certified"));

        PhaseRepo::new(&conn)
            .record(node, "design", PHASE_CERTIFY, None, CERTIFIER_USER, "Buildable as is")
            .unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
        assert!(outcome.detail.contains("Buildable as is"), "{}", outcome.detail);

        ObligationRepo::new(&conn)
            .update_body(obligation, "Export to CSV and JSON")
            .unwrap();
        let outcome = evaluate(&store, node, slug).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL);
        assert_eq!(
            outcome.detail,
            format!("certificate is stale: obligation {} reworded", short_id(obligation))
        );
    }

    #[test]
    fn learn_needs_a_retrospective_recorded_in_this_stay() {
        let slug = LEARN_DONE_LEARN_RECORDED_SLUG;
        let (_dir, store, node) = store_with_node();
        let conn = writer_conn(&store);
        NodeRepo::new(&conn).set_lifecycle(node, "learn").unwrap();
        assert_eq!(evaluate(&store, node, slug).unwrap().outcome, OUTCOME_FAIL);
        tod_store::learn::LearnRepo::new(&conn)
            .record_draft(node, "Went fine.")
            .unwrap();
        assert_eq!(evaluate(&store, node, slug).unwrap().outcome, OUTCOME_PASS);
    }

    /// A gate never runs an agent: every active criterion is one the app
    /// answers itself.
    #[test]
    fn every_active_criterion_is_derived() {
        let (_dir, store, node) = store_with_node();
        let active: Vec<GateCriterion> = store
            .read(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, from_state, to_state, slug, label, sort_order FROM gate_criteria
                     WHERE active = 1",
                )?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok(GateCriterion {
                            id: Uuid::from_slice(&row.get::<_, Vec<u8>>(0)?).unwrap(),
                            from_state: row.get(1)?,
                            to_state: row.get(2)?,
                            slug: row.get(3)?,
                            label: row.get(4)?,
                            sort_order: row.get(5)?,
                            active: true,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap();
        assert!(!active.is_empty());
        for criterion in &active {
            assert!(is_derived_slug(&criterion.slug), "{} is not derived", criterion.slug);
            assert!(
                store
                    .read(|conn| evaluate_derived_criterion(conn, node, criterion))
                    .unwrap()
                    .is_some(),
                "{} has no evaluator",
                criterion.slug
            );
        }
        assert!(!is_derived_slug(tod_store::outline::BUILDABLE_CRITERION_SLUG));
    }

    #[test]
    fn other_criteria_are_left_to_the_agent() {
        let (_dir, store, node) = store_with_node();
        assert_eq!(
            evaluate(&store, node, "planning-ready.plan-actionable"),
            None
        );
    }

    fn set_phase(store: &FleetStore, step: Uuid, phase: &str) {
        store
            .enqueue_outline(OutlineMutation::SetPlanStepPhase {
                step_id: step,
                phase: phase.into(),
            })
            .unwrap();
        store.writer().flush().unwrap();
    }

    fn set_status(store: &FleetStore, step: Uuid, status: &str) {
        store
            .enqueue_outline(OutlineMutation::UpdatePlanStepStatus {
                step_id: step,
                status: status.into(),
                note: None,
                reason: None,
            })
            .unwrap();
        store.writer().flush().unwrap();
    }

    /// A `released` step is not implementation's: `active` leaves without it,
    /// and `verifying` neither checks it nor the obligation only it delivers.
    /// The `released` gate does, and the `merged` one has nothing to check.
    #[test]
    fn later_phase_steps_are_checked_by_their_own_phase() {
        let (_dir, store, node) = store_with_node();
        let steps = plan(&store, node, [STATUS_VERIFIED, "pending"]);
        set_phase(&store, steps[1], "released");
        let obligation = Uuid::new_v4();
        store
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(obligation),
                node_id: node,
                kind: "requirement".into(),
                after_id: None,
                before: false,
                section: None,
                body: "Production data is backfilled".into(),
                phase: "requirements".into(),
            })
            .unwrap();
        store
            .enqueue_outline(OutlineMutation::LinkPlanStepObligation {
                step_id: steps[1],
                obligation_id: obligation,
            })
            .unwrap();
        store.writer().flush().unwrap();

        for slug in [
            ACTIVE_VERIFYING_PLAN_IMPLEMENTED_SLUG,
            VERIFYING_REVIEW_PLAN_VERIFIED_SLUG,
            VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG,
            MERGED_RELEASED_PLAN_VERIFIED_SLUG,
        ] {
            let outcome = evaluate(&store, node, slug).unwrap();
            assert_eq!(outcome.outcome, OUTCOME_PASS, "{slug}: {}", outcome.detail);
        }

        let released = RELEASED_LEARN_PLAN_VERIFIED_SLUG;
        let outcome = evaluate(&store, node, released).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "{}", outcome.detail);

        set_status(&store, steps[1], STATUS_IMPLEMENTED);
        set_status(&store, steps[1], STATUS_VERIFIED);
        let outcome = evaluate(&store, node, released).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_FAIL, "obligation owed: {}", outcome.detail);

        store
            .writer()
            .execute_interview(
                "test",
                tod_store::interview::InterviewCommand::RecordObligationVerdict {
                    node_id: node,
                    obligation_id: obligation,
                    conversation_id: None,
                    status: "verified".into(),
                    evidence: "Queried production after the backfill.".into(),
                    method: Some("live".into()),
                    ran: None,
                },
            )
            .unwrap();
        let outcome = evaluate(&store, node, released).unwrap();
        assert_eq!(outcome.outcome, OUTCOME_PASS, "{}", outcome.detail);
    }
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    use crate::pr_readiness::Assessment;
    use tod_store::github::{IssueComment, PrSnapshot, PrStatus, ReviewThread};
    use tod_store::{PrReadinessSettings, PrReviewBotSettings};

    #[test]
    fn settings_that_fail_validation_are_an_error_not_no_bots() {
        let dir = tempfile::tempdir().unwrap();
        let conn = Connection::open(dir.path().join("tod.db")).unwrap();
        std::fs::write(
            dir.path().join("tod.yml"),
            "pr_readiness:\n  bots:\n    - name: greptile\n      silent_after_minutes: 5\n",
        )
        .unwrap();
        let err = readiness_settings(&conn).unwrap_err();
        assert!(err.contains("silent_after_minutes needs a fallback"), "{err}");
        std::fs::write(dir.path().join("tod.yml"), "pr_readiness:\n  bots:\n    - name: greptile\n").unwrap();
        assert_eq!(readiness_settings(&conn).unwrap().bots.len(), 1);
    }

    fn assessed(state: &str, threads: Vec<ReviewThread>, review: Option<&str>) -> Vec<(String, Assessment)> {
        let snapshot = PrSnapshot {
            status: PrStatus {
                mergeable: Some(true),
                mergeable_state: Some(state.into()),
                behind_by: Some(if state == "behind" { 3 } else { 0 }),
                merged: false,
                checks: Some("success".into()),
                head_sha: Some("abcdef1234".into()),
                head_committed_at: Some("2026-01-01T10:00:00Z".into()),
                draft: false,
                open: true,
                reviewers: Vec::new(),
                base_ref: Some("main".into()),
                body: None,
                ..Default::default()
            },
            threads,
            comments: review
                .map(|body| IssueComment {
                    id: 1,
                    author: Some("greptile-apps".into()),
                    body: body.into(),
                    created_at: "2026-01-01T11:00:00Z".into(),
                    updated_at: "2026-01-01T11:00:00Z".into(),
                })
                .into_iter()
                .collect(),
                reviews: vec![],
        };
        let settings = PrReadinessSettings {
            bots: vec![PrReviewBotSettings::new("greptile", 4, 10)],
            ..Default::default()
        };
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-01T12:00:00Z").unwrap().with_timezone(&chrono::Utc);
        vec![("https://github.com/o/r/pull/1".into(), Assessment::of(&snapshot, &settings, now))]
    }

    fn open_thread() -> ReviewThread {
        ReviewThread { id: "t".into(), resolved: false, outdated: false, path: None, line: None, comments: vec![] }
    }

    #[test]
    fn each_criterion_names_what_fails() {
        let bad = assessed("behind", vec![open_thread()], Some("Confidence Score: 3/5"));
        let up = readiness_outcome(Readiness::UpToDate, &bad);
        assert_eq!(up.outcome, OUTCOME_FAIL);
        assert!(up.detail.contains("behind"), "{}", up.detail);
        assert!(readiness_outcome(Readiness::ThreadsResolved, &bad).detail.contains("1 unresolved review thread."));
        assert_eq!(readiness_outcome(Readiness::ReviewCurrent, &bad).outcome, OUTCOME_PASS);
        assert!(readiness_outcome(Readiness::ReviewScore, &bad).detail.contains("3/5"));
    }

    #[test]
    fn a_ready_pr_passes_all_four() {
        let good = assessed("clean", vec![], Some("Confidence Score: 5/5"));
        for which in [Readiness::UpToDate, Readiness::ThreadsResolved, Readiness::ReviewCurrent, Readiness::ReviewScore] {
            assert_eq!(readiness_outcome(which, &good).outcome, OUTCOME_PASS, "{which:?}");
        }
    }

    #[test]
    fn a_missing_review_fails_both_review_criteria() {
        let none = assessed("clean", vec![], None);
        assert_eq!(readiness_outcome(Readiness::ReviewCurrent, &none).outcome, OUTCOME_FAIL);
        assert_eq!(readiness_outcome(Readiness::ReviewScore, &none).outcome, OUTCOME_FAIL);
    }

    fn pr_status(draft: bool, open: bool, reviewers: &[&str]) -> tod_store::github::PrStatus {
        tod_store::github::PrStatus {
            mergeable: Some(true),
            mergeable_state: Some("blocked".into()),
            behind_by: Some(0),
            merged: false,
            checks: None,
            failing_checks: Vec::new(),
            failing_signatures: Vec::new(),
            signature_notes: Vec::new(),
            failing_evidence: Vec::new(),
            base_failures: Vec::new(),
            base_notes: Vec::new(),
            infra_failures: Vec::new(),
            failed_jobs: Vec::new(),
            checks_running: false,
            check_results: Vec::new(),
            head_sha: None,
            head_committed_at: None,
            draft,
            open,
            reviewers: reviewers.iter().map(|r| r.to_string()).collect(),
            base_ref: None,
            body: None,
        }
    }

    fn review(author: &str) -> tod_store::github::PrReview {
        tod_store::github::PrReview {
            id: None,
            author_kind: None,
            author: Some(author.into()),
            submitted_at: "2026-01-01T10:00:00Z".into(),
            state: "COMMENTED".into(),
            body: String::new(),
        }
    }

    #[test]
    fn a_draft_or_closed_pr_is_not_ready_for_review() {
        assert!(ready_for_review("u", &pr_status(true, true, &[])).unwrap_err().contains("draft"));
        assert!(ready_for_review("u", &pr_status(false, false, &[])).unwrap_err().contains("closed"));
        assert!(ready_for_review("u", &pr_status(false, true, &[])).is_ok());
        let merged = tod_store::github::PrStatus { merged: true, open: false, ..pr_status(false, false, &[]) };
        assert!(ready_for_review("u", &merged).is_ok());
    }

    #[test]
    fn a_draft_counts_as_open_but_a_closed_pr_does_not() {
        assert!(pr_open("u", &pr_status(true, true, &[])).unwrap().contains("draft"));
        assert!(pr_open("u", &pr_status(false, true, &[])).is_ok());
        assert!(pr_open("u", &pr_status(false, false, &[])).unwrap_err().contains("closed"));
        let merged = tod_store::github::PrStatus { merged: true, open: false, ..pr_status(false, false, &[]) };
        assert!(pr_open("u", &merged).is_ok());
    }

    #[test]
    fn a_reviewer_is_one_requested_or_one_who_reviewed_but_not_a_bot() {
        let open = pr_status(false, true, &[]);
        assert!(has_reviewer("u", "tod-bot-user", &open, &[]).is_err());
        assert!(has_reviewer("u", "tod-bot-user", &open, &[review("greptile-apps[bot]")]).is_err());
        assert!(has_reviewer("u", "tod-bot-user", &open, &[review("greptile-apps[bot]"), review("alice")]).unwrap().contains("alice"));
        assert!(has_reviewer("u", "tod-bot-user", &pr_status(false, true, &["bob"]), &[]).unwrap().contains("bob"));
        assert!(has_reviewer("u", "tod-bot-user", &pr_status(false, true, &["greptile-apps[bot]"]), &[]).is_err());
        assert!(has_reviewer("u", "tod-bot-user", &pr_status(false, true, &["greptile-apps[bot]", "bob"]), &[]).unwrap().contains("bob"));
    }

    #[test]
    fn tods_own_account_is_no_reviewer_but_another_person_is() {
        let open = pr_status(false, true, &[]);
        assert!(has_reviewer("u", "tod-user", &open, &[review("Tod-User")]).is_err());
        assert!(has_reviewer("u", "tod-user", &pr_status(false, true, &["tod-user"]), &[]).is_err());
        let line = has_reviewer("u", "tod-user", &open, &[review("tod-user"), review("alice")]).unwrap();
        assert!(line.contains("alice") && !line.contains("tod-user"));
        assert!(has_reviewer("u", "tod-user", &pr_status(false, true, &["tod-user", "bob"]), &[]).unwrap().contains("bob"));
    }

}
