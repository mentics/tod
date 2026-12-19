//! Canonical gate criteria seeded on migration. Checklist labels only — prose rules
//! live in state agent role docs (`assets/process/agents/state/{state}.md`).

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::outline::uuid_blob::{now_ms, uuid_to_blob};

/// One checklist row for a forward lifecycle transition.
#[derive(Debug, Clone)]
pub struct GateCriterionSeed {
    pub id_str: &'static str,
    pub from_state: &'static str,
    pub to_state: &'static str,
    pub slug: &'static str,
    pub label: &'static str,
    pub sort_order: i32,
}

/// Stable criterion catalog. Every active row is answered by the app itself
/// (`tod_core::gate::derived`); the agent-judged rows are kept so their past
/// evaluations still resolve, and deactivated by [`seed_gate_criteria`].
pub const GATE_CRITERIA: &[GateCriterionSeed] = &[
    // proposed → design
    GateCriterionSeed {
        id_str: "a1000008-0008-4008-8008-000000000001",
        from_state: "proposed",
        to_state: "design",
        slug: crate::outline::repos::gate::PROPOSED_DESIGN_HAS_REQUIREMENTS_SLUG,
        label: "Does the node have at least one requirement of its own?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000008-0008-4008-8008-000000000002",
        from_state: "proposed",
        to_state: "design",
        slug: crate::outline::repos::gate::PROPOSED_DESIGN_PHASE_CERTIFIED_SLUG,
        label: "Proposal certified done, and its obligations unchanged since?",
        sort_order: 2,
    },
    // design → planning
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-00000000000e",
        from_state: "design",
        to_state: "planning",
        slug: crate::outline::repos::gate::DESIGN_PLANNING_PHASE_CERTIFIED_SLUG,
        label: "Design certified done, and its obligations, content, and mockups unchanged since?",
        sort_order: -1,
    },
    // design → planning
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-00000000000c",
        from_state: "design",
        to_state: "planning",
        slug: crate::outline::BUILDABLE_CRITERION_SLUG,
        label: "Buildable: would a competent implementer given the context, obligations, referenced nodes, mockups, and codebase build it correctly?",
        sort_order: 0,
    },
    // Superseded by `buildable`; deactivated in `seed_gate_criteria`.
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-00000000000d",
        from_state: "design",
        to_state: "planning",
        slug: crate::outline::DESIGN_CONSTRAINTS_CRITERION_SLUG,
        label: "Constraints (this node's and every one its tags carry) — two questions, yes to both passes: 1. Is the design free of anything a constraint forbids? 2. Does the design do everything a constraint requires? If either is no, set this row's `outcome: fail` (so `result: blocked`) and, in its `detail`, name each constraint and what in the design breaks or misses it.",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000001",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.done-criteria-clear",
        label: "Does each requirement have a concrete, checkable way to verify it's done (a command, a test, or an observable behavior)?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000002",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.constraints-known",
        label: "Do I know what I must not change (constraints)?",
        sort_order: 2,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000003",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.irreversible-choices-locked",
        label: "Are costly-to-reverse design choices (data shapes, protocols, schemas, public interfaces) locked, or explicitly deferred with a decision tree?",
        sort_order: 3,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000004",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.constructions-by-name",
        label: "If design-phase obligations exist, do constructions appear by name (not slogans), conforming to applicable requirements-phase obligations?",
        sort_order: 4,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000005",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.design-questions-resolved",
        label: "Are open design questions all resolved (none left)?",
        sort_order: 5,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000006",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.spikes-complete-or-deferred",
        label: "Needed spikes complete, or deferred spikes listed with outcome → action trees?",
        sort_order: 6,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000007",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.third-party-libs-confirmed",
        label: "Named third-party libraries in constructions: confirmed they provide each required capability—not only a related adjacent feature?",
        sort_order: 7,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000008",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.obligations-design-reconcile",
        label: "Reconciliation: requirements-phase and design-phase obligations (if any) agree?",
        sort_order: 8,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-000000000009",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.phase-overflow-soft-review",
        label: "Soft phase-overflow review: no open item that would be bad to leave uncovered until after design?",
        sort_order: 9,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-00000000000a",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.visual-packages-accepted-or-waived",
        label: "If the node has user-visible UI: needed visual packages accepted and linked from a design-phase obligation, or visual design explicitly waived in transcript?",
        sort_order: 10,
    },
    GateCriterionSeed {
        id_str: "a1000001-0001-4001-8001-00000000000b",
        from_state: "design",
        to_state: "planning",
        slug: "design-planning.obligation-dedupe",
        label: "Obligation dedupe: no unresolved near-duplicates vs ancestors / siblings?",
        sort_order: 11,
    },
    // planning → ready
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000001",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.implementation-interview-done-or-waived",
        label: "Implementation interview done or explicitly waived?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000002",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.obligations-measurable-approved",
        label: "Node obligations human-approved; every requirement measurable (statement and/or non-redundant success criteria)?",
        sort_order: 2,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000003",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.plan-actionable",
        label: "Plan actionable (buildable from) without inventing missing intent?",
        sort_order: 3,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-00000000000d",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.constraints-satisfied",
        label: "Constraints (this node's and every one its tags carry) — two questions, yes to both passes: 1. Is the plan free of anything a constraint forbids? 2. Does the plan do everything a constraint requires? If either is no, set this row's `outcome: fail` (so `result: blocked`) and, in its `detail`, name each constraint and what in the plan breaks or misses it.",
        sort_order: 4,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000004",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.plan-conforms",
        label: "Plan conforms to design-phase obligations (if any) and applicable requirements-phase obligations?",
        sort_order: 4,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000005",
        from_state: "planning",
        to_state: "ready",
        slug: crate::outline::repos::gate::PLANNING_READY_REQUIREMENTS_TRACEABLE_SLUG,
        label: "Every requirement satisfied by at least one plan step?",
        sort_order: 5,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000006",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.constructions-in-plan",
        label: "Design-mandated constructions named in the plan (not slogans)?",
        sort_order: 6,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000007",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.assumptions-listed",
        label: "Assumptions listed and accepted (or converted to requirements)?",
        sort_order: 7,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000008",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.spikes-complete-or-deferred",
        label: "Needed spikes complete, or deferred with decision trees?",
        sort_order: 8,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-000000000009",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.reconciliation-after-planning",
        label: "Reconciliation after planning edits (obligations and phase content consistent)?",
        sort_order: 9,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-00000000000a",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.phase-overflow-drained",
        label: "Hard phase-overflow drain: every item processed; none open?",
        sort_order: 10,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-00000000000c",
        from_state: "planning",
        to_state: "ready",
        slug: "planning-ready.no-missing-intent-for-active",
        label: "Would a mid-active question only arise from a bug/code surprise—not from missing intent?",
        sort_order: 11,
    },
    GateCriterionSeed {
        id_str: "a1000002-0002-4002-8002-00000000000e",
        from_state: "planning",
        to_state: "ready",
        slug: crate::outline::repos::gate::PLANNING_READY_PHASE_CERTIFIED_SLUG,
        label: "Plan certified done, and its obligations, steps, and links unchanged since?",
        sort_order: 12,
    },
    // ready → active — evaluated by the app, not an agent (`tod_core::gate::derived`)
    GateCriterionSeed {
        id_str: "a1000005-0005-4005-8005-000000000001",
        from_state: "ready",
        to_state: "active",
        slug: crate::outline::repos::gate::READY_ACTIVE_ACTION_CONFIG_SLUG,
        label: "Does the node have Agent and Files configured (with a ready directory) to do the implementation work?",
        sort_order: 1,
    },
    // active → verifying — evaluated by the app, not an agent (`tod_core::gate::derived`)
    GateCriterionSeed {
        id_str: "a1000007-0007-4007-8007-000000000001",
        from_state: "active",
        to_state: "verifying",
        slug: crate::outline::repos::gate::ACTIVE_VERIFYING_PLAN_IMPLEMENTED_SLUG,
        label: "Is every plan step implemented (none still open, failed, partial, or blocked)?",
        sort_order: 1,
    },
    // verifying → review
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-00000000000d",
        from_state: "verifying",
        to_state: "review",
        slug: crate::outline::repos::gate::VERIFYING_REVIEW_PREREQUISITES_RELEASED_SLUG,
        label: "All task prerequisites released?",
        sort_order: -2,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-00000000000b",
        from_state: "verifying",
        to_state: "review",
        slug: crate::outline::repos::gate::VERIFYING_REVIEW_OBLIGATIONS_VERIFIED_SLUG,
        label: "Every requirement and constraint verified in the running work (none failed or unchecked)?",
        sort_order: -1,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-00000000000a",
        from_state: "verifying",
        to_state: "review",
        slug: crate::outline::repos::gate::VERIFYING_REVIEW_PLAN_VERIFIED_SLUG,
        label: "Every plan step verified (none failed verification or still unchecked)?",
        sort_order: 0,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-00000000000c",
        from_state: "verifying",
        to_state: "review",
        slug: crate::outline::repos::gate::VERIFYING_REVIEW_EVIDENCE_CERTIFIED_SLUG,
        label: "Verification's evidence audited and certified by an independent evaluator?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000001",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.every-requirement-checked",
        label: "Every node requirement checked and passed (statement and/or success criteria; evidence recorded)?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000002",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.exercised-in-running-context",
        label: "Agent exercised the work in its running context (automated E2E and/or agent-driven); harness if the environment required it?",
        sort_order: 2,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000003",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.constraints-hold",
        label: "Constraints (this node's and every one its tags carry) — two questions, yes to both passes: 1. Is the implementation free of anything a constraint forbids? 2. Does the implementation do everything a constraint requires? If either is no, set this row's `outcome: fail` (so `result: blocked`) and, in its `detail`, name each constraint and what in the implementation breaks or misses it.",
        sort_order: 3,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000004",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.results-traceable",
        label: "Verification results traceable to plan / design (if any) / applicable obligations?",
        sort_order: 4,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000005",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.upstream-conformance-revalidated",
        label: "Upstream conformance revalidated (or unchanged-file short-circuit applied correctly)?",
        sort_order: 5,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000006",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.self-code-review-done",
        label: "Self-code review completed?",
        sort_order: 6,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000007",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.functionally-ready",
        label: "Functionally ready: requirements satisfied, no known bugs (nits OK)?",
        sort_order: 7,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000008",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.not-deferring-to-review",
        label: "Not relying on upcoming review or human look-over to find functional defects?",
        sort_order: 8,
    },
    GateCriterionSeed {
        id_str: "a1000003-0003-4003-8003-000000000009",
        from_state: "verifying",
        to_state: "review",
        slug: "verifying-review.gate-extras-done",
        label: "Node- or ancestor-defined gate extras (if any) done?",
        sort_order: 9,
    },
    // review → pr — evaluated by the app, not an agent (`tod_core::gate::derived`).
    // Advancing to `pr` opens the pull request; the checks below no longer
    // gate approval itself (see `pr → approved` below).
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-000000000001",
        from_state: "review",
        to_state: "pr",
        slug: crate::outline::repos::gate::REVIEW_APPROVED_REVIEW_DONE_SLUG,
        label: "Independent code review recorded as finished?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-000000000002",
        from_state: "review",
        to_state: "pr",
        slug: crate::outline::repos::gate::REVIEW_APPROVED_FINDINGS_ANSWERED_SLUG,
        label: "Every review finding answered (fixed, out of scope, declined, or rejected)?",
        sort_order: 2,
    },
    // pr → pr_draft — app-checked: the `pr` state's agent opened the draft
    // pull request (or reviewed the one an earlier stay left) and certified
    // it ready in this stay.
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-00000000000c",
        from_state: "pr",
        to_state: "pr_draft",
        slug: crate::outline::repos::gate::PR_PR_DRAFT_PR_OPEN_SLUG,
        label: "Pull request opened and linked?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-00000000000d",
        from_state: "pr",
        to_state: "pr_draft",
        slug: crate::outline::repos::gate::PR_PR_DRAFT_PHASE_CERTIFIED_SLUG,
        label: "Draft pull request certified ready in this stay?",
        sort_order: 2,
    },
    // pr_draft → pr_review — app-checked: the draft has been marked ready and
    // has a person to review it. Hardcoded: what "ready for human review"
    // means will want to be scriptable per project.
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-00000000000a",
        from_state: "pr_draft",
        to_state: "pr_review",
        slug: crate::outline::repos::gate::PR_PR_REVIEW_READY_SLUG,
        label: "PR open and out of draft?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-00000000000b",
        from_state: "pr_draft",
        to_state: "pr_review",
        slug: crate::outline::repos::gate::PR_PR_REVIEW_REVIEWER_SLUG,
        label: "A person assigned to review it?",
        sort_order: 2,
    },
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-00000000000e",
        from_state: "pr_draft",
        to_state: "pr_review",
        slug: crate::outline::repos::gate::PR_PR_REVIEW_OWN_REVIEW_SLUG,
        label: "tod's own code review clear on the current head (when the review steps are on)?",
        sort_order: 3,
    },
    // pr_review → approved — app-checked: the PR is mergeable (checks green,
    // required reviews satisfied). `tod_core::gate::pr_mergeable_outcome`.
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-000000000003",
        from_state: "pr_review",
        to_state: "approved",
        slug: crate::outline::repos::gate::PR_APPROVED_MERGEABLE_SLUG,
        label: "PR approved and checks green?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-000000000005",
        from_state: "pr_review",
        to_state: "approved",
        slug: crate::outline::repos::gate::PR_APPROVED_UP_TO_DATE_SLUG,
        label: "Branch up to date with its base, no conflicts?",
        sort_order: 2,
    },
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-000000000006",
        from_state: "pr_review",
        to_state: "approved",
        slug: crate::outline::repos::gate::PR_APPROVED_THREADS_RESOLVED_SLUG,
        label: "Every review thread resolved?",
        sort_order: 3,
    },
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-000000000007",
        from_state: "pr_review",
        to_state: "approved",
        slug: crate::outline::repos::gate::PR_APPROVED_REVIEW_CURRENT_SLUG,
        label: "Review bots have reviewed the current head?",
        sort_order: 4,
    },
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-000000000008",
        from_state: "pr_review",
        to_state: "approved",
        slug: crate::outline::repos::gate::PR_APPROVED_REVIEW_SCORE_SLUG,
        label: "Review bot scores meet the threshold?",
        sort_order: 5,
    },
    // pr_review → approved — app-checked: obligations that act in `pr` are
    // shown by the pull request's CI on its current head
    // (`tod_core::ci_obligations`).
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-00000000000f",
        from_state: "pr_review",
        to_state: "approved",
        slug: crate::outline::repos::gate::PR_APPROVED_CI_OBLIGATIONS_SLUG,
        label: "Every check green on the current head, for obligations that act in pr?",
        sort_order: 6,
    },
    // approved → merged — app-checked: the PR has actually been merged.
    // `tod_core::gate::pr_merged_outcome`.
    GateCriterionSeed {
        id_str: "a1000006-0006-4006-8006-000000000004",
        from_state: "approved",
        to_state: "merged",
        slug: crate::outline::repos::gate::APPROVED_MERGED_PR_MERGED_SLUG,
        label: "PR merged?",
        sort_order: 1,
    },
    // merged → released, released → learn: the certificate's note carries
    // the release and post-release evidence.
    GateCriterionSeed {
        id_str: "a1000009-0009-4009-8009-000000000001",
        from_state: "merged",
        to_state: "released",
        slug: crate::outline::repos::gate::MERGED_RELEASED_PHASE_CERTIFIED_SLUG,
        label: "Release certified done, with its evidence?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000009-0009-4009-8009-000000000004",
        from_state: "merged",
        to_state: "released",
        slug: crate::outline::repos::gate::MERGED_RELEASED_PLAN_VERIFIED_SLUG,
        label: "Every plan step of the merged phase done and verified?",
        sort_order: 2,
    },
    GateCriterionSeed {
        id_str: "a1000009-0009-4009-8009-000000000002",
        from_state: "released",
        to_state: "learn",
        slug: crate::outline::repos::gate::RELEASED_LEARN_PHASE_CERTIFIED_SLUG,
        label: "Post-release check certified done, with its evidence?",
        sort_order: 1,
    },
    GateCriterionSeed {
        id_str: "a1000009-0009-4009-8009-000000000005",
        from_state: "released",
        to_state: "learn",
        slug: crate::outline::repos::gate::RELEASED_LEARN_PLAN_VERIFIED_SLUG,
        label: "Every plan step of the released phase done and verified?",
        sort_order: 2,
    },
    // learn → done
    GateCriterionSeed {
        id_str: "a1000009-0009-4009-8009-000000000003",
        from_state: "learn",
        to_state: "done",
        slug: crate::outline::repos::gate::LEARN_DONE_LEARN_RECORDED_SLUG,
        label: "Retrospective recorded for this pass?",
        sort_order: 1,
    },
];

/// SQL for gate criteria tables (also appended to outline DDL).
pub const GATE_CRITERIA_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS gate_criteria (
    id          BLOB PRIMARY KEY NOT NULL,
    from_state  TEXT NOT NULL,
    to_state    TEXT NOT NULL,
    slug        TEXT NOT NULL UNIQUE,
    label       TEXT NOT NULL,
    sort_order  INTEGER NOT NULL,
    active      INTEGER NOT NULL DEFAULT 1,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_gate_criteria_transition
    ON gate_criteria(from_state, to_state, sort_order);

CREATE TABLE IF NOT EXISTS node_gate_evaluations (
    node_id         BLOB NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    criterion_id    BLOB NOT NULL REFERENCES gate_criteria(id) ON DELETE CASCADE,
    outcome         TEXT NOT NULL CHECK (outcome IN ('pass', 'fail', 'pending', 'waived')),
    detail          TEXT,
    source          TEXT NOT NULL CHECK (source IN ('agent', 'human', 'derived')),
    evaluated_at    INTEGER NOT NULL,
    action          TEXT NOT NULL DEFAULT 'none' CHECK (action IN ('none', 'interview')),
    PRIMARY KEY (node_id, criterion_id)
);
CREATE INDEX IF NOT EXISTS idx_node_gate_evaluations_node
    ON node_gate_evaluations(node_id, evaluated_at);
"#;

/// Insert canonical criteria; idempotent (`slug` is unique).
pub fn seed_gate_criteria(conn: &Connection) -> Result<()> {
    let now = now_ms();
    for row in GATE_CRITERIA {
        let id = Uuid::parse_str(row.id_str).context("invalid gate criterion seed id")?;
        conn.execute(
            "INSERT OR IGNORE INTO gate_criteria
                (id, from_state, to_state, slug, label, sort_order, active, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?7)",
            params![
                uuid_to_blob(id),
                row.from_state,
                row.to_state,
                row.slug,
                row.label,
                row.sort_order,
                now,
            ],
        )?;
        // `INSERT OR IGNORE` leaves an already-seeded row's `label` alone —
        // keep wording edits to this catalog in sync on existing installs
        // too, rather than only affecting brand-new databases.
        conn.execute(
            "UPDATE gate_criteria SET label = ?2, updated_at = ?3
             WHERE id = ?1 AND label != ?2",
            params![uuid_to_blob(id), row.label, now],
        )?;
    }
    conn.execute(
        "UPDATE gate_criteria SET active = 0, updated_at = ?1 WHERE slug = 'planning-ready.human-lookover' AND active = 1",
        params![now],
    )?;
    // The `pr` lifecycle state split `review → approved` into
    // `review → pr` and new `pr → approved` / `approved → merged` gates.
    // `INSERT OR IGNORE` above never updates an already-seeded row's
    // `from_state`/`to_state`, so installs seeded before the split need this
    // explicit backfill.
    conn.execute(
        "UPDATE gate_criteria SET to_state = 'pr', updated_at = ?1
         WHERE from_state = 'review' AND to_state = 'approved'",
        params![now],
    )?;
    // The `pr_review` state took over what `pr` gated: the criteria that
    // checked the PR's readiness now belong to `pr_review → approved`, and
    // `pr → pr_review` is new. Same backfill reason as above.
    conn.execute(
        "UPDATE gate_criteria SET from_state = 'pr_review', updated_at = ?1
         WHERE from_state = 'pr' AND to_state = 'approved'",
        params![now],
    )?;
    // The `pr_draft` state took over what `pr` gated: the criteria that check
    // the PR is out of draft with a reviewer now belong to
    // `pr_draft → pr_review`, and `pr → pr_draft` is new. Same backfill
    // reason as above.
    conn.execute(
        "UPDATE gate_criteria SET from_state = 'pr_draft', updated_at = ?1
         WHERE from_state = 'pr' AND to_state = 'pr_review'",
        params![now],
    )?;
    // A gate never runs an agent (`doc/lifecycle/phase-agents.md`): every
    // criterion the app does not answer itself is retired, and every one it
    // does is active.
    let derived = crate::outline::repos::gate::DERIVED_CRITERION_SLUGS;
    let placeholders = (0..derived.len())
        .map(|i| format!("?{}", i + 2))
        .collect::<Vec<_>>()
        .join(", ");
    let mut values: Vec<rusqlite::types::Value> = vec![now.into()];
    values.extend(derived.iter().map(|slug| rusqlite::types::Value::from(slug.to_string())));
    conn.execute(
        &format!(
            "UPDATE gate_criteria SET active = CASE WHEN slug IN ({placeholders}) THEN 1 ELSE 0 END,
                                      updated_at = ?1
             WHERE active != CASE WHEN slug IN ({placeholders}) THEN 1 ELSE 0 END"
        ),
        rusqlite::params_from_iter(values),
    )?;
    Ok(())
}
