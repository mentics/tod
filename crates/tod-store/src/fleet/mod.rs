//! Fleet persistence — durable on-machine storage for tasks, agents, and related entities.

pub mod changes;
pub mod checkout_start;
pub mod checkpoint;
pub mod cli_relay;
pub mod code_editor;
pub mod command_log;
pub mod dev_container;
pub mod git_read;
pub mod launch;
pub mod lock;
pub mod maintenance;
pub mod migration;
pub mod mutation_socket;
pub mod node_actions;
pub mod node_checkpoint;
pub mod notices;
pub mod paths;
pub mod places;
pub mod projection;
pub mod provision;
pub mod reattach;
pub mod workspace_update;
pub mod reconnect_identity;
pub mod repositories;
pub mod repos;
pub mod runtime;
pub mod sandbox;
pub mod codex_cloud_auth;
pub mod sandbox_host;
pub mod schema;
pub mod session_files;
pub mod session_log;
pub mod store;
pub mod terminal;
pub mod treehouse;
pub mod row_undo;
pub mod undo;
pub mod workdir;
pub mod worktree;
pub mod writer;

#[cfg(test)]
mod test_util;

#[cfg(test)]
mod tests;

pub use code_editor::{
    CodeEditor, CodeLocation, code_editor, code_editors, find_code_refs, open_code_editor_for_node, open_code_editor_for_node_with_progress,
    open_code_location,
};
pub use command_log::{CommandEntry, CommandLog};
pub use launch::{FleetLaunchError, UpgradeBackup};
pub use migration::{FleetMigrationError, HeldWritesApplyResult, MigrationMode};
pub use node_actions::{FilesDirectory, ResolvedAgent, ResolvedFiles};
pub use notices::FleetNoticeHooks;
pub use paths::FleetPaths;
pub use projection::FleetProjection;
pub use provision::{
    AffectedLocation, LocationState, launch_cwd_if_made, locations_in_subtree, rename_branch_for_node, resolve_launch_cwd,
    resolve_launch_cwd_with,
};
pub use reattach::ReattachReport;
pub use repos::agent_run::AgentRun;
pub use repos::agent_session::{AgentSession, NewAgentSession};
pub use repos::node_agent::NodeAgent;
pub use repos::files_location::FilesLocation;
pub use repos::files_place::FilesPlace;
pub use repos::node_files::{AgentDocs, DevContainerSetting, NodeFiles, SandboxFrom};
pub use repos::notification::FleetNotification;
pub use repos::shell::ShellSession;
pub use repos::task::{FleetTask, NoteItem};
pub use runtime::{GuestLivenessCheck, NoopGuestLiveness};
pub use store::FleetStore;
pub use terminal::{
    default_terminal_hint, focus_shell_session, focus_terminal_agent_run, launch_shell_terminal,
    open_host_terminal_command, open_shell_for_node, open_shell_for_node_with_progress, open_shell_in_location, open_terminal_agent_for_node, open_terminal_command,
    prune_stale_shell_sessions,
    prune_stale_terminal_agent_runs, read_shell_state, remove_shell_state, shells_dir,
    state_file_path, verify_shell_session,
};
pub use treehouse::{
    TreehouseInvocation, resolve_worktrees_parent, sync_user_config, treehouse_available,
    treehouse_config_path, treehouse_home,
};
pub use workdir::Workdir;
pub use worktree::{treehouse_problem, validate_git_repo, validate_interview_workspace};
pub use writer::{FleetMutation, FleetWriter};
