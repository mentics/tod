//! The conversation view's agent: turning the user's direction into changes
//! anywhere in the project, one conversation at a time.
//!
//! A conversation has a focus (the project, a node, an obligation, or a plan
//! step) and one agent session at a time. [`driver::ConversationDriver`]
//! sends each message and records the reply; [`context`] builds what the
//! agent is told; [`mock`] plays the agent for `--agent mock`. The
//! conversation log itself (turns, recorded actions, flags, reversal) lives in
//! `tod_store::conversation`. Spec: `doc/conversation/spec.md`.

pub mod context;
pub mod driver;
pub mod service;
pub mod slot;
pub mod fix;
pub mod guidance;
pub mod diagnose;
pub mod incident;
pub mod handoff;
pub mod implement;
pub mod incoming;
pub mod launch;
pub mod mock;
pub mod phase;
pub mod pr;
pub mod problems;
pub mod protocol;
pub mod quota;
pub mod quick_fix;
pub mod process_review;
pub mod attribution;
pub mod efficiency;
pub mod tag_change;
pub mod triage;
pub mod review;
pub mod small_review;
pub mod verify;
pub(crate) mod workflow_context;

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use driver::{drive_assigned, drive_assigned_capped, drive_new};
pub use driver::{
    AgentAccess, ConversationConfig, ConversationDriver, ConversationEvent, ConversationStatus,
    ROTATION_NOTE, SharedAgentAccess,
};
pub use protocol::{CONTINUATION_CAP, Next, Protocol, ProtocolEnv, RunNotice, protocol_for};

pub use service::ConversationService;
pub use slot::DriverSlot;
