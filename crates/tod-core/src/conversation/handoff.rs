//! Continuing a conversation in a terminal: the agent CLI resumes the
//! conversation's own agent session, where the agent ran — on this machine,
//! in the node's dev container, or in its cloud sandbox.
//!
//! The terminal runs with the conversation's actor, so the outline changes
//! made there still land in the conversation's change set and can be
//! reversed. The app lets go of the session first; its next turn resumes it
//! by id and so picks up whatever happened in the terminal.

use crate::conversation::driver::{AgentAccess, ConversationDriver, launch_environment};
use crate::conversation::protocol::{ProtocolEnv, protocol_for};
use crate::media::MediaPaths;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use tod_agent::{AgentEnvironment, AgentPlatform};
use tod_agent::agent_launch::parse_platform;
use tod_store::conversation::{ConversationRepo, Focus, ProtocolKind};
use tod_store::fleet::{FleetStore, Workdir};
use uuid::Uuid;

/// Everything a terminal needs to take a conversation over.
#[derive(Debug)]
pub struct TerminalHandoff {
    /// The protocol's working directory, as the agent's turns get it.
    pub cwd: Workdir,
    pub environment: AgentEnvironment,
    /// The conversation's turn environment (its actor).
    pub env: Vec<(String, String)>,
    /// The directory of the `tod-cli` beside this app, for `PATH` on this
    /// machine. `None` when there is none (tests, a broken install).
    pub tod_cli_dir: Option<PathBuf>,
    /// The agent CLI resuming the session.
    pub command: String,
    codex_node: Option<Uuid>,
    codex_session: Option<(Uuid, String)>,
}

/// What continues `conversation_id` in a terminal, using the provider that
/// owns its saved session. When the conversation has no agent session yet — including
/// when there is no conversation at all, because nothing has been sent —
/// the terminal launches the requested `platform` in the same place a turn
/// would run. `protocol` and `focus` describe the
/// conversation that would be started, and are only consulted when
/// `conversation_id` is `None` (otherwise the stored conversation's own
/// values are used). Resolves the working directory, which may run git or
/// Docker: never on the UI thread.
pub fn terminal_handoff(
    fleet: &FleetStore,
    media: &MediaPaths,
    settings: &tod_store::TodSettings,
    platform: AgentPlatform,
    protocol_kind: ProtocolKind,
    focus: Focus,
    conversation_id: Option<Uuid>,
) -> Result<TerminalHandoff> {
    let (protocol_kind, focus, mut platform, session) = match conversation_id {
        Some(id) => {
            let conversation = fleet
                .read(|conn| ConversationRepo::new(conn).get(id))?
                .with_context(|| format!("conversation {id} not found"))?;
            let session = conversation.agent_session_id.filter(|s| !s.trim().is_empty());
            let platform = session.as_ref()
                .and_then(|_| conversation.platform.as_deref())
                .and_then(parse_platform)
                .unwrap_or(platform);
            (conversation.protocol, conversation.focus, platform, session)
        }
        None => (protocol_kind, focus, platform, None),
    };
    if let Some(order) = &settings.agent_provider_order {
        let first = *order.first().context("No providers enabled in Settings → Agents")?;
        if session.is_some() {
            anyhow::ensure!(order.contains(&platform), "{} is disabled in Settings → Agents", platform.label());
        } else {
            platform = first;
        }
    }
    let command = launch_command(platform, session.as_deref())?;
    let protocol = protocol_for(protocol_kind);
    let env = ProtocolEnv {
        fleet,
        media,
        data_root: fleet.paths().root(),
        conversation_id: conversation_id.unwrap_or_else(Uuid::nil),
        focus,
    };
    // A cloud node's sandbox is its Files location's, so its cwd is the
    // protocol's like any other node's.
    let cwd = protocol.cwd(&env)?;
    // Without a conversation there is nothing to attribute the terminal's
    // own outline writes to.
    let turn_env = if conversation_id.is_some() { protocol.turn_env(&env) } else { Vec::new() };
    let environment = launch_environment(fleet, focus, &cwd)?;
    let cli = crate::interview::tod_cli_path();
    let codex_node = (platform == AgentPlatform::OpenAi).then(|| focus.node_id()).flatten();
    let codex_session = codex_node.zip(session);
    Ok(TerminalHandoff {
        cwd,
        environment,
        env: turn_env,
        tod_cli_dir: cli.parent().filter(|_| cli.is_file()).map(Path::to_path_buf),
        command,
        codex_node,
        codex_session,
    })
}

impl TerminalHandoff {
    /// Prepare the target after the app has released its live session.
    pub fn prepare_session(&self, fleet: &FleetStore) -> Result<()> {
        if let (Some(node), AgentEnvironment::Sandbox(launch)) = (self.codex_node, &self.environment) {
            tod_store::fleet::codex_cloud_auth::sync(fleet.paths().root(), &node.to_string(), &launch.sandbox)?;
        }
        if let Some((node, session)) = &self.codex_session {
            anyhow::ensure!(
                bring_session_to(fleet, Some(*node), AgentPlatform::OpenAi, &codex_workdir(&self.cwd, &self.environment), session)?,
                "No copy of Codex session {session} is available in {}", self.cwd,
            );
        }
        Ok(())
    }
}

/// A mounted repository has a host Files path but Codex writes inside the
/// dev container. The rollout lookup only needs the container identity.
pub(super) fn codex_workdir(cwd: &Workdir, environment: &AgentEnvironment) -> Workdir {
    match environment {
        AgentEnvironment::DevContainer(launch) if matches!(cwd, Workdir::Host(_)) => Workdir::Container {
            container: launch.container.clone(),
            path: launch.directory.clone().unwrap_or_else(|| launch.host_dir.to_string_lossy().into_owned()),
        },
        _ => cwd.clone(),
    }
}

pub(super) fn bring_session_to(
    fleet: &FleetStore, node: Option<Uuid>, platform: AgentPlatform, cwd: &Workdir, session: &str,
) -> Result<bool> {
    use tod_store::fleet::session_log::bring_to;
    let available = bring_to(fleet, node, platform, cwd, session)?;
    if !available && platform == AgentPlatform::OpenAi && let Some(node) = node {
        crate::cloud_sync::keep_cloud_codex_rollout(fleet, &node.to_string(), session)?;
        return bring_to(fleet, Some(node), platform, cwd, session);
    }
    Ok(available)
}

/// Let go of the conversation's agent session, so the terminal is the only
/// one writing to it. The app's next turn resumes it by its recorded id.
pub fn release_session<A: AgentAccess + ?Sized>(agent: &mut A, conversation_id: Uuid) {
    let key = ConversationDriver::session_key(conversation_id);
    agent.with(|a| a.close_session(&key));
}

/// The agent CLI that resumes `session`, or launches fresh (no prompt sent)
/// when there is nothing to resume yet.
pub fn launch_command(platform: AgentPlatform, session: Option<&str>) -> Result<String> {
    // Session ids are UUIDs; anything else is refused rather than quoted for
    // shells that differ by platform.
    let session = session.map(|session| -> String {
        session.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
    });
    Ok(match (platform, session) {
        (AgentPlatform::OpenAi, Some(session)) => format!("codex resume {session}"),
        (AgentPlatform::OpenAi, None) => "codex".to_string(),
        (AgentPlatform::Google, _) => anyhow::bail!("Terminal handoff is not supported for {} ACP sessions", platform.label()),
        (AgentPlatform::Claude, Some(session)) => {
            format!("claude --resume {session} --permission-mode auto")
        }
        (AgentPlatform::Claude, None) => "claude --permission-mode auto".to_string(),
        (AgentPlatform::Cursor, Some(session)) => format!("cursor-agent --resume {session}"),
        (AgentPlatform::Cursor, None) => "cursor-agent".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumes_the_session_with_the_platforms_cli() {
        assert_eq!(
            launch_command(AgentPlatform::Claude, Some("0b7c-11")).unwrap(),
            "claude --resume 0b7c-11 --permission-mode auto"
        );
        assert_eq!(
            launch_command(AgentPlatform::Cursor, Some("abc")).unwrap(),
            "cursor-agent --resume abc"
        );
    }

    #[test]
    fn a_session_id_cannot_inject_shell() {
        assert_eq!(
            launch_command(AgentPlatform::Claude, Some("abc; rm -rf /")).unwrap(),
            "claude --resume abcrm-rf --permission-mode auto"
        );
    }

    #[test]
    fn launches_fresh_with_no_session() {
        assert_eq!(launch_command(AgentPlatform::Claude, None).unwrap(), "claude --permission-mode auto");
        assert_eq!(launch_command(AgentPlatform::Cursor, None).unwrap(), "cursor-agent");
    }
}
