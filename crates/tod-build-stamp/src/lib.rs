//! The identity of this build, for executables only (see `Cargo.toml`).

/// Records this build in `tod-build-info`. First thing in every `main`.
pub fn install() {
    tod_build_info::install(tod_build_info::BuildInfo {
        cli_stamp: env!("TOD_CLI_BUILD_STAMP").into(),
        agentd_stamp: env!("TOD_AGENTD_BUILD_STAMP").into(),
        built_at: env!("TOD_AGENTD_BUILT_AT").parse().expect("build.rs writes a number"),
        git_commit: env!("TOD_GIT_COMMIT").into(),
        git_commit_time: env!("TOD_GIT_COMMIT_TIME").into(),
        git_on_main: env!("TOD_GIT_ON_MAIN").into(),
        git_dirty: env!("TOD_GIT_DIRTY").into(),
        main_eras: include_str!(concat!(env!("OUT_DIR"), "/main-eras.txt")),
    });
}
