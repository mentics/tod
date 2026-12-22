//! Which build this program is.
//!
//! The values change with nearly every edit, so no library compiles them in:
//! that would recompile everything above it. Each executable links
//! `tod-build-stamp` and calls `tod_build_stamp::install()` first in `main`;
//! libraries read [`get`].

use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildInfo {
    /// A hash of the source `tod-cli` is compiled from. The app and a
    /// `tod-cli` built from the same source report the same stamp.
    pub cli_stamp: String,
    /// A hash of the source `tod-agentd` is made from.
    pub agentd_stamp: String,
    /// When the source of this build last changed (seconds since the epoch):
    /// of two different builds, the larger is newer.
    pub built_at: u64,
    /// `git rev-parse HEAD`, or `"unknown"` when git or the repository is
    /// missing (a build from a tarball).
    pub git_commit: String,
    /// The commit's time, unix seconds, or `"unknown"`. It orders builds where
    /// a hash cannot (`tod_sandbox::golden`).
    pub git_commit_time: String,
    /// Whether the commit is an ancestor of `main` / `origin/main`: `"true"`,
    /// `"false"`, or `"unknown"`. A golden sandbox made by a build that is not
    /// on main never blocks one that is (`tod_sandbox::golden::plan`).
    pub git_on_main: String,
    /// Whether the working tree had uncommitted changes: `"true"`, `"false"`,
    /// or `"unknown"`.
    pub git_dirty: String,
    /// Main's first-parent history when this was built, a `<seconds> <commit>`
    /// line each (`tod_core::era`).
    pub main_eras: &'static str,
}

static INFO: OnceLock<BuildInfo> = OnceLock::new();

/// Records this program's build. Called through `tod_build_stamp::install()`,
/// before anything calls [`get`].
///
/// # Panics
/// When a different build is already recorded: something read it too early.
pub fn install(info: BuildInfo) {
    let recorded = INFO.get_or_init(|| info.clone());
    assert_eq!(recorded, &info, "tod_build_stamp::install() must come first in main");
}

/// This program's build. A program that never installed one (a library's own
/// tests, an example) gets stamps of its own that match no other process, so
/// a forgotten `install()` is a refused daemon or `tod-cli`, never a false match.
pub fn get() -> &'static BuildInfo {
    INFO.get_or_init(|| {
        let stamp = format!("unstamped-{}", std::process::id());
        BuildInfo {
            cli_stamp: stamp.clone(),
            agentd_stamp: stamp,
            built_at: 0,
            git_commit: "unknown".into(),
            git_commit_time: "unknown".into(),
            git_on_main: "unknown".into(),
            git_dirty: "unknown".into(),
            main_eras: "",
        }
    })
}
