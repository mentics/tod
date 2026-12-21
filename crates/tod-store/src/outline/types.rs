//! Outline domain types.

use chrono::{DateTime, Utc};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Capability {
    Spec,
    Lifecycle,
    Agent,
    Generator,
    Tags,
    Files,
    Ticket,
    Environment,
    LifecycleConfig,
    Groups,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spec => "spec",
            Self::Lifecycle => "lifecycle",
            Self::Agent => "agent",
            Self::Generator => "generator",
            Self::Tags => "tags",
            Self::Files => "files",
            Self::Ticket => "ticket",
            Self::Environment => "environment",
            Self::LifecycleConfig => "lifecycle_config",
            Self::Groups => "groups",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "spec" => Some(Self::Spec),
            "lifecycle" => Some(Self::Lifecycle),
            "agent" => Some(Self::Agent),
            "generator" => Some(Self::Generator),
            "tags" => Some(Self::Tags),
            "files" => Some(Self::Files),
            "ticket" => Some(Self::Ticket),
            "environment" => Some(Self::Environment),
            "lifecycle_config" | "lifecycle-config" => Some(Self::LifecycleConfig),
            "groups" => Some(Self::Groups),
            _ => None,
        }
    }

    pub const ALL: [Self; 10] = [
        Self::Spec,
        Self::Lifecycle,
        Self::Agent,
        Self::Files,
        Self::Ticket,
        Self::Environment,
        Self::LifecycleConfig,
        Self::Groups,
        Self::Generator,
        Self::Tags,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Spec => "Spec",
            Self::Lifecycle => "Lifecycle",
            Self::Agent => "Agent",
            Self::Generator => "Generator",
            Self::Tags => "Tags",
            Self::Files => "Files",
            Self::Ticket => "Ticket",
            Self::Environment => "Environment",
            Self::LifecycleConfig => "Lifecycle config",
            Self::Groups => "Groups",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Spec => "Requirements, constraints, and supporting content",
            Self::Lifecycle => "Process state and lifecycle transitions",
            Self::Agent => "Agent platform, model, and effort for chats and coding agents",
            Self::Files => "Workspace directory, branch, and optional worktree",
            Self::Ticket => "Ticket ID and pull request links",
            Self::Generator => {
                "Automatically produce and manage descendant nodes from an external data source"
            }
            Self::Tags => "Freeform labels for organizing and filtering nodes",
            Self::Environment => "Variables and credentials the agents working below this node can use",
            Self::LifecycleConfig => "Skills the agent for each lifecycle phase uses, for this node and everything below it",
            Self::Groups => "Show the children grouped, for example by lifecycle state",
        }
    }

    pub fn disable_warning(self) -> &'static str {
        match self {
            Self::Spec => {
                "Disabling Spec will permanently remove this node's obligations and extra content."
            }
            Self::Lifecycle => "Disabling Lifecycle will remove this node's lifecycle state.",
            Self::Agent => {
                "Disabling Agent will remove the platform, model, and effort stored on this node."
            }
            Self::Files => {
                "Disabling Files will remove the workspace directory, branch, and worktree settings stored on this node."
            }
            Self::Ticket => {
                "Disabling Ticket will remove the ticket ID and pull request links stored on this node."
            }
            Self::Generator => {
                "Disabling Generator will permanently delete all managed child nodes under this node."
            }
            Self::Tags => "Disabling Tags will remove this node's tags.",
            Self::Environment => {
                "Disabling Environment will remove the variables and credentials defined on this node."
            }
            Self::LifecycleConfig => {
                "Disabling Lifecycle config will remove the per-phase skills set on this node."
            }
            Self::Groups => "Disabling Groups will show this node's children in a plain list again.",
        }
    }

    /// Capabilities that are mutually exclusive with this one.
    pub fn mutually_exclusive(self) -> &'static [Self] {
        match self {
            Self::Generator => &[Self::Lifecycle],
            Self::Lifecycle => &[Self::Generator],
            _ => &[],
        }
    }
}

/// `node_extra_content.content_type` value for the node's freeform details:
/// what the node is, written by the user or an agent (or imported from a
/// ticket). Any node may have them; the summary is generated from them.
pub const EXTRA_CONTENT_DETAILS: &str = "details";

/// `node_extra_content.content_type` value for the Spec node's generated
/// summary, written by an agent from the node's details and obligations. It is
/// a summary a tag may be defined to hold; it reaches no node through the
/// outline's shape (a task receives only what its own tags carry). Changing the details or obligations marks it stale
/// (`node_extra_content.stale`); the state docs regenerate it on entering
/// `design` and `planning`.
pub const EXTRA_CONTENT_SUMMARY: &str = "summary";

/// `node_extra_content.content_type` value for data-source metadata JSON
/// (priority, state, assignee, workspace_slug for Linear nodes).
pub const EXTRA_CONTENT_METADATA: &str = "metadata";

pub const EXTRA_CONTENT_TYPES: [&str; 6] = ["design", "plan", "notes", "details", "summary", "metadata"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineList {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: Uuid,
    pub slug: String,
    /// As stored, without the ticket: show it with
    /// [`DisplayTitle`](crate::outline::DisplayTitle).
    pub title: String,
    /// Its ticket (`node_fields.ticket`); a managed node's is its external id.
    /// Read with the node, not written by `NodeRepo::insert`.
    pub ticket: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    pub node_id: Uuid,
    pub list_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub ordinal: i32,
    pub collapsed: bool,
}

/// Flattened tree row for UI rendering (enriched in task_list layer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatNodeRow {
    pub node: Node,
    pub depth: usize,
    pub parent_id: Option<Uuid>,
    pub capabilities: Vec<Capability>,
    pub lifecycle: Option<String>,
    pub tags: Vec<String>,
    pub ticket_id: Option<String>,
    /// Stable row order from outline flatten.
    pub tree_ordinal: usize,
    pub collapsed: bool,
    pub has_children: bool,
    /// True when this node was produced/is owned by a generator ancestor.
    pub managed: bool,
    /// The data-source external id, for managed nodes.
    pub external_id: Option<String>,
    /// The data-source type (e.g. "linear"), for managed nodes.
    pub source_type: Option<String>,
    /// Direct managed child count, for nodes with the Generator capability.
    pub managed_count: Option<usize>,
    /// `last_refresh_status` ("in_progress" | "success" | "error"), for generator nodes.
    pub generator_status: Option<String>,
    /// `last_refresh_error`, for generator nodes whose last refresh failed.
    pub generator_error: Option<String>,
    /// True for a managed node whose generator has a quick-accept
    /// destination configured — accept is a no-op otherwise.
    pub accept_ready: bool,
    /// True for a copied-out (non-managed) node that still carries a
    /// data-source link, so refreshes keep updating it.
    pub linked_copy: bool,
    /// True for a managed node that has at least one linked copy elsewhere.
    pub has_copies: bool,
    /// True when the node's ticket is in a terminal state (done or canceled),
    /// so its id is shown struck through.
    pub ticket_terminal: bool,
    /// The synced metadata (`EXTRA_CONTENT_METADATA`) of a ticket node, which
    /// a generator's sort reads (priority, state, dates, ...).
    pub metadata: Option<std::sync::Arc<serde_json::Value>>,
    /// The sort text (`sort_query`) of a generator node's config.
    pub generator_sort: Option<String>,
    /// True when the node groups its children by lifecycle state (Groups).
    pub groups_by_lifecycle: bool,
}

/// Whether the ticket a node's metadata (`EXTRA_CONTENT_METADATA`) describes
/// is in a terminal state: Linear's `completed` or `canceled` workflow-state
/// type. Metadata synced before the type was stored has only the state's
/// name, which is matched against the usual terminal names.
pub fn ticket_is_terminal(metadata: &serde_json::Value) -> bool {
    if let Some(kind) = metadata.get("state_type").and_then(|v| v.as_str()) {
        return matches!(kind, "completed" | "canceled");
    }
    metadata
        .get("state")
        .and_then(|v| v.as_str())
        .is_some_and(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "done" | "canceled" | "cancelled" | "duplicate" | "closed"
            )
        })
}

#[cfg(test)]
mod ticket_terminal_tests {
    use super::ticket_is_terminal;
    use serde_json::json;

    #[test]
    fn completed_and_canceled_types_are_terminal() {
        assert!(ticket_is_terminal(&json!({"state": "Shipped", "state_type": "completed"})));
        assert!(ticket_is_terminal(&json!({"state": "Won't do", "state_type": "canceled"})));
        assert!(!ticket_is_terminal(&json!({"state": "Done?", "state_type": "started"})));
    }

    #[test]
    fn older_metadata_falls_back_to_the_state_name() {
        assert!(ticket_is_terminal(&json!({"state": "Done"})));
        assert!(ticket_is_terminal(&json!({"state": "Cancelled"})));
        assert!(!ticket_is_terminal(&json!({"state": "In Progress"})));
        assert!(!ticket_is_terminal(&json!({"state": null})));
    }
}
