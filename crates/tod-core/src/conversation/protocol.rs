//! What kind of conversation this is.
//!
//! The conversation view is a transcript plus a side pane. The transcript is
//! the same everywhere; everything else — where the agent runs, what context
//! it is given, what "done" means, and whether the app loops it without the
//! user — is a [`Protocol`].
//!
//! [`ConversationDriver`](super::driver::ConversationDriver) holds one and
//! calls through it. [`protocol_for`] is the registry: one match, every kind.
//! Spec: `doc/conversation/protocols.md`.

use crate::context_manifest::OpeningContext;
use tod_store::fleet::Workdir;
use crate::context_recipes::CHAT;
use crate::conversation::context::{
    ReportedStale, delta, opening, opening_with, resume_snapshot, resume_snapshot_with,
};
use crate::media::MediaPaths;
use anyhow::Result;
use serde_json::Value;
use std::path::{Path, PathBuf};
use tod_agent::SessionPurpose;
use tod_store::conversation::{Focus, ProtocolKind, actor_for};
use tod_store::fleet::FleetStore;
use tod_store::interview::ACTOR_ENV;
use uuid::Uuid;

/// What a protocol is given about the conversation it is running.
///
/// Every method that needs the database opens its own read through
/// [`Self::fleet`], so no protocol method may be called from inside one.
pub struct ProtocolEnv<'a> {
    pub fleet: &'a FleetStore,
    pub media: &'a MediaPaths,
    pub data_root: &'a Path,
    pub conversation_id: Uuid,
    pub focus: Focus,
}

impl ProtocolEnv<'_> {
    /// The group of the phase's skills this conversation works with: 0, the
    /// phase agent's own, unless it was started for a later group.
    pub fn skill_group(&self) -> usize {
        self.fleet
            .read(|conn| tod_store::conversation::ConversationRepo::new(conn).skill_group(self.conversation_id))
            .unwrap_or(0)
    }

    /// Which of a review round's reviewers this conversation is; `None`
    /// before there were two, and for every other kind.
    pub fn reviewer(&self) -> Result<Option<tod_store::review::Reviewer>> {
        self.fleet
            .read(|conn| tod_store::conversation::ConversationRepo::new(conn).reviewer(self.conversation_id))
    }
}

/// What the driver does once a reply has landed.
pub enum Next {
    /// Hand back to the user, for the given reason.
    Done(Stop),
    /// Send `message` as another turn, without the user. It is recorded
    /// verbatim as a [`TurnRole::Continuation`](tod_store::conversation::TurnRole)
    /// turn, so the transcript shows exactly what the app sent. `reason` is a
    /// short, human-readable account of why the loop is continuing (e.g. "3
    /// plan steps open"), recorded alongside the decision.
    Continue { message: String, reason: String },
}

/// Why a protocol's loop stopped and handed back to the user. Recorded as
/// part of `Event::ProtocolDecision` (`doc/journeys/spec.md` §3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The protocol's own definition of done holds.
    Complete,
    /// Handed back to the user for a specific reason (e.g. "step 5 is
    /// blocked").
    HandBack(String),
    /// The loop sent as many continuations as it is allowed to for one user
    /// message ([`CONTINUATION_CAP`]).
    ContinuationCap,
    /// A continuation changed nothing the protocol tracks as progress.
    NoProgress,
}

/// When this conversation's node has a pending decision that this same
/// conversation asked (`tod-cli decisions ask`), hand back instead of
/// sending another turn: the user's answer is what resumes it
/// (`AgentRuns::answer_decision` delivers it as the next turn). Every
/// looping protocol's `next` checks this first, before its own "done" logic.
pub fn hand_back_for_pending_decision(turn: &TurnContext<'_>) -> Result<Option<Next>> {
    let Some(node_id) = turn.env.focus.node_id() else {
        return Ok(None);
    };
    let pending = turn
        .env
        .fleet
        .read(|conn| tod_store::decisions::DecisionRepo::new(conn).list_open_for_node(node_id))?;
    let waiting = pending
        .iter()
        .any(|d| d.conversation_id == Some(turn.env.conversation_id));
    if waiting {
        return Ok(Some(Next::Done(Stop::HandBack(
            "waiting on a decision the user has not answered yet".to_string(),
        ))));
    }
    Ok(None)
}

/// Shared stop logic for the continuation cap and stalled progress, used by
/// every looping protocol's `next` once its own "done" check has passed.
/// Returns `None` when neither applies, so the loop should send another turn.
pub fn cap_or_stall(turn: &TurnContext<'_>) -> Option<Next> {
    if turn.continuations >= CONTINUATION_CAP {
        return Some(Next::Done(Stop::ContinuationCap));
    }
    if !turn.progressed {
        return Some(Next::Done(Stop::NoProgress));
    }
    None
}

/// How many turns in a row may change nothing the protocol tracks before the
/// loop stops. Sized for a long run: an agent polling one across turns (each
/// turn bounded by the tool's ~10 minute limit) gets about half an hour.
pub const QUIET_TURN_LIMIT: u32 = 3;

/// The driver's streak rule: given the quiet turns in a row before this one
/// and whether this turn changed anything, returns the `progressed` value the
/// protocol is told and the new streak. Any change resets the streak.
pub fn quiet_streak_step(streak: u32, changed: bool) -> (bool, u32) {
    (changed || streak < QUIET_TURN_LIMIT, if changed { 0 } else { streak + 1 })
}

/// Put ahead of a loop's continuation when the turn it follows changed
/// nothing the protocol tracks (see [`TurnContext::progressed`]). Nothing is
/// parsed from the reply: whatever the agent said, it is told to finish its
/// wait and record the result.
pub const QUIET_TURN_NOTE: &str = "Your last turn ended without recording anything. If you were waiting on a run \
you started (a test suite, a build, a workflow, anything in the background), do not end a turn while you wait: \
wait for it inside this turn (run it in the foreground, or poll it until it finishes), then record the results \
with `tod-cli`. If the run outlasts one tool call (about ten minutes), keep polling it with further calls, and \
if it still runs when your turn must end, say so and poll again in the next turn. Do not count on being woken \
when it finishes: you get another turn only when the app sends one, and a few turns in a row that record nothing \
hand the work back unfinished.\n\n";

/// Something the user should hear about when a run ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunNotice {
    Warning(String),
    Error(String),
}

/// What [`Protocol::next`] decides from.
pub struct TurnContext<'a> {
    pub env: &'a ProtocolEnv<'a>,
    /// The report the agent recorded during this turn (through `tod-cli`),
    /// if it recorded one.
    pub report: Option<&'a Value>,
    /// Continuations already sent for the user message being answered.
    pub continuations: u32,
    /// False when the loop is stalled: [`Protocol::progress`] did not change
    /// over this turn *and* [`QUIET_TURN_LIMIT`] quiet turns in a row have
    /// been used up. Quiet turns within that allowance (an agent waiting on a
    /// run it started) count as progress; the driver sends them
    /// [`QUIET_TURN_NOTE`]. The driver counts the streak, reset by any turn
    /// that changed something and by a user message.
    pub progressed: bool,
}

/// How many continuations one user message may produce before the driver
/// hands back regardless.
pub const CONTINUATION_CAP: u32 = 10;

pub trait Protocol: Send + Sync {
    fn kind(&self) -> ProtocolKind;

    /// The surface name its agent sessions are filed under.
    fn surface(&self) -> &'static str;

    fn purpose(&self) -> SessionPurpose {
        SessionPurpose::Conversation
    }

    /// Where the agent runs: on this machine, or inside the dev container
    /// the node's repository lives in.
    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir>;

    /// Environment for every turn. Only protocols whose outline writes are
    /// recorded set the actor.
    fn turn_env(&self, _env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        Vec::new()
    }

    /// The message a conversation of this kind usually starts with, when
    /// there is one. A new conversation offers it in the input; a launch that
    /// already says what the user wants sends it.
    fn starter(&self) -> Option<&'static str> {
        None
    }

    /// Runs before every turn is sent, to put the working directory in the
    /// state the agent expects. A failure is logged, not fatal to the turn.
    fn prepare(&self, _env: &ProtocolEnv<'_>) -> Result<()> {
        Ok(())
    }

    /// The first message's context.
    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext>;

    /// What goes at the very end of a fresh session's context (the opening
    /// or a rotation's snapshot), after everything the driver adds to it.
    /// Two sessions whose contexts differ only here share the rest as a
    /// cached prefix: a review round's two reviewers get the same context
    /// and differ only in their assignment (find-it-first 6h). `None` for
    /// most kinds.
    fn opening_tail(&self, _env: &ProtocolEnv<'_>) -> Result<Option<String>> {
        Ok(None)
    }

    /// What changed since the previous turn that the agent did not do itself.
    /// Empty when the protocol has nothing to report.
    fn delta(
        &self,
        _env: &ProtocolEnv<'_>,
        _since_action_id: i64,
        _reported: &mut ReportedStale,
    ) -> Result<String> {
        Ok(String::new())
    }

    /// What a fresh session is given when the driver rotates.
    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        budget_tokens: i64,
        before_seq: Option<i64>,
    ) -> Result<OpeningContext>;

    /// The lifecycle transition a conversation of this kind is about, for the
    /// kinds that belong to one (phase work, an evaluation): recorded on
    /// the conversation when it starts, and shown by the picker. `None` for
    /// every other kind.
    fn transition(&self, _fleet: &FleetStore, _focus: Focus) -> Option<(String, String)> {
        None
    }

    /// Runs on every agent reply once it is in the transcript, for a protocol
    /// that reads the reply itself. What it returns
    /// is shown to the user as toasts.
    fn on_reply(&self, _env: &ProtocolEnv<'_>, _reply: &str) -> Vec<RunNotice> {
        Vec::new()
    }

    /// Whether this protocol's agent may commit in the node's checkout. Only
    /// those are told which uncommitted files block tod's merge of origin's
    /// branch before a push (gap 176); a reviewer, evaluator or triage session
    /// is never asked to commit.
    fn may_edit_tree(&self) -> bool {
        false
    }

    /// Whether this protocol loops without the user.
    fn loops(&self) -> bool {
        false
    }

    /// A fingerprint of whatever this protocol counts as progress, compared
    /// across a turn to stop a loop that is getting nowhere. `None` when the
    /// protocol does not track progress.
    fn progress(&self, _env: &ProtocolEnv<'_>) -> Result<Option<String>> {
        Ok(None)
    }

    /// Runs once when the exchange ends and control returns to the user.
    /// What it returns is shown to the user as toasts.
    fn finish(&self, _env: &ProtocolEnv<'_>) -> Vec<RunNotice> {
        Vec::new()
    }

    /// Whether to hand back to the user, or send another turn without them.
    fn next(&self, _turn: &TurnContext<'_>) -> Result<Next> {
        Ok(Next::Done(Stop::Complete))
    }
}

/// The protocol that runs conversations of `kind`.
pub fn protocol_for(kind: ProtocolKind) -> &'static dyn Protocol {
    match kind {
        ProtocolKind::Outline => &OutlineProtocol,
        ProtocolKind::Implementation => &super::implement::ImplementationProtocol,
        ProtocolKind::Verification => &super::verify::VerificationProtocol,
        ProtocolKind::Review => &super::review::ReviewProtocol,
        ProtocolKind::Pr => &super::pr::PrProtocol,
        ProtocolKind::Fix => &super::fix::FixProtocol,
        ProtocolKind::GateCheck => &RetiredProtocol(ProtocolKind::GateCheck),
        ProtocolKind::OnEntry => &RetiredProtocol(ProtocolKind::OnEntry),
        ProtocolKind::Incoming => &super::incoming::IncomingProtocol,
        ProtocolKind::Guidance => &super::guidance::GuidanceProtocol,
        ProtocolKind::QuickFix => &super::quick_fix::QuickFixProtocol,
        ProtocolKind::SmallReview => &super::small_review::SmallReviewProtocol,
        ProtocolKind::Incident => &super::incident::IncidentProtocol,
        ProtocolKind::Diagnose => &super::diagnose::DiagnoseProtocol,
        ProtocolKind::Triage => &super::triage::TriageProtocol,
        ProtocolKind::TagChange => &super::tag_change::TagChangeProtocol,
        ProtocolKind::ProcessReview => &super::process_review::ProcessReviewProtocol,
        ProtocolKind::Attribution => &super::attribution::AttributionProtocol,
        ProtocolKind::Efficiency => &super::efficiency::EfficiencyProtocol,
        ProtocolKind::Phase => &super::phase::PhaseProtocol,
        ProtocolKind::Evaluate => &super::phase::EvaluateProtocol,
        ProtocolKind::Chat => &ChatProtocol,
        ProtocolKind::VisualDesign => &VisualDesignProtocol,
    }
}

/// A gate check or on-entry run from before gates were app checks and each
/// state's work went to its phase agent (`doc/lifecycle/phase-agents.md`).
/// Its transcript still reads; it takes no further turns.
pub struct RetiredProtocol(pub ProtocolKind);

impl RetiredProtocol {
    fn refuse(&self) -> anyhow::Error {
        anyhow::anyhow!(
            "this {} conversation is from before gates were app checks and takes no \
             further turns: the state's own work runs as phase work now",
            self.surface()
        )
    }
}

impl Protocol for RetiredProtocol {
    fn kind(&self) -> ProtocolKind {
        self.0
    }

    fn surface(&self) -> &'static str {
        match self.0 {
            ProtocolKind::OnEntry => crate::session_name::ON_ENTRY_SURFACE,
            _ => crate::session_name::GATE_CHECK_SURFACE,
        }
    }

    fn cwd(&self, _env: &ProtocolEnv<'_>) -> Result<Workdir> {
        Err(self.refuse())
    }

    fn prepare(&self, _env: &ProtocolEnv<'_>) -> Result<()> {
        Err(self.refuse())
    }

    fn opening(&self, _env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        Err(self.refuse())
    }

    fn resume_snapshot(
        &self,
        _env: &ProtocolEnv<'_>,
        _budget_tokens: i64,
        _before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        Err(self.refuse())
    }
}

/// Directing the outline: the agent's node, obligation, and plan-step writes
/// are recorded as a reversible change set, and the side pane shows it.
pub struct OutlineProtocol;

impl Protocol for OutlineProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Outline
    }

    /// A conversation on a node whose pull request is watched commits rather
    /// than pushing: says that its commits are reviewed first, or that a push
    /// it made is recorded as unreviewed (`crate::pr_pushes`).
    fn finish(&self, env: &ProtocolEnv<'_>) -> Vec<RunNotice> {
        pr_push_notices(env, ProtocolKind::Outline)
    }

    fn surface(&self) -> &'static str {
        crate::session_name::CONVERSATION_SURFACE
    }

    /// An empty directory: the agent works on the project through `tod-cli`
    /// and needs nothing from a repository.
    /// The focus node's working directory when it has one, so the agent
    /// starts inside the workspace and loads its own agent docs (`CLAUDE.md`,
    /// skills, rules); an empty directory otherwise.
    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir> {
        focus_cwd_or_scratch(env, "conversation")
    }

    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        vec![(ACTOR_ENV.to_string(), actor_for(env.conversation_id))]
    }

    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        env.fleet
            .read(|conn| opening(conn, env.media, env.data_root, env.conversation_id))
    }

    fn delta(
        &self,
        env: &ProtocolEnv<'_>,
        since_action_id: i64,
        reported: &mut ReportedStale,
    ) -> Result<String> {
        env.fleet
            .read(|conn| delta(conn, env.conversation_id, since_action_id, reported))
    }

    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        budget_tokens: i64,
        before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        env.fleet.read(|conn| {
            resume_snapshot(
                conn,
                env.media,
                env.data_root,
                env.conversation_id,
                budget_tokens,
                before_seq,
            )
        })
    }
}

/// A general conversation. The user sets the job — a question, a document to
/// write, research, a change to the outline — so the agent may do anything the
/// user asks. Its outline writes are attributed to the conversation like
/// [`OutlineProtocol`]'s, so they show in its change set and can be reversed.
pub struct ChatProtocol;

impl Protocol for ChatProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::Chat
    }

    /// A conversation on a node whose pull request is watched commits rather
    /// than pushing: says that its commits are reviewed first, or that a push
    /// it made is recorded as unreviewed (`crate::pr_pushes`).
    fn finish(&self, env: &ProtocolEnv<'_>) -> Vec<RunNotice> {
        pr_push_notices(env, ProtocolKind::Chat)
    }

    fn surface(&self) -> &'static str {
        crate::session_name::CHAT_SURFACE
    }

    /// The focus node's working directory when it has one, so "write this
    /// down" lands in the project's files; an empty directory otherwise.
    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir> {
        focus_cwd_or_scratch(env, "chat")
    }

    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        vec![(ACTOR_ENV.to_string(), actor_for(env.conversation_id))]
    }

    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        env.fleet
            .read(|conn| opening_with(conn, env.media, env.data_root, env.conversation_id, &CHAT))
    }

    fn delta(
        &self,
        env: &ProtocolEnv<'_>,
        since_action_id: i64,
        reported: &mut ReportedStale,
    ) -> Result<String> {
        env.fleet
            .read(|conn| delta(conn, env.conversation_id, since_action_id, reported))
    }

    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        budget_tokens: i64,
        before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        env.fleet.read(|conn| {
            resume_snapshot_with(
                conn,
                env.media,
                env.data_root,
                env.conversation_id,
                budget_tokens,
                before_seq,
                &CHAT,
            )
        })
    }
}

/// A conversation about one design-phase obligation's mockup. It behaves as
/// [`ChatProtocol`] (actor, change-set delta, rotation snapshot) with its own
/// recipe, and works in a per-conversation scratch directory holding the
/// working draft, so drafts never land in the user's repository.
pub struct VisualDesignProtocol;

impl Protocol for VisualDesignProtocol {
    fn kind(&self) -> ProtocolKind {
        ProtocolKind::VisualDesign
    }

    fn surface(&self) -> &'static str {
        crate::session_name::VISUAL_DESIGN_SURFACE
    }

    fn cwd(&self, env: &ProtocolEnv<'_>) -> Result<Workdir> {
        use anyhow::Context;
        let dir = super::context::visual_design_dir(env.data_root, env.conversation_id);
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        Ok(Workdir::Host(dir))
    }

    fn turn_env(&self, env: &ProtocolEnv<'_>) -> Vec<(String, String)> {
        vec![(ACTOR_ENV.to_string(), actor_for(env.conversation_id))]
    }

    fn opening(&self, env: &ProtocolEnv<'_>) -> Result<OpeningContext> {
        env.fleet.read(|conn| {
            opening_with(
                conn,
                env.media,
                env.data_root,
                env.conversation_id,
                &crate::context_recipes::VISUAL_DESIGN,
            )
        })
    }

    fn delta(
        &self,
        env: &ProtocolEnv<'_>,
        since_action_id: i64,
        reported: &mut ReportedStale,
    ) -> Result<String> {
        env.fleet
            .read(|conn| delta(conn, env.conversation_id, since_action_id, reported))
    }

    fn resume_snapshot(
        &self,
        env: &ProtocolEnv<'_>,
        budget_tokens: i64,
        before_seq: Option<i64>,
    ) -> Result<OpeningContext> {
        env.fleet.read(|conn| {
            resume_snapshot_with(
                conn,
                env.media,
                env.data_root,
                env.conversation_id,
                budget_tokens,
                before_seq,
                &crate::context_recipes::VISUAL_DESIGN,
            )
        })
    }
}

/// A conversation-owned directory under the data root.
/// The focus node's Files directory (its own or inherited) when it resolves,
/// else the scratch directory `name`. The agent CLI discovers the workspace's
/// agent docs from its working directory, so this is what gives a
/// conversation about a node the docs of the workspace that node lives in.
/// [`crate::pr_pushes::after_conversation`] for the focus node, its failure
/// shown as an error rather than dropped.
fn pr_push_notices(env: &ProtocolEnv<'_>, kind: ProtocolKind) -> Vec<RunNotice> {
    let Some(node) = env.focus.node_id() else { return Vec::new() };
    match crate::pr_pushes::after_conversation(env.fleet, env.data_root, env.conversation_id, kind, node) {
        Ok(notices) => notices,
        Err(err) => vec![RunNotice::Error(format!(
            "Checking what this conversation did to the pull request's branch failed: {err:#}"
        ))],
    }
}

pub(super) fn focus_cwd_or_scratch(env: &ProtocolEnv<'_>, name: &str) -> Result<Workdir> {
    if let Some(node) = env.focus.node_id() {
        let node = node.to_string();
        // Only a node with no files set up works in the scratch directory. A
        // node that has them but cannot get to them is an error the user
        // sees, never a quiet change of where the agent works.
        // A picked location this machine lacks (`place_id` set, no place) is
        // "has files": the launch refuses it with the location's id, never a
        // quiet turn in the scratch directory while another protocol stops.
        let has_files = env
            .fleet
            .resolve_files_for_node(&node)?
            .is_some_and(|files| files.repo().is_some() || files.place_id.is_some());
        if has_files {
            return tod_store::fleet::provision::resolve_launch_cwd(env.fleet, &node)
                .map_err(|err| err.context("this node's files are not available"));
        }
    }
    scratch_dir(env.data_root, name).map(Workdir::Host)
}

pub(super) fn scratch_dir(data_root: &Path, name: &str) -> Result<PathBuf> {
    use anyhow::Context;
    let dir = data_root.join("agent").join(name);
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind resolves to the protocol that claims it — the one place a
    /// new protocol can be added to the enum and forgotten in the registry.
    #[test]
    fn every_kind_resolves_to_its_own_protocol() {
        for kind in [
            ProtocolKind::Outline,
            ProtocolKind::Implementation,
            ProtocolKind::Verification,
            ProtocolKind::Review,
            ProtocolKind::Fix,
            ProtocolKind::GateCheck,
            ProtocolKind::OnEntry,
            ProtocolKind::Incoming,
            ProtocolKind::Guidance,
            ProtocolKind::QuickFix,
            ProtocolKind::SmallReview,
            ProtocolKind::Attribution,
            ProtocolKind::Efficiency,
            ProtocolKind::Incident,
            ProtocolKind::TagChange,
            ProtocolKind::Diagnose,
            ProtocolKind::Pr,
            ProtocolKind::Phase,
            ProtocolKind::Evaluate,
            ProtocolKind::Chat,
            ProtocolKind::VisualDesign,
        ] {
            assert_eq!(protocol_for(kind).kind(), kind, "{kind:?}");
        }
    }

    /// Shepherd gaps 44 and 47: a node whose Files pick is a location this
    /// machine lacks must not run a chat or phase turn in the scratch
    /// directory while implementation stops on it; every protocol refuses, and
    /// the reason names the missing location.
    #[test]
    fn a_missing_picked_location_is_an_error_not_the_scratch_directory() {
        use crate::interview::test_support::fixture;
        use tod_store::fleet::FleetMutation;
        use tod_store::outline::{Capability, CreatePosition, OutlineMutation};
        let fx = fixture();
        let list_id = fx.fleet.list_outline_lists().unwrap()[0].id;
        let node = Uuid::new_v4();
        fx.fleet
            .enqueue_outline(OutlineMutation::CreateNode {
                node_id: Some(node),
                list_id,
                parent_id: None,
                anchor_id: None,
                position: CreatePosition::Below,
                title: "Task".into(),
            })
            .unwrap();
        fx.fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: node, capabilities: vec![Capability::Files] })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        let place = tod_store::fleet::FilesPlace {
            id: Uuid::new_v4().to_string(),
            name: "gone".into(),
            repo: Some("/src/app".into()),
            ..Default::default()
        };
        let ghost = place.id.clone();
        fx.fleet.enqueue(FleetMutation::SaveFilesPlace { place }).unwrap();
        fx.fleet
            .enqueue(FleetMutation::SetNodeFilesPlace { node_id: node.to_string(), place_id: Some(ghost.clone()) })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        // The place was made on another machine: here it is gone.
        rusqlite::Connection::open(fx.fleet.writer().db_path())
            .unwrap()
            .execute("DELETE FROM files_places WHERE id = ?1", [&ghost])
            .unwrap();
        fx.fleet.reload_if_stale().unwrap();

        let media = crate::media::MediaPaths::discover().expect("media paths");
        let env = ProtocolEnv {
            fleet: &fx.fleet,
            media: &media,
            data_root: &fx.root,
            conversation_id: Uuid::new_v4(),
            focus: Focus::Node(node),
        };
        let err = format!("{:#}", focus_cwd_or_scratch(&env, "chat").unwrap_err());
        assert!(err.contains(&ghost), "{err}");
        assert!(err.contains("capabilities set"), "{err}");
    }

    /// A chat's outline writes are recorded, so its agent gets the
    /// change-set noun to read and flag them, like the outline protocol's.
    #[test]
    fn the_chat_recipe_carries_the_change_set() {
        assert!(CHAT.layers.contains(&"cli/changeset"));
        assert!(CHAT.layers.contains(&"surface/chat"));
    }

    /// Only the protocols that work a node's change — its plan, its review,
    /// or the review's fixes — send a turn the user did not ask for.
    #[test]
    fn only_the_node_work_protocols_loop() {
        assert!(!OutlineProtocol.loops());
        assert!(!ChatProtocol.loops());
        assert!(super::super::implement::ImplementationProtocol.loops());
        assert!(super::super::verify::VerificationProtocol.loops());
        assert!(super::super::review::ReviewProtocol.loops());
        assert!(super::super::fix::FixProtocol.loops());
    }
}

#[cfg(test)]
mod quiet_streak_tests {
    use super::*;

    /// ENG-3129: progress, then a turn that only waits, then more waiting:
    /// the waits are allowed up to the limit, and progress starts it over.
    #[test]
    fn quiet_turns_after_progress_continue_until_the_limit_and_progress_resets() {
        let mut streak = 0;
        let mut turn = |changed: bool| {
            let (ok, next) = quiet_streak_step(streak, changed);
            streak = next;
            ok
        };
        assert!(turn(true));
        for _ in 0..QUIET_TURN_LIMIT {
            assert!(turn(false), "a quiet turn within the allowance continues");
        }
        assert!(!turn(false), "one more quiet turn in a row stops");
        assert!(turn(true));
        assert!(turn(false), "progress reset the streak");
    }
}
