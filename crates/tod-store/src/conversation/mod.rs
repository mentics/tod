//! Conversation log: conversations about a focus, their transcript turns, the
//! outline actions made during them, and per-conversation unsure flags.
//!
//! Every node, obligation, and plan-step mutation a conversation's agent makes
//! (actor `conversation:<uuid>`) is recorded in the same transaction with the
//! item's state before and after, so any action can be reversed later without
//! the Ctrl+Z history. The same mutations made outside a conversation (direct
//! edits, `tod-cli` as another actor) are recorded too, with no conversation
//! ([`record_direct`]); Ctrl+Z of one is recorded as its reversal
//! ([`record_undo`]). A conversation's projections read only its own rows.
//! Writes are [`crate::interview::InterviewCommand`]
//! variants, run on the fleet writer. Spec: `doc/conversation/spec.md`.

mod inverse;
mod project;
mod record;
mod repo;
mod settled;
mod types;

#[cfg(test)]
mod tests;

pub(crate) use inverse::item_inverse;
pub use inverse::{inverse, reverse_actions};
pub use project::{dependents, net_changes, stale};
pub use record::{
    Applied, apply_user_edit, classify, clear_flag, flag_item, normalize, record_and_execute,
    record_direct, record_undo, snapshot,
};
pub use repo::ConversationRepo;
pub use settled::{last_open_state, user_directed};
pub use types::*;

/// `conversation_actions.source` of a row written by a conversation.
pub const SOURCE_CONVERSATION: &str = "conversation";

/// Prefix of the interview actor a conversation's agent writes as (D13).
pub const ACTOR_PREFIX: &str = "conversation:";

/// The conversation an actor string names, if it is `conversation:<uuid>`.
pub fn actor_conversation(actor: &str) -> Option<uuid::Uuid> {
    actor
        .strip_prefix(ACTOR_PREFIX)
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
}

/// The actor string for a conversation's agent writes.
pub fn actor_for(conversation_id: uuid::Uuid) -> String {
    format!("{ACTOR_PREFIX}{conversation_id}")
}

/// Prefix of the actor an agent writes as when it belongs to a conversation
/// but its writes are its own, not that conversation's reversible change set
/// (a verification agent). The writer checks it against the conversation's
/// protocol ([`settled::check_conversation_agent`]) and records it as an
/// ordinary agent write. It is the actor string itself that carries the
/// conversation, so every route to the writer (daemon, relay, orchestrator,
/// the store directly) carries it unchanged.
pub const AGENT_ACTOR_PREFIX: &str = "agent:";

/// The conversation an actor string names, if it is `agent:<uuid>`.
pub fn agent_actor_conversation(actor: &str) -> Option<uuid::Uuid> {
    actor
        .strip_prefix(AGENT_ACTOR_PREFIX)
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
}

/// The actor string for a conversation's agent writes that are not recorded
/// in its change set.
pub fn agent_actor_for(conversation_id: uuid::Uuid) -> String {
    format!("{AGENT_ACTOR_PREFIX}{conversation_id}")
}
