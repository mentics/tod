//! `journey_changes`: a flat feed of every row change on a node, fed by
//! `AFTER INSERT/UPDATE/DELETE` triggers on the tables listed below. This is
//! the source the journey change-feed thread (`tod_core::journey::changes`)
//! reads to record `DataChanged` / `Transition` / `Milestone` journey events
//! (`doc/journeys/spec.md`, `doc/journeys/implementation-plan.md` step 2).
//!
//! # Which tables get a trigger, and why
//!
//! The rule from the plan is to include every table with a `node_id` column
//! by default; a table left out needs a reason here.
//!
//! Included:
//! - `nodes` (the node's own `id` stands in for `node_id`)
//! - `node_lifecycle` (records `old_state`/`new_state`; the only table that
//!   populates those columns)
//! - `node_capabilities`, `capability_archives`
//! - `outline_entries` (parent/list/ordinal moves)
//! - `node_obligations`
//! - `node_extra_content`
//! - `node_fields`, `node_tags`
//! - `node_media_links`
//! - `node_gate_evaluations`
//! - `node_plan_steps`
//! - `node_generator_config`
//! - `node_files`, `node_agent`
//! - `obligation_verdicts` (`tod_store::verification`; insert-only, the
//!   history is append-only)
//! - `review_findings` (`tod_store::review`)
//! - `node_subtree_archives` (insert-only; `root_node_id` stands in for
//!   `node_id`)
//! - `decisions` (`tod_store::decisions`) and `decision_answers`
//!   (insert-only; joins to `decisions` for its `node_id`, since a decision
//!   never moves nodes). Both tables were added after the schema epoch
//!   `create_triggers_sql` above is seeded at, so their triggers are created
//!   by [`decisions_triggers_sql`] instead, run by the same migration step
//!   that creates the tables.
//! - `node_requests` (`tod_store::node_requests`), created by
//!   [`node_requests_triggers_sql`] (same shape as `waits`).
//! - `run_state` (`tod_store::run_state`), created by
//!   [`run_state_triggers_sql`] (same shape as `cloud_nodes`).
//! - `incident_nodes` (`tod_store::incidents`, machine-local), by
//!   [`incident_nodes_triggers_sql`]; `incidents` and `incident_sightings`
//!   have no node and are left out. `incident_sighting_log`
//!   (`tod_store::incident_misses`) has a `node_id` but is left out on
//!   purpose: a machine-local, pruned diagnostic with a row per failure the
//!   classifier sees (`work` ones included), read only by the classifier-miss
//!   statistic; per-row journey events would be noise and carry raw error
//!   text, and the incidents it leads to are journaled through
//!   `incident_nodes`.
//! - `item_links` (`tod_store::relationships`, machine-local), created by
//!   [`item_links_triggers_sql`]: one row for each item a link joins.
//! - `node_problems` (`tod_store::node_problems`, machine-local), created by
//!   [`node_problems_triggers_sql`] in the v94 migration.
//! - `waits` (`tod_store::waits`), created by [`waits_triggers_sql`] in the
//!   v67 migration for the same reason.
//! - `cloud_nodes` (`tod_store::cloud_nodes`), created by
//!   [`cloud_nodes_triggers_sql`] in the v68 migration.
//! - `request_feedback` (`tod_store::request_feedback`; `doc/ui/task-panel.md`
//!   "Shouldn't have asked") — same story: added after the epoch, so its
//!   trigger is created by [`request_feedback_triggers_sql`] in the v72
//!   migration step that creates the table.
//! - `phase_events` (`tod_store::phase`; insert-only, the log is
//!   append-only), created by [`phase_events_triggers_sql`] in the v74
//!   migration step that creates the table.
//! - `review_coverage` (`tod_store::review::coverage`; insert-only, the
//!   record is append-only), created by [`review_coverage_triggers_sql`] in
//!   the v99 migration.
//! - `node_send_backs` (`tod_store::send_back`; inserted, and updated when a
//!   dispute is resolved), created by [`send_backs_triggers_sql`] in the v103
//!   migration step that creates the table.
//! - `node_guidance`, `node_guidance_runs` (`tod_store::guidance`, the
//!   project guidance selected for each node and the runs that selected
//!   it), created by [`guidance_triggers_sql`] in the v104 migration.
//! - `node_blocks` (`tod_store::node_blocks`, a node blocked on another),
//!   created by [`node_blocks_triggers_sql`] in the v125 migration.
//! - `node_suggestions` (`tod_store::suggestions`, out-of-scope work filed on
//!   a node), created by [`suggestions_triggers_sql`] in the v109 migration.
//! - `node_quick_fixes` (`tod_store::quick_fixes`, each quick-fix attempt on a
//!   failing check), created by [`quick_fixes_triggers_sql`] in the v110
//!   migration.
//! - `improvement_lessons` (`tod_store::lessons`, what a closed request or a
//!   send-back taught), created by [`lessons_triggers_sql`] in the v112
//!   migration.
//! - `node_files_locations` (`tod_store::fleet::repos::files_location`, the
//!   worktree or sandbox made for each node), created by
//!   [`files_locations_triggers_sql`] in the v75 migration.
//! - `pr_pushes` (`tod_store::pr_pushes`, each head a node's pull request
//!   was seen at; insert-only), created by [`pr_pushes_triggers_sql`] in the
//!   v102 migration.
//!
//! Deliberately excluded, with reasons:
//! - `node_plan_step_deps`, `node_plan_step_obligations`, `node_plan_step_notes`
//!   — keyed by `step_id`, not `node_id`; the owning plan step's own row
//!   already produces a change, and resolving the node for these would need
//!   a join the trigger can't do cheaply. A step's dependency/obligation/note
//!   edits are not surfaced as their own journey rows.
//! - `node_references`, `node_references_dirty` — a derived cache rebuilt
//!   from obligation text (`outline::references`), not itself authored data.
//! - `node_activity` (`crate::activity`) — lease bookkeeping refreshed every
//!   few seconds while a node is processed: high-frequency and about whether
//!   something is alive, not a change to the node.
//! - `check_runs` (`crate::check_runs`) — the latest result of each gate check,
//!   machine-local; its output may hold source text, and the gate's own
//!   result already journals pass or fail.
//! - `node_branch_starts` (`crate::branch_starts`) — the commit a node's branch
//!   was born at, read off a checkout when tod makes it: machine-local derived
//!   data the lost-work rule reads, not an edit anyone made.
//! - `node_worked` (`crate::branch_starts`) — a sticky, machine-local mark that
//!   a node's plan steps have been past `ready`, kept so the lost-work rule
//!   knows a checkout is not the node's first; derived from step changes that
//!   are journaled themselves, and never synced.
//! - `generator_refreshes_here` (`crate::generator_refreshes`) — which refreshes
//!   this machine has running; the status they go with is journaled.
//! - `gate_criteria` — a global catalog with no `node_id`.
//! - `incoming_changes` — a queue over changes that are already journaled at
//!   their source; recording it too would double-count the same edit.
//! - `lifecycle_baselines` — the app's own comparison snapshot for
//!   `lifecycle_validity`, not a fact the user changed.
//! - `drafting_dumps`, `drafting_choices`, `drafting_summaries` — the
//!   drafting flow this replaced (CLAUDE.md: "Drafting ... is gone").
//! - every `conversation_*` table — conversations are recorded through the
//!   driver instead (step 3 of the plan).
//! - `sync_changes`, `sync_state` (`crate::sync`) — a log about other
//!   tables' rows (with its own triggers), not data the user changed.
//! - fleet run-tracking tables (`agent_configs`, `agent_runs`,
//!   `shell_sessions`, `notifications`, `notification_agents`,
//!   `transcript_turns`, `tasks`) — the fleet concept is being deprecated
//!   (see project memory) and these describe how an agent process is
//!   running, not a change to the node's content; the corresponding
//!   node-visible state (lifecycle, obligations, plan, capabilities) is
//!   already covered above.

use anyhow::Result;
use rusqlite::Connection;
use uuid::Uuid;

use crate::outline::uuid_blob::blob_to_uuid_sql;

/// SQL shared by every trigger: the current time as milliseconds since the
/// epoch, stored as text (`journey_changes.at` is `TEXT`).
const NOW: &str = "CAST(CAST((julianday('now') - 2440587.5) * 86400000.0 AS INTEGER) AS TEXT)";

pub const CREATE_JOURNEY_CHANGES: &str = "
CREATE TABLE IF NOT EXISTS journey_changes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    node_id    BLOB NOT NULL,
    tbl        TEXT NOT NULL,
    row_id     TEXT NOT NULL,
    op         TEXT NOT NULL CHECK (op IN ('insert', 'update', 'delete')),
    old_state  TEXT,
    new_state  TEXT,
    at         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_journey_changes_node ON journey_changes(node_id, id);
";

/// One `AFTER INSERT/UPDATE/DELETE` trigger per (table, op), each simply
/// appending to `journey_changes`. `node_lifecycle` is the only table that
/// fills `old_state`/`new_state`.
pub fn create_triggers_sql() -> String {
    let mut sql = String::new();

    // nodes: the node's own id is the node_id.
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_nodes_insert AFTER INSERT ON nodes BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.id, 'nodes', hex(NEW.id), 'insert', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_nodes_update AFTER UPDATE ON nodes BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.id, 'nodes', hex(NEW.id), 'update', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_nodes_delete AFTER DELETE ON nodes BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (OLD.id, 'nodes', hex(OLD.id), 'delete', {NOW});
        END;
        "
    ));

    // node_lifecycle: the only table recording old_state/new_state.
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_lifecycle_insert AFTER INSERT ON node_lifecycle BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, old_state, new_state, at)
            VALUES (NEW.node_id, 'node_lifecycle', hex(NEW.node_id), 'insert', NULL, NEW.state, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_lifecycle_update AFTER UPDATE ON node_lifecycle
        WHEN OLD.state IS NOT NEW.state BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, old_state, new_state, at)
            VALUES (NEW.node_id, 'node_lifecycle', hex(NEW.node_id), 'update', OLD.state, NEW.state, {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_lifecycle_delete AFTER DELETE ON node_lifecycle BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, old_state, new_state, at)
            VALUES (OLD.node_id, 'node_lifecycle', hex(OLD.node_id), 'delete', OLD.state, NULL, {NOW});
        END;
        "
    ));

    // Simple (node_id, id) tables: one row_id column, standard node_id.
    for table in [
        "node_obligations",
        "node_extra_content",
        "node_plan_steps",
    ] {
        sql.push_str(&simple_id_triggers(table));
    }

    // Tables whose primary key *is* node_id (one row per node): row_id is
    // just the node id.
    for table in ["node_fields", "node_tags", "node_generator_config", "node_files", "node_agent"] {
        sql.push_str(&node_keyed_triggers(table));
    }

    // node_capabilities: composite PK (node_id, capability).
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_capabilities_insert AFTER INSERT ON node_capabilities BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'node_capabilities', hex(NEW.node_id) || ':' || NEW.capability, 'insert', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_capabilities_update AFTER UPDATE ON node_capabilities BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'node_capabilities', hex(NEW.node_id) || ':' || NEW.capability, 'update', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_capabilities_delete AFTER DELETE ON node_capabilities BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (OLD.node_id, 'node_capabilities', hex(OLD.node_id) || ':' || OLD.capability, 'delete', {NOW});
        END;
        "
    ));

    // capability_archives: insert-only (archives are never updated/deleted).
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_capability_archives_insert AFTER INSERT ON capability_archives BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'capability_archives', hex(NEW.id), 'insert', {NOW});
        END;
        "
    ));

    // outline_entries: PK is node_id.
    sql.push_str(&node_keyed_triggers("outline_entries"));

    // node_media_links: composite PK (node_id, media_id, role).
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_media_links_insert AFTER INSERT ON node_media_links BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'node_media_links', hex(NEW.node_id) || ':' || hex(NEW.media_id) || ':' || NEW.role, 'insert', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_media_links_update AFTER UPDATE ON node_media_links BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'node_media_links', hex(NEW.node_id) || ':' || hex(NEW.media_id) || ':' || NEW.role, 'update', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_media_links_delete AFTER DELETE ON node_media_links BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (OLD.node_id, 'node_media_links', hex(OLD.node_id) || ':' || hex(OLD.media_id) || ':' || OLD.role, 'delete', {NOW});
        END;
        "
    ));

    // node_gate_evaluations: composite PK (node_id, criterion_id).
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_gate_evaluations_insert AFTER INSERT ON node_gate_evaluations BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'node_gate_evaluations', hex(NEW.node_id) || ':' || hex(NEW.criterion_id), 'insert', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_gate_evaluations_update AFTER UPDATE ON node_gate_evaluations BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'node_gate_evaluations', hex(NEW.node_id) || ':' || hex(NEW.criterion_id), 'update', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_gate_evaluations_delete AFTER DELETE ON node_gate_evaluations BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (OLD.node_id, 'node_gate_evaluations', hex(OLD.node_id) || ':' || hex(OLD.criterion_id), 'delete', {NOW});
        END;
        "
    ));

    // obligation_verdicts: append-only history; insert-only trigger. Row id
    // is an autoincrement integer.
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_obligation_verdicts_insert AFTER INSERT ON obligation_verdicts BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'obligation_verdicts', CAST(NEW.id AS TEXT), 'insert', {NOW});
        END;
        "
    ));

    // review_findings: BLOB id, node-scoped, can be updated (status/response).
    sql.push_str(&simple_id_triggers("review_findings"));

    // node_subtree_archives: insert-only; root_node_id stands in for node_id.
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_subtree_archives_insert AFTER INSERT ON node_subtree_archives BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.root_node_id, 'node_subtree_archives', hex(NEW.id), 'insert', {NOW});
        END;
        "
    ));

    sql
}

/// Triggers for `decisions` (simple `(id, node_id)` shape, can be updated —
/// answering flips `status`) and `decision_answers` (insert-only, append-only
/// by design, keyed by `decision_id` rather than `node_id`; the trigger joins
/// to `decisions` to find the node).
pub fn decisions_triggers_sql() -> String {
    let mut sql = simple_id_triggers("decisions");
    sql.push_str(&format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_decision_answers_insert AFTER INSERT ON decision_answers BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            SELECT decisions.node_id, 'decision_answers', CAST(NEW.id AS TEXT), 'insert', {NOW}
            FROM decisions WHERE decisions.id = NEW.decision_id;
        END;
        "
    ));
    sql
}

/// Triggers for `waits` (simple `(id, node_id)` shape; state and due time
/// are updated).
pub fn waits_triggers_sql() -> String {
    simple_id_triggers("waits")
}

/// Triggers for `node_requests` (explicit user requests to a node; consuming
/// one is an update).
pub fn node_requests_triggers_sql() -> String {
    simple_id_triggers("node_requests")
}

/// Triggers for `pr_pushes` (each head a node's pull request was seen at).
pub fn pr_pushes_triggers_sql() -> String {
    simple_id_triggers("pr_pushes")
}

/// Triggers for `run_state` (one row per node, keyed by `node_id`).
pub fn run_state_triggers_sql() -> String {
    node_keyed_triggers("run_state")
}

/// Triggers for `node_events` (webhook events routed to a node).
pub fn node_events_triggers_sql() -> String {
    simple_id_triggers("node_events")
}

/// Triggers for `cloud_nodes` (one row per node, keyed by `node_id`).
pub fn cloud_nodes_triggers_sql() -> String {
    node_keyed_triggers("cloud_nodes")
}

/// Triggers for `node_problems` (one row per (node, kind): the row id is the
/// node id and the kind).
pub fn node_problems_triggers_sql() -> String {
    let t = "node_problems";
    let mut sql = String::new();
    for (op, event, rec) in [("insert", "INSERT", "NEW"), ("update", "UPDATE", "NEW"), ("delete", "DELETE", "OLD")] {
        sql.push_str(&format!(
            "
        CREATE TRIGGER IF NOT EXISTS trg_journey_{t}_{op} AFTER {event} ON {t} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES ({rec}.node_id, '{t}', hex({rec}.node_id) || ':' || {rec}.kind, '{op}', {NOW});
        END;
        "
        ));
    }
    sql
}

/// Triggers for `incident_nodes` (one row per (incident, node): the row id is
/// both ids). `incidents` itself has no node and is not journaled: what an
/// incident does to a node is this row, and its request is a decision.
pub fn incident_nodes_triggers_sql() -> String {
    let t = "incident_nodes";
    let mut sql = String::new();
    for (op, event, rec) in [("insert", "INSERT", "NEW"), ("update", "UPDATE", "NEW"), ("delete", "DELETE", "OLD")] {
        sql.push_str(&format!(
            "
        CREATE TRIGGER IF NOT EXISTS trg_journey_{t}_{op} AFTER {event} ON {t} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES ({rec}.node_id, '{t}', hex({rec}.incident_id) || ':' || hex({rec}.node_id), '{op}', {NOW});
        END;
        "
        ));
    }
    sql
}

/// Triggers for `node_deferrals` (one row per node, keyed by `node_id`).
pub fn deferrals_triggers_sql() -> String {
    node_keyed_triggers("node_deferrals")
}

/// Triggers for `item_links` (`tod_store::relationships`, machine-local): a
/// link is a change to both items it joins, so each of its writes is
/// recorded once for the `from` item and once for the `to` item. The row id is
/// the link's id.
pub fn item_links_triggers_sql() -> String {
    let t = "item_links";
    let mut sql = String::new();
    for (op, event, rec) in [("insert", "INSERT", "NEW"), ("update", "UPDATE", "NEW"), ("delete", "DELETE", "OLD")] {
        sql.push_str(&format!(
            "
        CREATE TRIGGER IF NOT EXISTS trg_journey_{t}_{op} AFTER {event} ON {t} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES ({rec}.from_node, '{t}', hex({rec}.id), '{op}', {NOW});
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES ({rec}.to_node, '{t}', hex({rec}.id), '{op}', {NOW});
        END;
        "
        ));
    }
    sql
}

/// Triggers for `node_chosen_obligations` (`tod_store::implements`; one row per
/// obligation a task chose, journaled for the task). `obligation_revisions` is
/// left out: every row is derived by trigger from a `node_obligations` write,
/// which is already journaled, so a revision adds nothing the journey lacks.
pub fn chosen_obligations_triggers_sql() -> String {
    let t = "node_chosen_obligations";
    let mut sql = String::new();
    for (op, event, rec) in [("insert", "INSERT", "NEW"), ("update", "UPDATE", "NEW"), ("delete", "DELETE", "OLD")] {
        sql.push_str(&format!(
            "
        CREATE TRIGGER IF NOT EXISTS trg_journey_{t}_{op} AFTER {event} ON {t} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES ({rec}.node_id, '{t}', hex({rec}.id), '{op}', {NOW});
        END;
        "
        ));
    }
    sql
}

/// Triggers for `node_environment` (one row per node).
pub fn environment_triggers_sql() -> String {
    node_keyed_triggers("node_environment")
}

/// Triggers for `node_lifecycle_config` (one row per node).
pub fn lifecycle_config_triggers_sql() -> String {
    node_keyed_triggers("node_lifecycle_config")
}

/// Triggers for `node_groups` (one row per node).
pub fn groups_triggers_sql() -> String {
    node_keyed_triggers("node_groups")
}

/// Triggers for `node_files_locations` (one row per node).
///
/// An update that changes only `used_at` (stamped by every launch, shell,
/// editor and run: [`crate::fleet::provision::resolve_launch_cwd`]) is not
/// journaled: it is bookkeeping, and would be a row per launch.
pub fn files_locations_triggers_sql() -> String {
    let changed = [
        "source_node_id", "recipe", "repo", "container", "worktree_path", "worktree_lease_id",
        "worktree_lease_holder", "sandbox", "created_at", "updated_at", "creds_synced_at",
    ]
    .iter()
    .map(|c| format!("OLD.{c} IS NOT NEW.{c}"))
    .collect::<Vec<_>>()
    .join(" OR ");
    node_keyed_triggers("node_files_locations").replace(
        "AFTER UPDATE ON node_files_locations BEGIN",
        &format!("AFTER UPDATE ON node_files_locations WHEN {changed} BEGIN"),
    )
}

/// Triggers for `request_feedback` (simple `(id, node_id)` shape, can be
/// updated — adding a note or switching the verdict).
pub fn request_feedback_triggers_sql() -> String {
    simple_id_triggers("request_feedback")
}

/// Trigger for `phase_events` (`crate::phase`): append-only, so insert
/// only.
pub fn phase_events_triggers_sql() -> String {
    format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_phase_events_insert AFTER INSERT ON phase_events BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'phase_events', hex(NEW.id), 'insert', {NOW});
        END;
        "
    )
}

/// Trigger for `review_coverage` (`crate::review::coverage`): append-only,
/// so insert only.
pub fn review_coverage_triggers_sql() -> String {
    format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_review_coverage_insert AFTER INSERT ON review_coverage BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'review_coverage', hex(NEW.id), 'insert', {NOW});
        END;
        "
    )
}

/// Triggers for `node_send_backs` (`crate::send_back`): rows are inserted,
/// and a dispute's resolution is written onto its row (schema v108).
pub fn send_backs_triggers_sql() -> String {
    format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_send_backs_insert AFTER INSERT ON node_send_backs BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'node_send_backs', hex(NEW.id), 'insert', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_node_send_backs_update AFTER UPDATE ON node_send_backs BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, 'node_send_backs', hex(NEW.id), 'update', {NOW});
        END;
        "
    )
}

/// Triggers for `node_guidance` and `node_guidance_runs`
/// (`crate::guidance`): both `(id, node_id)` rows that are updated in place
/// (selected again, removed, a run finished).
pub fn guidance_triggers_sql() -> String {
    format!("{}{}", simple_id_triggers("node_guidance"), simple_id_triggers("node_guidance_runs"))
}

/// Triggers for `node_suggestions` (`crate::suggestions`): rows updated in
/// place (duplicates found, accepted, dismissed).
pub fn suggestions_triggers_sql() -> String {
    simple_id_triggers("node_suggestions")
}

/// Triggers for `draft_briefs` (`crate::draft_briefs`): rows only inserted.
pub fn draft_briefs_triggers_sql() -> String {
    simple_id_triggers("draft_briefs")
}

/// Triggers for `node_blocks` (`crate::node_blocks`): rows updated in place
/// (cleared).
pub fn node_blocks_triggers_sql() -> String {
    simple_id_triggers("node_blocks")
}

/// Triggers for `node_quick_fixes` (`crate::quick_fixes`): attempts updated in
/// place (the session started, the outcome known).
pub fn quick_fixes_triggers_sql() -> String {
    simple_id_triggers("node_quick_fixes")
}

/// Triggers for `improvement_lessons` (`crate::lessons`): rows updated in
/// place (grouped, applied, declined).
pub fn lessons_triggers_sql() -> String {
    simple_id_triggers("improvement_lessons")
}

/// Misses ascribed to the steps that reviewed a lesson's evidence.
pub fn lesson_misses_triggers_sql() -> String {
    simple_id_triggers("lesson_misses")
}

/// Outside findings and their source read outcomes, journaled by node.
pub fn patterns_triggers_sql() -> String {
    format!(
        "CREATE TRIGGER IF NOT EXISTS trg_journey_improvement_patterns_update
         AFTER UPDATE ON improvement_patterns BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            SELECT DISTINCT node_id, 'improvement_patterns', hex(NEW.id), 'update', {NOW}
            FROM improvement_lessons WHERE pattern_id = NEW.id;
         END;
         CREATE TRIGGER IF NOT EXISTS trg_journey_improvement_patterns_delete
         BEFORE DELETE ON improvement_patterns BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            SELECT DISTINCT node_id, 'improvement_patterns', hex(OLD.id), 'delete', {NOW}
            FROM improvement_lessons WHERE pattern_id = OLD.id;
         END;"
    )
}

pub fn improvement_import_triggers_sql() -> String {
    simple_id_triggers("improvement_import_artifacts")
}

pub fn improvement_audit_triggers_sql() -> String {
    simple_id_triggers("improvement_audit_events")
}

pub fn overlay_proposal_triggers_sql() -> String {
    simple_id_triggers("overlay_proposals")
}

pub fn overlay_review_triggers_sql() -> String {
    node_keyed_triggers("overlay_reviews")
}

pub fn improvement_run_triggers_sql() -> String {
    optional_node_triggers("improvement_run_units")
}

pub fn urgent_lesson_triggers_sql() -> String {
    simple_id_triggers("urgent_lesson_requests")
}

pub fn improvement_case_triggers_sql() -> String {
    simple_id_triggers("improvement_cases")
}

pub fn improvement_change_triggers_sql() -> String {
    simple_id_triggers("improvement_changes")
}

pub fn pattern_run_triggers_sql() -> String {
    node_keyed_triggers("improvement_review_runs")
}

pub fn session_profile_triggers_sql() -> String {
    optional_node_triggers("session_profiles")
}

pub fn efficiency_triggers_sql() -> String {
    format!("{}{}", optional_node_triggers("session_lookups"), format!("{}{}", simple_id_triggers("efficiency_cases"), simple_id_triggers("efficiency_reads")))
}

fn optional_node_triggers(table: &str) -> String {
    format!(
        "CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_insert AFTER INSERT ON {table}
         WHEN NEW.node_id IS NOT NULL BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, '{table}', hex(NEW.id), 'insert', {NOW});
         END;
         CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_update AFTER UPDATE ON {table}
         WHEN NEW.node_id IS NOT NULL BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, '{table}', hex(NEW.id), 'update', {NOW});
         END;
         CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_delete AFTER DELETE ON {table}
         WHEN OLD.node_id IS NOT NULL BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (OLD.node_id, '{table}', hex(OLD.id), 'delete', {NOW});
         END;"
    )
}

pub fn attribution_batch_triggers_sql() -> String {
    simple_id_triggers("attribution_batches")
}

pub fn review_capture_triggers_sql() -> String {
    ["review_turn_heads", "review_rejections", "review_stays"]
        .into_iter().map(simple_id_triggers).collect()
}

pub fn outside_findings_triggers_sql() -> String {
    format!("{}{}", simple_id_triggers("outside_findings"), simple_id_triggers("outside_finding_checks"))
}

/// Triggers for a table shaped `(id BLOB PRIMARY KEY, node_id BLOB, ...)`.
fn simple_id_triggers(table: &str) -> String {
    format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_insert AFTER INSERT ON {table} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, '{table}', hex(NEW.id), 'insert', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_update AFTER UPDATE ON {table} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, '{table}', hex(NEW.id), 'update', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_delete AFTER DELETE ON {table} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (OLD.node_id, '{table}', hex(OLD.id), 'delete', {NOW});
        END;
        "
    )
}

/// Triggers for a table whose primary key is `node_id` itself (one row per
/// node): the row id is the node id.
fn node_keyed_triggers(table: &str) -> String {
    format!(
        "
        CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_insert AFTER INSERT ON {table} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, '{table}', hex(NEW.node_id), 'insert', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_update AFTER UPDATE ON {table} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (NEW.node_id, '{table}', hex(NEW.node_id), 'update', {NOW});
        END;
        CREATE TRIGGER IF NOT EXISTS trg_journey_{table}_delete AFTER DELETE ON {table} BEGIN
            INSERT INTO journey_changes (node_id, tbl, row_id, op, at)
            VALUES (OLD.node_id, '{table}', hex(OLD.node_id), 'delete', {NOW});
        END;
        "
    )
}

/// One `journey_changes` row, as read back for the change-feed thread.
#[derive(Debug, Clone)]
pub struct ChangeRow {
    pub id: i64,
    pub node_id: Uuid,
    pub table: String,
    pub row_id: String,
    pub op: String,
    pub old_state: Option<String>,
    pub new_state: Option<String>,
    pub at: String,
}

/// Every `journey_changes` row with `id > after_id`, oldest first. Read-only:
/// callers pass the projection's read connection.
pub fn changes_after(conn: &Connection, after_id: i64) -> Result<Vec<ChangeRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, node_id, tbl, row_id, op, old_state, new_state, at
         FROM journey_changes WHERE id > ?1 ORDER BY id ASC",
    )?;
    let rows = stmt
        .query_map([after_id], |row| {
            Ok(ChangeRow {
                id: row.get(0)?,
                node_id: blob_to_uuid_sql(&row.get::<_, Vec<u8>>(1)?)?,
                table: row.get(2)?,
                row_id: row.get(3)?,
                op: row.get(4)?,
                old_state: row.get(5)?,
                new_state: row.get(6)?,
                at: row.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Deletes every `journey_changes` row with `id <= through_id`, once the
/// change-feed thread has recorded it. Runs on the writer connection.
pub fn prune_through(conn: &Connection, through_id: i64) -> Result<()> {
    conn.execute("DELETE FROM journey_changes WHERE id <= ?1", [through_id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::FleetStore;
    use crate::outline::{Capability, CreatePosition, KIND_REQUIREMENT, OutlineMutation};

    fn fixture() -> (std::path::PathBuf, FleetStore, uuid::Uuid) {
        let root = tod_test_util::scratch_dir(format!("tod-journey-changes-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let fleet = FleetStore::open(&root).unwrap();
        fleet
            .enqueue_outline(OutlineMutation::CreateList {
                slug: "t".into(),
                title: "T".into(),
            })
            .unwrap();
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
        (root, fleet, node)
    }

    fn changes_for(fleet: &FleetStore, node: Uuid, table: &str) -> Vec<ChangeRow> {
        let guard = fleet.projection();
        let projection = guard.lock().unwrap();
        let conn = projection.connection();
        changes_after(&conn, 0)
            .unwrap()
            .into_iter()
            .filter(|c| c.node_id == node && c.table == table)
            .collect()
    }

    /// `used_at` is bookkeeping stamped by every launch: updating only it adds
    /// no change row, while a real change to the location still does.
    #[test]
    fn a_used_at_only_update_of_a_files_location_is_not_journaled() {
        use crate::fleet::{FleetMutation, repos::files_location::FilesLocation};
        let (root, fleet, node) = fixture();
        let id = node.to_string();
        let mut location = FilesLocation {
            node_id: id.clone(),
            source_node_id: id.clone(),
            recipe: "r".into(),
            repo: Some("/repo".into()),
            container: None,
            worktree_path: Some("/wt/a".into()),
            worktree_lease_id: None,
            worktree_lease_holder: None,
            sandbox: None,
            created_at: 0,
        };
        fleet.enqueue(FleetMutation::RecordFilesLocation { location: location.clone() }).unwrap();
        fleet.writer().flush().unwrap();
        let ops = |fleet: &FleetStore| -> Vec<String> {
            changes_for(fleet, node, "node_files_locations").into_iter().map(|r| r.op).collect()
        };
        assert_eq!(ops(&fleet), ["insert"]);
        fleet.enqueue(FleetMutation::MarkFilesUsed { node_id: id.clone(), at: i64::MAX / 2 }).unwrap();
        fleet.writer().flush().unwrap();
        assert_eq!(ops(&fleet), ["insert"], "a use is not a change");
        location.worktree_path = Some("/wt/b".into());
        fleet.enqueue(FleetMutation::RecordFilesLocation { location }).unwrap();
        fleet.writer().flush().unwrap();
        assert_eq!(ops(&fleet), ["insert", "update"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn nodes_insert_produces_a_change_row() {
        let (root, fleet, node) = fixture();
        let rows = changes_for(&fleet, node, "nodes");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].op, "insert");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn obligation_insert_update_delete_each_produce_a_row() {
        let (root, fleet, node) = fixture();
        fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::Spec],
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        let obligation_id = Uuid::new_v4();
        fleet
            .enqueue_outline(OutlineMutation::CreateObligation {
                obligation_id: Some(obligation_id),
                node_id: node,
                kind: KIND_REQUIREMENT.into(),
                after_id: None,
                before: false,
                section: None,
                body: "must do the thing".into(),
                phase: "requirements".into(),
            })
            .unwrap();
        fleet
            .enqueue_outline(OutlineMutation::UpdateObligationBody {
                obligation_id,
                body: "must do the other thing".into(),
            })
            .unwrap();
        fleet
            .enqueue_outline(OutlineMutation::DeleteObligation { obligation_id })
            .unwrap();

        let rows = changes_for(&fleet, node, "node_obligations");
        let ops: Vec<&str> = rows.iter().map(|r| r.op.as_str()).collect();
        assert!(ops.contains(&"insert"), "{ops:?}");
        assert!(ops.contains(&"update"), "{ops:?}");
        assert!(ops.contains(&"delete"), "{ops:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn node_lifecycle_records_old_and_new_state() {
        let (root, fleet, node) = fixture();
        fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::Lifecycle],
            })
            .unwrap();
        fleet.writer().flush().unwrap();
        fleet
            .enqueue_outline(OutlineMutation::SetLifecycle {
                node_id: node,
                state: "design".into(),
            })
            .unwrap();

        let rows = changes_for(&fleet, node, "node_lifecycle");
        let transition = rows
            .iter()
            .find(|r| r.op == "update" && r.new_state.as_deref() == Some("design"))
            .expect("a transition to design");
        assert_eq!(transition.old_state.as_deref(), Some("proposed"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn capability_enable_produces_a_row() {
        let (root, fleet, node) = fixture();
        fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities {
                node_id: node,
                capabilities: vec![Capability::Tags],
            })
            .unwrap();
        fleet.writer().flush().unwrap();

        let rows = changes_for(&fleet, node, "node_capabilities");
        assert!(!rows.is_empty());
        assert_eq!(rows[0].op, "insert");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn prune_through_removes_old_rows() {
        let (root, fleet, node) = fixture();
        let before = {
            let guard = fleet.projection();
            let projection = guard.lock().unwrap();
            let conn = projection.connection();
            changes_after(&conn, 0).unwrap()
        };
        assert!(!before.is_empty());
        let last_id = before.last().unwrap().id;

        {
            let db_path = fleet.paths().db().to_path_buf();
            let conn = Connection::open(&db_path).unwrap();
            prune_through(&conn, last_id).unwrap();
        }

        let after = changes_for(&fleet, node, "nodes");
        assert!(after.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }
}
