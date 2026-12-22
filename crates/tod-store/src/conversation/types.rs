//! Conversation log value types.

use crate::outline::OutlineMutation;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
pub use tod_agent::ReplyPart;
use uuid::Uuid;

/// What a conversation is about. A starting point only: the agent may act
/// anywhere in the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Focus {
    Project,
    Node(Uuid),
    Obligation { node: Uuid, id: Uuid },
    PlanStep { node: Uuid, id: Uuid },
}

impl Focus {
    pub fn kind_str(self) -> &'static str {
        match self {
            Focus::Project => "project",
            Focus::Node(_) => "node",
            Focus::Obligation { .. } => "obligation",
            Focus::PlanStep { .. } => "plan_step",
        }
    }

    /// The focused item's id; `None` for the project.
    pub fn focus_id(self) -> Option<Uuid> {
        match self {
            Focus::Project => None,
            Focus::Node(id) => Some(id),
            Focus::Obligation { id, .. } | Focus::PlanStep { id, .. } => Some(id),
        }
    }

    /// The node the focused item lives on (the node itself for a node focus).
    pub fn node_id(self) -> Option<Uuid> {
        match self {
            Focus::Project => None,
            Focus::Node(id) => Some(id),
            Focus::Obligation { node, .. } | Focus::PlanStep { node, .. } => Some(node),
        }
    }

    /// Rebuild a focus from its stored columns.
    pub fn from_columns(kind: &str, id: Option<Uuid>, node: Option<Uuid>) -> Result<Self> {
        let need = |v: Option<Uuid>, what: &str| {
            v.ok_or_else(|| anyhow::anyhow!("{kind} focus is missing its {what}"))
        };
        Ok(match kind {
            "project" => Focus::Project,
            "node" => Focus::Node(need(id, "id")?),
            "obligation" => Focus::Obligation {
                node: need(node, "node")?,
                id: need(id, "id")?,
            },
            "plan_step" => Focus::PlanStep {
                node: need(node, "node")?,
                id: need(id, "id")?,
            },
            other => bail!("unknown focus kind `{other}`"),
        })
    }
}

macro_rules! str_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $s),+ }
            }

            pub fn parse(s: &str) -> Result<Self> {
                match s {
                    $($s => Ok($name::$variant),)+
                    other => bail!(concat!("unknown ", stringify!($name), " `{}`"), other),
                }
            }
        }
    };
}

str_enum!(
    /// What a recorded action did. `Reverse` applied the inverse of an earlier action.
    ActionKind { Create => "create", Edit => "edit", Move => "move", Delete => "delete", Reverse => "reverse" }
);

str_enum!(
    /// The kind of outline item an action touched. `Capabilities` is a
    /// node's capabilities and their settings, one item keyed by the node's id.
    Entity {
        Node => "node",
        Obligation => "obligation",
        PlanStep => "plan_step",
        Capabilities => "capabilities",
    }
);

str_enum!(
    /// Who made an action: the conversation's agent, or the user (edits and reversals).
    ActionActor { Agent => "agent", User => "user" }
);

str_enum!(
    /// A transcript entry. `Rotation` marks where a fresh agent session
    /// started; `Continuation` marks where the protocol's loop sent another
    /// turn without the user.
    TurnRole {
        User => "user",
        Agent => "agent",
        Error => "error",
        Rotation => "rotation",
        Continuation => "continuation",
    }
);

str_enum!(
    /// Which protocol runs a conversation: what context its agent gets, where
    /// it runs, how its reply is read, and whether the app loops it. See
    /// `tod_core::conversation::protocol`.
    ProtocolKind {
        Outline => "outline",
        Implementation => "implementation",
        Verification => "verification",
        Review => "review",
        Fix => "fix",
        Chat => "chat",
        VisualDesign => "visual_design",
        GateCheck => "gate_check",
        OnEntry => "on_entry",
        Incoming => "incoming",
        Pr => "pr",
        Phase => "phase",
        Evaluate => "evaluate",
        Guidance => "guidance",
        QuickFix => "quick_fix",
        SmallReview => "small_review",
        Incident => "incident",
        Triage => "triage",
        TagChange => "tag_change",
        ProcessReview => "process_review",
        Attribution => "attribution",
        Efficiency => "efficiency",
        Diagnose => "shepherd_diagnosis",
    }
);

/// The process whose agents run a conversation's turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnHost {
    /// The window: the conversations the user holds in the deprecated app's
    /// drawer, and its incoming-changes check. (A chat with a `chat_state` row
    /// is the daemon's: `crate::chats`.)
    App,
    /// `tod-agentd`: everything the autopilot drives.
    Daemon,
}

impl ProtocolKind {
    /// Which process runs this kind's turns.
    pub fn host(self) -> TurnHost {
        match self {
            ProtocolKind::Outline | ProtocolKind::Chat | ProtocolKind::VisualDesign | ProtocolKind::Incoming => {
                TurnHost::App
            }
            _ => TurnHost::Daemon,
        }
    }

    /// Whether this kind works through a node's plan steps — its side pane is
    /// the plan, and its agent records what it did on the steps themselves.
    pub fn works_the_plan(self) -> bool {
        matches!(self, ProtocolKind::Implementation | ProtocolKind::Verification)
    }

    /// Whether this kind works through a node's review findings — its side
    /// pane lists them, each answered from its status.
    pub fn works_the_findings(self) -> bool {
        matches!(self, ProtocolKind::Review | ProtocolKind::Fix | ProtocolKind::Pr)
    }

    /// Whether this kind belongs to a lifecycle transition (or a state's
    /// entry), which its conversation records as `from_state`/`to_state`.
    pub fn has_transition(self) -> bool {
        matches!(
            self,
            ProtocolKind::GateCheck
                | ProtocolKind::OnEntry
                | ProtocolKind::Phase
                | ProtocolKind::Evaluate
        )
    }
}

impl Default for ProtocolKind {
    fn default() -> Self {
        ProtocolKind::Outline
    }
}

/// The recorded state of one item, enough to compare, diff, and restore it.
///
/// A node's `ordinal` is its 0-based position among its siblings (not the raw
/// `outline_entries.ordinal`, which can have gaps); obligation and plan-step
/// ordinals are their 1-based stored ordinals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entity", rename_all = "snake_case")]
pub enum EntitySnapshot {
    Node {
        title: String,
        list_id: Uuid,
        parent_id: Option<Uuid>,
        ordinal: i32,
    },
    Obligation {
        node_id: Uuid,
        kind: String,
        section: Option<String>,
        body: String,
        phase: String,
        /// Where it is acted on; `active` in snapshots taken before that
        /// was a field of its own.
        #[serde(default = "default_acts_in")]
        acts_in: String,
        ordinal: i32,
        visual_design_path: Option<String>,
        /// Why it is checked in the code alone; `None` (live) in snapshots
        /// taken before the marker.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code_only: Option<String>,
        /// Who stands behind it (`agent`, `user`, `approved`); `agent` in
        /// snapshots taken before authority existed.
        #[serde(default = "default_authority")]
        authority: String,
    },
    PlanStep {
        node_id: Uuid,
        ordinal: i32,
        body: String,
        status: String,
        /// Why a `partial` or `blocked` step stopped short.
        #[serde(default)]
        note: Option<String>,
        /// Why such a step needs the user.
        #[serde(default, deserialize_with = "lenient_reason")]
        reason: Option<crate::outline::repos::plan_steps::HandoffReason>,
        /// Sorted.
        depends_on: Vec<Uuid>,
        /// Obligations this step is linked to. Sorted.
        satisfies: Vec<Uuid>,
        /// The lifecycle phase whose agent does it; `active` in snapshots
        /// taken before phases.
        #[serde(default = "default_plan_step_phase")]
        phase: String,
    },
    /// A node's capabilities and their settings.
    Capabilities {
        node_id: Uuid,
        /// In [`crate::outline::Capability::ALL`] order.
        enabled: Vec<crate::outline::Capability>,
        settings: CapabilitySettings,
    },
}

/// What a node's capabilities hold, as far as the change set shows it. The
/// obligation and generated-node counts are only there so a change that
/// removed them can say so; they are not compared when checking whether the
/// item changed since (those items' own changes are their own).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilitySettings {
    #[serde(default)]
    pub agent_platform: Option<String>,
    #[serde(default)]
    pub agent_model: Option<String>,
    #[serde(default)]
    pub agent_effort: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// The location the node's Files uses (`files_places.id`). A change set
    /// recorded before locations held the directory and `runs in` instead,
    /// which are ignored.
    #[serde(default)]
    pub files_place: Option<String>,
    #[serde(default)]
    pub files_agent_docs: crate::fleet::AgentDocs,
    /// That location's name, for the change set (not compared).
    #[serde(default)]
    pub files_place_name: Option<String>,
    /// Recorded before a node had one ticket as `linked_issues`, an array
    /// whose first id is the ticket.
    #[serde(default, alias = "linked_issues", deserialize_with = "ticket_or_first")]
    pub ticket: Option<String>,
    #[serde(default)]
    pub linked_prs: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// `(data_source_type, config_json)`.
    #[serde(default)]
    pub generator: Option<(String, String)>,
    #[serde(default)]
    pub obligations: usize,
    #[serde(default)]
    pub managed_nodes: usize,
}

/// [`CapabilitySettings::ticket`] from either shape it was recorded in.
fn ticket_or_first<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        One(Option<String>),
        Many(Vec<String>),
    }
    Ok(match Shape::deserialize(de)? {
        Shape::One(ticket) => ticket,
        Shape::Many(tickets) => tickets.into_iter().next(),
    })
}

/// What changed between two states of a node's capabilities, one phrase per
/// change: `enabled Lifecycle`, `disabled Spec, removing 12 obligations`,
/// `model: opus → sonnet`. Either side may be missing (the node is gone, or
/// was not there yet); anything that is not a capabilities state reads as
/// none enabled.
pub fn capabilities_changes(
    before: Option<&EntitySnapshot>,
    after: Option<&EntitySnapshot>,
) -> Vec<String> {
    use crate::outline::Capability;
    let empty = (Vec::new(), CapabilitySettings::default());
    let parts = |s: Option<&EntitySnapshot>| match s {
        Some(EntitySnapshot::Capabilities {
            enabled, settings, ..
        }) => (enabled.clone(), settings.clone()),
        _ => empty.clone(),
    };
    let (was, old) = parts(before);
    let (now, new) = parts(after);
    let mut out = Vec::new();
    for cap in Capability::ALL {
        match (was.contains(&cap), now.contains(&cap)) {
            (false, true) => out.push(format!("enabled {}", cap.label())),
            (true, false) => {
                let removed = match cap {
                    Capability::Spec if old.obligations > 0 => {
                        format!(", removing {} obligation(s)", old.obligations)
                    }
                    Capability::Generator if old.managed_nodes > 0 => {
                        format!(", removing {} generated node(s)", old.managed_nodes)
                    }
                    _ => String::new(),
                };
                out.push(format!("disabled {}{removed}", cap.label()));
            }
            _ => {}
        }
    }
    let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "default".into());
    let list = |v: &[String]| {
        if v.is_empty() {
            "none".to_string()
        } else {
            v.join(", ")
        }
    };
    // Settings that went away with their capability are covered by "disabled".
    let both = |cap: Capability| was.contains(&cap) && now.contains(&cap);
    let generator = (both(Capability::Generator) && old.generator != new.generator).then(|| {
        let source = |g: &Option<(String, String)>| {
            g.as_ref()
                .map(|(t, _)| t.clone())
                .unwrap_or_else(|| "none".into())
        };
        let (a, b) = (source(&old.generator), source(&new.generator));
        if a == b {
            format!("{a} generator reconfigured")
        } else {
            format!("generator source: {a} \u{2192} {b}")
        }
    });
    let mut setting = |name: &str, a: String, b: String| {
        if a != b {
            out.push(format!("{name}: {a} \u{2192} {b}"));
        }
    };
    if both(Capability::Agent) {
        setting("platform", opt(&old.agent_platform), opt(&new.agent_platform));
        setting("model", opt(&old.agent_model), opt(&new.agent_model));
        setting("effort", opt(&old.agent_effort), opt(&new.agent_effort));
    }
    if both(Capability::Files) {
        let place = |s: &CapabilitySettings| match (&s.files_place_name, &s.files_place) {
            (Some(name), _) => name.clone(),
            (None, Some(id)) => format!("{id} (gone)"),
            (None, None) => "none".into(),
        };
        let none = |v: &Option<String>| v.clone().unwrap_or_else(|| "none".into());
        setting("location", place(&old), place(&new));
        setting("branch", none(&old.branch), none(&new.branch));
        setting("agent docs", old.files_agent_docs.as_str().into(), new.files_agent_docs.as_str().into());
    }
    if both(Capability::Ticket) {
        let none = |v: &Option<String>| v.clone().unwrap_or_else(|| "none".into());
        setting("ticket", none(&old.ticket), none(&new.ticket));
        setting("pull requests", list(&old.linked_prs), list(&new.linked_prs));
    }
    if both(Capability::Tags) {
        setting("tags", list(&old.tags), list(&new.tags));
    }
    out.extend(generator);
    out
}

impl EntitySnapshot {
    pub fn entity(&self) -> Entity {
        match self {
            EntitySnapshot::Node { .. } => Entity::Node,
            EntitySnapshot::Obligation { .. } => Entity::Obligation,
            EntitySnapshot::PlanStep { .. } => Entity::PlanStep,
            EntitySnapshot::Capabilities { .. } => Entity::Capabilities,
        }
    }

    /// The node an item with this state lives on; a node (and its
    /// capabilities) lives on itself.
    pub fn node_id(&self, id: Uuid) -> Uuid {
        match self {
            EntitySnapshot::Node { .. } => id,
            EntitySnapshot::Obligation { node_id, .. }
            | EntitySnapshot::PlanStep { node_id, .. }
            | EntitySnapshot::Capabilities { node_id, .. } => *node_id,
        }
    }

    pub fn ordinal(&self) -> i32 {
        match self {
            EntitySnapshot::Node { ordinal, .. }
            | EntitySnapshot::Obligation { ordinal, .. }
            | EntitySnapshot::PlanStep { ordinal, .. } => *ordinal,
            EntitySnapshot::Capabilities { .. } => 0,
        }
    }

    /// The item's text: a node's title, an obligation's or step's body, the
    /// labels of a node's enabled capabilities.
    pub fn text(&self) -> String {
        match self {
            EntitySnapshot::Node { title, .. } => title.clone(),
            EntitySnapshot::Obligation { body, .. } | EntitySnapshot::PlanStep { body, .. } => {
                body.clone()
            }
            EntitySnapshot::Capabilities { enabled, .. } => enabled
                .iter()
                .map(|c| c.label())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

/// A conversation row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: Uuid,
    pub focus: Focus,
    /// Which protocol runs this conversation.
    pub protocol: ProtocolKind,
    /// The fleet run this conversation's agent process belongs to, for
    /// protocols that need a worktree and reattach; `None` otherwise.
    pub agent_run_id: Option<String>,
    /// The current provider session; `None` until the first reply.
    pub agent_session_id: Option<String>,
    pub session_name: Option<String>,
    pub platform: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// For a gate check or on-entry run: the lifecycle state it started in,
    /// and the one it is about. Equal for on-entry (`to_state` is the state
    /// entered); `None` for every other kind.
    pub from_state: Option<String>,
    pub to_state: Option<String>,
    /// Which group of the phase's skills (`lifecycle_config::groups`) it works
    /// with: 0 is the phase agent's own session, any other a session of its
    /// own for that later group.
    pub skill_group: usize,
    /// For a review conversation, which of the round's two reviewers it is
    /// (find-it-first 6h; `None` before there were two, and for every other
    /// kind).
    #[serde(default)]
    pub reviewer: Option<crate::review::Reviewer>,
    /// For the risk reviewer, the main reviewer's conversation it shares the
    /// round with (`crate::review::round`).
    #[serde(default)]
    pub review_round: Option<Uuid>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Conversation {
    /// Whether it is the risk reviewer of a round, which every "latest
    /// review" lookup passes over for the round's main conversation.
    pub fn is_risk_reviewer(&self) -> bool {
        self.reviewer == Some(crate::review::Reviewer::Risk)
    }

    /// What a list adds to a session for a later group of the phase's skills
    /// (`" · skills 2"`); empty for the phase agent's own.
    pub fn group_suffix(&self) -> String {
        if self.skill_group == 0 { String::new() } else { format!(" \u{b7} skills {}", self.skill_group + 1) }
    }

    /// What the picker says beside a gate check or on-entry run: the
    /// transition it checks, or the state it sets up. `None` for other kinds.
    pub fn transition_label(&self) -> Option<String> {
        let (from, to) = (self.from_state.as_deref()?, self.to_state.as_deref()?);
        use crate::settings::lifecycle_display_name as name;
        Some(match self.protocol {
            ProtocolKind::OnEntry => format!("on entry to {}", name(to)),
            ProtocolKind::Phase => format!("{} phase", name(from)),
            ProtocolKind::Evaluate => format!("evaluating {}", name(from)),
            ProtocolKind::Review => format!("code review in {}", name(from)),
            ProtocolKind::Pr => match from {
                "pr_draft" => "Pull request (draft)".to_string(),
                "pr_review" => "Pull request (review)".to_string(),
                _ => "Pull request".to_string(),
            },
            _ => format!("{} \u{2192} {}", name(from), name(to)),
        })
    }
}

/// One picker entry: a conversation, its net change count, and the opening
/// words of its first user turn (conversations have no names).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationSummary {
    pub conversation: Conversation,
    pub change_count: usize,
    pub opening: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub seq: i64,
    pub role: TurnRole,
    /// An empty agent body means "done, no notes". For an agent turn with
    /// [`Self::parts`], the reply's answer (see [`reply_answer`]).
    pub body: String,
    /// An agent turn as the agent streamed it: narration, thoughts, tool
    /// calls, and the answer. Empty when the provider reported none.
    pub parts: Vec<ReplyPart>,
    /// For a user turn: the part of what was sent to the agent that is not
    /// the user's own text (the protocol delta prepended to it). `None` for
    /// a continuation turn (its body already equals what was sent) and for
    /// every non-user turn.
    pub sent_context: Option<String>,
    /// Images the user attached to a user turn, in the order they were sent.
    pub attachments: Vec<TurnAttachment>,
    pub created_at: i64,
}

/// An image attached to a user turn: a file under the data root, kept so the
/// transcript can show it and a fresh session can be sent it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnAttachment {
    /// Relative to the data root, `/`-separated.
    pub file: String,
    pub mime_type: String,
}

/// Where a conversation's attachments are kept, relative to the data root.
const ATTACHMENTS_DIR: &str = "conversation-attachments";

impl TurnAttachment {
    /// Write `data` under `root` as a new attachment of `conversation_id`.
    pub fn save(
        root: &std::path::Path,
        conversation_id: Uuid,
        mime_type: &str,
        data: &[u8],
    ) -> Result<Self> {
        let extension = match mime_type {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            other => bail!("unsupported image type {other}"),
        };
        let file = format!(
            "{ATTACHMENTS_DIR}/{conversation_id}/{}.{extension}",
            Uuid::new_v4()
        );
        let attachment = Self {
            file,
            mime_type: mime_type.to_string(),
        };
        let path = attachment.path(root);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("create {}", dir.display()))?;
        }
        std::fs::write(&path, data).with_context(|| format!("write {}", path.display()))?;
        Ok(attachment)
    }

    /// The attachment kept at `path`, which must be one of `root`'s.
    pub fn from_path(root: &std::path::Path, path: &std::path::Path) -> Result<Self> {
        let not_kept = || anyhow::anyhow!("{} is not an attachment tod keeps", path.display());
        let parts = path
            .strip_prefix(root)
            .map_err(|_| not_kept())?
            .components()
            .map(|part| match part {
                std::path::Component::Normal(part) => part.to_str().ok_or_else(not_kept),
                _ => Err(not_kept()),
            })
            .collect::<Result<Vec<_>>>()?;
        if parts.len() != 3 || parts[0] != ATTACHMENTS_DIR {
            return Err(not_kept());
        }
        let mime_type = match path.extension().and_then(|extension| extension.to_str()) {
            Some("png") => "image/png",
            Some("jpg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            _ => return Err(not_kept()),
        };
        Ok(Self { file: parts.join("/"), mime_type: mime_type.into() })
    }

    /// The file, under `root`.
    pub fn path(&self, root: &std::path::Path) -> std::path::PathBuf {
        self.file.split('/').fold(root.to_path_buf(), |path, part| path.join(part))
    }

    pub fn read(&self, root: &std::path::Path) -> Result<Vec<u8>> {
        let path = self.path(root);
        std::fs::read(&path).with_context(|| format!("read {}", path.display()))
    }
}

/// The answer in a streamed reply: the text after the agent's last thought
/// or tool call. Text before that is narration of the work.
pub fn reply_answer(parts: &[ReplyPart]) -> String {
    let start = parts
        .iter()
        .rposition(|part| !matches!(part, ReplyPart::Text { .. }))
        .map_or(0, |ix| ix + 1);
    parts[start..]
        .iter()
        .filter_map(|part| match part {
            ReplyPart::Text { text } => Some(text.trim()),
            _ => None,
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One `conversation_actions` row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionRow {
    pub id: i64,
    /// `None` for a change made outside any conversation.
    pub conversation_id: Option<Uuid>,
    /// [`SOURCE_CONVERSATION`], or who made a change outside a conversation
    /// (the fleet writer's actor: `user` for a direct edit).
    pub source: String,
    pub turn_seq: i64,
    pub actor: ActionActor,
    pub kind: ActionKind,
    pub entity: Entity,
    pub entity_id: Uuid,
    /// The node the entity lives on after the action (itself for a node).
    pub node_id: Option<Uuid>,
    /// The mutation that was applied, normalized so it can be replayed.
    pub mutation: OutlineMutation,
    pub before: Option<EntitySnapshot>,
    pub after: Option<EntitySnapshot>,
    /// The `DeleteNode` archive, for restore.
    pub archive_id: Option<Uuid>,
    pub reverses: Option<i64>,
    pub reversed_by: Option<i64>,
    pub at: i64,
}

/// The net effect a conversation had on one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetOp {
    Added,
    Edited,
    Moved,
    Deleted,
    Reversed,
}

/// What a [`ContextRef`] points at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextTarget {
    Item {
        entity: Entity,
        id: Uuid,
        label: String,
    },
    Node {
        id: Uuid,
        label: String,
    },
}

/// Short context shown beside a change, e.g. "from *Web client*" or
/// "replaced by *P-12*": `phrase` followed by the target's label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextRef {
    pub phrase: String,
    pub target: ContextTarget,
}

/// One row of the change set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetChange {
    pub entity: Entity,
    pub id: Uuid,
    /// The node the item lives on now (or last lived on, if deleted).
    pub node_id: Option<Uuid>,
    pub op: NetOp,
    /// The item before the conversation first touched it.
    pub before: Option<EntitySnapshot>,
    /// The item as it is now; `None` when it no longer exists.
    pub current: Option<EntitySnapshot>,
    pub context: Vec<ContextRef>,
    /// The agent's reason, when it flagged this item as unsure.
    pub flag: Option<String>,
    /// The actions to pass to `ReverseConversationActions` to reverse this
    /// change (or, when `op` is `Reversed`, to re-apply it): the latest row
    /// of each reversal chain that is currently in effect, oldest first.
    pub action_ids: Vec<i64>,
}

/// The result of [`crate::interview::InterviewCommand::ReverseConversationActions`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ReverseOutcome {
    Applied {
        new_action_ids: Vec<i64>,
    },
    /// Nothing was applied: some items changed since the conversation last
    /// touched them (`conflicts`), or reversing needs unselected dependent
    /// actions too (`dependents`).
    NeedsConfirmation {
        conflicts: Vec<NetChange>,
        dependents: Vec<NetChange>,
    },
}

/// A reason whose kind is no longer in the set reads as none, as it does in
/// `node_plan_steps.reason`, so old action snapshots stay readable.
pub(crate) fn lenient_reason<'de, D>(
    de: D,
) -> Result<Option<crate::outline::repos::plan_steps::HandoffReason>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(de)?;
    Ok(value.and_then(|v| serde_json::from_value(v).ok()))
}

fn default_plan_step_phase() -> String {
    crate::outline::repos::plan_steps::PHASE_ACTIVE.to_string()
}

fn default_authority() -> String {
    crate::outline::repos::obligations::AUTHORITY_AGENT.to_string()
}

fn default_acts_in() -> String {
    crate::outline::ACTS_IN_ACTIVE.to_string()
}
