//! Opening a task's work where it is: a shell or the code editor in its Files
//! directory, the code a `path:line` names, or its agent session in the
//! agent's own CLI (`crate::conversation::handoff`). The directory may be on
//! this machine, in a dev container or in a cloud sandbox, and may have to be
//! made first, so [`perform`] runs git, Docker and network calls: never on the
//! UI thread. The words shown while it runs and after are here, so every
//! frontend says the same.

use anyhow::{Context, Result};
use tod_agent::devcontainer::{NoSshd, install_sshd};
use tod_store::activity::ActivityRepo;
use tod_store::conversation::{Conversation, ConversationRepo, Focus, ProtocolKind};
use tod_store::fleet::{
    CodeEditor, CodeLocation, FleetStore, code_editor, code_editors, open_code_editor_for_node_with_progress,
    open_code_location, open_shell_for_node_with_progress, open_terminal_command,
};
use tod_store::{AgentRole, TodPaths, TodSettings};
use uuid::Uuid;

use crate::conversation::handoff::terminal_handoff;
use crate::media::MediaPaths;

/// One thing to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Open {
    /// A shell in the task's Files directory.
    Shell(Uuid),
    /// The task's Files directory in the code editor.
    Editor(Uuid),
    /// The code a reference (`path`, `path:line`, `path:line:column`) names,
    /// a relative path against the task's Files directory.
    Code { node: Option<Uuid>, target: String },
    /// A task's latest saved agent session, resumed in a terminal; with none
    /// saved, its agent started fresh in the same place.
    Session(Uuid),
    /// A conversation of tod's, resumed in a terminal.
    Conversation(Uuid),
    /// OpenSSH in a dev container, which Zed needs to open code there.
    InstallSshd(String),
}

impl Open {
    /// What to say until the first step is reported.
    pub fn starting(&self) -> &'static str {
        match self {
            Self::Shell(_) => "Opening a shell in this task's files…",
            Self::Editor(_) => "Opening this task's files in Zed…",
            Self::Code { .. } => "Opening the code…",
            Self::Session(_) | Self::Conversation(_) => "Opening a terminal…",
            Self::InstallSshd(_) => "Installing OpenSSH in the container…",
        }
    }

    fn failed(&self) -> &'static str {
        match self {
            Self::Shell(_) => "Could not open a shell",
            Self::Editor(_) => "Could not open Zed",
            Self::Code { .. } => "Could not open the code",
            Self::Session(_) | Self::Conversation(_) => "Could not continue in a terminal",
            Self::InstallSshd(_) => "Could not install OpenSSH",
        }
    }
}

/// Every `path:line` in `text` (the byte range it covers), for a view to link:
/// the words there are the `target` of [`Open::Code`].
pub fn code_refs(text: &str) -> Vec<std::ops::Range<usize>> {
    tod_store::fleet::find_code_refs(text).into_iter().map(|(range, _)| range).collect()
}

/// Whether a link's target names code rather than a web address or an anchor.
pub fn is_code_target(target: &str) -> bool {
    !target.trim_start().starts_with('#')
        && CodeLocation::parse(target).is_some_and(|at| at.line.is_some() || at.path.contains(['/', '\\', '.']))
}

/// Why it did not open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    /// The dev container that has no SSH server, when that is what is missing:
    /// [`Open::InstallSshd`] adds it.
    pub no_sshd: Option<String>,
}

/// Open it, reporting each step to `progress`; the answer says what opened.
pub fn perform(fleet: &FleetStore, open: &Open, progress: &mut dyn FnMut(&str)) -> Result<String, Failure> {
    let editor = match open {
        Open::Code { .. } => code_editors().first().copied(),
        _ => code_editor("zed"),
    };
    perform_with(fleet, open, editor, progress)
}

fn perform_with(
    fleet: &FleetStore,
    open: &Open,
    editor: Option<&dyn CodeEditor>,
    progress: &mut dyn FnMut(&str),
) -> Result<String, Failure> {
    attempt(fleet, open, editor, progress).map_err(|error| Failure {
        message: format!("{}: {error:#}", open.failed()),
        no_sshd: error.downcast_ref::<NoSshd>().map(|missing| missing.container.clone()),
    })
}

fn attempt(
    fleet: &FleetStore,
    open: &Open,
    editor: Option<&dyn CodeEditor>,
    progress: &mut dyn FnMut(&str),
) -> Result<String> {
    let paths = TodPaths::at(fleet.paths().root());
    let settings = || TodSettings::load_for_fleet(&paths.settings_path(), fleet.paths().root());
    match open {
        Open::Shell(node) => {
            let (_, cwd) =
                open_shell_for_node_with_progress(fleet, &paths, &settings()?, &node.to_string(), None, progress)?;
            Ok(format!("Opened a shell in {cwd}"))
        }
        Open::Editor(node) => {
            let editor = editor.context("Zed is not supported here")?;
            let dir = open_code_editor_for_node_with_progress(fleet, editor, &node.to_string(), progress)?;
            Ok(format!("Opened {} in {}", dir.display(), editor.label()))
        }
        Open::Code { node, target } => {
            let location = CodeLocation::parse(target).with_context(|| format!("{target} names no file"))?;
            let editor = editor.context("No code editor is supported on this machine")?;
            let node = node.map(|node| node.to_string());
            let file = open_code_location(fleet, editor, node.as_deref(), &location)?;
            Ok(format!("Opened {file} in {}", editor.label()))
        }
        Open::Session(node) => {
            let session = fleet.read(|conn| latest_session(conn, *node))?;
            continue_in_terminal(fleet, &paths, &settings()?, Focus::Node(*node), session, progress)
        }
        Open::Conversation(id) => {
            let conversation = fleet
                .read(|conn| ConversationRepo::new(conn).get(*id))?
                .with_context(|| format!("conversation {id} not found"))?;
            continue_in_terminal(fleet, &paths, &settings()?, conversation.focus, Some(conversation), progress)
        }
        Open::InstallSshd(container) => {
            install_sshd(container)?;
            Ok("OpenSSH installed. Open the code again.".into())
        }
    }
}

/// The task's most recently used conversation that has an agent session to resume.
pub fn latest_session(conn: &tod_store::rusqlite::Connection, node: Uuid) -> Result<Option<Conversation>> {
    Ok(ConversationRepo::new(conn)
        .conversations_for_focus(Focus::Node(node))?
        .into_iter()
        .find(|c| c.agent_session_id.as_deref().is_some_and(|session| !session.trim().is_empty())))
}

fn continue_in_terminal(
    fleet: &FleetStore,
    paths: &TodPaths,
    settings: &TodSettings,
    focus: Focus,
    conversation: Option<Conversation>,
    progress: &mut dyn FnMut(&str),
) -> Result<String> {
    // Two writers on one session would tangle it. An agent's lease names its
    // task, not its conversation, so any agent at work there refuses it.
    if let Some(node) = focus.node_id() {
        let now = tod_store::outline::now_ms();
        let leases = fleet.read(|conn| ActivityRepo::new(conn).list_for_nodes(&[node]))?;
        anyhow::ensure!(!leases.iter().any(|lease| lease.is_live(now)), "stop the agent before continuing in a terminal");
    }
    progress("Preparing the agent's session…");
    let handoff = terminal_handoff(
        fleet,
        &MediaPaths::discover()?,
        settings,
        settings.platform_for(AgentRole::Chat),
        ProtocolKind::Outline,
        focus,
        conversation.map(|c| c.id),
    )?;
    handoff.prepare_session(fleet)?;
    progress("Starting the terminal…");
    open_terminal_command(
        fleet,
        paths,
        settings,
        &handoff.cwd,
        handoff.environment,
        &handoff.env,
        handoff.tod_cli_dir.as_deref(),
        &handoff.command,
    )?;
    Ok(format!("Continued in a terminal: {}", handoff.command))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interview::test_support::{Fixture, fixture};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use tod_store::outline::{Capability, OutlineMutation};

    #[derive(Default)]
    struct Recorded(Mutex<Vec<(PathBuf, Option<u32>)>>);

    impl CodeEditor for Recorded {
        fn id(&self) -> &'static str {
            "recorded"
        }
        fn label(&self) -> &'static str {
            "Recorded"
        }
        fn is_available(&self) -> bool {
            true
        }
        fn open(&self, dir: &Path) -> Result<()> {
            self.0.lock().unwrap().push((dir.to_owned(), None));
            Ok(())
        }
        fn open_location(&self, _: Option<&Path>, file: &Path, location: &CodeLocation) -> Result<()> {
            self.0.lock().unwrap().push((file.to_owned(), location.line));
            Ok(())
        }
    }

    fn with_files() -> (Fixture, PathBuf) {
        let fx = fixture();
        let dir = fx.root.join("work");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "one\ntwo\n").unwrap();
        fx.fleet
            .enqueue_outline(OutlineMutation::EnableCapabilities { node_id: fx.node, capabilities: vec![Capability::Files] })
            .unwrap();
        fx.fleet.writer().flush().unwrap();
        tod_store::fleet::places::pick_matching(
            &fx.fleet,
            &fx.node.to_string(),
            &tod_store::fleet::FilesPlace {
                repo: Some(dir.display().to_string()),
                use_worktree: false,
                ..Default::default()
            },
        )
        .unwrap();
        fx.fleet.writer().flush().unwrap();
        (fx, dir)
    }

    #[test]
    fn opens_the_files_directory_and_a_reference_in_it() {
        let (fx, dir) = with_files();
        let editor = Recorded::default();
        let mut steps = Vec::new();
        perform_with(&fx.fleet, &Open::Editor(fx.node), Some(&editor), &mut |step| steps.push(step.to_string())).unwrap();
        assert!(!steps.is_empty());
        let code = Open::Code { node: Some(fx.node), target: "src/a.rs:2".into() };
        let said = perform_with(&fx.fleet, &code, Some(&editor), &mut |_| {}).unwrap();
        assert!(said.ends_with("a.rs in Recorded"), "{said}");
        let opened = editor.0.into_inner().unwrap();
        assert_eq!(opened[0].0.canonicalize().unwrap(), dir.canonicalize().unwrap());
        assert_eq!(opened[1].0.canonicalize().unwrap(), dir.join("src/a.rs").canonicalize().unwrap());
        assert_eq!(opened[1].1, Some(2));
    }

    #[test]
    fn code_targets_are_told_from_web_links() {
        assert_eq!(code_refs("see src/a.rs:2, at 10:30"), [4..14]);
        assert!(is_code_target("src/a.rs:2") && is_code_target("README.md"));
        assert!(!is_code_target("https://example.com/a.rs") && !is_code_target("#part") && !is_code_target(""));
    }

    #[test]
    fn a_missing_file_and_a_missing_editor_are_said() {
        let (fx, _) = with_files();
        let code = Open::Code { node: Some(fx.node), target: "src/gone.rs:2".into() };
        let failure = perform_with(&fx.fleet, &code, Some(&Recorded::default()), &mut |_| {}).unwrap_err();
        assert!(failure.message.starts_with("Could not open the code: ") && failure.message.contains("gone.rs"), "{failure:?}");
        let failure = perform_with(&fx.fleet, &code, None, &mut |_| {}).unwrap_err();
        assert_eq!(failure.message, "Could not open the code: No code editor is supported on this machine");
        assert_eq!(failure.no_sshd, None);
    }

    #[test]
    fn a_task_with_an_agent_at_work_is_not_continued() {
        let (fx, _) = with_files();
        let lease = Uuid::new_v4();
        let conn = tod_store::rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        ActivityRepo::new(&conn)
            .start(lease, fx.node, "protocol:implement", "test", tod_store::outline::now_ms())
            .unwrap();
        let failure = perform_with(&fx.fleet, &Open::Session(fx.node), None, &mut |_| {}).unwrap_err();
        assert_eq!(
            failure.message,
            "Could not continue in a terminal: stop the agent before continuing in a terminal"
        );
    }

    #[test]
    fn the_latest_session_is_the_newest_conversation_with_one() {
        let fx = fixture();
        let conn = tod_store::rusqlite::Connection::open(fx.fleet.paths().db()).unwrap();
        let repo = ConversationRepo::new(&conn);
        assert!(latest_session(&conn, fx.node).unwrap().is_none());
        let first = repo.create(Focus::Node(fx.node), ProtocolKind::Implementation, Some("claude"), None, None).unwrap();
        repo.set_agent_session(first.id, Some("s1"), None).unwrap();
        repo.create(Focus::Node(fx.node), ProtocolKind::Verification, Some("claude"), None, None).unwrap();
        assert_eq!(latest_session(&conn, fx.node).unwrap().map(|c| c.id), Some(first.id));
    }
}
