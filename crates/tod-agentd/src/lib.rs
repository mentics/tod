//! `tod-agentd`: the resident daemon, one per data root (`doc/agentd.md`).
//! [`server::run`] is the `tod-agentd` binary; the protocol and the client are
//! in `tod-agentd-client`.

pub mod actor_journey;
mod chats;
mod generators;
pub mod lifetime;
mod log_file;
pub mod pinned_cli;
pub mod runners;
pub mod server;
