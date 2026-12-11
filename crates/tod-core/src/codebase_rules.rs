//! Rules every agent working in a codebase is given, whatever launched it.
//!
//! These are not part of any [`crate::context_recipes::ContextRecipe`]: they
//! follow from where the agent runs, not from its job, so they are attached
//! at the launch sites by working directory. The fragment is compiled in
//! rather than loaded from the media bundle, so these rules cannot be absent
//! from any build.

use crate::context_manifest::{OpeningContext, PartKind};
use std::path::Path;
use tod_agent::{AgentEnvironment, AgentPlatform};
use tod_store::fleet::Workdir;

/// `media/context/workspace/codebase.md`.
pub const CODEBASE_RULES: &str = include_str!("../../tod/media/context/workspace/codebase.md");

/// Whether `cwd` is inside a git checkout — any codebase, not only the
/// node's own.
pub fn is_codebase(cwd: &Path) -> bool {
    cwd.ancestors().any(|dir| dir.join(".git").exists())
}

/// `context` with [`CODEBASE_RULES`] appended when `cwd` is a codebase.
pub fn with_codebase_rules(context: OpeningContext, cwd: &Path) -> OpeningContext {
    append_rules(context, is_codebase(cwd))
}

/// [`with_codebase_rules`] for a directory that may be inside a dev
/// container or cloud sandbox. One there is the node's Files directory,
/// always a checkout.
pub fn with_codebase_rules_in(
    context: OpeningContext,
    cwd: &Workdir,
    environment: &AgentEnvironment,
    platform: AgentPlatform,
) -> OpeningContext {
    let mut context = match cwd {
        Workdir::Host(path) => with_codebase_rules(context, path),
        Workdir::Container { .. } | Workdir::Sandbox { .. } => append_rules(context, true),
    };
    if platform == AgentPlatform::OpenAi && matches!(environment, AgentEnvironment::DevContainer(_))
    {
        if !context.is_empty() {
            context.separator("\n\n");
        }
        context.push(
            PartKind::CodebaseRules,
            "workspace/codex-devcontainer",
            CODEX_DEVCONTAINER_RULES,
        );
    }
    context
}

const CODEX_DEVCONTAINER_RULES: &str = "\
## Shell permissions in this dev container

Your shell tool applies its own sandbox inside the already-running dev container. A path that \
reports `Read-only file system`, `Permission denied`, or `Operation not permitted` can be available \
to the container even when the shell sandbox rejects the command. Treehouse stores Git worktree \
and submodule metadata in the source repository, outside this checkout. Even `git status` can \
need to write there, for example when Git LFS cleans a file. Package managers such as uv also \
write to caches outside the checkout.

When a required command hits one of these errors, retry that exact command by itself, from the \
same directory, using the shell tool's approval flow (`sandbox_permissions: require_escalated` \
when offered). Explain which cache or Git metadata path the command needs and wait for the \
approval result. Keep the command scoped to the task. If it succeeds, continue. If approval is \
denied or the approved command still fails, report the actual outcome. Keep the sandbox settings \
and the Treehouse checkout as configured.";

fn append_rules(mut context: OpeningContext, codebase: bool) -> OpeningContext {
    if codebase {
        if !context.is_empty() {
            context.separator("\n\n---\n\n");
        }
        context.push(PartKind::CodebaseRules, "workspace/codebase", CODEBASE_RULES.trim());
    }
    context
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_follow_the_working_directory() {
        let root = tod_test_util::scratch_dir(format!("tod-codebase-{}", uuid::Uuid::new_v4()));
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let mut context = OpeningContext::default();
        context.dynamic("test", "ctx");
        assert_eq!(&*with_codebase_rules(context.clone(), &plain), "ctx");

        let repo = root.join("repo");
        let nested = repo.join("src").join("deep");
        std::fs::create_dir_all(&nested).unwrap();
        // A worktree's `.git` is a file, not a directory.
        std::fs::write(repo.join(".git"), "gitdir: elsewhere").unwrap();
        let out = with_codebase_rules(context, &nested);
        assert!(out.starts_with("ctx"));
        assert!(out.contains("dev container"));
        // Judging sessions find scope and base with plain tools, not a project helper.
        assert!(out.contains("merge-base") && out.contains("--stat"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn codex_devcontainer_rules_explain_cache_and_treehouse_approval() {
        let cwd = Workdir::container("dev", "/worktree");
        let environment =
            AgentEnvironment::DevContainer(tod_agent::devcontainer::DevContainerLaunch {
                container: "dev".into(),
                host_dir: "/host".into(),
                directory: Some("/worktree".into()),
                env: vec![],
                path_prepend: vec![],
                files: vec![],
            });
        let mut context = OpeningContext::default();
        context.dynamic("test", "ctx");
        let codex =
            with_codebase_rules_in(context.clone(), &cwd, &environment, AgentPlatform::OpenAi);
        assert!(codex.contains("Git LFS") && codex.contains("uv"));
        assert!(codex.contains("same directory") && codex.contains("require_escalated"));
        let claude =
            with_codebase_rules_in(context.clone(), &cwd, &environment, AgentPlatform::Claude);
        assert!(!claude.contains("Shell permissions in this dev container"));
        let host = with_codebase_rules_in(
            context,
            &cwd,
            &AgentEnvironment::Host,
            AgentPlatform::OpenAi,
        );
        assert!(!host.contains("Shell permissions in this dev container"));
    }
}
