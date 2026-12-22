//! Outline mutations executed by the fleet writer.

use crate::outline::DisplayTitle as _;
use crate::outline::file_refs::check_file_references;
use crate::outline::repos::gate::GateRepo;
use crate::outline::repos::generator::GeneratorRepo;
use crate::outline::repos::obligations::{KIND_CONSTRAINT, KIND_REQUIREMENT, ObligationRepo};
use crate::outline::repos::plan_steps::PlanStepRepo;
use crate::outline::repos::{ListRepo, NodeRepo, OutlineRepo};
use crate::outline::types::{Capability, EXTRA_CONTENT_DETAILS, OutlineEntry};
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CreatePosition {
    Below,
    Child,
    Above,
}

/// What a [`OutlineMutation::PlaceNode`] does about the node's Agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PlaceAgent {
    #[default]
    Leave,
    /// When the move would leave a task here with no agent (it inherits one
    /// from an item it leaves), turn Agent on for the node with those settings.
    Keep,
    /// Undo a move that did: turn it off again.
    Drop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReorderDirection {
    Up,
    Down,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum OutlineMutation {
    CreateList {
        slug: String,
        title: String,
    },
    CreateNode {
        /// When set, the new node uses this id (UI assigns up front for reliable selection).
        node_id: Option<Uuid>,
        list_id: Uuid,
        parent_id: Option<Uuid>,
        anchor_id: Option<Uuid>,
        position: CreatePosition,
        title: String,
    },
    UpdateNodeTitle {
        node_id: Uuid,
        title: String,
    },
    SetNodeCollapsed {
        node_id: Uuid,
        collapsed: bool,
    },
    /// Create a node with what it starts with, as one step: undoing it removes
    /// all of it. The user's create, also from a ticket (`tod_core::outline_edit`).
    CreateItem {
        node_id: Uuid,
        list_id: Uuid,
        parent_id: Option<Uuid>,
        anchor_id: Option<Uuid>,
        position: CreatePosition,
        title: String,
        capabilities: Vec<Capability>,
        ticket: Option<String>,
        tags: Vec<String>,
        description: Option<String>,
    },
    ReparentNode {
        node_id: Uuid,
        parent_id: Option<Uuid>,
        ordinal: i32,
    },
    ReorderSibling {
        node_id: Uuid,
        direction: ReorderDirection,
    },
    EnableCapabilities {
        node_id: Uuid,
        capabilities: Vec<Capability>,
    },
    /// Disable a capability, archiving everything it removes; the archive
    /// id is returned for [`OutlineMutation::RestoreCapability`]. Refused
    /// while something still runs off it (a live agent, an open shell).
    DisableCapability {
        node_id: Uuid,
        capability: Capability,
    },
    /// Undo a [`OutlineMutation::DisableCapability`]: put back what its
    /// archive kept and enable the capability again.
    RestoreCapability {
        node_id: Uuid,
        capability: Capability,
        archive_id: Uuid,
    },
    /// The Agent capability's settings; `None` follows the launch role's.
    SetNodeAgent {
        node_id: Uuid,
        platform: Option<String>,
        model: Option<String>,
        effort: Option<String>,
    },
    /// The Files capability's settings: the location it uses (one of the
    /// app's, `files_places.id`; `None` picks none) and the node's branch.
    SetNodeFiles {
        node_id: Uuid,
        #[serde(default)]
        place_id: Option<String>,
        branch: Option<String>,
        #[serde(default)]
        agent_docs: Option<crate::fleet::AgentDocs>,
    },
    /// The Ticket capability's ticket (at most one; `None` clears it) and
    /// pull requests.
    SetNodeTicket {
        node_id: Uuid,
        ticket: Option<String>,
        linked_prs: Vec<String>,
    },
    /// The Tags capability's tags.
    SetNodeTags {
        node_id: Uuid,
        tags: Vec<String>,
    },
    /// The Environment capability's entries. Secrets' values are not here:
    /// they are in the credential store, so this is not recorded in a
    /// conversation's change set and reversing one cannot restore a value.
    SetNodeEnvironment {
        node_id: Uuid,
        entries: Vec<crate::environment::Entry>,
    },
    /// The Lifecycle config capability's skills by phase.
    SetNodeLifecycleConfig {
        node_id: Uuid,
        skills: crate::lifecycle_config::Skills,
    },
    /// The Lifecycle config capability's model and effort by phase.
    SetNodeLifecycleAgents {
        node_id: Uuid,
        agents: crate::lifecycle_config::Agents,
    },
    /// The Lifecycle config capability's checks (commands the gate runs) by phase.
    SetNodeLifecycleChecks {
        node_id: Uuid,
        checks: crate::lifecycle_config::Checks,
    },
    /// The Lifecycle config capability's "delete the sandbox on the final
    /// phase" choice; `None` leaves it to an ancestor.
    SetNodeLifecycleDeleteSandbox {
        node_id: Uuid,
        delete_sandbox: Option<bool>,
    },
    /// The Lifecycle config capability's "include review steps in `pr_draft`"
    /// choice; `None` leaves it to an ancestor.
    SetNodeLifecyclePrDraftReview {
        node_id: Uuid,
        pr_draft_review: Option<bool>,
    },
    /// The Groups capability's setting: group the children by lifecycle state.
    SetNodeGroups {
        node_id: Uuid,
        by_lifecycle: bool,
    },
    CreateObligation {
        obligation_id: Option<Uuid>,
        node_id: Uuid,
        kind: String,
        /// Insert after this obligation in the same kind group; `None` appends.
        after_id: Option<Uuid>,
        /// When true and `after_id` is set, insert before that item instead.
        before: bool,
        /// Section to place the new obligation in; `None` uses the implicit
        /// "no section" bucket.
        #[serde(default)]
        section: Option<String>,
        body: String,
        /// Lifecycle phase this obligation belongs to (`requirements` | `design`).
        /// Never `unknown` — that sentinel is only for pre-existing rows
        /// migrated before phase-tagging existed. `planning` is not a valid
        /// obligation phase; planning work is tracked as plan steps instead
        /// (`CreatePlanStep` etc., below).
        phase: String,
    },
    UpdateObligationBody {
        obligation_id: Uuid,
        body: String,
    },
    /// Set (or clear, with `None`) the obligation's associated visual-design
    /// mockup file path. At most one per obligation — this overwrites
    /// whatever was there before rather than adding another.
    UpdateObligationVisualDesign {
        obligation_id: Uuid,
        path: Option<String>,
    },
    /// Move one obligation into `section` (`None` = the "no section" bucket).
    UpdateObligationSection {
        obligation_id: Uuid,
        section: Option<String>,
    },
    /// Change which lifecycle phase an obligation is tagged with; `unknown` is
    /// a valid target here (unlike at creation) so a migrated row can be
    /// corrected once its origin is known, or explicitly re-marked unknown.
    UpdateObligationPhase {
        obligation_id: Uuid,
        phase: String,
    },
    /// Change the lifecycle state whose agent acts on an obligation (one of
    /// `OBLIGATION_ACTS_IN`), apart from the state it was introduced in.
    UpdateObligationActsIn {
        obligation_id: Uuid,
        acts_in: String,
        /// Why it moves. Required of a verification conversation (it is
        /// recorded with the change, in the change set); optional otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Mark an obligation code-only, with the reason it is checked in the
    /// code alone (`Some`, non-empty), or live again (`None`). Only the user
    /// and the design phase agent may (`conversation::settled`).
    UpdateObligationCodeOnly {
        obligation_id: Uuid,
        code_only: Option<String>,
    },
    /// Set who stands behind an obligation (`user`, `approved`, or `agent`):
    /// the user's "Approve" and an answer that affirms it. Never an agent's
    /// (`conversation::settled`).
    SetObligationAuthority {
        obligation_id: Uuid,
        authority: String,
    },
    /// Bulk-rename every obligation in `node_id`/`kind` whose section is
    /// `old_section` (`None` meaning the implicit "no section" bucket) to
    /// `new_section`.
    RenameObligationSection {
        node_id: Uuid,
        kind: String,
        old_section: Option<String>,
        new_section: String,
    },
    DeleteObligation {
        obligation_id: Uuid,
    },
    /// Put back the obligation row change-log entry `rev` kept: a deleted
    /// obligation returns with its id, position, and marks; an edited one gets
    /// its earlier wording, section, and marks back.
    RestoreObligation {
        rev: i64,
    },
    MoveObligation {
        obligation_id: Uuid,
        target_node_id: Uuid,
    },
    /// Remove a node and its entire subtree from the outline (archived for undo).
    DeleteNode {
        node_id: Uuid,
    },
    /// Restore a subtree from a delete archive.
    RestoreNodeSubtree {
        archive_id: Uuid,
        root_node_id: Uuid,
    },
    ReorderObligation {
        obligation_id: Uuid,
        direction: ReorderDirection,
    },
    /// Put a deleted obligation back from a conversation snapshot, with its
    /// id, at the snapshot's position (later siblings shift down).
    RestoreObligationRow {
        obligation_id: Uuid,
        snapshot: crate::conversation::EntitySnapshot,
    },
    /// Move an obligation onto `node_id` (if it is not there) and to exactly
    /// the 1-based `ordinal` within its kind.
    PlaceObligation {
        id: Uuid,
        node_id: Uuid,
        ordinal: i32,
    },
    CreatePlanStep {
        step_id: Option<Uuid>,
        node_id: Uuid,
        /// Insert after this step in display order; `None` appends.
        after_id: Option<Uuid>,
        /// When true and `after_id` is set, insert before that item instead.
        before: bool,
        body: String,
    },
    UpdatePlanStepBody {
        step_id: Uuid,
        body: String,
    },
    /// Set a step's status and its note and reason: why a `partial` or
    /// `blocked` step needs the user. Any status change replaces both; `None`
    /// clears them.
    UpdatePlanStepStatus {
        step_id: Uuid,
        status: String,
        #[serde(default)]
        note: Option<String>,
        #[serde(default, deserialize_with = "crate::conversation::lenient_reason")]
        reason: Option<crate::outline::repos::plan_steps::HandoffReason>,
    },
    /// Move a step to the lifecycle phase whose agent does it (one of
    /// `PLAN_STEP_PHASES`). Rejected if a dependency would then wait on a
    /// later phase.
    SetPlanStepPhase {
        step_id: Uuid,
        phase: String,
    },
    DeletePlanStep {
        step_id: Uuid,
    },
    ReorderPlanStep {
        step_id: Uuid,
        direction: ReorderDirection,
    },
    /// Add a `step_id` depends-on `depends_on_step_id` edge. Rejected if it
    /// would create a cycle.
    AddPlanStepDependency {
        step_id: Uuid,
        depends_on_step_id: Uuid,
    },
    RemovePlanStepDependency {
        step_id: Uuid,
        depends_on_step_id: Uuid,
    },
    LinkPlanStepObligation {
        step_id: Uuid,
        obligation_id: Uuid,
    },
    UnlinkPlanStepObligation {
        step_id: Uuid,
        obligation_id: Uuid,
    },
    /// Put a deleted plan step back from a conversation snapshot: the row
    /// (same id, status, and position), its dependencies, and its obligation
    /// links. Dependencies and links whose other end is gone are skipped.
    RestorePlanStep {
        step_id: Uuid,
        snapshot: crate::conversation::EntitySnapshot,
    },
    /// Move a plan step to exactly the 1-based `ordinal` on its node.
    PlacePlanStep {
        id: Uuid,
        ordinal: i32,
    },
    /// Move a node under `parent_id` (in its current list) to exactly the
    /// 0-based `index` among that parent's children. Unlike
    /// [`OutlineMutation::ReparentNode`], the position is an index, not a raw
    /// ordinal, so it is exact even after siblings were renumbered.
    PlaceNode {
        node_id: Uuid,
        parent_id: Option<Uuid>,
        index: i32,
        #[serde(default)]
        agent: PlaceAgent,
    },
    SetExtraContent {
        node_id: Uuid,
        content_type: String,
        body: String,
    },
    /// Manually advance (or otherwise change) a task's lifecycle state.
    SetLifecycle {
        node_id: Uuid,
        state: String,
    },
    /// [`Self::SetLifecycle`] by the user's own choice (the task panel's
    /// phase chip): the activity shows the change as theirs.
    SetLifecycleByUser {
        node_id: Uuid,
        state: String,
        /// Why, when the operator gave one (`tod-cli lifecycle set`); kept on
        /// the node's timeline entry.
        #[serde(default)]
        reason: Option<String>,
        /// The request whose answer is making this move
        /// (`tod_core::lifecycle::send_back`). A move by the user's own hand
        /// withdraws the node's pending requests that carry a move option,
        /// since they no longer describe the node; this one stays.
        #[serde(default)]
        keep_decision: Option<Uuid>,
    },
    /// Start a new stay in the node's current lifecycle state: the state is
    /// run again as if just entered (`NodeRepo::restart_stay`).
    RestartLifecycleStay {
        node_id: Uuid,
    },
    /// Persist per-criterion gate outcomes — from an agent's gate-check reply
    /// or a human's manual waive/override — and, when the check passed,
    /// advance the node's lifecycle in the same mutation.
    ApplyGateResults {
        node_id: Uuid,
        /// `(criterion_id, outcome, detail, action)` — one row per criterion.
        /// `action` is `"none"` or `"interview"` (see
        /// `tod_store::outline::repos::gate::ACTION_INTERVIEW`), persisted so
        /// a failing row's "interview would resolve this" fact survives past
        /// the reply that reported it.
        results: Vec<(Uuid, String, Option<String>, String)>,
        /// Set only when the gate check passed and lifecycle should advance.
        forward_state: Option<String>,
        /// `SOURCE_AGENT` for a gate-check reply, `SOURCE_HUMAN` for a
        /// manual waive (see `tod_store::outline::{SOURCE_AGENT, SOURCE_HUMAN}`).
        source: String,
    },

    // ── Generator mutations ─────────────────────────────────────────────
    /// Save or update the generator configuration for a node.
    SetGeneratorConfig {
        node_id: Uuid,
        data_source_type: String,
        config_json: String,
    },
    /// Delete the generator configuration (cleanup on disable).
    DeleteGeneratorConfig {
        node_id: Uuid,
    },
    /// Set a generator's quick-accept destination node and the capabilities
    /// to auto-enable on an accepted ticket's copy. Both start unset.
    SetGeneratorAcceptConfig {
        node_id: Uuid,
        destination_node_id: Option<Uuid>,
        capabilities: Vec<Capability>,
    },
    /// Quick-accept a generator-managed ticket: copy it (and its managed
    /// descendants) out to its generator's configured accept destination,
    /// following the same copy path as [`OutlineMutation::PasteManagedNodeCopy`],
    /// then enable the generator's configured accept capabilities on the
    /// new root node. A no-op if the source has no ticket or its generator
    /// has no destination configured.
    AcceptGeneratedTicket {
        source_node_id: Uuid,
        /// The UI assigns this up front so it can select the new node
        /// reliably as soon as the mutation is flushed.
        new_node_id: Uuid,
    },
    /// Create a managed node under a generator parent. `external_id` becomes
    /// its ticket, which is all that links it to its source.
    CreateManagedNode {
        node_id: Option<Uuid>,
        list_id: Uuid,
        parent_id: Uuid,
        title: String,
        external_id: String,
        tags: Vec<String>,
        body: String,
        metadata: Option<serde_json::Value>,
    },
    /// Update a managed node's fields from data source (title, tags, body, metadata).
    UpdateManagedNode {
        node_id: Uuid,
        title: String,
        tags: Vec<String>,
        body: String,
        metadata: Option<serde_json::Value>,
    },
    /// Bulk-delete managed child nodes under a generator (reconciliation or disable).
    DeleteManagedNodes {
        generator_node_id: Uuid,
    },
    /// Delete a single managed node and its managed descendants (reconciliation
    /// removal of an item no longer returned by the data source).
    DeleteManagedNode {
        node_id: Uuid,
    },
    /// Refresh a non-managed node that is a fetched ticket with fresh source
    /// data. Each field is `None` when the user has locally modified it and
    /// refresh must leave it alone.
    RefreshLinkedCopy {
        node_id: Uuid,
        title: Option<String>,
        tags: Option<Vec<String>>,
        body: Option<String>,
    },
    /// Deep-copy a managed node (and its managed descendants) out of a generator
    /// subtree into a plain, editable subtree elsewhere in the outline. Each
    /// copied node takes the source's ticket (so refreshes keep reaching it)
    /// but is no longer `managed` — title/tags/body become user-editable.
    PasteManagedNodeCopy {
        source_node_id: Uuid,
        /// The copy's id, chosen up front: only then can it be undone, or
        /// shown when it is there.
        new_node_id: Option<Uuid>,
        list_id: Uuid,
        parent_id: Option<Uuid>,
        ordinal: i32,
    },
    /// Deep-copy an ordinary node (title, details, tags, capabilities and
    /// their settings, obligations) and all its descendants to a new place in
    /// the outline. The copy is a fresh node with its own slug. See
    /// `copy_capabilities` for what it deliberately starts without.
    CopyNodeSubtree {
        source_node_id: Uuid,
        /// The copy's id, chosen up front: only then can it be undone, or
        /// shown when it is there.
        new_node_id: Option<Uuid>,
        list_id: Uuid,
        parent_id: Option<Uuid>,
        ordinal: i32,
    },
    /// Update the refresh status on a generator node.
    SetRefreshStatus {
        node_id: Uuid,
        status: String,
        error: Option<String>,
    },
}

impl OutlineMutation {
    pub fn is_immediate(&self) -> bool {
        matches!(
            self,
            OutlineMutation::CreateList { .. }
                | OutlineMutation::CreateNode { .. }
                | OutlineMutation::CreateItem { .. }
                | OutlineMutation::DisableCapability { .. }
                | OutlineMutation::RestoreCapability { .. }
                | OutlineMutation::SetNodeAgent { .. }
                | OutlineMutation::SetNodeFiles { .. }
                | OutlineMutation::SetNodeTicket { .. }
                | OutlineMutation::SetNodeTags { .. }
                | OutlineMutation::SetNodeEnvironment { .. }
                | OutlineMutation::SetNodeLifecycleConfig { .. }
                | OutlineMutation::SetNodeLifecycleDeleteSandbox { .. }
                | OutlineMutation::SetNodeGroups { .. }
                | OutlineMutation::UpdateNodeTitle { .. }
                | OutlineMutation::ReorderSibling { .. }
                | OutlineMutation::ReparentNode { .. }
                | OutlineMutation::SetNodeCollapsed { .. }
                | OutlineMutation::CreateObligation { .. }
                | OutlineMutation::UpdateObligationBody { .. }
                | OutlineMutation::UpdateObligationVisualDesign { .. }
                | OutlineMutation::UpdateObligationSection { .. }
                | OutlineMutation::UpdateObligationPhase { .. }
                | OutlineMutation::UpdateObligationActsIn { .. }
                | OutlineMutation::UpdateObligationCodeOnly { .. }
                | OutlineMutation::SetObligationAuthority { .. }
                | OutlineMutation::RenameObligationSection { .. }
                | OutlineMutation::DeleteObligation { .. }
                | OutlineMutation::RestoreObligation { .. }
                | OutlineMutation::MoveObligation { .. }
                | OutlineMutation::DeleteNode { .. }
                | OutlineMutation::RestoreNodeSubtree { .. }
                | OutlineMutation::ReorderObligation { .. }
                | OutlineMutation::RestoreObligationRow { .. }
                | OutlineMutation::PlaceObligation { .. }
                | OutlineMutation::RestorePlanStep { .. }
                | OutlineMutation::PlacePlanStep { .. }
                | OutlineMutation::PlaceNode { .. }
                | OutlineMutation::CreatePlanStep { .. }
                | OutlineMutation::UpdatePlanStepBody { .. }
                | OutlineMutation::UpdatePlanStepStatus { .. }
                | OutlineMutation::SetPlanStepPhase { .. }
                | OutlineMutation::DeletePlanStep { .. }
                | OutlineMutation::ReorderPlanStep { .. }
                | OutlineMutation::AddPlanStepDependency { .. }
                | OutlineMutation::RemovePlanStepDependency { .. }
                | OutlineMutation::LinkPlanStepObligation { .. }
                | OutlineMutation::UnlinkPlanStepObligation { .. }
                | OutlineMutation::SetExtraContent { .. }
                | OutlineMutation::SetLifecycle { .. }
                | OutlineMutation::SetLifecycleByUser { .. }
                | OutlineMutation::RestartLifecycleStay { .. }
                | OutlineMutation::ApplyGateResults { .. }
                | OutlineMutation::SetGeneratorConfig { .. }
                | OutlineMutation::DeleteGeneratorConfig { .. }
                | OutlineMutation::SetGeneratorAcceptConfig { .. }
                | OutlineMutation::AcceptGeneratedTicket { .. }
                | OutlineMutation::CreateManagedNode { .. }
                | OutlineMutation::UpdateManagedNode { .. }
                | OutlineMutation::DeleteManagedNodes { .. }
                | OutlineMutation::DeleteManagedNode { .. }
                | OutlineMutation::RefreshLinkedCopy { .. }
                | OutlineMutation::PasteManagedNodeCopy { .. }
                | OutlineMutation::CopyNodeSubtree { .. }
                | OutlineMutation::SetRefreshStatus { .. }
        )
    }

    /// When `DeleteNode` runs, the archive id is stored here for post-execute undo capture.
    /// Every write path ends by re-resolving the `[[slug]]` reference edges
    /// its row changes marked dirty, in the same transaction.
    pub fn execute(&self, conn: &Connection, media_root: &Path) -> Result<Option<uuid::Uuid>> {
        let out = self.execute_rows(conn, media_root)?;
        crate::outline::references::sync_reference_edges(conn)?;
        Ok(out)
    }

    fn execute_rows(&self, conn: &Connection, media_root: &Path) -> Result<Option<uuid::Uuid>> {
        match self {
            OutlineMutation::CreateList { slug, title } => {
                let repo = ListRepo::new(conn);
                if repo.get_by_slug(slug)?.is_none() {
                    repo.create(slug, title)?;
                }
            }
            OutlineMutation::CreateNode {
                node_id,
                list_id,
                parent_id,
                anchor_id,
                position,
                title,
            } => {
                guard_not_in_generator_subtree(conn, *parent_id)?;
                let created = create_text_node(
                    conn, *list_id, *parent_id, *anchor_id, *position, title, *node_id,
                )?;
                // Under a node that groups by lifecycle a node needs a
                // lifecycle state to be there at all.
                let parent = OutlineRepo::new(conn).get_entry(created)?.and_then(|e| e.parent_id);
                if let Some(parent) = parent
                    && crate::groups::by_lifecycle(conn, parent)?
                {
                    NodeRepo::new(conn).enable_capabilities(created, &[Capability::Lifecycle])?;
                }
            }
            OutlineMutation::CreateItem {
                node_id,
                list_id,
                parent_id,
                anchor_id,
                position,
                title,
                capabilities,
                ticket,
                tags,
                description,
            } => {
                OutlineMutation::CreateNode {
                    node_id: Some(*node_id),
                    list_id: *list_id,
                    parent_id: *parent_id,
                    anchor_id: *anchor_id,
                    position: *position,
                    title: title.clone(),
                }
                .execute_rows(conn, media_root)?;
                let mut capabilities = capabilities.clone();
                if ticket.is_some() && !capabilities.contains(&Capability::Ticket) {
                    capabilities.push(Capability::Ticket);
                }
                if !tags.is_empty() && !capabilities.contains(&Capability::Tags) {
                    capabilities.push(Capability::Tags);
                }
                if !capabilities.is_empty() {
                    NodeRepo::new(conn).enable_capabilities(*node_id, &capabilities)?;
                }
                let tasks = crate::fleet::repos::task::TaskRepo::new(conn);
                if ticket.is_some() {
                    tasks.update_ticket(&node_id.to_string(), ticket.as_deref())?;
                }
                if !tags.is_empty() {
                    tasks.update_tags(&node_id.to_string(), tags)?;
                }
                if let Some(body) = description {
                    NodeRepo::new(conn).set_extra_content(*node_id, EXTRA_CONTENT_DETAILS, body)?;
                }
            }
            OutlineMutation::UpdateNodeTitle { node_id, title } => {
                guard_not_managed(conn, *node_id)?;
                let repo = NodeRepo::new(conn);
                repo.update_title(*node_id, title)?;
                GeneratorRepo::new(conn).mark_field_modified(*node_id, "title")?;
            }
            OutlineMutation::SetNodeCollapsed { node_id, collapsed } => {
                OutlineRepo::new(conn).set_collapsed(*node_id, *collapsed)?;
            }
            OutlineMutation::ReparentNode {
                node_id,
                parent_id,
                ordinal,
            } => {
                guard_not_in_generator_subtree(conn, *parent_id)?;
                let list_id = outline_list_for_node(conn, *node_id)?;
                bump_ordinals_after(conn, list_id, *parent_id, *ordinal)?;
                OutlineRepo::new(conn).set_parent(*node_id, *parent_id, *ordinal)?;
                crate::groups::place_valid(conn, *node_id)?;
            }
            OutlineMutation::ReorderSibling { node_id, direction } => {
                reorder_sibling(conn, *node_id, *direction)?;
            }
            OutlineMutation::EnableCapabilities {
                node_id,
                capabilities,
            } => {
                guard_not_managed(conn, *node_id)?;
                NodeRepo::new(conn).enable_capabilities(*node_id, capabilities)?;
            }
            OutlineMutation::DisableCapability {
                node_id,
                capability,
            } => {
                let archive =
                    NodeRepo::new(conn).disable_capability_archive(*node_id, *capability)?;
                if *capability == Capability::Lifecycle {
                    crate::groups::place_valid(conn, *node_id)?;
                }
                return Ok(archive);
            }
            OutlineMutation::RestoreCapability {
                node_id,
                capability,
                archive_id,
            } => {
                let (restored_node, restored) =
                    crate::outline::archive::restore_capability(conn, *archive_id)?;
                if (restored_node, restored) != (*node_id, *capability) {
                    anyhow::bail!(
                        "archive {archive_id} is not {} on {node_id}",
                        capability.label()
                    );
                }
            }
            OutlineMutation::SetNodeAgent {
                node_id,
                platform,
                model,
                effort,
            } => {
                require_capability(conn, *node_id, Capability::Agent)?;
                crate::fleet::repos::node_agent::NodeAgentRepo::new(conn).upsert(
                    &node_id.to_string(),
                    platform.as_deref(),
                    model.as_deref(),
                    effort.as_deref(),
                )?;
            }
            OutlineMutation::SetNodeFiles {
                node_id,
                place_id,
                branch,
                agent_docs,
            } => {
                require_capability(conn, *node_id, Capability::Files)?;
                let id = node_id.to_string();
                crate::fleet::repos::task::TaskRepo::new(conn).update_branch(&id, branch.as_deref())?;
                let files = crate::fleet::repos::node_files::NodeFilesRepo::new(conn);
                files.set_place(&id, place_id.as_deref())?;
                if let Some(agent_docs) = agent_docs {
                    files.set_agent_docs(&id, *agent_docs)?;
                }
            }
            OutlineMutation::SetNodeTicket {
                node_id,
                ticket,
                linked_prs,
            } => {
                require_capability(conn, *node_id, Capability::Ticket)?;
                let id = node_id.to_string();
                let tasks = crate::fleet::repos::task::TaskRepo::new(conn);
                tasks.update_ticket(&id, ticket.as_deref())?;
                tasks.update_linked_prs(&id, linked_prs)?;
            }
            OutlineMutation::SetNodeTags { node_id, tags } => {
                guard_not_managed(conn, *node_id)?;
                require_capability(conn, *node_id, Capability::Tags)?;
                crate::fleet::repos::task::TaskRepo::new(conn)
                    .update_tags(&node_id.to_string(), tags)?;
                GeneratorRepo::new(conn).mark_field_modified(*node_id, "tags")?;
            }
            OutlineMutation::SetNodeEnvironment { node_id, entries } => {
                require_capability(conn, *node_id, Capability::Environment)?;
                crate::environment::set_entries(conn, *node_id, entries)?;
            }
            OutlineMutation::SetNodeLifecycleConfig { node_id, skills } => {
                require_capability(conn, *node_id, Capability::LifecycleConfig)?;
                crate::lifecycle_config::set_skills(conn, *node_id, skills)?;
            }
            OutlineMutation::SetNodeLifecycleAgents { node_id, agents } => {
                require_capability(conn, *node_id, Capability::LifecycleConfig)?;
                crate::lifecycle_config::set_agents(conn, *node_id, agents)?;
            }
            OutlineMutation::SetNodeLifecycleChecks { node_id, checks } => {
                require_capability(conn, *node_id, Capability::LifecycleConfig)?;
                crate::lifecycle_config::set_checks(conn, *node_id, checks)?;
            }
            OutlineMutation::SetNodeLifecycleDeleteSandbox { node_id, delete_sandbox } => {
                require_capability(conn, *node_id, Capability::LifecycleConfig)?;
                crate::lifecycle_config::set_delete_sandbox(conn, *node_id, *delete_sandbox)?;
            }
            OutlineMutation::SetNodeLifecyclePrDraftReview { node_id, pr_draft_review } => {
                require_capability(conn, *node_id, Capability::LifecycleConfig)?;
                crate::lifecycle_config::set_pr_draft_review(conn, *node_id, *pr_draft_review)?;
            }
            OutlineMutation::SetNodeGroups { node_id, by_lifecycle } => {
                require_capability(conn, *node_id, Capability::Groups)?;
                crate::groups::set_by_lifecycle(conn, *node_id, *by_lifecycle)?;
            }
            OutlineMutation::CreateObligation {
                obligation_id,
                node_id,
                kind,
                after_id,
                before,
                section,
                body,
                phase,
            } => {
                guard_not_managed(conn, *node_id)?;
                check_file_references(conn, *node_id, body)?;
                create_obligation(
                    conn,
                    *obligation_id,
                    *node_id,
                    kind,
                    *after_id,
                    *before,
                    section.as_deref(),
                    body,
                    phase,
                )?;
            }
            OutlineMutation::UpdateObligationBody {
                obligation_id,
                body,
            } => {
                if let Some(o) = ObligationRepo::new(conn).get(*obligation_id)? {
                    check_file_references(conn, o.node_id, body)?;
                }
                ObligationRepo::new(conn).update_body(*obligation_id, body)?;
            }
            OutlineMutation::UpdateObligationVisualDesign {
                obligation_id,
                path,
            } => {
                ObligationRepo::new(conn)
                    .update_visual_design_path(*obligation_id, path.as_deref())?;
            }
            OutlineMutation::UpdateObligationSection {
                obligation_id,
                section,
            } => {
                let section = section.as_deref().map(str::trim).filter(|s| !s.is_empty());
                ObligationRepo::new(conn).update_section(*obligation_id, section)?;
            }
            OutlineMutation::UpdateObligationPhase {
                obligation_id,
                phase,
            } => {
                let phase = parse_obligation_phase(phase, true)?;
                ObligationRepo::new(conn).update_phase(*obligation_id, phase)?;
            }
            OutlineMutation::UpdateObligationActsIn {
                obligation_id,
                acts_in,
                ..
            } => {
                let acts_in = parse_obligation_acts_in(acts_in)?;
                ObligationRepo::new(conn).update_acts_in(*obligation_id, acts_in)?;
            }
            OutlineMutation::UpdateObligationCodeOnly {
                obligation_id,
                code_only,
            } => {
                let reason = match code_only {
                    None => None,
                    Some(reason) => {
                        let reason = reason.trim();
                        if reason.is_empty() {
                            anyhow::bail!(
                                "marking an obligation code-only needs the reason it can be checked in the code alone"
                            );
                        }
                        Some(reason)
                    }
                };
                ObligationRepo::new(conn).update_code_only(*obligation_id, reason)?;
            }
            OutlineMutation::SetObligationAuthority {
                obligation_id,
                authority,
            } => {
                ObligationRepo::new(conn).update_authority(*obligation_id, authority)?;
            }
            OutlineMutation::RenameObligationSection {
                node_id,
                kind,
                old_section,
                new_section,
            } => {
                require_spec(conn, *node_id)?;
                let kind = parse_obligation_kind(kind)?;
                let new_section = new_section.trim();
                if new_section.is_empty() {
                    anyhow::bail!("section name cannot be empty");
                }
                ObligationRepo::new(conn).rename_section(
                    *node_id,
                    kind,
                    old_section.as_deref(),
                    new_section,
                )?;
            }
            OutlineMutation::DeleteObligation { obligation_id } => {
                ObligationRepo::new(conn).delete(*obligation_id)?;
            }
            OutlineMutation::RestoreObligation { rev } => {
                restore_obligation(conn, *rev)?;
            }
            OutlineMutation::MoveObligation {
                obligation_id,
                target_node_id,
            } => {
                require_spec(conn, *target_node_id)?;
                ObligationRepo::new(conn).move_to_node(*obligation_id, *target_node_id)?;
            }
            OutlineMutation::DeleteNode { node_id } => {
                guard_not_managed(conn, *node_id)?;
                // Nodes accepted from a generator being deleted keep their
                // tickets; they are linked by id, so another generator
                // returning the same ticket still reaches them.
                let (archive_id, _) =
                    crate::outline::archive::delete_subtree_archived(conn, *node_id)?;
                return Ok(Some(archive_id));
            }
            OutlineMutation::RestoreNodeSubtree {
                archive_id,
                root_node_id,
            } => {
                crate::outline::archive::restore_subtree(conn, *archive_id, media_root)?;
                let _ = root_node_id;
            }
            OutlineMutation::ReorderObligation {
                obligation_id,
                direction,
            } => {
                let delta = match direction {
                    ReorderDirection::Up => -1,
                    ReorderDirection::Down => 1,
                };
                ObligationRepo::new(conn).reorder(*obligation_id, delta)?;
            }
            OutlineMutation::RestoreObligationRow {
                obligation_id,
                snapshot,
            } => {
                restore_obligation_row(conn, *obligation_id, snapshot)?;
            }
            OutlineMutation::PlaceObligation {
                id,
                node_id,
                ordinal,
            } => {
                let repo = ObligationRepo::new(conn);
                let row = repo.get(*id)?.context("obligation not found")?;
                if row.node_id != *node_id {
                    require_spec(conn, *node_id)?;
                    repo.move_to_node(*id, *node_id)?;
                }
                repo.place(*id, index_from_ordinal(*ordinal))?;
            }
            OutlineMutation::CreatePlanStep {
                step_id,
                node_id,
                after_id,
                before,
                body,
            } => {
                create_plan_step(conn, *step_id, *node_id, *after_id, *before, body)?;
            }
            OutlineMutation::UpdatePlanStepBody { step_id, body } => {
                let repo = PlanStepRepo::new(conn);
                let step = repo.get(*step_id)?.context("plan step not found")?;
                reject_duplicate_plan_step(&repo, step.node_id, Some(*step_id), body)?;
                repo.update_body(*step_id, body)?;
            }
            OutlineMutation::UpdatePlanStepStatus {
                step_id,
                status,
                note,
                reason,
            } => {
                PlanStepRepo::new(conn).update_status(
                    *step_id,
                    status,
                    note.as_deref(),
                    reason.as_ref(),
                )?;
            }
            OutlineMutation::SetPlanStepPhase { step_id, phase } => {
                PlanStepRepo::new(conn).set_phase(*step_id, phase)?;
            }
            OutlineMutation::DeletePlanStep { step_id } => {
                PlanStepRepo::new(conn).delete(*step_id)?;
            }
            OutlineMutation::ReorderPlanStep { step_id, direction } => {
                let delta = match direction {
                    ReorderDirection::Up => -1,
                    ReorderDirection::Down => 1,
                };
                PlanStepRepo::new(conn).reorder(*step_id, delta)?;
            }
            OutlineMutation::AddPlanStepDependency {
                step_id,
                depends_on_step_id,
            } => {
                PlanStepRepo::new(conn).add_dependency(*step_id, *depends_on_step_id)?;
            }
            OutlineMutation::RemovePlanStepDependency {
                step_id,
                depends_on_step_id,
            } => {
                PlanStepRepo::new(conn).remove_dependency(*step_id, *depends_on_step_id)?;
            }
            OutlineMutation::LinkPlanStepObligation {
                step_id,
                obligation_id,
            } => {
                PlanStepRepo::new(conn).link_obligation(*step_id, *obligation_id)?;
            }
            OutlineMutation::UnlinkPlanStepObligation {
                step_id,
                obligation_id,
            } => {
                PlanStepRepo::new(conn).unlink_obligation(*step_id, *obligation_id)?;
            }
            OutlineMutation::RestorePlanStep { step_id, snapshot } => {
                restore_plan_step(conn, *step_id, snapshot)?;
            }
            OutlineMutation::PlacePlanStep { id, ordinal } => {
                PlanStepRepo::new(conn).place(*id, index_from_ordinal(*ordinal))?;
            }
            OutlineMutation::PlaceNode {
                node_id,
                parent_id,
                index,
                agent: keep,
            } => {
                guard_not_in_generator_subtree(conn, *parent_id)?;
                let agent = match keep {
                    PlaceAgent::Keep => agent_to_keep(conn, *node_id, *parent_id)?,
                    PlaceAgent::Leave | PlaceAgent::Drop => None,
                };
                place_node(conn, *node_id, *parent_id, *index)?;
                if let Some(agent) = agent {
                    NodeRepo::new(conn).enable_capabilities(*node_id, &[Capability::Agent])?;
                    crate::fleet::repos::node_agent::NodeAgentRepo::new(conn).upsert(
                        &node_id.to_string(),
                        agent.platform.as_deref(),
                        agent.model.as_deref(),
                        agent.effort.as_deref(),
                    )?;
                }
                if *keep == PlaceAgent::Drop {
                    NodeRepo::new(conn).disable_capability_archive(*node_id, Capability::Agent)?;
                }
            }
            OutlineMutation::SetExtraContent {
                node_id,
                content_type,
                body,
            } => {
                parse_extra_content_type(content_type)?;
                if content_type != EXTRA_CONTENT_DETAILS {
                    require_spec(conn, *node_id)?;
                }
                NodeRepo::new(conn).set_extra_content(*node_id, content_type, body)?;
                if content_type == EXTRA_CONTENT_DETAILS {
                    GeneratorRepo::new(conn).mark_field_modified(*node_id, "body")?;
                }
            }
            OutlineMutation::SetLifecycle { node_id, state } => {
                NodeRepo::new(conn).set_lifecycle(*node_id, state)?;
            }
            OutlineMutation::SetLifecycleByUser { node_id, state, reason, keep_decision } => {
                crate::send_back::apply_move(
                    conn,
                    &crate::send_back::Move {
                        node: *node_id,
                        to: state,
                        by_user: true,
                        reason: reason.as_deref(),
                        keep_decision: *keep_decision,
                        verdicts: crate::lifecycle_reset::VerdictScope::All,
                    },
                )?;
            }
            OutlineMutation::RestartLifecycleStay { node_id } => {
                NodeRepo::new(conn).restart_stay(*node_id)?;
            }
            OutlineMutation::ApplyGateResults {
                node_id,
                results,
                forward_state,
                source,
            } => {
                GateRepo::new(conn).apply_gate_results(*node_id, results, source)?;
                if let Some(state) = forward_state {
                    NodeRepo::new(conn).set_lifecycle(*node_id, state)?;
                }
            }

            // ── Generator mutations ─────────────────────────────────────
            OutlineMutation::SetGeneratorConfig {
                node_id,
                data_source_type,
                config_json,
            } => {
                require_capability(conn, *node_id, Capability::Generator)?;
                GeneratorRepo::new(conn).set_config(*node_id, data_source_type, config_json)?;
            }
            OutlineMutation::DeleteGeneratorConfig { node_id } => {
                GeneratorRepo::new(conn).delete_config(*node_id)?;
            }
            OutlineMutation::SetGeneratorAcceptConfig {
                node_id,
                destination_node_id,
                capabilities,
            } => {
                require_capability(conn, *node_id, Capability::Generator)?;
                if let Some(dest) = destination_node_id {
                    NodeRepo::new(conn)
                        .get(*dest)
                        .context("accept destination node not found")?;
                }
                GeneratorRepo::new(conn).set_accept_config(
                    *node_id,
                    *destination_node_id,
                    capabilities,
                )?;
            }
            OutlineMutation::AcceptGeneratedTicket {
                source_node_id,
                new_node_id,
            } => {
                let new_id = accept_generated_ticket(conn, *source_node_id, *new_node_id)?;
                return Ok(new_id);
            }
            OutlineMutation::CreateManagedNode {
                node_id,
                list_id,
                parent_id,
                title,
                external_id,
                tags,
                body,
                metadata,
            } => {
                let node_id = create_managed_node(
                    conn,
                    *node_id,
                    *list_id,
                    *parent_id,
                    title,
                    external_id,
                    tags,
                    body,
                    metadata.as_ref(),
                )?;
                let _ = node_id;
            }
            OutlineMutation::UpdateManagedNode {
                node_id,
                title,
                tags,
                body,
                metadata,
            } => {
                update_managed_node(conn, *node_id, title, tags, body, metadata.as_ref())?;
            }
            OutlineMutation::DeleteManagedNodes { generator_node_id } => {
                GeneratorRepo::new(conn).delete_managed_children(*generator_node_id)?;
            }
            OutlineMutation::DeleteManagedNode { node_id } => {
                GeneratorRepo::new(conn).delete_managed_node(*node_id)?;
            }
            OutlineMutation::RefreshLinkedCopy {
                node_id,
                title,
                tags,
                body,
            } => {
                let node_repo = NodeRepo::new(conn);
                if let Some(title) = title {
                    node_repo.update_title(*node_id, title)?;
                }
                if let Some(body) = body {
                    node_repo.set_extra_content(*node_id, EXTRA_CONTENT_DETAILS, body)?;
                }
                if let Some(tags) = tags {
                    write_managed_tags(&node_repo, *node_id, tags)?;
                }
            }
            OutlineMutation::PasteManagedNodeCopy {
                source_node_id,
                new_node_id,
                list_id,
                parent_id,
                ordinal,
            } => {
                guard_not_in_generator_subtree(conn, *parent_id)?;
                paste_managed_node_copy(conn, *source_node_id, *new_node_id, *list_id, *parent_id, *ordinal)?;
            }
            OutlineMutation::CopyNodeSubtree {
                source_node_id,
                new_node_id,
                list_id,
                parent_id,
                ordinal,
            } => {
                guard_not_in_generator_subtree(conn, *parent_id)?;
                bump_ordinals_after(conn, *list_id, *parent_id, *ordinal)?;
                copy_node_subtree(
                    conn,
                    *source_node_id,
                    *new_node_id,
                    *list_id,
                    *parent_id,
                    Some(*ordinal),
                )?;
            }
            OutlineMutation::SetRefreshStatus {
                node_id,
                status,
                error,
            } => {
                GeneratorRepo::new(conn).set_refresh_status(*node_id, status, error.as_deref())?;
            }
        }
        Ok(None)
    }
}

/// Guard: reject if the target parent is inside a generator subtree.
/// Only generator refresh mutations (CreateManagedNode) may add children there.
/// Refuse to configure a capability the node does not have.
fn require_capability(conn: &Connection, node_id: Uuid, cap: Capability) -> Result<()> {
    if !NodeRepo::new(conn)
        .list_capabilities(node_id)?
        .contains(&cap)
    {
        anyhow::bail!("{} is not enabled on node {node_id}", cap.label());
    }
    Ok(())
}

fn guard_not_in_generator_subtree(conn: &Connection, parent_id: Option<Uuid>) -> Result<()> {
    if let Some(pid) = parent_id {
        if GeneratorRepo::new(conn).is_in_generator_subtree(pid)? {
            anyhow::bail!("cannot manually create or move nodes into a generator subtree");
        }
    }
    Ok(())
}

/// Guard: reject if the node is managed (produced by a generator).
fn guard_not_managed(conn: &Connection, node_id: Uuid) -> Result<()> {
    if GeneratorRepo::new(conn).is_managed(node_id)? {
        anyhow::bail!("cannot modify a managed node — it is owned by its generator");
    }
    Ok(())
}

fn create_obligation(
    conn: &Connection,
    obligation_id: Option<Uuid>,
    node_id: Uuid,
    kind: &str,
    after_id: Option<Uuid>,
    before: bool,
    section: Option<&str>,
    body: &str,
    phase: &str,
) -> Result<Uuid> {
    require_spec(conn, node_id)?;
    let kind = parse_obligation_kind(kind)?;
    let phase = parse_obligation_phase(phase, false)?;
    let repo = ObligationRepo::new(conn);
    let ids = repo.list_ids_for_kind(node_id, kind)?;
    let index = match after_id {
        None => ids.len(),
        Some(anchor) => {
            let pos = ids.iter().position(|id| *id == anchor).unwrap_or(ids.len());
            if before { pos } else { pos + 1 }
        }
    };
    let id = obligation_id.unwrap_or_else(Uuid::new_v4);
    repo.insert_at(id, node_id, kind, index, section, body, phase)?;
    Ok(id)
}

/// See [`OutlineMutation::RestoreObligation`]. The row goes back exactly as it
/// was — restoring undoes a change, it asserts nothing new.
fn restore_obligation(conn: &Connection, rev: i64) -> Result<Uuid> {
    use crate::interview::{InterviewRepo, short_id};
    use crate::outline::uuid_blob::{now_ms, uuid_to_blob};

    let snapshot = InterviewRepo::new(conn)
        .obligation_snapshot(rev)?
        .with_context(|| {
            format!("change r-{rev} kept no obligation to restore (or it is past retention)")
        })?;
    let id = snapshot.obligation_id;
    let prior = &snapshot.prior;
    let repo = ObligationRepo::new(conn);
    let current = repo.get(id)?;
    match snapshot.op.as_str() {
        "delete" => {
            if let Some(current) = current {
                anyhow::bail!(
                    "obligation {} already exists (on node {})",
                    short_id(id),
                    current.node_id
                );
            }
            NodeRepo::new(conn)
                .get(snapshot.node_id)?
                .with_context(|| format!("node {} no longer exists", snapshot.node_id))?;
            guard_not_managed(conn, snapshot.node_id)?;
            require_spec(conn, snapshot.node_id)?;
            let kind = parse_obligation_kind(&prior.kind)?;
            let index = usize::try_from(prior.ordinal - 1).unwrap_or(0);
            repo.insert_at(
                id,
                snapshot.node_id,
                kind,
                index,
                prior.section.as_deref(),
                &prior.body,
                &prior.phase,
            )?;
            conn.execute(
                "UPDATE node_obligations SET visual_design_path = ?1, created_at = ?2
                 WHERE id = ?3",
                params![prior.visual_design_path, prior.created_at, uuid_to_blob(id)],
            )?;
        }
        _ => {
            if current.is_none() {
                anyhow::bail!(
                    "obligation {} no longer exists — restore its deletion first",
                    short_id(id)
                );
            }
            conn.execute(
                "UPDATE node_obligations SET body = ?1, section = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![prior.body, prior.section, now_ms(), uuid_to_blob(id)],
            )?;
        }
    }
    Ok(id)
}

/// 0-based index for a 1-based stored ordinal.
fn index_from_ordinal(ordinal: i32) -> usize {
    usize::try_from(ordinal - 1).unwrap_or(0)
}

/// See [`OutlineMutation::RestoreObligationRow`].
fn restore_obligation_row(
    conn: &Connection,
    id: Uuid,
    snapshot: &crate::conversation::EntitySnapshot,
) -> Result<()> {
    use crate::conversation::EntitySnapshot;
    use crate::interview::short_id;
    let EntitySnapshot::Obligation {
        node_id,
        kind,
        section,
        body,
        phase,
        acts_in,
        ordinal,
        visual_design_path,
        code_only,
        authority,
    } = snapshot
    else {
        anyhow::bail!("not an obligation snapshot");
    };
    let repo = ObligationRepo::new(conn);
    if repo.get(id)?.is_some() {
        anyhow::bail!("obligation {} already exists", short_id(id));
    }
    NodeRepo::new(conn)
        .get(*node_id)?
        .with_context(|| format!("node {node_id} no longer exists"))?;
    guard_not_managed(conn, *node_id)?;
    require_spec(conn, *node_id)?;
    let kind = parse_obligation_kind(kind)?;
    repo.insert_at(
        id,
        *node_id,
        kind,
        index_from_ordinal(*ordinal),
        section.as_deref(),
        body,
        phase,
    )?;
    repo.update_acts_in(id, acts_in)?;
    if visual_design_path.is_some() {
        repo.update_visual_design_path(id, visual_design_path.as_deref())?;
    }
    if code_only.is_some() {
        repo.update_code_only(id, code_only.as_deref())?;
    }
    if authority != crate::outline::repos::obligations::AUTHORITY_AGENT {
        repo.update_authority(id, authority)?;
    }
    Ok(())
}

/// See [`OutlineMutation::RestorePlanStep`].
pub(crate) fn restore_plan_step(
    conn: &Connection,
    id: Uuid,
    snapshot: &crate::conversation::EntitySnapshot,
) -> Result<()> {
    use crate::conversation::EntitySnapshot;
    use crate::interview::short_id;
    use crate::outline::uuid_blob::uuid_to_blob;
    let EntitySnapshot::PlanStep {
        node_id,
        ordinal,
        body,
        status,
        note,
        reason,
        depends_on,
        satisfies,
        phase,
    } = snapshot
    else {
        anyhow::bail!("not a plan step snapshot");
    };
    let repo = PlanStepRepo::new(conn);
    if repo.get(id)?.is_some() {
        anyhow::bail!("plan step {} already exists", short_id(id));
    }
    NodeRepo::new(conn)
        .get(*node_id)?
        .with_context(|| format!("node {node_id} no longer exists"))?;
    require_spec(conn, *node_id)?;
    anyhow::ensure!(
        crate::outline::PLAN_STEP_STATUSES.contains(&status.as_str()),
        "unknown plan step status `{status}`"
    );
    repo.insert_at(id, *node_id, index_from_ordinal(*ordinal), body)?;
    // Set directly: restoring is not a status change, so nothing is promoted.
    conn.execute(
        "UPDATE node_plan_steps SET status = ?1, note = ?2, reason = ?3, phase = ?4 WHERE id = ?5",
        params![
            status,
            note,
            reason
                .as_ref()
                .map(|reason| serde_json::to_string(reason).expect("a handoff reason serializes")),
            phase,
            uuid_to_blob(id)
        ],
    )?;
    if !matches!(status.as_str(), "pending" | "ready") {
        crate::branch_starts::mark_worked_for_step(conn, &uuid_to_blob(id))?;
    }
    // A pending decision that holds this step up still stands, so the step is
    // handed back, whatever status the snapshot recorded: keep it blocked
    // (setting it directly, so nothing is withdrawn) rather than orphan the
    // decision or, by opening the step, withdraw it.
    let decisions = crate::decisions::DecisionRepo::new(conn);
    if decisions.pending_holder_of(id, *node_id, None)?.is_some() {
        if !crate::outline::repos::plan_steps::needs_user(status) {
            conn.execute(
                "UPDATE node_plan_steps SET status = ?1 WHERE id = ?2",
                params![crate::outline::repos::plan_steps::STATUS_BLOCKED, uuid_to_blob(id)],
            )?;
        }
    } else if crate::outline::repos::plan_steps::needs_user(status) && decisions.settled_hold(id, *node_id)? {
        // Handed back, whose question was answered or withdrawn since: stale,
        // so open it, as that answer did.
        repo.update_status(id, crate::outline::repos::plan_steps::STATUS_READY, None, None)?;
    }
    for dep in depends_on {
        if repo.get(*dep)?.is_some() {
            repo.add_dependency(id, *dep)?;
        }
    }
    let obligations = ObligationRepo::new(conn);
    for obligation in satisfies {
        if obligations.get(*obligation)?.is_some() {
            repo.link_obligation(id, *obligation)?;
        }
    }
    Ok(())
}

/// The Agent settings `node_id` would lose by moving under `parent_id`: it
/// inherits them now, nothing there has any, and it or an item below it has
/// Lifecycle, which without an agent is no longer a task.
pub(crate) fn agent_to_keep(
    conn: &Connection,
    node_id: Uuid,
    parent_id: Option<Uuid>,
) -> Result<Option<crate::fleet::NodeAgent>> {
    use crate::fleet::node_actions::resolve_agent_for_node;
    let Some(now) = resolve_agent_for_node(conn, &node_id.to_string())?.filter(|agent| agent.inherited) else {
        return Ok(None);
    };
    if let Some(parent) = parent_id
        && resolve_agent_for_node(conn, &parent.to_string())?.is_some()
    {
        return Ok(None);
    }
    let outline = OutlineRepo::new(conn);
    let entry = outline.get_entry(node_id)?.context("node missing from outline")?;
    let entries = outline.list_for_list(entry.list_id)?;
    let nodes = NodeRepo::new(conn);
    let mut below = vec![node_id];
    while let Some(id) = below.pop() {
        if nodes.list_capabilities(id)?.contains(&Capability::Lifecycle) {
            return Ok(Some(now.agent));
        }
        below.extend(entries.iter().filter(|e| e.parent_id == Some(id)).map(|e| e.node_id));
    }
    Ok(None)
}

/// See [`OutlineMutation::PlaceNode`]. Renumbers the target parent's
/// children compactly with the node at `index`.
fn place_node(conn: &Connection, node_id: Uuid, parent_id: Option<Uuid>, index: i32) -> Result<()> {
    let outline = OutlineRepo::new(conn);
    let entry = outline
        .get_entry(node_id)?
        .context("node missing from outline")?;
    let mut ancestor = parent_id;
    while let Some(current) = ancestor {
        anyhow::ensure!(
            current != node_id,
            "a node cannot move under its own subtree"
        );
        ancestor = outline.get_entry(current)?.and_then(|e| e.parent_id);
    }
    let mut siblings: Vec<OutlineEntry> = outline
        .list_for_list(entry.list_id)?
        .into_iter()
        .filter(|e| e.parent_id == parent_id && e.node_id != node_id)
        .collect();
    siblings.sort_by_key(|e| e.ordinal);
    let index = usize::try_from(index).unwrap_or(0).min(siblings.len());
    siblings.insert(index, OutlineEntry { parent_id, ..entry });
    for (ord, sibling) in siblings.iter().enumerate() {
        let ord = ord as i32;
        if sibling.node_id == node_id || sibling.ordinal != ord {
            outline.set_parent(sibling.node_id, parent_id, ord)?;
        }
    }
    Ok(())
}

fn create_plan_step(
    conn: &Connection,
    step_id: Option<Uuid>,
    node_id: Uuid,
    after_id: Option<Uuid>,
    before: bool,
    body: &str,
) -> Result<Uuid> {
    require_spec(conn, node_id)?;
    let repo = PlanStepRepo::new(conn);
    let ids = repo.list_ids_for_node(node_id)?;
    let index = match after_id {
        None => ids.len(),
        Some(anchor) => {
            let pos = ids.iter().position(|id| *id == anchor).unwrap_or(ids.len());
            if before { pos } else { pos + 1 }
        }
    };
    let id = step_id.unwrap_or_else(Uuid::new_v4);
    reject_duplicate_plan_step(&repo, node_id, None, body)?;
    repo.insert_at(id, node_id, index, body)?;
    Ok(id)
}

/// Whitespace-insensitive form of a plan step body, for duplicate detection.
fn plan_step_key(body: &str) -> String {
    body.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A node's plan may not hold the same step twice: an agent retrying a
/// `plan add` whose first attempt landed would otherwise leave two identical
/// steps. Blank bodies are exempt (the UI creates a step before it is typed).
/// `except` is the step being edited, which may keep its own text.
fn reject_duplicate_plan_step(
    repo: &PlanStepRepo<'_>,
    node_id: Uuid,
    except: Option<Uuid>,
    body: &str,
) -> Result<()> {
    let key = plan_step_key(body);
    if key.is_empty() {
        return Ok(());
    }
    if let Some(existing) = repo
        .list_for_node(node_id)?
        .into_iter()
        .find(|s| Some(s.id) != except && plan_step_key(&s.body) == key)
    {
        anyhow::bail!(
            "the plan already has this step ({}); it was not added again",
            existing.id
        );
    }
    Ok(())
}

fn require_spec(conn: &Connection, node_id: Uuid) -> Result<()> {
    let caps = NodeRepo::new(conn).list_capabilities(node_id)?;
    if !caps.contains(&Capability::Spec) {
        anyhow::bail!("node does not have spec capability");
    }
    Ok(())
}

fn parse_obligation_kind(kind: &str) -> Result<&'static str> {
    match kind {
        KIND_REQUIREMENT => Ok(KIND_REQUIREMENT),
        KIND_CONSTRAINT => Ok(KIND_CONSTRAINT),
        _ => anyhow::bail!("invalid obligation kind: {kind}"),
    }
}

/// Validate an obligation phase. `allow_unknown` is true only for an explicit
/// phase change (`UpdateObligationPhase`) — creation must always name a real
/// phase, never the `unknown` migration sentinel.
fn parse_obligation_phase(phase: &str, allow_unknown: bool) -> Result<&'static str> {
    use crate::interview::{OBLIGATION_PHASES, PHASE_UNKNOWN};
    match OBLIGATION_PHASES.iter().find(|p| **p == phase) {
        Some(p) if *p == PHASE_UNKNOWN && !allow_unknown => {
            anyhow::bail!("a new obligation must be tagged with a real phase, not `unknown`")
        }
        Some(p) => Ok(*p),
        None => {
            anyhow::bail!("unknown phase `{phase}` (expected requirements|design)")
        }
    }
}

/// Validate where an obligation is acted on.
fn parse_obligation_acts_in(acts_in: &str) -> Result<&'static str> {
    crate::outline::OBLIGATION_ACTS_IN
        .iter()
        .find(|a| **a == acts_in)
        .copied()
        .with_context(|| {
            format!("unknown acts_in `{acts_in}` (expected design|active|verifying|pr|merged|released)")
        })
}

fn parse_extra_content_type(content_type: &str) -> Result<&'static str> {
    crate::outline::types::EXTRA_CONTENT_TYPES
        .iter()
        .find(|t| **t == content_type)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("invalid extra content type: {content_type}"))
}

/// What an [`OutlineMutation::ReorderSibling`] of a node would do, decided
/// before it runs (the undo log needs this to pick the inverse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReorderOutcome {
    /// Nothing moves: no sibling that way and no node at the parent's depth.
    Unchanged,
    /// The node swaps with its adjacent sibling.
    Swap,
    /// The node leaves its parent for `parent_id` (`None`: the top level), at
    /// the 0-based `index` among that parent's children.
    Reparent { parent_id: Option<Uuid>, index: i32 },
}

pub(crate) fn plan_reorder(
    conn: &Connection,
    node_id: Uuid,
    direction: ReorderDirection,
) -> Result<ReorderOutcome> {
    let outline = OutlineRepo::new(conn);
    let Some(entry) = outline.get_entry(node_id)? else {
        return Ok(ReorderOutcome::Unchanged);
    };
    let entries = outline.list_for_list(entry.list_id)?;
    let all_siblings: Vec<&OutlineEntry> = entries
        .iter()
        .filter(|e| e.parent_id == entry.parent_id)
        .collect();
    let mut siblings = all_siblings;
    // Under a parent that groups by lifecycle the tree shows the children by
    // state, so a node moves among the ones in its own group, and leaves the
    // parent (beside it) from the edge of its group.
    let grouped_parent = match entry.parent_id {
        Some(p) => crate::groups::by_lifecycle(conn, p)?,
        None => false,
    };
    if grouped_parent {
        let state = lifecycle_state(conn, node_id)?;
        let mut same = Vec::new();
        for e in siblings {
            if lifecycle_state(conn, e.node_id)? == state {
                same.push(e);
            }
        }
        siblings = same;
    }
    siblings.sort_by_key(|e| e.ordinal);
    let Some(pos) = siblings.iter().position(|e| e.node_id == node_id) else {
        return Ok(ReorderOutcome::Unchanged);
    };
    let at_end = match direction {
        ReorderDirection::Up => pos == 0,
        ReorderDirection::Down => pos + 1 == siblings.len(),
    };
    if !at_end {
        return Ok(ReorderOutcome::Swap);
    }
    let Some(parent_id) = entry.parent_id else {
        return Ok(ReorderOutcome::Unchanged);
    };
    let Some(target) = cross_parent_target(conn, &entries, parent_id, direction)? else {
        return Ok(ReorderOutcome::Unchanged);
    };
    let index = match direction {
        ReorderDirection::Down => 0,
        ReorderDirection::Up => entries.iter().filter(|e| e.parent_id == Some(target)).count() as i32,
    };
    Ok(ReorderOutcome::Reparent {
        parent_id: Some(target),
        index,
    })
}

fn lifecycle_state(conn: &Connection, node_id: Uuid) -> Result<Option<String>> {
    use crate::outline::uuid_blob::uuid_to_blob;
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row(
            "SELECT state FROM node_lifecycle WHERE node_id = ?1",
            rusqlite::params![uuid_to_blob(node_id)],
            |row| row.get(0),
        )
        .optional()?)
}

/// The node a last (first) child moves into on Down (Up): the nearest node
/// at its parent's depth after the parent's subtree (before the parent), in
/// the stored outline's preorder. Collapsed state and UI filters play no part;
/// nodes at other depths and nodes inside a generator subtree are passed over.
fn cross_parent_target(
    conn: &Connection,
    entries: &[OutlineEntry],
    parent_id: Uuid,
    direction: ReorderDirection,
) -> Result<Option<Uuid>> {
    let mut children: std::collections::HashMap<Option<Uuid>, Vec<&OutlineEntry>> =
        std::collections::HashMap::new();
    for e in entries {
        children.entry(e.parent_id).or_default().push(e);
    }
    for list in children.values_mut() {
        list.sort_by_key(|e| e.ordinal);
    }
    // Preorder of (node, depth), roots first.
    let mut preorder: Vec<(Uuid, usize)> = Vec::with_capacity(entries.len());
    let mut stack: Vec<(Uuid, usize)> = children
        .get(&None)
        .map(|roots| roots.iter().rev().map(|e| (e.node_id, 0)).collect())
        .unwrap_or_default();
    while let Some((id, depth)) = stack.pop() {
        preorder.push((id, depth));
        if let Some(kids) = children.get(&Some(id)) {
            stack.extend(kids.iter().rev().map(|e| (e.node_id, depth + 1)));
        }
    }
    let Some(parent_pos) = preorder.iter().position(|(id, _)| *id == parent_id) else {
        return Ok(None);
    };
    let depth = preorder[parent_pos].1;
    let candidates: Box<dyn Iterator<Item = &(Uuid, usize)>> = match direction {
        ReorderDirection::Down => Box::new(preorder[parent_pos + 1..].iter()),
        ReorderDirection::Up => Box::new(preorder[..parent_pos].iter().rev()),
    };
    let generators = GeneratorRepo::new(conn);
    for (id, d) in candidates {
        if *d == depth && !generators.is_in_generator_subtree(*id)? {
            return Ok(Some(*id));
        }
    }
    Ok(None)
}

/// `node_id` and its ancestors that are collapsed, nearest first.
pub(crate) fn collapsed_from(conn: &Connection, node_id: Uuid) -> Result<Vec<Uuid>> {
    let outline = OutlineRepo::new(conn);
    let mut found = Vec::new();
    let mut current = Some(node_id);
    while let Some(id) = current {
        let Some(entry) = outline.get_entry(id)? else {
            break;
        };
        if entry.collapsed {
            found.push(id);
        }
        current = entry.parent_id;
    }
    Ok(found)
}

fn reorder_sibling(conn: &Connection, node_id: Uuid, direction: ReorderDirection) -> Result<()> {
    let outline = OutlineRepo::new(conn);
    match plan_reorder(conn, node_id, direction)? {
        ReorderOutcome::Unchanged => {}
        ReorderOutcome::Swap => {
            let entry = outline
                .get_entry(node_id)?
                .context("node missing from outline")?;
            let parent_id = entry.parent_id;
            let mut siblings: Vec<OutlineEntry> = outline
                .list_for_list(entry.list_id)?
                .into_iter()
                .filter(|e| e.parent_id == parent_id)
                .collect();
            siblings.sort_by_key(|e| e.ordinal);
            let pos = siblings
                .iter()
                .position(|e| e.node_id == node_id)
                .context("node missing from its siblings")?;
            // Under a grouped parent the neighbour is the next one in the
            // node's own lifecycle group, which may not be adjacent.
            let grouped = match parent_id {
                Some(p) => crate::groups::by_lifecycle(conn, p)?,
                None => false,
            };
            let state = lifecycle_state(conn, node_id)?;
            let mut new_pos = pos;
            loop {
                new_pos = match direction {
                    ReorderDirection::Up => new_pos.checked_sub(1),
                    ReorderDirection::Down => Some(new_pos + 1).filter(|n| *n < siblings.len()),
                }
                .context("no neighbour to swap with")?;
                if !grouped || lifecycle_state(conn, siblings[new_pos].node_id)? == state {
                    break;
                }
            }
            siblings.swap(pos, new_pos);
            renumber_siblings(&outline, &siblings, parent_id)?;
        }
        ReorderOutcome::Reparent { parent_id, index } => {
            let entry = outline
                .get_entry(node_id)?
                .context("node missing from outline")?;
            let old_parent = entry.parent_id;
            // Open the way to where it lands, so it is still in view (its
            // undo entry closes them again).
            if let Some(parent_id) = parent_id {
                for ancestor in collapsed_from(conn, parent_id)? {
                    outline.set_collapsed(ancestor, false)?;
                }
            }
            place_node(conn, node_id, parent_id, index)?;
            let mut remaining: Vec<OutlineEntry> = outline
                .list_for_list(entry.list_id)?
                .into_iter()
                .filter(|e| e.parent_id == old_parent)
                .collect();
            remaining.sort_by_key(|e| e.ordinal);
            renumber_siblings(&outline, &remaining, old_parent)?;
        }
    }
    Ok(())
}

fn renumber_siblings(
    outline: &OutlineRepo<'_>,
    siblings: &[OutlineEntry],
    parent_id: Option<Uuid>,
) -> Result<()> {
    for (ord, sibling) in siblings.iter().enumerate() {
        let ord = ord as i32;
        if sibling.ordinal != ord {
            outline.set_parent(sibling.node_id, parent_id, ord)?;
        }
    }
    Ok(())
}

fn create_text_node(
    conn: &Connection,
    list_id: Uuid,
    parent_id: Option<Uuid>,
    anchor_id: Option<Uuid>,
    position: CreatePosition,
    title: &str,
    node_id: Option<Uuid>,
) -> Result<Uuid> {
    // The slug is fixed at creation, so it must come from a real title.
    anyhow::ensure!(
        !title.trim().is_empty(),
        "a node needs a title before it can be created"
    );
    let node_repo = NodeRepo::new(conn);
    let outline = OutlineRepo::new(conn);
    let node_id = node_id.unwrap_or_else(Uuid::new_v4);
    let base = crate::outline::slug::derive_node_slug(title, None);
    let slug = crate::outline::slug::allocate_unique_slug(conn, &base, Some(node_id))?;
    let node = node_repo.create_with_id(node_id, &slug, title)?;

    let (parent, ordinal) = match (anchor_id, position) {
        (Some(anchor), CreatePosition::Child) => {
            let ord = outline.next_ordinal(list_id, Some(anchor))?;
            (Some(anchor), ord)
        }
        (Some(anchor), CreatePosition::Below) => {
            let entry = outline
                .get_entry(anchor)?
                .context("anchor node missing from outline")?;
            let ord = entry.ordinal + 1;
            bump_ordinals_after(conn, list_id, entry.parent_id, ord)?;
            (entry.parent_id, ord)
        }
        (Some(anchor), CreatePosition::Above) => {
            let entry = outline
                .get_entry(anchor)?
                .context("anchor node missing from outline")?;
            let ord = entry.ordinal;
            bump_ordinals_after(conn, list_id, entry.parent_id, ord)?;
            (entry.parent_id, ord)
        }
        (None, _) => {
            let ord = outline.next_ordinal(list_id, parent_id)?;
            (parent_id, ord)
        }
    };

    outline.insert(&OutlineEntry {
        node_id: node.id,
        list_id,
        parent_id: parent,
        ordinal,
        collapsed: false,
    })?;
    Ok(node.id)
}

pub(crate) fn bump_ordinals_after(
    conn: &Connection,
    list_id: Uuid,
    parent_id: Option<Uuid>,
    from_ordinal: i32,
) -> Result<()> {
    use crate::outline::uuid_blob::uuid_to_blob;
    if let Some(parent) = parent_id {
        conn.execute(
            "UPDATE outline_entries SET ordinal = ordinal + 1
             WHERE list_id = ?1 AND parent_id = ?2 AND ordinal >= ?3",
            rusqlite::params![uuid_to_blob(list_id), uuid_to_blob(parent), from_ordinal],
        )?;
    } else {
        conn.execute(
            "UPDATE outline_entries SET ordinal = ordinal + 1
             WHERE list_id = ?1 AND parent_id IS NULL AND ordinal >= ?2",
            rusqlite::params![uuid_to_blob(list_id), from_ordinal],
        )?;
    }
    Ok(())
}

fn outline_list_for_node(conn: &Connection, node_id: Uuid) -> Result<Uuid> {
    use crate::outline::uuid_blob::uuid_to_blob;
    conn.query_row(
        "SELECT list_id FROM outline_entries WHERE node_id = ?1",
        rusqlite::params![uuid_to_blob(node_id)],
        |row| {
            let blob: Vec<u8> = row.get(0)?;
            crate::outline::uuid_blob::blob_to_uuid_sql(&blob)
        },
    )
    .map_err(Into::into)
}

fn create_managed_node(
    conn: &Connection,
    node_id: Option<Uuid>,
    list_id: Uuid,
    parent_id: Uuid,
    title: &str,
    external_id: &str,
    tags: &[String],
    body: &str,
    metadata: Option<&serde_json::Value>,
) -> Result<Uuid> {
    let node_repo = NodeRepo::new(conn);
    let outline = OutlineRepo::new(conn);
    let gen_repo = GeneratorRepo::new(conn);

    let node_id = node_id.unwrap_or_else(Uuid::new_v4);
    let base = crate::outline::slug::derive_node_slug(title, None);
    let slug = crate::outline::slug::allocate_unique_slug(conn, &base, Some(node_id))?;
    let node = node_repo.create_with_id(node_id, &slug, title)?;

    // Mark as managed.
    gen_repo.set_managed(node.id, true)?;

    // Place in outline under the parent.
    let ordinal = outline.next_ordinal(list_id, Some(parent_id))?;
    outline.insert(&OutlineEntry {
        node_id: node.id,
        list_id,
        parent_id: Some(parent_id),
        ordinal,
        collapsed: false,
    })?;

    // Its ticket is its link to the source.
    crate::fleet::repos::task::TaskRepo::new(conn)
        .update_ticket(&node.id.to_string(), Some(external_id))?;

    // Store body as extra content (details).
    if !body.is_empty() {
        node_repo.set_extra_content(node.id, EXTRA_CONTENT_DETAILS, body)?;
    }

    // Store tags on the Tags capability if non-empty.
    if !tags.is_empty() {
        write_managed_tags(&node_repo, node.id, tags)?;
    }

    // Store metadata as extra content.
    if let Some(meta) = metadata {
        let json = serde_json::to_string(meta)?;
        node_repo.set_extra_content(
            node.id,
            crate::outline::types::EXTRA_CONTENT_METADATA,
            &json,
        )?;
    }

    Ok(node.id)
}

/// Persist tags for a generator-managed node, enabling the Tags capability
/// on first write since Tags is independent of Agent/Generator.
fn write_managed_tags(node_repo: &NodeRepo<'_>, node_id: Uuid, tags: &[String]) -> Result<()> {
    if !tags.is_empty()
        && !node_repo
            .list_capabilities(node_id)?
            .contains(&Capability::Tags)
    {
        node_repo.enable_capability(node_id, Capability::Tags)?;
    }
    node_repo.set_tags(node_id, tags)
}

fn update_managed_node(
    conn: &Connection,
    node_id: Uuid,
    title: &str,
    tags: &[String],
    body: &str,
    metadata: Option<&serde_json::Value>,
) -> Result<()> {
    let node_repo = NodeRepo::new(conn);
    node_repo.update_title(node_id, title)?;

    if !body.is_empty() {
        node_repo.set_extra_content(node_id, EXTRA_CONTENT_DETAILS, body)?;
    }

    write_managed_tags(&node_repo, node_id, tags)?;

    // Update metadata as extra content.
    if let Some(meta) = metadata {
        let json = serde_json::to_string(meta)?;
        node_repo.set_extra_content(
            node_id,
            crate::outline::types::EXTRA_CONTENT_METADATA,
            &json,
        )?;
    }

    Ok(())
}

fn paste_managed_node_copy(
    conn: &Connection,
    source_node_id: Uuid,
    new_node_id: Option<Uuid>,
    list_id: Uuid,
    parent_id: Option<Uuid>,
    ordinal: i32,
) -> Result<Uuid> {
    let gen_repo = GeneratorRepo::new(conn);
    let link = gen_repo
        .get_link(source_node_id)?
        .context("source node has no ticket — not a managed node")?;

    bump_ordinals_after(conn, list_id, parent_id, ordinal)?;
    let new_root_id = copy_managed_node_recursive(
        conn,
        source_node_id,
        &link,
        list_id,
        parent_id,
        Some(ordinal),
        new_node_id,
    )?;

    Ok(new_root_id)
}

/// Quick-accept: copy a managed ticket node out to its generator's
/// configured accept destination and enable the configured accept
/// capabilities on it. `Ok(None)` if the source has no ticket or its
/// generator has no destination configured — the caller treats that as
/// inert, not an error.
fn accept_generated_ticket(
    conn: &Connection,
    source_node_id: Uuid,
    new_node_id: Uuid,
) -> Result<Option<Uuid>> {
    let gen_repo = GeneratorRepo::new(conn);
    let Some(link) = gen_repo.get_link(source_node_id)? else {
        return Ok(None);
    };
    let Some(config) = gen_repo.get_config(link.generator_node_id)? else {
        return Ok(None);
    };
    let Some(destination) = config.accept_destination_node_id else {
        return Ok(None);
    };

    guard_not_in_generator_subtree(conn, Some(destination))?;
    let list_id = outline_list_for_node(conn, destination)?;
    let outline = OutlineRepo::new(conn);
    let ordinal = outline.next_ordinal(list_id, Some(destination))?;

    let new_id = copy_managed_node_recursive(
        conn,
        source_node_id,
        &link,
        list_id,
        Some(destination),
        Some(ordinal),
        Some(new_node_id),
    )?;

    // A copy that enables Files itself would override the location the
    // destination (or an ancestor) already gives it with an empty one; it
    // keeps inheriting instead (doc/files-locations.md).
    let provider = inherited_capability_source(conn, destination, Capability::Files)?;
    let caps: Vec<Capability> = config
        .accept_capabilities
        .iter()
        .copied()
        .filter(|cap| !(*cap == Capability::Files && provider.is_some()))
        .collect();
    if !caps.is_empty() {
        NodeRepo::new(conn).enable_capabilities(new_id, &caps)?;
    }

    Ok(Some(new_id))
}

/// Title of the nearest node, from `parent` up, that has `cap` enabled: what
/// a child of `parent` would inherit it from.
pub fn inherited_capability_source(
    conn: &Connection,
    parent: Uuid,
    cap: Capability,
) -> Result<Option<String>> {
    let repo = NodeRepo::new(conn);
    for id in super::ancestor_chain(conn, parent)?.into_iter().rev() {
        if repo.list_capabilities(id)?.contains(&cap) {
            return Ok(Some(repo.get(id)?.map(|n| n.display_title()).unwrap_or_default()));
        }
    }
    Ok(None)
}

/// Give `new_id` the capabilities of `source_id` and their settings. What a
/// copy starts fresh instead, because carrying it over would mislead:
/// lifecycle state and plan (the copy's work has not begun), a ticket and its
/// pull requests (the same ticket on two nodes would be refreshed into both),
/// an explicit branch (two nodes would share one), a visual-design file
/// (saving would overwrite the original's), secret values (they stay with the
/// source), and a generator's managed children and refresh status.
fn copy_capabilities(conn: &Connection, source_id: Uuid, new_id: Uuid) -> Result<()> {
    let node_repo = NodeRepo::new(conn);
    let caps = node_repo.list_capabilities(source_id)?;
    let (src, dst) = (source_id.to_string(), new_id.to_string());
    for cap in &caps {
        if !node_repo.list_capabilities(new_id)?.contains(cap) {
            node_repo.enable_capability(new_id, *cap)?;
        }
        match cap {
            Capability::Spec => {
                let repo = ObligationRepo::new(conn);
                for mut ob in repo.list_for_node(source_id)? {
                    ob.id = Uuid::new_v4();
                    ob.node_id = new_id;
                    ob.visual_design_path = None;
                    repo.insert(&ob)?;
                }
            }
            Capability::Agent => {
                use crate::fleet::repos::node_agent::NodeAgentRepo;
                let repo = NodeAgentRepo::new(conn);
                if let Some(a) = repo.get(&src)? {
                    repo.upsert(
                        &dst,
                        a.platform.as_deref(),
                        a.model.as_deref(),
                        a.effort.as_deref(),
                    )?;
                }
            }
            Capability::Files => {
                use crate::fleet::repos::node_files::NodeFilesRepo;
                let files = NodeFilesRepo::new(conn);
                if let Some(f) = files.get(&src)? {
                    files.set_place(&dst, f.place_id.as_deref())?;
                }
            }
            Capability::Environment => {
                let entries = crate::environment::entries(conn, source_id)?;
                if !entries.is_empty() {
                    crate::environment::set_entries(conn, new_id, &entries)?;
                }
            }
            Capability::LifecycleConfig => {
                let skills = crate::lifecycle_config::skills(conn, source_id)?;
                if !skills.is_empty() {
                    crate::lifecycle_config::set_skills(conn, new_id, &skills)?;
                }
                let agents = crate::lifecycle_config::agents(conn, source_id)?;
                if !agents.is_empty() {
                    crate::lifecycle_config::set_agents(conn, new_id, &agents)?;
                }
                let checks = crate::lifecycle_config::checks(conn, source_id)?;
                if !checks.is_empty() {
                    crate::lifecycle_config::set_checks(conn, new_id, &checks)?;
                }
            }
            Capability::Groups => {
                if crate::groups::by_lifecycle(conn, source_id)? {
                    conn.execute(
                        "UPDATE node_groups SET by_lifecycle = 1 WHERE node_id = ?1",
                        rusqlite::params![crate::outline::uuid_blob::uuid_to_blob(new_id)],
                    )?;
                }
            }
            Capability::Generator => {
                let gen_repo = GeneratorRepo::new(conn);
                if let Some(config) = gen_repo.get_config(source_id)? {
                    gen_repo.set_config(new_id, &config.data_source_type, &config.config_json)?;
                    gen_repo.set_accept_config(
                        new_id,
                        config.accept_destination_node_id,
                        &config.accept_capabilities,
                    )?;
                }
            }
            // Tags are copied by the caller; lifecycle starts at its first
            // state; a ticket is not shared.
            Capability::Tags | Capability::Lifecycle | Capability::Ticket => {}
        }
    }
    Ok(())
}

fn copy_node_subtree(
    conn: &Connection,
    source_node_id: Uuid,
    new_node_id: Option<Uuid>,
    list_id: Uuid,
    parent_id: Option<Uuid>,
    ordinal: Option<i32>,
) -> Result<Uuid> {
    let node_repo = NodeRepo::new(conn);
    let outline = OutlineRepo::new(conn);

    let source = node_repo
        .get(source_node_id)?
        .context("source node not found")?;
    let tags = node_repo.get_tags(source_node_id)?;
    let body = node_repo
        .get_extra_content(source_node_id, EXTRA_CONTENT_DETAILS)?
        .unwrap_or_default();

    // Listed before the copy is inserted: pasting under the source would
    // otherwise find the copy among the source's children and recurse forever.
    let mut stmt = conn.prepare(
        "SELECT e.node_id FROM outline_entries e JOIN nodes n ON n.id = e.node_id
         WHERE e.parent_id = ?1 AND e.list_id = ?2 AND n.managed = 0
         ORDER BY e.ordinal",
    )?;
    let child_ids: Vec<Uuid> = stmt
        .query_map(
            params![
                crate::outline::uuid_blob::uuid_to_blob(source_node_id),
                crate::outline::uuid_blob::uuid_to_blob(list_id)
            ],
            |row| row.get::<_, Vec<u8>>(0),
        )?
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .map(|b| crate::outline::uuid_blob::blob_to_uuid_sql(&b))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let new_id = new_node_id.unwrap_or_else(Uuid::new_v4);
    let base = crate::outline::slug::derive_node_slug(&source.title, None);
    let slug = crate::outline::slug::allocate_unique_slug(conn, &base, Some(new_id))?;
    node_repo.create_with_id(new_id, &slug, &source.title)?;

    let ordinal = match ordinal {
        Some(o) => o,
        None => outline.next_ordinal(list_id, parent_id)?,
    };
    outline.insert(&OutlineEntry {
        node_id: new_id,
        list_id,
        parent_id,
        ordinal,
        collapsed: false,
    })?;

    if !body.is_empty() {
        node_repo.set_extra_content(new_id, EXTRA_CONTENT_DETAILS, &body)?;
    }
    if !tags.is_empty() {
        write_managed_tags(&node_repo, new_id, &tags)?;
    }
    copy_capabilities(conn, source_node_id, new_id)?;


    for child_id in child_ids {
        copy_node_subtree(conn, child_id, None, list_id, Some(new_id), None)?;
    }
    Ok(new_id)
}

fn copy_managed_node_recursive(
    conn: &Connection,
    source_node_id: Uuid,
    link: &crate::outline::repos::generator::ManagedNodeLink,
    list_id: Uuid,
    parent_id: Option<Uuid>,
    ordinal: Option<i32>,
    forced_id: Option<Uuid>,
) -> Result<Uuid> {
    let node_repo = NodeRepo::new(conn);
    let outline = OutlineRepo::new(conn);
    let gen_repo = GeneratorRepo::new(conn);

    let source = node_repo
        .get(source_node_id)?
        .context("source node not found")?;
    let tags = node_repo.get_tags(source_node_id)?;
    let body = node_repo
        .get_extra_content(source_node_id, EXTRA_CONTENT_DETAILS)?
        .unwrap_or_default();

    // Listed before the copy is inserted: pasting under the source would
    // otherwise find the copy among the source's children and recurse forever.
    let mut stmt = conn.prepare(
        "SELECT e.node_id FROM outline_entries e
         JOIN nodes n ON n.id = e.node_id
         WHERE e.parent_id = ?1 AND n.managed = 1",
    )?;
    let child_ids: Vec<Uuid> = stmt
        .query_map(
            params![crate::outline::uuid_blob::uuid_to_blob(source_node_id)],
            |row| {
                let blob: Vec<u8> = row.get(0)?;
                Ok(blob)
            },
        )?
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .map(|b| crate::outline::uuid_blob::blob_to_uuid_sql(&b))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);

    let title = source.title.clone();
    let new_id = forced_id.unwrap_or_else(Uuid::new_v4);
    let base = crate::outline::slug::derive_node_slug(&title, None);
    let slug = crate::outline::slug::allocate_unique_slug(conn, &base, Some(new_id))?;
    let new_node = node_repo.create_with_id(new_id, &slug, &title)?;

    let ordinal = match ordinal {
        Some(o) => o,
        None => outline.next_ordinal(list_id, parent_id)?,
    };
    outline.insert(&OutlineEntry {
        node_id: new_node.id,
        list_id,
        parent_id,
        ordinal,
        collapsed: false,
    })?;

    if !body.is_empty() {
        node_repo.set_extra_content(new_node.id, EXTRA_CONTENT_DETAILS, &body)?;
    }
    if !tags.is_empty() {
        write_managed_tags(&node_repo, new_node.id, &tags)?;
    }
    // The copy is the same ticket, which is what keeps refreshes reaching
    // it. Only a ticket source gets the Ticket capability.
    if link.is_ticket() {
        node_repo.enable_capability(new_node.id, Capability::Ticket)?;
    }
    crate::fleet::repos::task::TaskRepo::new(conn)
        .update_ticket(&new_node.id.to_string(), Some(&link.external_id))?;


    for child_id in child_ids {
        let Some(child_link) = gen_repo.get_link(child_id)? else {
            // A managed node with no ticket has no source to follow.
            continue;
        };
        copy_managed_node_recursive(
            conn,
            child_id,
            &child_link,
            list_id,
            Some(new_node.id),
            None,
            None,
        )?;
    }

    Ok(new_node.id)
}
