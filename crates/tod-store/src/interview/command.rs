//! Interview writes, each executed by the fleet writer inside one transaction.

use super::types::*;
use crate::outline::OutlineMutation;
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum InterviewCommand {
    /// Atomically replace an in-flight workflow run with a new revision.
    MigrateWorkflow { request: crate::workflow_migration::Request },

    /// Publish an immutable version of authored agent instructions.
    PublishWorkflowAction { request: crate::workflow_actions::Publish },

    /// Create, save, or publish a workflow definition as the operator.
    WorkflowCatalog(crate::workflow_catalog::Command),

    /// An obligation or content write.
    Outline {
        mutation: OutlineMutation,
    },

    /// Several outline writes the user made with one gesture (moving an
    /// obligation into another section): all of them or none, and one step to
    /// undo, named `label`. Only the user's.
    OutlineSteps {
        label: String,
        mutations: Vec<OutlineMutation>,
    },

    /// Advance or record evidence for an assigned user-defined workflow.
    WorkflowRun { mutation: crate::workflow_run::Mutation },

    /// Append a note to a node's notes list.
    AddNote {
        node_id: Uuid,
        text: String,
    },

    /// Add an entry to a node's timeline (its Activity). `tod-cli decisions ask`
    /// leaves one for each request it refuses as a GitHub rate limit, which is
    /// the count that bounds the refusal.
    RecordTimeline { entry: crate::node_timeline::TimelineEntry },

    // ── Conversation ────────────────────────────────────────────────────
    /// Start a conversation about `focus` with a caller-chosen id.
    CreateConversation {
        id: Uuid,
        focus: crate::conversation::Focus,
        /// Which protocol runs it.
        #[serde(default)]
        protocol: crate::conversation::ProtocolKind,
        #[serde(default)]
        platform: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<String>,
    },
    /// Record which lifecycle transition a gate-check or on-entry
    /// conversation is about.
    SetConversationTransition {
        conversation_id: Uuid,
        from_state: String,
        to_state: String,
    },
    /// Record which group of the phase's skills a conversation works with
    /// (`lifecycle_config::groups`); a later group runs in a session of its own.
    SetConversationSkillGroup {
        conversation_id: Uuid,
        group: usize,
    },
    /// Record which of a review round's reviewers a review conversation is
    /// and, for the risk reviewer, the main reviewer's conversation of its
    /// round (`crate::review::round`).
    SetConversationReviewer {
        conversation_id: Uuid,
        reviewer: crate::review::Reviewer,
        #[serde(default)]
        round: Option<Uuid>,
    },
    /// Append a transcript entry; returns its `seq`.
    AppendConversationTurn {
        conversation_id: Uuid,
        role: crate::conversation::TurnRole,
        #[serde(default)]
        body: String,
        /// An agent reply's streamed parts, when the provider reported them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parts: Vec<crate::conversation::ReplyPart>,
        /// The part of what was sent to the agent that is not the user's own
        /// text (the protocol delta prepended to a user turn). `None` for a
        /// continuation turn, and for every non-user turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sent_context: Option<String>,
        /// Images attached to a user turn, already saved under the data root.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::conversation::TurnAttachment>,
    },
    /// Close the turns left waiting on an agent when `host` last stopped (at
    /// its startup, before any turn of its own is in flight); returns their
    /// conversations.
    CloseInterruptedConversationTurns { host: crate::conversation::TurnHost, body: String },
    /// Record the provider session the conversation continues (`None` clears
    /// it, so the next message starts a fresh one).
    SetConversationSession {
        conversation_id: Uuid,
        #[serde(default)]
        agent_session_id: Option<String>,
        #[serde(default)]
        session_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        launch: Option<tod_agent::AgentLaunchOptions>,
    },
    /// Record a scan of outside review findings or the reason it failed.
    RecordOutsideFindings { scan: crate::outside_findings::Scan },
    CreateAttributionBatch { batch: crate::attribution::Batch },
    RecordSessionProfile { observation: crate::session_profiles::Observation },
    SetConversationTranscriptMissing { conversation: Uuid, reason: Option<String> },
    RegisterShepherdSession(crate::shepherd_sessions::Register),
    MeasureShepherdSession { conversation: Uuid, tokens: Option<u64>, idle_ms: Option<u64> },
    RecordEgregiousFindings { findings: crate::egregious::Findings },
    RaiseUrgentLesson { node: Uuid, lesson: Uuid },
    FinishUrgentLesson { lesson: Uuid },
    ObserveShepherdSession {
        conversation: Uuid, at: i64, fingerprint: Option<String>, problem: Option<String>,
        observation: Option<crate::session_profiles::Observation>,
    },
    RecordCommonLookups { since: i64, before: i64, min_nodes: usize },
    CreateEfficiencyRead { assignment: crate::efficiency_reads::Assignment },
    SaveEfficiencyPass { report: crate::efficiency_reads::Pass },
    MatchPatterns { lessons: Vec<Uuid> },
    SortPattern(crate::patterns::Sort),
    RecordImprovementChange(crate::improvement_changes::RecordChange),
    SaveChangeReplay {
        node: Uuid,
        changes: Vec<Uuid>,
        check: crate::improvement_changes::ReplayCheck,
    },
    SaveChangeWatch {
        change: Uuid,
        merged_at: i64,
        required: std::collections::BTreeSet<String>,
        observations: Vec<crate::watch::Observation>,
    },
    ImprovementRun(crate::improvement_runs::Op),
    RecordBackfill(crate::backfill::Batch),
    RecordImprovementImport(crate::improvement_import::Import),
    RecordArchivedChange(crate::improvement_changes::ArchivedChange),
    AuditImprovementPatterns { run: Uuid, settings: crate::settings::ProcessReviewSettings },
    ReserveImprovementRead(crate::improvement_spend::Reserve),
    SettleImprovementRead(crate::improvement_spend::Settled),
    MeasureImprovementChanges { node: Uuid, sizes: Vec<crate::improvement_changes::MeasuredChange> },
    FileOverlayProposal { proposal: crate::overlay::upstream::Proposal, interval: i64 },
    AcceptOverlayProposal { id: Uuid, source: std::path::PathBuf },
    QueueOverlayReview { review: crate::overlay::review::Queue },
    DecideOverlayReview { choice: crate::overlay::review::Choice },
    CompleteOverlayReview { node: Uuid, commit: String },
    RecordPatternReview { node: Uuid, selection: crate::patterns::Selection, at: i64 },
    ClaimAttributionBatch { conversation: Uuid, at: i64 },
    RecordAttributionResult { conversation: Uuid, error: Option<String> },
    RecordReviewTurnHead { head: crate::review_capture::TurnHead },
    QueueReviewStay { node: Uuid, phase: String, start_at: i64, end_at: i64 },
    FinishReviewStay { stay: crate::review_capture::Stay, writes: Vec<crate::review_capture::FindingLesson> },
    /// Record the version and measured parts of a dispatched user turn.
    StampConversationContext {
        conversation_id: Uuid,
        seq: i64,
        stamp: crate::context_versions::Stamp,
    },
    /// Record the context the conversation's first turn sent.
    SetConversationOpeningContext {
        conversation_id: Uuid,
        context: String,
    },
    /// Record, on a user turn, everything sent with the user's text that was
    /// not the text itself (the opening context or rotation snapshot, and the
    /// delta).
    SetConversationTurnSentContext {
        conversation_id: Uuid,
        seq: i64,
        sent_context: String,
    },
    /// A user edit made from the conversation view: recorded as the user's
    /// action, and it clears the item's unsure flag.
    ConversationEdit {
        conversation_id: Uuid,
        mutation: OutlineMutation,
    },
    /// Flag an item the conversation changed as unsure.
    FlagConversationItem {
        conversation_id: Uuid,
        entity: crate::conversation::Entity,
        entity_id: Uuid,
        reason: String,
    },
    UnflagConversationItem {
        conversation_id: Uuid,
        entity: crate::conversation::Entity,
        entity_id: Uuid,
    },
    /// Store a report against the conversation's turn in progress,
    /// replacing any earlier one for that turn.
    RecordConversationReport { conversation_id: Uuid, body: Value },
    /// Record a pending decision on a node, for the user to answer
    /// (`crate::decisions`). Agents only ask; there is no answer command
    /// here on purpose — answering is the user's.
    AskDecision {
        node_id: Uuid,
        /// The conversation asking.
        #[serde(default)]
        conversation_id: Option<Uuid>,
        /// The protocol running that conversation, e.g. `implement`.
        #[serde(default)]
        protocol: Option<String>,
        decision: crate::decisions::NewDecision,
    },
    /// Record the user's answer to a pending decision (`crate::decisions`):
    /// append-only, so a change of mind is a new answer row, never an
    /// update. Not offered by `tod-cli`: answering is the user's, from the
    /// task panel, which runs this through `AgentRuns::answer_decision`.
    AnswerDecision {
        decision_id: Uuid,
        #[serde(default)]
        option: Option<i64>,
        #[serde(default)]
        text: Option<String>,
    },
    /// tod's own answer to a request it can settle mechanically (a bot that
    /// stayed silent after every ask, a failure the base branch has too):
    /// recorded `decided_by = tod` with the rationale saying what was tried
    /// (`DecisionRepo::answer_settled`, which refuses any other request). Not
    /// offered by `tod-cli`, and refused to an agent session.
    SettleDecision {
        decision_id: Uuid,
        option: i64,
        #[serde(default)]
        text: Option<String>,
        rationale: String,
    },
    /// Mark the node's `state` phase ready for evaluation (`crate::phase`).
    /// Who it is from comes from the actor, as for the two below.
    PhaseReady { node_id: Uuid, state: String },
    /// Certify the node's `state` phase over its inputs as they stand now.
    PhaseCertify {
        node_id: Uuid,
        state: String,
        note: String,
    },
    /// Send the node's `state` phase back to its agent with these fixes.
    PhaseReject {
        node_id: Uuid,
        state: String,
        fixes: Vec<String>,
        /// In `verifying` only: the obligations whose verdicts the evidence
        /// evaluator withdraws, so verification rules on them again.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        reopen: Vec<Uuid>,
    },
    /// An agent sends its node back to an earlier state
    /// (`tod-cli lifecycle send-back`, `crate::send_back::execute`).
    SendBack(crate::send_back::Request),
    /// The phase agent a dispute was sent to settles it
    /// (`tod-cli lifecycle resolve-dispute`, `crate::send_back::resolve`).
    ResolveDispute(crate::send_back::Resolution),
    /// The app gives a phase its suspended certificate back when what it
    /// covers is unchanged since the node left the phase
    /// (`crate::phase::restore_suspended`).
    RestoreCertificate { node_id: Uuid },
    /// The app starts a guidance selection run for a node, with its own
    /// trigger matches (`crate::guidance::start_run`).
    StartGuidanceRun(crate::guidance::NewRun),
    /// The guidance selector or the user selects an item of a node's
    /// guidance (`tod-cli guidance select`/`add`, `crate::guidance::select`).
    SelectGuidance(crate::guidance::Selection),
    /// The user removes an item from a node's guidance
    /// (`tod-cli guidance remove`, the task panel).
    RemoveGuidance { node_id: Uuid, kind: String, item: String },
    /// The app finishes a guidance selection run (`crate::guidance::finish_run`).
    FinishGuidanceRun { run_id: Uuid },
    /// A write of cross-node incidents (`crate::incidents`): an observation,
    /// the daemon's tick, a release. Returns the operation's result.
    Incident(crate::incidents::Op),
    /// Record that a node is blocked on another (`tod-cli lifecycle block`,
    /// `crate::node_blocks::block`). Any actor but an evaluator may.
    BlockNode { node_id: Uuid, on: Uuid, reason: String },
    /// What changed in the node's draft at `head` (`crate::draft_briefs`):
    /// the PR agent's, once only a person is left.
    DraftBrief { node_id: Uuid, head: String, summary: String, diagram: Option<crate::brief_diagram::Diagram> },
    RequireRelease { node_id: Uuid, on: Uuid, reason: String },
    SyncLinearPrerequisites {
        node_id: Uuid,
        ticket: String,
        issue: String,
        prerequisites: Vec<crate::node_blocks::LinearPrerequisite>,
    },
    /// Clear a node's block (`tod-cli lifecycle unblock`, the task panel's
    /// Unblock, and the autopilot when the blocker shipped): the user or the
    /// autopilot only (`crate::node_blocks::clear`).
    UnblockNode { node_id: Uuid },
    ClearNodeBlock { node_id: Uuid, block_id: Uuid },
    /// File a suggestion on a node (`tod-cli suggest ticket`, the app, triage;
    /// `crate::suggestions::file`). Never blocks the node.
    FileSuggestion(crate::suggestions::NewSuggestion),
    /// Record a tracker search's result on a suggestion filed without one.
    SetSuggestionDuplicates {
        id: Uuid,
        duplicates: Vec<crate::suggestions::Duplicate>,
        checked: bool,
        #[serde(default)]
        note: String,
    },
    /// The user accepts (with the ticket created) or dismisses a suggestion
    /// (`crate::suggestions::resolve`). Not offered by `tod-cli`.
    ResolveSuggestion { id: Uuid, status: String, result_id: String, result_url: String },
    /// The user's "Shouldn't have asked" on a request
    /// (`crate::request_feedback`). Not offered by `tod-cli`.
    RecordRequestFeedback(crate::request_feedback::NewRequestFeedback),
    /// Change a request feedback row's verdict and note.
    UpdateRequestFeedback {
        id: Uuid,
        verdict: String,
        #[serde(default)]
        note: Option<String>,
    },
    /// A write of triage (`crate::triage`): the session linked to a request,
    /// its answer, escalation, conversions, the user's in-chat settlement, or
    /// the closing reflection.
    Triage(crate::triage::Op),
    /// The tag-change check's answer, or its failure (`crate::tag_checks`).
    TagCheck(crate::tag_checks::Op),
    /// A write of the improvement lessons (`crate::lessons`): the user's own
    /// words, declining one, marking some applied.
    Lessons(crate::lessons::Op),
    /// A write of the Shepherd's state (`crate::shepherd`): on, off, paused,
    /// the tasks it holds and the user's steering.
    Shepherd(crate::shepherd::Op),
    /// A write of the saved views and collections (`crate::saved_views`).
    SavedViews(crate::saved_views::Op),
    /// What tod keeps about the chats a person holds (`crate::chats`).
    Chats(crate::chats::Op),
    /// A write of the notification choices and command shortcuts
    /// (`crate::machine_settings`).
    MachineSettings(crate::machine_settings::Op),
    /// A write of a workflow improvement proposal (`crate::workflow_proposals`).
    WorkflowProposals(crate::workflow_proposals::Op),
    /// A write of relationship types, links and tag effects (`crate::relationships`).
    Relationships(crate::relationships::Op),
    /// A write of what a task implements of a product definition
    /// (`crate::implements`, REQ-PRODUCT-02).
    Implements(crate::implements::Op),
    /// Turn every ancestor that passed obligations down into a tag and apply
    /// it where they reached (`crate::tag_migration`). Planned again here, so
    /// what is applied is what the database holds at that moment.
    TagsFromAncestors { at: i64 },
    /// A write of where lessons came from, analyses and watched metrics
    /// (`crate::improvement_local`).
    ImprovementLocal(crate::improvement_local::Op),
    /// Record an open code review finding on a node (`crate::review`).
    AddReviewFinding {
        node_id: Uuid,
        /// The review conversation recording it.
        #[serde(default)]
        conversation_id: Option<Uuid>,
        finding: crate::review::NewFinding,
    },
    /// Record one entry of a review conversation's coverage: a lens it swept,
    /// or its saturation pass (`crate::review::coverage`).
    RecordReviewCoverage {
        conversation_id: Uuid,
        entry: crate::review::NewCoverage,
    },
    /// Record a review conversation finished; refused, naming what is
    /// missing, until its coverage is complete
    /// (`crate::review::coverage::record_done`).
    RecordReviewDone { conversation_id: Uuid },
    /// Link a pull request to a node, once `tod-cli pr open` has created it
    /// (`crate::github::NodePrRepo::add`: the Ticket capability's
    /// `linked_prs`).
    RecordNodePr {
        node_id: Uuid,
        owner: String,
        repo: String,
        pr_number: i64,
        url: String,
    },
    /// Unlink a pull request from a node (`crate::github::NodePrRepo::remove`);
    /// `url` is the link as given, and the result says whether one was linked.
    UnlinkNodePr {
        node_id: Uuid,
        owner: String,
        repo: String,
        pr_number: i64,
    },
    /// Record that a review finding was posted on the pull request, as review
    /// thread `thread` or (`None`) in the review's text (`crate::review`).
    RecordFindingPosted {
        finding_id: Uuid,
        #[serde(default)]
        thread: Option<String>,
    },
    /// Respond to a review finding: its status, and the fix or why not.
    RespondReviewFinding {
        finding_id: Uuid,
        status: String,
        #[serde(default)]
        response: Option<String>,
    },
    /// Mark a finding fixed by a quick fix whose small review was clean
    /// (`ReviewRepo::settle_by_quick_fix`).
    SettleReviewFinding {
        finding_id: Uuid,
        quick_fix: Uuid,
        response: String,
    },
    /// Change a finding's scores (the user's edit in the findings panel);
    /// a `None` score stays as it is (`ReviewRepo::rescore`).
    RescoreReviewFinding {
        finding_id: Uuid,
        #[serde(default)]
        importance: Option<String>,
        #[serde(default)]
        impact: Option<String>,
        #[serde(default)]
        complexity: Option<String>,
    },
    /// Record verification's verdict on one obligation, as it holds for
    /// `node_id` (`crate::verification`).
    RecordObligationVerdict {
        node_id: Uuid,
        obligation_id: Uuid,
        /// The verification conversation recording it.
        #[serde(default)]
        conversation_id: Option<Uuid>,
        status: String,
        evidence: String,
        /// How it was reached (`verification::VERDICT_METHODS`); required
        /// for `verified`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<String>,
        /// What was run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ran: Option<String>,
    },
    /// Verification cannot exercise an obligation here: file one `access`
    /// request for what it needs (`VerdictRepo::block`).
    BlockObligation {
        node_id: Uuid,
        obligation_id: Uuid,
        #[serde(default)]
        conversation_id: Option<Uuid>,
        need: String,
        #[serde(default)]
        command: String,
        /// What was tried and what happened.
        evidence: String,
        #[serde(default)]
        after: String,
    },
    /// Withdraw what verification confirmed on a node whose code changed
    /// since (`PlanStepRepo::reopen_verification`).
    ReopenVerification { node_id: Uuid, why: String },
    /// Open a node's implementation steps and verdicts again because its
    /// branch holds none of their code (`PlanStepRepo::reopen_lost_work`).
    ReopenLostWork { node_id: Uuid, why: String },
    /// Open a node's implementation steps and verdicts again because the user
    /// sent the node back to rebuild them (a decision option that moves the
    /// node: `tod_core::lifecycle::send_back`). Same effect on the steps as
    /// `ReopenLostWork` (`PlanStepRepo::reopen_lost_work`).
    ReopenForRework { node_id: Uuid, why: String },
    /// Withdraw a pending decision that no longer needs an answer
    /// (`DecisionRepo::withdraw`): the app's own, when what it asked about
    /// was settled without the user.
    WithdrawDecision { decision_id: Uuid },
    /// Hold plan steps up with a pending decision (`plan update --decision`,
    /// `DecisionRepo::link_steps`): one cause, one request.
    LinkDecisionSteps { decision_id: Uuid, step_ids: Vec<Uuid> },
    /// Several commands as one: they run in order inside the one transaction
    /// the writer gives a command, so all take effect or none does (`plan
    /// update --decision`: the step handed back and the question holding it).
    Batch { commands: Vec<InterviewCommand> },
    /// Record an evaluation's verdict on a node's incoming changes and
    /// resolve the entries it covers (`crate::incoming`): `action_ids`, or
    /// every pending entry when unset.
    ResolveIncoming {
        node_id: Uuid,
        affects: String,
        note: String,
        #[serde(default)]
        action_ids: Option<Vec<i64>>,
        #[serde(default)]
        conversation_id: Option<Uuid>,
    },
    /// Clear a node's incoming entries with no verdict: they net to nothing.
    ClearIncoming { node_id: Uuid },
    /// Record the `learn` retrospective of the pass a node is finishing
    /// (`crate::learn`); stored for good when the node reaches `done`.
    RecordLearnOutput { node_id: Uuid, content: String },
    /// Point a conversation at the fleet run its agent process belongs to.
    SetConversationAgentRun {
        conversation_id: Uuid,
        #[serde(default)]
        agent_run_id: Option<String>,
    },
    /// Reverse actions newest-first, as the user. Applies nothing (and
    /// returns `needs_confirmation`) when an item changed since the
    /// conversation last touched it, unless `force`, or when unselected
    /// actions depend on the selection, unless `include_dependents`.
    ReverseConversationActions {
        conversation_id: Uuid,
        action_ids: Vec<i64>,
        #[serde(default)]
        include_dependents: bool,
        #[serde(default)]
        force: bool,
    },
    /// Record what a node now waits on (`crate::waits`).
    RecordWait {
        node_id: Uuid,
        wait: crate::waits::NewWait,
    },
    /// Record an explicit user request to a node (`crate::node_requests`).
    RecordNodeRequest { node_id: Uuid, kind: String, by: String, at: i64 },
    /// Consume a request: when and by whom (`crate::node_requests::consume`).
    ConsumeNodeRequest { request_id: Uuid, by: String, at: i64 },
    /// Record what a node's runner is doing (`crate::run_state`).
    SetRunState { node_id: Uuid, draft: crate::run_state::Draft, writer: String, at: i64 },
    /// Close what a `done` node still has open (`crate::done_close::sweep`).
    CloseDoneNodes { at: i64 },
    /// Move a wait to another state (`satisfied`, `cancelled`, `expired`).
    SetWaitState { wait_id: Uuid, state: String },
    /// Set a pending wait's next time (a poll's next check).
    RescheduleWait { wait_id: Uuid, due_at: i64 },
    /// A look at what a wait is for failed (`crate::waits::WaitRepo::record_failure`):
    /// retry at `retry_due_at`, or `None` when asking again cannot help.
    WaitFailed {
        wait_id: Uuid,
        error: String,
        retry_due_at: Option<i64>,
        /// False: the failure spends none of the retry budget.
        #[serde(default = "default_true")]
        spend_attempt: bool,
    },
    /// End the waits nothing can serve any more (`crate::waits::sweep`), and,
    /// with `expire_grace_ms`, those long past due that nothing is looking
    /// at (`crate::waits::expire_overdue`).
    SweepWaits {
        #[serde(default)]
        expire_grace_ms: Option<i64>,
    },
}

/// Append a phase event, attributed to `actor` (`crate::phase::certifier_for_actor`).
fn record_phase(
    conn: &Connection,
    actor: &str,
    node_id: Uuid,
    state: &str,
    kind: &str,
    body: &str,
) -> Result<Value> {
    let (conversation_id, certifier) = crate::phase::certifier_for_actor(conn, actor)?;
    let event = crate::phase::PhaseRepo::new(conn).record(
        node_id,
        state,
        kind,
        conversation_id,
        certifier,
        body,
    )?;
    Ok(json!({
        "id": event.id,
        "state": event.state,
        "kind": event.kind,
        "digest": event.digest,
        "certifier": event.certifier,
    }))
}

/// Execute `command` as `actor` (`user`, or an interview agent session id).
pub fn execute(
    conn: &Connection,
    media_root: &Path,
    actor: &str,
    command: &InterviewCommand,
) -> Result<Value> {
    if !matches!(command, InterviewCommand::Lessons(crate::lessons::Op::Attribute { .. }))
        && let Some(id) = crate::conversation::actor_conversation(actor)
            .or_else(|| crate::conversation::agent_actor_conversation(actor))
        && crate::conversation::ConversationRepo::new(conn).get(id)?
            .is_some_and(|conversation| conversation.protocol == crate::conversation::ProtocolKind::Attribution)
    {
        bail!("refused: attribution may only record lesson attribution");
    }
    if !matches!(command, InterviewCommand::Lessons(crate::lessons::Op::Waste(_)))
        && let Some(id) = crate::conversation::actor_conversation(actor)
            .or_else(|| crate::conversation::agent_actor_conversation(actor))
        && crate::conversation::ConversationRepo::new(conn).get(id)?
            .is_some_and(|conversation| conversation.protocol == crate::conversation::ProtocolKind::Efficiency)
    {
        bail!("refused: the efficiency reader may only record waste on its assigned transcript");
    }
    let author = if actor.starts_with(SHEPHERD_ACTOR_PREFIX) { actor } else { AUTHOR_USER };

    // An evaluator judges a phase; it never changes what it judges
    // (`doc/lifecycle/phase-agents.md`). It may send the work back to the
    // phase that got it wrong, which changes nothing it judged.
    if !matches!(
        command,
        InterviewCommand::AskDecision { .. }
            | InterviewCommand::PhaseCertify { .. }
            | InterviewCommand::PhaseReject { .. }
            | InterviewCommand::SendBack(_)
            | InterviewCommand::Triage(_)
            | InterviewCommand::TagCheck(_)
            | InterviewCommand::Lessons(_)
    ) &&crate::phase::certifier_for_actor(conn, actor)?.1 == crate::phase::CERTIFIER_INDEPENDENT
    {
        bail!(
            "an evaluator does not change the node: certify the phase, reject it with \
            the fixes it needs, or ask the user"
        );
    }

    match command {
        InterviewCommand::MigrateWorkflow { request } => {
            if actor != ACTOR_USER {
                bail!("only the user may change an active workflow's revision");
            }
            Ok(serde_json::to_value(crate::workflow_migration::apply(conn, request)?)?)
        }
        InterviewCommand::PublishWorkflowAction { request } => {
            if actor != ACTOR_USER {
                bail!("only the user may publish workflow actions");
            }
            Ok(serde_json::to_value(crate::workflow_actions::publish(conn, request)?)?)
        }
        InterviewCommand::WorkflowCatalog(command) => {
            if actor != ACTOR_USER {
                bail!("only the user may edit workflow definitions");
            }
            crate::workflow_catalog::execute(conn, command)
        }
        InterviewCommand::Outline { mutation } => {
            if actor != ACTOR_USER {
                crate::outline::check_references(conn, mutation)?;
            }
            if let Some(prefixed) = actor.strip_prefix(crate::conversation::ACTOR_PREFIX) {
                // A conversation's agent: record the write in its action log.
                let conversation_id = crate::conversation::actor_conversation(actor)
                    .with_context(|| format!("bad conversation actor id `{prefixed}`"))?;
                let conversations = crate::conversation::ConversationRepo::new(conn);
                if conversations.get(conversation_id)?.is_none() {
                    bail!("conversation {conversation_id} not found");
                }
                let turn_seq = conversations.max_user_seq(conversation_id)?;
                let action = crate::conversation::record_and_execute(
                    conn,
                    conversation_id,
                    crate::conversation::ActionActor::Agent,
                    turn_seq,
                    mutation.clone(),
                    media_root,
                )?;
                return Ok(json!({ "action": action }));
            }
            // Outside a conversation: still recorded, as this actor's.
            let mutation = crate::conversation::normalize(mutation.clone());
            crate::conversation::record_direct(conn, actor, &mutation, media_root)?;
            Ok(json!({}))
        }

        InterviewCommand::OutlineSteps { mutations, .. } => {
            anyhow::ensure!(actor == ACTOR_USER, "Only the user makes several outline changes as one step.");
            for mutation in mutations {
                let mutation = crate::conversation::normalize(mutation.clone());
                crate::conversation::record_direct(conn, actor, &mutation, media_root)?;
            }
            Ok(json!({}))
        }

        InterviewCommand::WorkflowRun { mutation } => {
            anyhow::ensure!(actor == ACTOR_USER, "Only an operator can change a workflow run.");
            crate::workflow_run::apply(conn, mutation)
        }

        InterviewCommand::CreateConversation {
            id,
            focus,
            protocol,
            platform,
            model,
            effort,
        } => {
            let conversation = crate::conversation::ConversationRepo::new(conn).create_with_id(
                *id,
                *focus,
                *protocol,
                platform.as_deref(),
                model.as_deref(),
                effort.as_deref(),
            )?;
            Ok(json!({ "id": conversation.id.to_string() }))
        }
        InterviewCommand::SetConversationTransition {
            conversation_id,
            from_state,
            to_state,
        } => {
            crate::conversation::ConversationRepo::new(conn).set_transition(
                *conversation_id,
                from_state,
                to_state,
            )?;
            Ok(json!({}))
        }
        InterviewCommand::SetConversationSkillGroup { conversation_id, group } => {
            crate::conversation::ConversationRepo::new(conn).set_skill_group(*conversation_id, *group)?;
            Ok(json!({}))
        }
        InterviewCommand::SetConversationReviewer { conversation_id, reviewer, round } => {
            crate::conversation::ConversationRepo::new(conn).set_reviewer(*conversation_id, *reviewer, *round)?;
            Ok(json!({}))
        }
        InterviewCommand::AppendConversationTurn {
            conversation_id,
            role,
            body,
            parts,
            sent_context,
            attachments,
        } => {
            let repo = crate::conversation::ConversationRepo::new(conn);
            if repo.get(*conversation_id)?.is_none() {
                bail!("conversation {conversation_id} not found");
            }
            let turn = repo.append_turn_with_parts_and_context(
                *conversation_id,
                *role,
                body,
                parts,
                sent_context.as_deref(),
                attachments,
            )?;
            Ok(json!({ "seq": turn.seq }))
        }
        InterviewCommand::CloseInterruptedConversationTurns { host, body } => {
            let ids = crate::conversation::ConversationRepo::new(conn).close_interrupted_turns(*host, body)?;
            Ok(json!({ "conversations": ids.iter().map(Uuid::to_string).collect::<Vec<_>>() }))
        }
        InterviewCommand::SetConversationSession {
            conversation_id,
            agent_session_id,
            session_name,
            launch,
        } => {
            crate::conversation::ConversationRepo::new(conn).set_agent_session_with_launch(
                *conversation_id,
                agent_session_id.as_deref(),
                session_name.as_deref(),
                launch.as_ref(),
            )?;
            Ok(json!({}))
        }
        InterviewCommand::RecordReviewTurnHead { head } => {
            ensure!(actor == ACTOR_USER, "review heads come from the conversation driver");
            crate::review_capture::record_head(conn, head)?;
            Ok(json!({}))
        }
        InterviewCommand::QueueReviewStay { node, phase, start_at, end_at } => {
            ensure!(actor == ACTOR_USER, "review stays come from the lifecycle");
            crate::review_capture::enqueue(conn, *node, phase, *start_at, *end_at)?;
            Ok(json!({}))
        }
        InterviewCommand::FinishReviewStay { stay, writes } => {
            ensure!(actor == ACTOR_USER, "review capture runs as the operator");
            crate::improvement_audit::mark_live(conn, crate::lessons::SOURCE_REVIEW, crate::outline::now_ms())?;
            crate::review_capture::finish(conn, stay, writes)?;
            Ok(json!({}))
        }
        InterviewCommand::ClaimAttributionBatch { conversation, at } => {
            ensure!(actor == ACTOR_USER, "only the app claims attribution");
            Ok(json!({ "claimed": crate::attribution::claim(conn, *conversation, *at)? }))
        }
        InterviewCommand::RecordAttributionResult { conversation, error } => {
            ensure!(actor == ACTOR_USER, "only the app records attribution attempts");
            crate::attribution::record_result(conn, *conversation, error.as_deref())?;
            Ok(json!({}))
        }
        InterviewCommand::MatchPatterns { lessons } => {
            ensure!(actor == ACTOR_USER, "only the app matches pattern cases");
            for id in lessons {
                if let Some(lesson) = crate::lessons::get(conn, *id)? {
                    crate::patterns::assign(conn, &lesson)?;
                }
            }
            Ok(json!({}))
        }
        InterviewCommand::SortPattern(op) => {
            Ok(json!({ "pattern": crate::patterns::sort(conn, actor, op)? }))
        }
        InterviewCommand::MeasureImprovementChanges { node, sizes } => {
            ensure!(actor == ACTOR_USER, "only the app measures improvement changes");
            crate::improvement_changes::set_sizes(conn, *node, sizes)?;
            Ok(json!({}))
        }
        InterviewCommand::ReserveImprovementRead(request) => {
            ensure!(actor == ACTOR_USER, "only the app reserves mining budget");
            Ok(json!({ "reserved": crate::improvement_spend::reserve(conn, request)? }))
        }
        InterviewCommand::SettleImprovementRead(actual) => {
            ensure!(actor == ACTOR_USER, "only the app settles mining budget");
            crate::improvement_spend::settle(conn, actual)?;
            Ok(json!({}))
        }
        InterviewCommand::AuditImprovementPatterns { run, settings } => {
            ensure!(actor == ACTOR_USER, "only the app audits improvement patterns");
            crate::improvement_audit::check_patterns(conn, *run, settings)?;
            Ok(json!({}))
        }
        InterviewCommand::RecordArchivedChange(change) => {
            ensure!(actor == ACTOR_USER, "only the app records archival ledger changes");
            Ok(json!({ "changed": crate::improvement_changes::record_archived(conn, change)? }))
        }
        InterviewCommand::RecordImprovementImport(import) => {
            ensure!(actor == ACTOR_USER, "only the app records imported evidence");
            Ok(serde_json::to_value(crate::improvement_import::record(conn, import)?)?)
        }
        InterviewCommand::RecordBackfill(batch) => {
            ensure!(actor == ACTOR_USER, "only the app records backfill evidence");
            Ok(serde_json::to_value(crate::backfill::apply(conn, batch)?)?)
        }
        InterviewCommand::ImprovementRun(op) => {
            ensure!(actor == ACTOR_USER, "only the operator controls mining jobs");
            crate::improvement_runs::execute(conn, op)
        }
        InterviewCommand::SaveChangeReplay { node, changes, check } => {
            ensure!(actor == ACTOR_USER, "only the app records replay checks");
            crate::improvement_changes::record_replay(conn, *node, changes, check)?;
            Ok(json!({}))
        }
        InterviewCommand::SaveChangeWatch { change, merged_at, required, observations } => {
            ensure!(actor == ACTOR_USER, "only the app records watch outcomes");
            crate::watch::record(conn, *change, *merged_at, required.clone(), observations.clone())?;
            Ok(json!({}))
        }
        InterviewCommand::RecordImprovementChange(request) => {
            let id = crate::improvement_changes::record_for_session(conn, actor, request)?;
            Ok(json!({ "id": id }))
        }
        InterviewCommand::FileOverlayProposal { proposal, interval } => {
            ensure!(actor == ACTOR_USER, "only the app files an overlay proposal");
            Ok(json!({ "id": crate::overlay::upstream::file(conn, proposal, *interval)? }))
        }
        InterviewCommand::AcceptOverlayProposal { id, source } => {
            ensure!(actor == ACTOR_USER, "only the operator accepts an overlay proposal");
            Ok(json!({ "node": crate::overlay::upstream::accept(conn, media_root, *id, source)? }))
        }
        InterviewCommand::QueueOverlayReview { review } => {
            ensure!(actor == ACTOR_USER, "only the app queues overlay reviews");
            crate::overlay::review::queue(conn, review)?;
            Ok(json!({}))
        }
        InterviewCommand::DecideOverlayReview { choice } => {
            let node = crate::improvement_changes::run_for_actor(conn, actor)?;
            crate::overlay::review::decide(conn, node, choice)?;
            Ok(json!({}))
        }
        InterviewCommand::CompleteOverlayReview { node, commit } => {
            ensure!(actor == ACTOR_USER, "only the operator completes an overlay review");
            crate::overlay::review::complete(conn, *node, commit)?;
            Ok(json!({}))
        }
        InterviewCommand::RecordPatternReview { node, selection, at } => {
            ensure!(actor == ACTOR_USER, "only the app records a process-review selection");
            crate::patterns::record_run(conn, *node, selection, *at)?;
            Ok(json!({}))
        }
        InterviewCommand::SaveEfficiencyPass { report } => {
            ensure!(actor == ACTOR_USER, "only the app saves the efficiency pass");
            if report.completed {
                crate::improvement_audit::mark_live(conn, crate::lessons::SOURCE_EFFICIENCY, crate::outline::now_ms())?;
            }
            crate::efficiency_reads::save_pass(conn, report)?;
            Ok(json!({}))
        }
        InterviewCommand::CreateEfficiencyRead { assignment } => {
            ensure!(actor == ACTOR_USER, "only the app assigns transcripts for efficiency reading");
            crate::efficiency_reads::create(conn, assignment)?;
            Ok(json!({}))
        }
        InterviewCommand::RecordCommonLookups { since, before, min_nodes } => {
            ensure!(actor == ACTOR_USER, "common lookups are recorded by the app");
            crate::efficiency::record_common(conn, *since, *before, *min_nodes)?;
            Ok(json!({}))
        }
        InterviewCommand::MeasureShepherdSession { conversation, tokens, idle_ms } => {
            ensure!(actor == ACTOR_USER, "only the app records shepherd measures");
            crate::shepherd_sessions::record_measures(conn, *conversation, *tokens, *idle_ms)?;
            Ok(json!({}))
        }
        InterviewCommand::RaiseUrgentLesson { node, lesson } => {
            ensure!(actor == ACTOR_USER, "only the app raises an urgent lesson");
            crate::urgent_lessons::raise(conn, *node, *lesson)?;
            Ok(json!({}))
        }
        InterviewCommand::FinishUrgentLesson { lesson } => {
            ensure!(actor == ACTOR_USER, "only the app completes urgent lesson requests");
            crate::urgent_lessons::finish(conn, *lesson)?;
            Ok(json!({}))
        }
        InterviewCommand::RecordEgregiousFindings { findings } => {
            ensure!(actor == ACTOR_USER, "only the app records mechanical findings");
            Ok(json!({ "lessons": crate::egregious::record(conn, findings)? }))
        }
        InterviewCommand::RegisterShepherdSession(input) => {
            ensure!(actor == ACTOR_USER, "only the operator registers a shepherd transcript");
            Ok(json!({"conversation": crate::shepherd_sessions::register(conn, input)?}))
        }
        InterviewCommand::ObserveShepherdSession { conversation, at, fingerprint, problem, observation } => {
            ensure!(actor == ACTOR_USER, "only the daemon profiles shepherd sessions");
            crate::shepherd_sessions::observe(conn, *conversation, *at, fingerprint.as_deref(),
                problem.as_deref(), observation.as_ref())?;
            Ok(json!({}))
        }
        InterviewCommand::SetConversationTranscriptMissing { conversation, reason } => {
            ensure!(actor == ACTOR_USER, "only the app records transcript availability");
            let changed = conn.execute(
                "UPDATE conversations SET transcript_missing = ?2 WHERE id = ?1",
                params![crate::outline::uuid_to_blob(*conversation), reason],
            )?;
            ensure!(changed == 1, "the transcript's conversation disappeared");
            Ok(json!({}))
        }
        InterviewCommand::RecordSessionProfile { observation } => {
            ensure!(actor == ACTOR_USER, "session profiles are recorded by the app");
            crate::session_profiles::record(conn, observation)?;
            Ok(json!({}))
        }
        InterviewCommand::CreateAttributionBatch { batch } => {
            ensure!(actor == ACTOR_USER, "an attribution batch is assigned by the app");
            crate::attribution::create(conn, batch)?;
            Ok(json!({}))
        }
        InterviewCommand::RecordOutsideFindings { scan } => {
            ensure!(actor == super::ACTOR_USER, "outside findings come from the GitHub snapshot");
            if scan.error.is_none() {
                crate::improvement_audit::mark_live(conn, crate::lessons::SOURCE_OUTSIDE, crate::outline::now_ms())?;
            }
            crate::outside_findings::record(conn, scan)?;
            Ok(json!({}))
        }
        InterviewCommand::StampConversationContext { conversation_id, seq, stamp } => {
            ensure!(actor == super::ACTOR_USER, "context stamps are recorded by the conversation driver");
            let version = crate::context_versions::record(conn, *conversation_id, *seq, stamp)?;
            Ok(json!({"version": version}))
        }
        InterviewCommand::SetConversationTurnSentContext {
            conversation_id,
            seq,
            sent_context,
        } => {
            crate::conversation::ConversationRepo::new(conn).set_turn_sent_context(
                *conversation_id,
                *seq,
                sent_context,
            )?;
            Ok(json!({}))
        }
        InterviewCommand::SetConversationOpeningContext {
            conversation_id,
            context,
        } => {
            crate::conversation::ConversationRepo::new(conn)
                .set_opening_context(*conversation_id, context)?;
            Ok(json!({}))
        }
        InterviewCommand::RecordConversationReport {
            conversation_id,
            body,
        } => {
            let turn_seq = crate::conversation::ConversationRepo::new(conn)
                .record_report(*conversation_id, body)?;
            Ok(json!({ "turn_seq": turn_seq }))
        }
        InterviewCommand::AskDecision {
            node_id,
            conversation_id,
            protocol,
            decision,
        } => {
            // A request that is another node's cause too is not filed: the node
            // joins the open incident, and the refusal says so
            // (`crate::incidents::attach_request`). Committed, not an error, so
            // the node stays parked.
            if let Some(parked) = crate::incidents::attach_request(
                conn,
                *node_id,
                *conversation_id,
                protocol.as_deref(),
                decision,
                crate::outline::uuid_blob::now_ms(),
            )? {
                return Ok(json!({ "parked_on": parked }));
            }
            // Only time ends a quota incident: its probe retries it, and no
            // person is asked to confirm a reset.
            if protocol.as_deref() == Some(crate::incidents::PROTOCOL)
                && let Some(refusal) = crate::incidents::refuse_time_request(conn, *node_id, crate::outline::uuid_blob::now_ms())?
            {
                bail!("{refusal}");
            }
            // An agent's judgment request from a lifecycle session is read by
            // triage first (`crate::decisions::goes_to_triage`).
            let mut filed = decision.clone();
            // With `lifecycle.triage` off it goes straight to the user.
            filed.triage = crate::decisions::goes_to_triage(
                protocol.as_deref(),
                &filed.reason,
                filed.guard_reask,
            ) && crate::decisions::triage_enabled(conn)?;
            let decision = crate::decisions::DecisionRepo::new(conn).create(
                *node_id,
                *conversation_id,
                protocol.as_deref(),
                &filed,
            )?;
            if decision.protocol.as_deref() != Some(crate::incidents::PROTOCOL) {
                crate::incidents::note_request(conn, *node_id, decision.id)?;
            }
            Ok(json!({ "id": decision.id.to_string() }))
        }
        InterviewCommand::AnswerDecision {
            decision_id,
            option,
            text,
        } => {
            let decisions = crate::decisions::DecisionRepo::new(conn);
            // The obligation edits the picked option carries are the user's
            // choice, made in the same transaction as the answer: both or
            // neither. They are applied once, when the request is first
            // answered, and recorded as the user's own edits (so the change
            // set shows them and they can be reversed), also when a shepherd
            // answers for the user.
            if let Some(found) = decisions.get(*decision_id)? {
                if option.is_some_and(|o| !found.edits_for(o).is_empty()) {
                    if !crate::decisions::is_open(&found.status) {
                        bail!(
                            "this request was already answered; a changed answer does not edit obligations, so \
                             this option's edits are not made: edit them in the obligations panel if they are still wanted"
                        );
                    }
                    // Recorded against the asking conversation as the user's
                    // own action, so that conversation's change set lists the
                    // edit and it can be reversed there. A decision with no
                    // conversation (or one since deleted) has no change set:
                    // the edit is then logged as the user's direct edit.
                    let conversations = crate::conversation::ConversationRepo::new(conn);
                    let asking = match found.conversation_id {
                        Some(id) => conversations.get(id)?.map(|c| c.id),
                        None => None,
                    };
                    for (obligation_id, body) in decisions.pending_edits(&found, *option)? {
                        let mutation = match body {
                            crate::decisions::PendingEdit::Body(body) => {
                                OutlineMutation::UpdateObligationBody { obligation_id, body }
                            }
                            crate::decisions::PendingEdit::Approve => OutlineMutation::SetObligationAuthority {
                                obligation_id,
                                authority: crate::outline::repos::obligations::AUTHORITY_APPROVED.to_string(),
                            },
                            crate::decisions::PendingEdit::CodeOnly(code_only) => {
                                OutlineMutation::UpdateObligationCodeOnly { obligation_id, code_only }
                            }
                        };
                        match asking {
                            Some(conversation_id) => {
                                let turn_seq = conversations.max_user_seq(conversation_id)?;
                                crate::conversation::record_and_execute(
                                    conn,
                                    conversation_id,
                                    crate::conversation::ActionActor::User,
                                    turn_seq,
                                    mutation,
                                    media_root,
                                )?;
                            }
                            None => {
                                crate::conversation::record_direct(conn, ACTOR_USER, &mutation, media_root)?;
                            }
                        }
                    }
                }
            }
            let answer = decisions.answer(
                *decision_id,
                *option,
                text.as_deref(),
                author,
            )?;
            Ok(json!({ "id": answer.id }))
        }
        InterviewCommand::SettleDecision {
            decision_id,
            option,
            text,
            rationale,
        } => {
            let answer = crate::decisions::DecisionRepo::new(conn).answer_settled(
                *decision_id,
                *option,
                text.as_deref(),
                rationale,
            )?;
            Ok(json!({ "id": answer.id }))
        }
        InterviewCommand::PhaseReady { node_id, state } => {
            record_phase(conn, actor, *node_id, state, crate::phase::PHASE_READY, "")
        }
        InterviewCommand::PhaseCertify {
            node_id,
            state,
            note,
        } => {
            let note = note.trim();
            if note.is_empty() {
                bail!("a certificate needs a note");
            }
            record_phase(conn, actor, *node_id, state, crate::phase::PHASE_CERTIFY, note)
        }
        InterviewCommand::PhaseReject {
            node_id,
            state,
            fixes,
            reopen,
        } => {
            let fixes: Vec<&str> = fixes
                .iter()
                .map(|f| f.trim())
                .filter(|f| !f.is_empty())
                .collect();
            if fixes.is_empty() {
                bail!("a rejection needs at least one fix");
            }
            if !reopen.is_empty() && state != crate::phase::VERIFYING {
                bail!("only a rejection of `verifying` reopens verdicts");
            }
            let body = serde_json::to_string(&fixes)?;
            // Recorded over the evidence as it was judged, before the
            // reopening changes it: the same evidence rejected again is how
            // the run sees it is stuck.
            let mut out =
                record_phase(conn, actor, *node_id, state, crate::phase::PHASE_REJECT, &body)?;
            if !reopen.is_empty() {
                let why = format!("Evidence evaluator: {}", fixes.join("; "));
                let reopened = crate::verification::VerdictRepo::new(conn)
                    .reopen_these(*node_id, reopen, &why)?;
                out["reopened"] = json!(reopened);
            }
            Ok(out)
        }
        InterviewCommand::SendBack(request) => crate::send_back::execute(conn, actor, request),
        InterviewCommand::ResolveDispute(resolution) => crate::send_back::resolve(conn, actor, resolution),
        InterviewCommand::RestoreCertificate { node_id } => crate::phase::restore_suspended(conn, *node_id),
        InterviewCommand::StartGuidanceRun(new) => {
            let run = crate::guidance::start_run(conn, actor, new)?;
            Ok(json!({ "run_id": run.id.to_string() }))
        }
        InterviewCommand::SelectGuidance(selection) => crate::guidance::select(conn, actor, selection),
        InterviewCommand::RemoveGuidance { node_id, kind, item } => {
            crate::guidance::remove(conn, actor, *node_id, kind, item)
        }
        InterviewCommand::FinishGuidanceRun { run_id } => {
            let run = crate::guidance::finish_run(conn, actor, *run_id)?;
            Ok(json!({ "run_id": run.id.to_string(), "added": run.added, "dropped": run.dropped }))
        }
        InterviewCommand::Incident(op) => crate::incidents::run_op(conn, op),
        InterviewCommand::Triage(op) => crate::triage::run_op(conn, actor, op),
        InterviewCommand::TagCheck(op) => crate::tag_checks::run_op(conn, actor, op),
        InterviewCommand::Lessons(op) => crate::lessons::run_op(conn, actor, op),
        InterviewCommand::Shepherd(op) => crate::shepherd::run_op(conn, actor, op),
        InterviewCommand::SavedViews(op) => crate::saved_views::run_op(conn, actor, op),
        InterviewCommand::Chats(op) => crate::chats::run_op(conn, actor, op),
        InterviewCommand::MachineSettings(op) => crate::machine_settings::run_op(conn, actor, op),
        InterviewCommand::WorkflowProposals(op) => crate::workflow_proposals::run_op(conn, actor, op),
        InterviewCommand::Relationships(op) => crate::relationships::run_op(conn, actor, op),
        InterviewCommand::Implements(op) => crate::implements::run_op(conn, actor, op),
        InterviewCommand::TagsFromAncestors { at } => {
            if actor != ACTOR_USER {
                anyhow::bail!("only the user turns ancestors into tags (`tod-cli tags from-ancestors --apply`)");
            }
            let plan = crate::tag_migration::plan(conn)?;
            let applied = crate::tag_migration::apply(conn, &plan, *at)?;
            Ok(json!({ "plan": plan, "applied": applied }))
        }
        InterviewCommand::ImprovementLocal(op) => crate::improvement_local::run_op(conn, actor, op),
        InterviewCommand::DraftBrief { node_id, head, summary, diagram } => {
            let brief = crate::draft_briefs::record(conn, actor, *node_id, head, summary, diagram.as_ref())?;
            Ok(json!({ "id": brief.id.to_string(), "head": brief.head }))
        }
        InterviewCommand::BlockNode { node_id, on, reason } => {
            let block = crate::node_blocks::block(conn, actor, *node_id, *on, reason)?;
            Ok(json!({ "id": block.id.to_string(), "node": node_id.to_string(), "on": on.to_string() }))
        }
        InterviewCommand::RequireRelease { node_id, on, reason } => {
            let block = crate::node_blocks::require_release(conn, actor, *node_id, *on, reason)?;
            Ok(json!({ "id": block.id, "node": node_id, "on": on }))
        }
        InterviewCommand::SyncLinearPrerequisites { node_id, ticket, issue, prerequisites } => {
            let pending = crate::node_blocks::sync_linear(conn, *node_id, ticket, issue, prerequisites)?;
            Ok(json!({ "recorded": pending }))
        }
        InterviewCommand::ClearNodeBlock { node_id, block_id } => {
            if actor != ACTOR_USER && actor != crate::node_blocks::CLEARED_BY_AUTOPILOT {
                bail!("only the user clears a block (an agent records one, it never removes it)");
            }
            let block = crate::node_blocks::clear_block(conn, *node_id, *block_id, actor)?;
            Ok(json!({ "id": block.id, "node": node_id, "was_on": block.blocked_on_node_id }))
        }
        InterviewCommand::UnblockNode { node_id } => {
            if actor != ACTOR_USER && actor != crate::node_blocks::CLEARED_BY_AUTOPILOT {
                bail!("only the user clears a block (an agent records one, it never removes it)");
            }
            let block = crate::node_blocks::clear(conn, *node_id, actor)?;
            Ok(json!({ "id": block.id.to_string(), "node": node_id.to_string(), "was_on": block.blocked_on_node_id.to_string() }))
        }
        InterviewCommand::FileSuggestion(new) => crate::suggestions::file_json(conn, new),
        InterviewCommand::SetSuggestionDuplicates { id, duplicates, checked, note } => {
            crate::suggestions::set_duplicates(conn, *id, duplicates, *checked, note)?;
            Ok(json!({ "id": id.to_string() }))
        }
        InterviewCommand::ResolveSuggestion { id, status, result_id, result_url } => {
            crate::suggestions::resolve(conn, *id, status, result_id, result_url, actor)?;
            Ok(json!({ "id": id.to_string() }))
        }
        InterviewCommand::RecordRequestFeedback(feedback) => {
            let id = crate::request_feedback::RequestFeedbackRepo::new(conn).record(feedback)?;
            Ok(json!({ "id": id.to_string() }))
        }
        InterviewCommand::UpdateRequestFeedback { id, verdict, note } => {
            crate::request_feedback::RequestFeedbackRepo::new(conn).update(*id, verdict, note.as_deref())?;
            Ok(json!({}))
        }
        InterviewCommand::AddReviewFinding {
            node_id,
            conversation_id,
            finding,
        } => {
            let finding =
                crate::review::ReviewRepo::new(conn).add(*node_id, *conversation_id, finding)?;
            Ok(json!({ "id": finding.id.to_string(), "seq": finding.seq }))
        }
        InterviewCommand::RecordReviewCoverage {
            conversation_id,
            entry,
        } => {
            let entry = crate::review::coverage::add(conn, *conversation_id, entry)?;
            Ok(json!({ "id": entry.id.to_string() }))
        }
        InterviewCommand::RecordReviewDone { conversation_id } => {
            let turn_seq = crate::review::coverage::record_done(conn, *conversation_id)?;
            Ok(json!({ "turn_seq": turn_seq }))
        }
        InterviewCommand::RecordNodePr {
            node_id,
            owner,
            repo,
            pr_number,
            url,
        } => {
            let mut pr = crate::github::NodePr::new(owner, repo, *pr_number);
            if !url.is_empty() {
                pr.url = url.clone();
            }
            crate::github::NodePrRepo::new(conn).add(*node_id, &pr)?;
            Ok(json!({}))
        }
        InterviewCommand::UnlinkNodePr {
            node_id,
            owner,
            repo,
            pr_number,
        } => {
            let pr = crate::github::NodePr::new(owner, repo, *pr_number);
            let removed = crate::github::NodePrRepo::new(conn).remove(*node_id, &pr)?;
            Ok(json!({ "removed": removed }))
        }
        InterviewCommand::RecordFindingPosted { finding_id, thread } => {
            crate::review::ReviewRepo::new(conn).set_pr_posted(*finding_id, thread.as_deref())?;
            Ok(json!({}))
        }
        InterviewCommand::RespondReviewFinding {
            finding_id,
            status,
            response,
        } => {
            let repo = crate::review::ReviewRepo::new(conn);
            let finding = repo.get(*finding_id)?.with_context(|| format!("finding {finding_id} not found"))?;
            repo.respond(*finding_id, status, response.as_deref())?;
            crate::review_capture::record_response(conn, actor, &finding, status)?;
            Ok(json!({}))
        }
        InterviewCommand::SettleReviewFinding {
            finding_id,
            quick_fix,
            response,
        } => {
            crate::review::ReviewRepo::new(conn).settle_by_quick_fix(*finding_id, *quick_fix, response)?;
            Ok(json!({}))
        }
        InterviewCommand::RescoreReviewFinding {
            finding_id,
            importance,
            impact,
            complexity,
        } => {
            crate::review::ReviewRepo::new(conn).rescore(
                *finding_id,
                importance.as_deref(),
                impact.as_deref(),
                complexity.as_deref(),
            )?;
            Ok(json!({}))
        }
        InterviewCommand::RecordObligationVerdict {
            node_id,
            obligation_id,
            conversation_id,
            status,
            evidence,
            method,
            ran,
        } => {
            let verdict = crate::verification::VerdictRepo::new(conn).record(
                *node_id,
                *obligation_id,
                *conversation_id,
                status,
                evidence,
                &crate::verification::VerdictHow {
                    method: method.clone(),
                    ran: ran.clone(),
                },
            )?;
            Ok(json!({ "id": verdict.id, "status": verdict.status }))
        }
        InterviewCommand::BlockObligation {
            node_id,
            obligation_id,
            conversation_id,
            need,
            command,
            evidence,
            after,
        } => {
            let (decision, filed) = crate::verification::VerdictRepo::new(conn).block(
                *node_id,
                *obligation_id,
                *conversation_id,
                need,
                command,
                evidence,
                after,
            )?;
            Ok(json!({ "id": decision.id.to_string(), "filed": filed }))
        }
        InterviewCommand::ReopenVerification { node_id, why } => {
            let (steps, verdicts) = crate::outline::repos::PlanStepRepo::new(conn)
                .reopen_verification(*node_id, why)?;
            Ok(json!({ "steps": steps, "verdicts": verdicts }))
        }
        InterviewCommand::ReopenLostWork { node_id, why }
        | InterviewCommand::ReopenForRework { node_id, why } => {
            let (steps, verdicts) = crate::outline::repos::PlanStepRepo::new(conn)
                .reopen_lost_work(*node_id, why)?;
            Ok(json!({ "steps": steps, "verdicts": verdicts }))
        }
        InterviewCommand::Batch { commands } => {
            let mut outputs = Vec::with_capacity(commands.len());
            for command in commands {
                outputs.push(execute(conn, media_root, actor, command)?);
            }
            Ok(Value::Array(outputs))
        }
        InterviewCommand::LinkDecisionSteps { decision_id, step_ids } => {
            crate::decisions::DecisionRepo::new(conn).link_steps(*decision_id, step_ids)?;
            Ok(json!({ "id": decision_id.to_string() }))
        }
        InterviewCommand::WithdrawDecision { decision_id } => {
            crate::decisions::DecisionRepo::new(conn).withdraw(*decision_id)?;
            Ok(json!({ "id": decision_id.to_string() }))
        }
        InterviewCommand::ResolveIncoming {
            node_id,
            affects,
            note,
            action_ids,
            conversation_id,
        } => {
            let verdict = crate::incoming::IncomingRepo::new(conn).resolve(
                *node_id,
                affects,
                note,
                action_ids.as_deref(),
                *conversation_id,
            )?;
            Ok(json!({
                "id": verdict.id,
                "affects": verdict.affects,
                "resolved": verdict.action_ids.len(),
            }))
        }
        InterviewCommand::ClearIncoming { node_id } => {
            let cleared = crate::incoming::IncomingRepo::new(conn).clear_checked(*node_id)?;
            Ok(json!({ "cleared": cleared }))
        }
        InterviewCommand::RecordLearnOutput { node_id, content } => {
            crate::learn::LearnRepo::new(conn).record_draft(*node_id, content)?;
            Ok(json!({ "recorded": true }))
        }
        InterviewCommand::SetConversationAgentRun {
            conversation_id,
            agent_run_id,
        } => {
            crate::conversation::ConversationRepo::new(conn)
                .set_agent_run(*conversation_id, agent_run_id.as_deref())?;
            Ok(json!({}))
        }
        InterviewCommand::ConversationEdit {
            conversation_id,
            mutation,
        } => {
            let action = crate::conversation::apply_user_edit(
                conn,
                *conversation_id,
                mutation.clone(),
                media_root,
            )?;
            Ok(json!({ "action": action }))
        }
        InterviewCommand::FlagConversationItem {
            conversation_id,
            entity,
            entity_id,
            reason,
        } => {
            crate::conversation::flag_item(conn, *conversation_id, *entity, *entity_id, reason)?;
            Ok(json!({}))
        }
        InterviewCommand::UnflagConversationItem {
            conversation_id,
            entity,
            entity_id,
        } => {
            crate::conversation::clear_flag(conn, *conversation_id, *entity, *entity_id)?;
            Ok(json!({}))
        }
        InterviewCommand::ReverseConversationActions {
            conversation_id,
            action_ids,
            include_dependents,
            force,
        } => {
            let outcome = crate::conversation::reverse_actions(
                conn,
                *conversation_id,
                action_ids,
                *include_dependents,
                *force,
                media_root,
            )?;
            Ok(serde_json::to_value(outcome)?)
        }
        InterviewCommand::AddNote { node_id, text } => {
            let text = text.trim();
            if text.is_empty() {
                bail!("note text is required");
            }
            let note = crate::fleet::repos::task::TaskRepo::new(conn).append_note(*node_id, text)?;
            Ok(json!({ "id": note.id.to_string() }))
        }
        InterviewCommand::RecordTimeline { entry } => {
            crate::node_timeline::TimelineRepo::new(conn).record(entry)?;
            Ok(json!({ "id": entry.id.to_string() }))
        }
        InterviewCommand::RecordWait { node_id, wait } => {
            let wait = crate::waits::WaitRepo::new(conn).create(*node_id, wait)?;
            Ok(json!({ "id": wait.id.to_string(), "due_at": wait.due_at }))
        }
        InterviewCommand::RecordNodeRequest { node_id, kind, by, at } => {
            let id = crate::node_requests::record(conn, *node_id, kind, by, *at)?;
            Ok(json!({ "id": id.to_string() }))
        }
        InterviewCommand::SetRunState { node_id, draft, writer, at } => {
            let changed = crate::run_state::set(conn, *node_id, draft, writer, *at)?;
            Ok(json!({ "changed": changed }))
        }
        InterviewCommand::CloseDoneNodes { at } => {
            let nodes = crate::done_close::sweep(conn, *at)?;
            Ok(json!({ "nodes": nodes.iter().map(|n| n.to_string()).collect::<Vec<_>>() }))
        }
        InterviewCommand::ConsumeNodeRequest { request_id, by, at } => {
            let consumed = crate::node_requests::consume(conn, *request_id, by, *at)?;
            Ok(json!({ "consumed": consumed }))
        }
        InterviewCommand::SetWaitState { wait_id, state } => {
            crate::waits::WaitRepo::new(conn).set_state(*wait_id, state)?;
            Ok(json!({}))
        }
        InterviewCommand::RescheduleWait { wait_id, due_at } => {
            crate::waits::WaitRepo::new(conn).reschedule(*wait_id, *due_at)?;
            Ok(json!({}))
        }
        InterviewCommand::SweepWaits { expire_grace_ms } => {
            let now = crate::outline::uuid_blob::now_ms();
            trim_changes(conn, now)?;
            let swept = crate::waits::sweep(conn, now)?;
            let expired = match expire_grace_ms {
                Some(grace) => crate::waits::expire_overdue(conn, now, *grace)?,
                None => Vec::new(),
            };
            // Waits that ended long ago are history nobody reads; every
            // runner sweeps, so this is where they leave.
            let pruned = crate::waits::prune_finished(conn, now, crate::waits::FINISHED_RETENTION_MS)?;
            Ok(json!({
                "pruned": pruned,
                "cancelled": swept.iter().map(|s| format!("{} ({})", s.spec, s.reason)).collect::<Vec<_>>(),
                "expired": expired.iter().map(|s| format!("{} ({})", s.spec, s.reason)).collect::<Vec<_>>(),
            }))
        }
        InterviewCommand::WaitFailed { wait_id, error, retry_due_at, spend_attempt } => {
            let wait = crate::waits::WaitRepo::new(conn).record_failure_with(*wait_id, error, *retry_due_at, *spend_attempt)?;
            Ok(json!({ "attempt": wait.attempt, "max_attempts": wait.max_attempts, "exhausted": wait.exhausted() }))
        }
    }
}

/// Remove expired obligation snapshots and change-log rows with no snapshot.
pub fn trim_changes(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM interview_changes WHERE prior IS NULL OR at < ?1",
        params![now - OBLIGATION_SNAPSHOT_RETENTION_MS],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::schema;
    use crate::outline::repos::{ListRepo, OutlineRepo, NodeRepo, ObligationRepo};
    use crate::outline::types::Capability;
    use crate::outline::uuid_blob::{now_ms, uuid_to_blob};
    use crate::outline::{KIND_CONSTRAINT, KIND_REQUIREMENT};
    use super::super::repo::InterviewRepo;
    use crate::outline::types::{OutlineEntry, OutlineList};

    #[test]
    fn outline_command_accepts_old_target_without_emitting_it() {
        let mutation = OutlineMutation::CreateList { slug: "t".into(), title: "T".into() };
        let mut wire = serde_json::to_value(InterviewCommand::Outline { mutation }).unwrap();
        wire["target"] = serde_json::json!(Uuid::new_v4());
        let command: InterviewCommand = serde_json::from_value(wire).unwrap();
        assert!(serde_json::to_value(command).unwrap().get("target").is_none());
    }

    fn setup() -> (tempfile::TempDir, Connection, Uuid, Uuid) {
        let dir = tempfile::Builder::new()
            .prefix("tod-interview-cmd-")
            .tempdir()
            .unwrap();
        let conn = schema::open_writer_connection(&dir.path().join("tod.db")).unwrap();
        let list_id = Uuid::new_v4();
        ListRepo::new(&conn)
            .insert(&OutlineList {
                id: list_id,
                slug: "t".into(),
                title: "T".into(),
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            })
            .unwrap();
        let node = NodeRepo::new(&conn).create_normal("n", "Node").unwrap();
        NodeRepo::new(&conn)
            .enable_capability(node.id, Capability::Spec)
            .unwrap();
        OutlineRepo::new(&conn)
            .insert(&OutlineEntry {
                node_id: node.id,
                list_id,
                parent_id: None,
                ordinal: 0,
                collapsed: false,
            })
            .unwrap();
        (dir, conn, node.id, Uuid::nil())
    }

    fn run(conn: &Connection, actor: &str, cmd: InterviewCommand) -> Result<Value> {
        let tx = conn.unchecked_transaction().unwrap();
        conn.execute(
            "UPDATE interview_actor SET actor = ?1 WHERE id = 1",
            [actor],
        )
        .unwrap();
        let out = execute(conn, Path::new("."), actor, &cmd);
        conn.execute("UPDATE interview_actor SET actor = 'user' WHERE id = 1", [])
            .unwrap();
        tx.commit().unwrap();
        out
    }

    /// Every runner's sweep prunes the waits that ended more than a week ago
    /// and keeps the recent ones and the pending ones.
    #[test]
    fn sweeping_waits_prunes_the_ones_that_ended_long_ago() {
        use crate::waits::{FINISHED_RETENTION_MS, NewWait, WAIT_SATISFIED, WaitRepo};
        let (_dir, conn, node, _session) = setup();
        let repo = WaitRepo::new(&conn);
        let now = crate::outline::uuid_blob::now_ms();
        let old = repo.create(node, &NewWait::until(1)).unwrap();
        let recent = repo.create(node, &NewWait::until(1)).unwrap();
        let pending = repo.create(node, &NewWait::until(i64::MAX / 2)).unwrap();
        repo.set_state(old.id, WAIT_SATISFIED).unwrap();
        repo.set_state(recent.id, WAIT_SATISFIED).unwrap();
        conn.execute("UPDATE waits SET updated_at = ?1 WHERE id = ?2", params![now - FINISHED_RETENTION_MS - 1000, uuid_to_blob(old.id)]).unwrap();
        let out = run(&conn, "user", InterviewCommand::SweepWaits { expire_grace_ms: None }).unwrap();
        assert_eq!(out["pruned"], 1);
        assert!(repo.get(old.id).unwrap().is_none());
        assert!(repo.get(recent.id).unwrap().is_some());
        assert!(repo.get(pending.id).unwrap().is_some());
    }

    fn restore(conn: &Connection, rev: i64) -> Result<Value> {
        run(
            conn,
            ACTOR_USER,
            InterviewCommand::Outline {
                mutation: OutlineMutation::RestoreObligation { rev },
            },
        )
    }

    #[test]
    fn deleted_obligations_survive_trimming_and_restore_in_place() {
        let (_dir, conn, node, _session) = setup();
        let ids: Vec<Uuid> = ["First.", "Second.", "Third."]
            .iter()
            .enumerate()
            .map(|(i, body)| {
                let id = Uuid::new_v4();
                ObligationRepo::new(&conn)
                    .insert_at(
                        id,
                        node,
                        KIND_REQUIREMENT,
                        i,
                        Some("Core"),
                        body,
                        PHASE_DESIGN,
                    )
                    .unwrap();
                id
            })
            .collect();

        // An agent deletes the first two, top-down.
        let agent = ACTOR_AGENT;
        for id in &ids[..2] {
            run(
                &conn,
                agent,
                InterviewCommand::Outline {
                    mutation: OutlineMutation::DeleteObligation { obligation_id: *id },
                },
            )
            .unwrap();
        }
        let repo = InterviewRepo::new(&conn);
        let deleted = repo.deleted_obligations(node).unwrap();
        assert_eq!(
            deleted.iter().map(|s| s.obligation_id).collect::<Vec<_>>(),
            vec![ids[1], ids[0]]
        );
        assert_eq!(deleted[0].actor, agent.to_string());
        assert_eq!(deleted[0].prior.body, "Second.");

        // Trimming keeps restorable obligation snapshots.
        trim_changes(&conn, now_ms()).unwrap();
        let plain: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM interview_changes WHERE prior IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(plain, 0);
        assert_eq!(repo.deleted_obligations(node).unwrap(), deleted);

        // Newest first puts them back in their original order.
        for snapshot in &deleted {
            restore(&conn, snapshot.rev).unwrap();
        }
        let rows = ObligationRepo::new(&conn).list_for_node(node).unwrap();
        assert_eq!(rows.iter().map(|o| o.id).collect::<Vec<_>>(), ids);
        assert_eq!(rows[1].body, "Second.");
        assert_eq!(rows[1].section.as_deref(), Some("Core"));
        assert_eq!(rows[1].phase, PHASE_DESIGN);
        assert!(repo.deleted_obligations(node).unwrap().is_empty());

        let err = restore(&conn, deleted[0].rev).unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
    }

    #[test]
    fn an_edit_restores_the_earlier_wording_and_the_restore_is_itself_restorable() {
        let (_dir, conn, node, _session) = setup();
        let id = Uuid::new_v4();
        ObligationRepo::new(&conn)
            .insert_at(
                id,
                node,
                KIND_CONSTRAINT,
                0,
                None,
                "The user's wording.",
                PHASE_REQUIREMENTS,
            )
            .unwrap();
        let agent = ACTOR_AGENT;
        run(
            &conn,
            agent,
            InterviewCommand::Outline {
                mutation: OutlineMutation::UpdateObligationBody {
                    obligation_id: id,
                    body: "The agent's wording.".into(),
                },
            },
        )
        .unwrap();
        let repo = InterviewRepo::new(&conn);
        let history = repo.obligation_history(id).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].op, "update");
        assert_eq!(history[0].prior.body, "The user's wording.");

        restore(&conn, history[0].rev).unwrap();
        let row = ObligationRepo::new(&conn).get(id).unwrap().unwrap();
        assert_eq!(row.body, "The user's wording.");

        let history = repo.obligation_history(id).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].prior.body, "The agent's wording.");

        // An edit can't be restored onto an obligation that is gone.
        ObligationRepo::new(&conn).delete(id).unwrap();
        let err = restore(&conn, history[1].rev).unwrap_err();
        assert!(
            err.to_string().contains("restore its deletion first"),
            "{err}"
        );
    }

    #[test]
    fn deleted_obligations_past_retention_are_trimmed() {
        let (_dir, conn, node, _session) = setup();
        let id = Uuid::new_v4();
        let obligations = ObligationRepo::new(&conn);
        obligations
            .insert_at(
                id,
                node,
                KIND_REQUIREMENT,
                0,
                None,
                "Old.",
                PHASE_REQUIREMENTS,
            )
            .unwrap();
        obligations.delete(id).unwrap();
        let repo = InterviewRepo::new(&conn);
        let rev = repo.deleted_obligations(node).unwrap()[0].rev;

        trim_changes(&conn, now_ms()).unwrap();
        assert!(repo.obligation_snapshot(rev).unwrap().is_some());

        trim_changes(&conn, now_ms() + OBLIGATION_SNAPSHOT_RETENTION_MS + 1).unwrap();
        assert!(repo.obligation_snapshot(rev).unwrap().is_none());
        let err = restore(&conn, rev).unwrap_err();
        assert!(err.to_string().contains("past retention"), "{err}");
    }

    #[test]
    fn a_batch_that_fails_midway_writes_nothing() {
        use crate::outline::repos::PlanStepRepo;
        let (_dir, conn, node, _session) = setup();
        let step = Uuid::new_v4();
        PlanStepRepo::new(&conn).insert_at(step, node, 0, "Step").unwrap();
        let blocked = InterviewCommand::Outline {
            mutation: OutlineMutation::UpdatePlanStepStatus {
                step_id: step,
                status: "blocked".into(),
                note: Some("stuck".into()),
                reason: Some(crate::outline::repos::plan_steps::HandoffReason::Access {
                    needs: "a key".into(),
                    tried: "ran it".into(),
                }),
            },
        };
        // The decision does not exist, so the link fails after the step was set.
        let batch = InterviewCommand::Batch {
            commands: vec![
                blocked.clone(),
                InterviewCommand::LinkDecisionSteps { decision_id: Uuid::new_v4(), step_ids: vec![step] },
            ],
        };
        // As the fleet writer runs a command: an error drops the transaction
        // uncommitted.
        {
            let tx = conn.unchecked_transaction().unwrap();
            assert!(execute(&conn, Path::new("."), ACTOR_USER, &batch).is_err());
            drop(tx);
        }
        assert_eq!(PlanStepRepo::new(&conn).get(step).unwrap().unwrap().status, "pending");
        // The same batch with a real decision lands whole.
        let d = crate::decisions::DecisionRepo::new(&conn)
            .create(
                node,
                None,
                None,
                &crate::decisions::NewDecision {
                    question: "Key?".into(),
                    options: vec!["ok".into()],
                    ..Default::default()
                },
            )
            .unwrap();
        let batch = InterviewCommand::Batch {
            commands: vec![blocked, InterviewCommand::LinkDecisionSteps { decision_id: d.id, step_ids: vec![step] }],
        };
        run(&conn, ACTOR_USER, batch).unwrap();
        assert_eq!(PlanStepRepo::new(&conn).get(step).unwrap().unwrap().status, "blocked");
        assert_eq!(crate::decisions::DecisionRepo::new(&conn).get(d.id).unwrap().unwrap().blocks, vec![step]);
    }
}

fn default_true() -> bool {
    true
}
