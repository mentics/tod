//! Where a node's launches run: this machine, or the dev container or cloud
//! sandbox its Files capability names.
//!
//! [`launch_for`] only describes the launch; `tod_agent::devcontainer::prepare`
//! checks it against the running container (off the UI thread), and the
//! `tod-sandbox` launcher makes a sandbox ready as it starts.

use crate::fleet::cli_relay;
use crate::fleet::node_actions::ResolvedFiles;
use crate::fleet::workdir::Workdir;
use anyhow::{Context, Result};
use std::path::Path;
use tod_agent::AgentEnvironment;
use tod_agent::devcontainer::{ContainerFile, DevContainerLaunch};
use tod_agent::sandbox::SandboxLaunch;

/// The container path of the `tod-cli` shim.
pub fn shim_path() -> String {
    format!("{}/tod-cli", cli_relay::SHIM_DIR)
}

/// The dev container launch for a process from a node with `files` that
/// runs in `cwd`. A directory inside a container always launches there. A
/// directory on this machine launches in the node's dev container only when
/// its repository is mounted into one and `cwd` is in its Files directory
/// (not the data root, for a turn that needs no workspace); `None` means
/// this machine, or a sandbox (see [`sandbox_launch_for`]). Starts the
/// `tod-cli` relay.
pub fn launch_for(
    files: Option<&ResolvedFiles>,
    cwd: &Workdir,
    data_root: &Path,
) -> Result<Option<DevContainerLaunch>> {
    let (container, host_dir, directory) = match cwd {
        Workdir::Sandbox { .. } => return Ok(None),
        Workdir::Container { container, path } => {
            (container.clone(), data_root.to_path_buf(), Some(path.clone()))
        }
        Workdir::Host(host_cwd) => {
            let Some(files) = files else {
                return Ok(None);
            };
            let Some(container) = files
                .dev_container
                .as_ref()
                .and_then(|dev| dev.mounted_container())
            else {
                return Ok(None);
            };
            let Some(Workdir::Host(root)) = files.ready_directory() else {
                return Ok(None);
            };
            if !host_cwd.starts_with(&root) {
                return Ok(None);
            }
            // The directory inside follows from the container's mounts.
            (container.to_string(), host_cwd.clone(), None)
        }
    };
    // A token of its own for this container, so `secrets run` starts its
    // command here and not on the host.
    let relay = cli_relay::endpoint_for_container(data_root, &container)?;
    let mut env = relay.env();
    env.extend(claude_token_env(data_root)?);
    Ok(Some(DevContainerLaunch {
        container,
        host_dir,
        directory,
        env,
        path_prepend: vec![cli_relay::SHIM_DIR.to_string()],
        files: vec![ContainerFile {
            path: shim_path(),
            contents: cli_relay::SHIM_SCRIPT.to_string(),
            executable: true,
        }],
    }))
}

/// The Claude token for an agent in a dev container, only when the user chose
/// `claude_token_via = "env"` (Settings → Cloud sandboxes): otherwise the
/// agent uses the Claude sign-in made inside the container. It reaches the
/// agent process alone, by name (`docker exec -e KEY`), never on a command
/// line. Reads the credential store: never on the UI thread.
fn claude_token_env(data_root: &Path) -> Result<Vec<(String, String)>> {
    let sandboxes = crate::fleet::sandbox::Sandboxes::load(data_root)?;
    if sandboxes.claude_token_via() != tod_sandbox::config::ClaudeTokenVia::Env {
        return Ok(Vec::new());
    }
    Ok(tod_sandbox::node::agent_env(&sandboxes.node_credentials(Vec::new()), tod_sandbox::config::ClaudeTokenVia::Env)
        .into_iter()
        .filter(|(key, _)| key == tod_sandbox::node::CLAUDE_TOKEN_ENV)
        .collect())
}

/// The sandbox launch for a process that runs in `cwd`, when that is in a
/// cloud sandbox: through `tod-sandbox` beside this executable, with the
/// sandbox's `tod-cli` carried back to the relay. Starts the relay.
/// The process gets what its sandbox's proxy needs to use the user's
/// credentials ([`tod_sandbox::node::agent_env`]: placeholders, or with
/// `claude_token_via = "env"` the Claude token itself), on the agent process
/// alone. Reads the credential store: never on the UI thread.
pub fn sandbox_launch_for(cwd: &Workdir, data_root: &Path) -> Result<Option<SandboxLaunch>> {
    let Workdir::Sandbox { sandbox, path } = cwd else {
        return Ok(None);
    };
    let relay = cli_relay::ensure_started(data_root)?;
    let sandboxes = crate::fleet::sandbox::Sandboxes::load(data_root)
        .context("load the sandbox settings for the agent's environment")?;
    let env = tod_sandbox::node::agent_env(&sandboxes.node_credentials(Vec::new()), sandboxes.claude_token_via());
    Ok(Some(SandboxLaunch {
        launcher: crate::fleet::sandbox::sibling_exe("tod-sandbox"),
        data_root: data_root.to_path_buf(),
        sandbox: sandbox.clone(),
        directory: path.clone(),
        env,
        cli_relay: relay.env(),
    }))
}

/// Which environment an agent from a node with `files` running in `cwd` is in,
/// as `(kind, name)`: `container` / `sandbox` with its name, else `host`. The
/// same decision as [`launch_for`] and [`sandbox_launch_for`], with no side
/// effect (no relay is started), for naming where something ran.
pub fn environment_label(files: Option<&ResolvedFiles>, cwd: &Workdir) -> (&'static str, String) {
    match cwd {
        Workdir::Sandbox { sandbox, .. } => ("sandbox", sandbox.clone()),
        Workdir::Container { container, .. } => ("container", container.clone()),
        Workdir::Host(host_cwd) => {
            let mounted = files.and_then(|files| {
                let container = files.dev_container.as_ref()?.mounted_container()?;
                let Some(Workdir::Host(root)) = files.ready_directory() else {
                    return None;
                };
                host_cwd.starts_with(&root).then(|| container.to_string())
            });
            match mounted {
                Some(container) => ("container", container),
                None => ("host", "this machine".to_string()),
            }
        }
    }
}

/// [`launch_for`] or [`sandbox_launch_for`] as the environment an agent runs in.
pub fn environment_for(
    files: Option<&ResolvedFiles>,
    cwd: &Workdir,
    data_root: &Path,
) -> Result<AgentEnvironment> {
    if let (Workdir::Sandbox { .. }, Some(files)) = (cwd, files) {
        // An install of this node's sandbox restarts its relay and so ends an
        // agent started during it (the chat's turn failed with "the agent is
        // no longer running in the sandbox"): wait for it to finish.
        super::sandbox_host::host()?.wait_for_provisioning(data_root, &files.node_id)?;
    }
    if let Some(launch) = sandbox_launch_for(cwd, data_root)? {
        return Ok(AgentEnvironment::Sandbox(launch));
    }
    Ok(match launch_for(files, cwd, data_root)? {
        Some(launch) => AgentEnvironment::DevContainer(launch),
        None => AgentEnvironment::Host,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::repos::node_files::DevContainerSetting;
    use std::path::PathBuf;

    fn files(dir: &Path, dev: Option<DevContainerSetting>) -> ResolvedFiles {
        ResolvedFiles {
            node_id: "n".into(),
            source_node_id: "n".into(),
            source_title: "n".into(),
            source_slug: String::new(),
            inherited: false,
            repo: Some(dir.to_string_lossy().into_owned()),
            branch: None,
            agent_docs: crate::fleet::AgentDocs::Overlay,
            use_worktree: false,
            location: None,
            stale_location: None,
            dev_container: dev,
            place_id: Some("p".into()),
            place_name: Some("P".into()),
        }
    }

    #[test]
    fn a_mounted_repository_launches_in_the_container_only_from_its_directory() {
        let dir = std::env::temp_dir();
        let cwd = Workdir::host(&dir);
        let data_root = PathBuf::from("/data");
        let dev = DevContainerSetting {
            container: Some("my-dev".into()),
            repo_on_host: true,
            ..Default::default()
        };
        let on_host = files(&dir, None);
        assert!(launch_for(Some(&on_host), &cwd, &data_root).unwrap().is_none());

        let mounted = files(&dir, Some(dev));
        assert!(
            launch_for(Some(&mounted), &Workdir::host("/elsewhere"), &data_root)
                .unwrap()
                .is_none()
        );
        let launch = launch_for(Some(&mounted), &cwd, &data_root)
            .unwrap()
            .expect("container launch");
        assert_eq!(launch.container, "my-dev");
        assert_eq!(launch.directory, None);
        assert!(launch.env.iter().any(|(k, _)| k == cli_relay::PORT_ENV));
        assert_eq!(launch.files[0].path, shim_path());

        let unchosen = files(&dir, Some(DevContainerSetting::default()));
        assert!(launch_for(Some(&unchosen), &cwd, &data_root).unwrap().is_none());
    }

    #[test]
    fn a_directory_in_a_container_launches_there() {
        let data_root = PathBuf::from("/data");
        let cwd = Workdir::container("my-dev", "/workspaces/app/.worktrees/x");
        let launch = launch_for(None, &cwd, &data_root)
            .unwrap()
            .expect("container launch");
        assert_eq!(launch.container, "my-dev");
        assert_eq!(
            launch.directory.as_deref(),
            Some("/workspaces/app/.worktrees/x")
        );
        assert_eq!(launch.host_dir, data_root);
        // Signed in inside the container unless the user chose the token itself.
        assert!(!launch.env.iter().any(|(k, _)| k == tod_sandbox::node::CLAUDE_TOKEN_ENV));
    }

    #[test]
    fn a_directory_in_a_sandbox_launches_there() {
        let data_root = std::env::temp_dir();
        let cwd = Workdir::sandbox("dev", "/root/app");
        assert!(launch_for(None, &cwd, &data_root).unwrap().is_none());
        let AgentEnvironment::Sandbox(launch) = environment_for(None, &cwd, &data_root).unwrap() else {
            panic!("sandbox launch");
        };
        assert_eq!((launch.sandbox.as_str(), launch.directory.as_str()), ("dev", "/root/app"));
        assert!(launch.cli_relay.iter().any(|(k, _)| k == cli_relay::PORT_ENV));
    }
}
