//! Core logic shared by the `tod` GUI and the `tod-cli` command line.
//!
//! Owns policy and orchestration: interview flow, process/phase rules, bundled
//! process-doc resolution, path/settings resolution, and the task model.
//! Persistence lives in `tod-store`; agent transport lives in `tod-agent`.

/// A hash of the source `tod-cli` is compiled from (see `build.rs`). The app
/// and a `tod-cli` built from the same source report the same stamp.
pub const CLI_BUILD_STAMP: &str = env!("TOD_CLI_BUILD_STAMP");

/// The git commit this binary was built from (`git rev-parse HEAD`), or
/// `"unknown"` when git or the repository is missing (e.g. an installed
/// build from a tarball with no `.git`). See `build.rs`.
pub const GIT_COMMIT: &str = env!("TOD_GIT_COMMIT");

/// The commit's time, unix seconds (`git log -1 --format=%ct`), or `"unknown"`
/// as for [`GIT_COMMIT`]. It orders builds where a hash cannot
/// (`tod_sandbox::golden`). See `build.rs`.
pub const GIT_COMMIT_TIME: &str = env!("TOD_GIT_COMMIT_TIME");

/// Whether the commit is an ancestor of `main` / `origin/main` at build time:
/// `"true"`, `"false"`, or `"unknown"` when git cannot say. A golden sandbox
/// made by a build that is not on main never blocks one that is
/// (`tod_sandbox::golden::plan`). See `build.rs`.
pub const GIT_ON_MAIN: &str = env!("TOD_GIT_ON_MAIN");

/// Whether the working tree had uncommitted changes at build time
/// (`git status --porcelain`), as `"true"` / `"false"`, or `"unknown"` when
/// git or the repository is missing. See `build.rs`.
pub const GIT_DIRTY: &str = env!("TOD_GIT_DIRTY");

pub mod agent_context;
pub mod attention;
pub mod billing_watch;
pub mod bundle_source;
pub mod driver_mode;
pub mod autopilot;
pub mod cloud_jobs;
pub mod cloud_notify;
pub mod cloud_sync;
pub mod cloud_vms;
pub mod access_context;
pub mod databases_context;
pub mod db_broker;
pub mod defer;
pub mod budget;
pub mod miner;
pub mod era;

pub mod codebase_rules;
pub mod context_manifest;
pub mod context_recipes;
pub mod confusing;
pub mod conversation;
pub mod dynamic;
pub mod environment_context;
pub mod pr_context;
pub mod babysitter_request;
pub mod pr_draft_review;
pub mod pr_discovery;
pub mod pr_pushes;
pub mod review_progress;
pub mod review_leftovers;
pub mod review_scoring;
pub mod fix_escalation;
pub mod follow_up_request;
pub mod github_tool_request;
pub mod hung_command_request;
pub mod missing_tool_request;
pub mod skills_context;
pub mod environment_request;
pub mod environment_reset;
pub mod fuzzy;
pub mod gate;
pub mod guidance;
pub mod impact;
pub mod incident;
pub mod tag_change;
pub mod incoming;
pub mod generated_list;
pub mod guidance_view;
pub mod generator;
pub mod generator_refresh;
pub mod install;
pub mod interview;
pub mod journey;
pub mod lifecycle;
pub mod lifecycle_next;
pub mod lifecycle_validity;
pub mod decision_recheck;
pub mod lost_work;
pub mod next_actor;
pub mod supervision;
pub mod chat;
pub mod collection;
pub mod node_block;
pub mod node_problems;
pub mod checkpoint;
pub mod linear_collection;
pub mod linear_import;
pub mod linear_prerequisites;
pub mod linear_sync;
pub mod logging;
pub mod media;
pub mod skills;
pub mod node_context;
pub mod open_work;
pub mod outline_edit;
pub mod outside_findings;
pub mod kickbacks;
pub mod relationship_hold;
pub mod replay;
pub mod efficiency;
pub mod bot_silence;
pub mod check_unrelated;
pub mod ci_obligations;
pub mod permission;
pub mod phase;
pub mod process;
pub mod process_bundle;
pub mod problem_report;
pub mod orchestrator_github;
pub mod checks;
pub mod fixer;
pub mod pr_readiness;
pub mod overlay_follow;
pub mod overlay_upstream;
pub mod process_review;
pub mod self_improvement;
pub mod release_watch;
pub mod request_brief;
pub mod blocker_brief;
pub mod draft_handoff;
pub mod pr_actions;
pub mod pr_choices;
pub mod pr_panel;
pub mod pull_requests;
pub mod run_transcript;
pub mod session_profile;
pub mod session_usage_stats;
pub mod answered_wake;
pub mod checkout_retry;
pub mod run_state;
pub mod runner_actions;
pub mod runner_menu;
pub mod direct_store;
pub mod runner_operator;
pub mod shepherd_stats;
pub mod notifications;
pub mod shepherd;
pub mod shepherd_sessions;
pub mod egregious;
pub mod urgent_lessons;
pub mod stop_mismatch;
pub mod runner_place;
pub mod sandbox_retire;
pub mod worktree_release;
pub mod watch;
pub mod runner_status;
pub mod scheduler;
pub mod wait_cadence;
pub mod session_name;
pub mod stop_questions;
pub mod stuck_request;
pub mod suggestions;
pub mod task;
pub mod task_setup;
pub mod usual_actions;
pub mod visual_design;
pub mod workbench_layout;

pub use interview::{TodPaths, set_data_root};

/// Persisted settings types live in `tod-store`; re-exported here so core and
/// CLI callers have a single import path. GUI-only geometry helpers stay in the
/// UI crate.
pub mod settings {
    pub use tod_store::settings::{
        InterviewContextSettings, MAX_LOG_MAX_SIZE_KB, MIN_LOG_MAX_SIZE_KB,
        TodSettings, WindowGeometry, WorktreeBackend,
    };
}
