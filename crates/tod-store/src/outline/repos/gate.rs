//! Gate criteria catalog and per-node evaluation persistence.

use crate::outline::uuid_blob::{blob_to_uuid_sql, now_ms, uuid_to_blob};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub const OUTCOME_PASS: &str = "pass";
pub const OUTCOME_FAIL: &str = "fail";
pub const OUTCOME_PENDING: &str = "pending";
pub const OUTCOME_WAIVED: &str = "waived";

pub const SOURCE_AGENT: &str = "agent";
pub const SOURCE_HUMAN: &str = "human";
pub const SOURCE_DERIVED: &str = "derived";

pub const ACTION_NONE: &str = "none";
pub const ACTION_INTERVIEW: &str = "interview";

/// `ready` → `active`: the node has Agent and a ready Files directory to implement with. The app
/// answers this one itself (`tod_core::gate::derived`); it never goes to an agent.
pub const READY_ACTIVE_ACTION_CONFIG_SLUG: &str = "ready-active.action-config-configured";

/// `planning` → `ready`: every requirement of the node is satisfied by at least
/// one plan step (`--satisfies`). The app answers this one itself
/// (`tod_core::gate::derived`): an agent asked it once passed a plan that
/// never linked seven requirements added after planning.
pub const PLANNING_READY_REQUIREMENTS_TRACEABLE_SLUG: &str =
    "planning-ready.requirements-traceable";

/// `active` → `verifying`: no `active` plan step is still open work — each is `implemented` (or
/// already `verified`). The app answers this one itself (`tod_core::gate::derived`); it
/// never goes to an agent, because whether the work is real is what verification is for.
pub const ACTIVE_VERIFYING_PLAN_IMPLEMENTED_SLUG: &str = "active-verifying.plan-steps-implemented";

/// `verifying` → `review`: all task prerequisites have shipped.
pub const VERIFYING_REVIEW_PREREQUISITES_RELEASED_SLUG: &str = "verifying-review.prerequisites-released";

/// `verifying` → `review`: every `active` and `verifying` plan step is
/// `verified`, none `failed` or unchecked. The app answers this one itself from the steps' statuses
/// (`tod_core::gate::derived`); it never goes to an agent.
pub const VERIFYING_REVIEW_PLAN_VERIFIED_SLUG: &str = "verifying-review.plan-steps-verified";

/// `verifying` → `review`: every obligation of the node has a `verified`
/// verdict (`crate::verification`), none `failed`, unchecked, or reopened.
/// The plan exists to satisfy the obligations, so this — not the steps — is
/// what says the work does what was asked. App-answered, like the one above.
pub const VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG: &str =
    "verifying-review.obligations-verified";

/// `verifying` → `review`: with independent evaluation on, a current
/// `verifying` certificate (`crate::phase`): an independent evaluator audited
/// the obligations' verdicts and their evidence, and nothing changed since.
/// Passes with independent evaluation off, or when no obligation is owed a
/// verdict. App-answered.
pub const VERIFYING_REVIEW_EVIDENCE_CERTIFIED_SLUG: &str =
    "verifying-review.evidence-certified";

/// `review` → `approved`: the node's review conversation recorded the review
/// finished (`tod-cli review done`). The app answers this one itself
/// (`tod_core::gate::derived`); it never goes to an agent.
pub const REVIEW_APPROVED_REVIEW_DONE_SLUG: &str = "review-approved.review-done";

/// `review` → `approved`: no review finding is still `open` — each is fixed,
/// out of scope, or declined. The app answers this one itself from the
/// findings table (`tod_core::gate::derived`); it never goes to an agent.
pub const REVIEW_APPROVED_FINDINGS_ANSWERED_SLUG: &str = "review-approved.findings-answered";

/// `pr` → `pr_draft`: the node links a pull request, and each is open (still a
/// draft is expected) or merged.
pub const PR_PR_DRAFT_PR_OPEN_SLUG: &str = "pr-pr_draft.pr-open";
/// `pr` → `pr_draft`: the `pr` phase's agent certified the draft pull request
/// ready in this stay (`crate::phase`). A move back starts a new stay, so the
/// agent runs again and reviews the PR it finds rather than the gate passing
/// on a PR an earlier stay left behind.
pub const PR_PR_DRAFT_PHASE_CERTIFIED_SLUG: &str = "pr-pr_draft.phase-certified";

// The two below gate `pr_draft` → `pr_review`. They kept the slugs they had
// when `pr` led straight to `pr_review`.

/// `pr_draft` → `pr_review`: the PR is open and no longer a draft.
pub const PR_PR_REVIEW_READY_SLUG: &str = "pr-pr_review.ready-for-review";
/// `pr_draft` → `pr_review`: a person is on the PR as a reviewer (requested, or
/// already reviewed). Hardcoded for now: a project will want to say what
/// "ready for human review" means for it, which wants scripting.
pub const PR_PR_REVIEW_REVIEWER_SLUG: &str = "pr-pr_review.reviewer-assigned";
/// `pr_draft` → `pr_review`: when the lifecycle config includes the review
/// steps in `pr_draft`, tod's own code review of the current head recorded
/// nothing that stands and none of its findings is open
/// (`tod_core::pr_draft_review::gate`). Passes when the steps are off.
pub const PR_PR_REVIEW_OWN_REVIEW_SLUG: &str = "pr-pr_review.own-review";

// The five below (and `ci-obligations`) gate `pr_review` → `approved`. They kept the slugs they had
// when the state was `pr`, so existing waivers and journeys still name them.

/// `pr_review` → `approved`: the PR is mergeable (checks green, reviews satisfied).
pub const PR_APPROVED_MERGEABLE_SLUG: &str = "pr-approved.mergeable";
/// `pr_review` → `approved`: the branch contains its base branch's tip, with no
/// conflict (`doc/lifecycle/pr-readiness.md`).
pub const PR_APPROVED_UP_TO_DATE_SLUG: &str = "pr-approved.up-to-date";
/// `pr_review` → `approved`: every review thread, human or bot, is resolved or
/// outdated.
pub const PR_APPROVED_THREADS_RESOLVED_SLUG: &str = "pr-approved.threads-resolved";
/// `pr_review` → `approved`: each configured review bot has reviewed the PR's
/// current head. Passes when none is configured.
pub const PR_APPROVED_REVIEW_CURRENT_SLUG: &str = "pr-approved.review-current";
/// `pr_review` → `approved`: each configured review bot's current review scores at
/// least its threshold. Passes when none is configured.
pub const PR_APPROVED_REVIEW_SCORE_SLUG: &str = "pr-approved.review-score";
/// `pr_review` → `approved`: every check on each linked PR's current head
/// completed and none fails (one tod or the user waived as unrelated does not
/// count), when the node has obligations of its own that act in `pr`
/// (`tod_core::ci_obligations`). Passes when it has none.
pub const PR_APPROVED_CI_OBLIGATIONS_SLUG: &str = "pr-approved.ci-obligations";
/// `approved` → `merged`: the PR has actually been merged.
pub const APPROVED_MERGED_PR_MERGED_SLUG: &str = "approved-merged.pr-merged";

/// `proposed` → `design`: the node has at least one requirement of its own.
pub const PROPOSED_DESIGN_HAS_REQUIREMENTS_SLUG: &str = "proposed-design.has-requirements";
/// `<from>` → next: a current certificate for the `from` phase
/// (`crate::phase`). One per certifiable state.
pub const PROPOSED_DESIGN_PHASE_CERTIFIED_SLUG: &str = "proposed-design.phase-certified";
pub const DESIGN_PLANNING_PHASE_CERTIFIED_SLUG: &str = "design-planning.phase-certified";
pub const PLANNING_READY_PHASE_CERTIFIED_SLUG: &str = "planning-ready.phase-certified";
pub const MERGED_RELEASED_PHASE_CERTIFIED_SLUG: &str = "merged-released.phase-certified";
pub const RELEASED_LEARN_PHASE_CERTIFIED_SLUG: &str = "released-learn.phase-certified";
/// `merged` → `released` and `released` → `learn`: every plan step due by
/// the state (`plan_steps::due_by`) is `verified`. A later phase's step is
/// done and checked by that phase itself; no separate verification follows
/// it. App-answered; a node with no step of that phase passes.
pub const MERGED_RELEASED_PLAN_VERIFIED_SLUG: &str = "merged-released.plan-steps-verified";
pub const RELEASED_LEARN_PLAN_VERIFIED_SLUG: &str = "released-learn.plan-steps-verified";
/// `learn` → `done`: the learn phase recorded its retrospective in this stay
/// (`crate::learn`).
pub const LEARN_DONE_LEARN_RECORDED_SLUG: &str = "learn-done.learn-recorded";

/// The `<from>.phase-certified` criterion's slug for a certifiable state.
pub fn phase_certified_slug(from_state: &str) -> Option<&'static str> {
    match from_state {
        "proposed" => Some(PROPOSED_DESIGN_PHASE_CERTIFIED_SLUG),
        "design" => Some(DESIGN_PLANNING_PHASE_CERTIFIED_SLUG),
        "planning" => Some(PLANNING_READY_PHASE_CERTIFIED_SLUG),
        "verifying" => Some(VERIFYING_REVIEW_EVIDENCE_CERTIFIED_SLUG),
        "pr" => Some(PR_PR_DRAFT_PHASE_CERTIFIED_SLUG),
        "merged" => Some(MERGED_RELEASED_PHASE_CERTIFIED_SLUG),
        "released" => Some(RELEASED_LEARN_PHASE_CERTIFIED_SLUG),
        _ => None,
    }
}

/// Every criterion the app answers itself (`tod_core::gate::derived`). A gate
/// never runs an agent (`doc/lifecycle/phase-agents.md`), so the seed
/// deactivates every criterion not listed here.
pub const DERIVED_CRITERION_SLUGS: &[&str] = &[
    PROPOSED_DESIGN_HAS_REQUIREMENTS_SLUG,
    PROPOSED_DESIGN_PHASE_CERTIFIED_SLUG,
    DESIGN_PLANNING_PHASE_CERTIFIED_SLUG,
    PLANNING_READY_REQUIREMENTS_TRACEABLE_SLUG,
    PLANNING_READY_PHASE_CERTIFIED_SLUG,
    READY_ACTIVE_ACTION_CONFIG_SLUG,
    ACTIVE_VERIFYING_PLAN_IMPLEMENTED_SLUG,
    VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG,
    VERIFYING_REVIEW_PREREQUISITES_RELEASED_SLUG,
    VERIFYING_REVIEW_PLAN_VERIFIED_SLUG,
    VERIFYING_REVIEW_EVIDENCE_CERTIFIED_SLUG,
    REVIEW_APPROVED_REVIEW_DONE_SLUG,
    REVIEW_APPROVED_FINDINGS_ANSWERED_SLUG,
    PR_PR_DRAFT_PR_OPEN_SLUG,
    PR_PR_DRAFT_PHASE_CERTIFIED_SLUG,
    PR_PR_REVIEW_READY_SLUG,
    PR_PR_REVIEW_REVIEWER_SLUG,
    PR_PR_REVIEW_OWN_REVIEW_SLUG,
    PR_APPROVED_MERGEABLE_SLUG,
    PR_APPROVED_UP_TO_DATE_SLUG,
    PR_APPROVED_THREADS_RESOLVED_SLUG,
    PR_APPROVED_REVIEW_CURRENT_SLUG,
    PR_APPROVED_REVIEW_SCORE_SLUG,
    PR_APPROVED_CI_OBLIGATIONS_SLUG,
    APPROVED_MERGED_PR_MERGED_SLUG,
    MERGED_RELEASED_PHASE_CERTIFIED_SLUG,
    MERGED_RELEASED_PLAN_VERIFIED_SLUG,
    RELEASED_LEARN_PHASE_CERTIFIED_SLUG,
    RELEASED_LEARN_PLAN_VERIFIED_SLUG,
    LEARN_DONE_LEARN_RECORDED_SLUG,
];

/// Retired: `design` → `planning` was judged by an agent against this; the
/// design certificate replaced it. Deactivated by the seed.
pub const BUILDABLE_CRITERION_SLUG: &str = "design-planning.buildable";
/// Retired with `buildable`; the design phase's "Done when" checklist asks it.
pub const DESIGN_CONSTRAINTS_CRITERION_SLUG: &str = "design-planning.constraints-satisfied";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateCriterion {
    pub id: Uuid,
    pub from_state: String,
    pub to_state: String,
    pub slug: String,
    pub label: String,
    pub sort_order: i32,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeGateEvaluation {
    pub node_id: Uuid,
    pub criterion_id: Uuid,
    pub outcome: String,
    pub detail: Option<String>,
    pub source: String,
    pub evaluated_at: i64,
    /// `ACTION_INTERVIEW` when the phase's interview would resolve this row
    /// (persisted so it survives past the reply that reported it, not just
    /// held in the ephemeral UI state that rendered it).
    pub action: String,
}

pub struct GateRepo<'a> {
    conn: &'a Connection,
}

impl<'a> GateRepo<'a> {
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }

    pub fn list_for_transition(
        &self,
        from_state: &str,
        to_state: &str,
    ) -> Result<Vec<GateCriterion>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, from_state, to_state, slug, label, sort_order, active
             FROM gate_criteria
             WHERE from_state = ?1 AND to_state = ?2 AND active = 1
             ORDER BY sort_order",
        )?;
        let rows = stmt
            .query_map(params![from_state, to_state], map_criterion)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_by_slug(&self, slug: &str) -> Result<Option<GateCriterion>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, from_state, to_state, slug, label, sort_order, active
             FROM gate_criteria WHERE slug = ?1",
        )?;
        let row = stmt.query_row(params![slug], map_criterion).optional()?;
        Ok(row)
    }

    pub fn get(&self, id: Uuid) -> Result<Option<GateCriterion>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, from_state, to_state, slug, label, sort_order, active
             FROM gate_criteria WHERE id = ?1",
        )?;
        let row = stmt
            .query_row(params![uuid_to_blob(id)], map_criterion)
            .optional()?;
        Ok(row)
    }

    pub fn list_evaluations_for_node(&self, node_id: Uuid) -> Result<Vec<NodeGateEvaluation>> {
        let mut stmt = self.conn.prepare(
            "SELECT node_id, criterion_id, outcome, detail, source, evaluated_at, action
             FROM node_gate_evaluations WHERE node_id = ?1",
        )?;
        let rows = stmt
            .query_map(params![uuid_to_blob(node_id)], map_evaluation)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Currently-failing criteria for `node_id`'s transition out of
    /// `from_state` whose `action` says the phase's interview would resolve
    /// them — the durable signal an interview driver can poll for, so it
    /// doesn't matter which UI path (or none) led the user to the interview.
    pub fn list_open_interview_failures(
        &self,
        node_id: Uuid,
        from_state: &str,
    ) -> Result<Vec<(GateCriterion, NodeGateEvaluation)>> {
        let mut stmt = self.conn.prepare(
            "SELECT ge.node_id, ge.criterion_id, ge.outcome, ge.detail, ge.source, ge.evaluated_at, ge.action,
                    gc.id, gc.from_state, gc.to_state, gc.slug, gc.label, gc.sort_order, gc.active
             FROM node_gate_evaluations ge
             JOIN gate_criteria gc ON gc.id = ge.criterion_id
             WHERE ge.node_id = ?1 AND gc.from_state = ?2
               AND ge.outcome = 'fail' AND ge.action = 'interview'",
        )?;
        let rows = stmt
            .query_map(params![uuid_to_blob(node_id), from_state], |row| {
                let eval = map_evaluation(row)?;
                let criterion = map_criterion_offset(row, 7)?;
                Ok((criterion, eval))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_evaluations_for_transition(
        &self,
        node_id: Uuid,
        from_state: &str,
        to_state: &str,
    ) -> Result<Vec<(GateCriterion, Option<NodeGateEvaluation>)>> {
        let criteria = self.list_for_transition(from_state, to_state)?;
        let evals = self.list_evaluations_for_node(node_id)?;
        Ok(criteria
            .into_iter()
            .map(|c| {
                let eval = evals.iter().find(|e| e.criterion_id == c.id).cloned();
                (c, eval)
            })
            .collect())
    }

    pub fn upsert_evaluation(&self, row: &NodeGateEvaluation) -> Result<()> {
        self.conn.execute(
            "INSERT INTO node_gate_evaluations
                (node_id, criterion_id, outcome, detail, source, evaluated_at, action)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(node_id, criterion_id) DO UPDATE SET
                outcome = excluded.outcome,
                detail = excluded.detail,
                source = excluded.source,
                evaluated_at = excluded.evaluated_at,
                action = excluded.action",
            params![
                uuid_to_blob(row.node_id),
                uuid_to_blob(row.criterion_id),
                row.outcome,
                row.detail,
                row.source,
                row.evaluated_at,
                row.action,
            ],
        )?;
        Ok(())
    }

    pub fn apply_gate_results(
        &self,
        node_id: Uuid,
        results: &[(Uuid, String, Option<String>, String)],
        source: &str,
    ) -> Result<()> {
        let now = now_ms();
        for (criterion_id, outcome, detail, action) in results {
            self.upsert_evaluation(&NodeGateEvaluation {
                node_id,
                criterion_id: *criterion_id,
                outcome: outcome.clone(),
                detail: detail.clone(),
                source: source.to_string(),
                evaluated_at: now,
                action: action.clone(),
            })?;
        }
        Ok(())
    }
}

fn map_criterion(row: &rusqlite::Row<'_>) -> rusqlite::Result<GateCriterion> {
    let id_blob: Vec<u8> = row.get(0)?;
    Ok(GateCriterion {
        id: blob_to_uuid_sql(&id_blob)?,
        from_state: row.get(1)?,
        to_state: row.get(2)?,
        slug: row.get(3)?,
        label: row.get(4)?,
        sort_order: row.get(5)?,
        active: row.get::<_, i32>(6)? != 0,
    })
}

fn map_evaluation(row: &rusqlite::Row<'_>) -> rusqlite::Result<NodeGateEvaluation> {
    let node_blob: Vec<u8> = row.get(0)?;
    let criterion_blob: Vec<u8> = row.get(1)?;
    Ok(NodeGateEvaluation {
        node_id: blob_to_uuid_sql(&node_blob)?,
        criterion_id: blob_to_uuid_sql(&criterion_blob)?,
        outcome: row.get(2)?,
        detail: row.get(3)?,
        source: row.get(4)?,
        evaluated_at: row.get(5)?,
        action: row.get(6)?,
    })
}

/// Same shape as [`map_criterion`], but reading columns starting at `offset`
/// — for queries that join `gate_criteria` alongside other selected columns.
fn map_criterion_offset(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<GateCriterion> {
    let id_blob: Vec<u8> = row.get(offset)?;
    Ok(GateCriterion {
        id: blob_to_uuid_sql(&id_blob)?,
        from_state: row.get(offset + 1)?,
        to_state: row.get(offset + 2)?,
        slug: row.get(offset + 3)?,
        label: row.get(offset + 4)?,
        sort_order: row.get(offset + 5)?,
        active: row.get::<_, i32>(offset + 6)? != 0,
    })
}
