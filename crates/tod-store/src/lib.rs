//! Durable persistence for fleet tasks, outline trees, and related storage.

pub mod activity;
pub mod check_runs;
pub mod branch_name;
pub mod branch_starts;
pub mod generator_refreshes;
pub mod cloud_activity;
pub mod cloud_nodes;
pub mod conversation;
pub mod context_versions;
pub mod context_opening_stats;
pub mod measures;
pub mod outside_findings;
pub mod conversation_live;
pub mod conversation_usage;
pub mod cloudflare_access;
pub mod credentials;
pub mod deferrals;
pub mod git_identity;
pub mod git_retries;
pub mod incident_class;
pub mod incident_misses;
pub mod quota_stops;
pub mod incidents;
pub mod brief_diagram;
pub mod decisions;
pub mod draft_briefs;
pub mod failure_signature;
pub mod done_close;
pub mod environment;
pub mod groups;
pub mod lesson_stats;
pub mod lessons;
pub mod lifecycle_config;
pub mod environment_presets;
pub mod environment_transfer;
pub mod fleet;
pub mod incoming;
pub mod install;
pub mod interview;
pub mod journey_changes;
pub mod journey_rows;
pub mod journey_submissions;
pub mod learn;
pub mod lifecycle_baseline;
pub mod lifecycle_reset;
pub mod github;
pub mod github_routes;
pub mod orchestrator_github;
pub mod github_token;
pub mod linear;
pub mod linear_collection;
pub mod log_level;
pub mod outline;
pub mod path_util;
pub mod overlay;
pub mod paths;
pub mod phase;
pub mod pr_pushes;
pub mod quick_fixes;
pub mod request_feedback;
pub mod sandbox_http;
pub mod send_back;
pub mod plan_mismatch;
pub mod scope_growth;
pub mod node_blocks;
pub mod suggestions;
pub mod guidance;
pub mod review;
pub mod review_capture;
pub mod attribution;
pub mod session_profiles;
pub mod efficiency;
pub mod efficiency_reads;
pub mod patterns;
pub mod improvement_changes;
pub mod improvement_cases;
pub mod replay_guard;
pub mod natural_ids;
pub mod relationships;
pub mod implements;
pub mod tag_migration;
pub mod machine_settings;
pub mod saved_views;
pub mod chats;
pub mod improvement_local;

/// The SQLite binding the store's reads are written against, for callers that name a connection.
pub use rusqlite;
pub mod shepherd;
pub mod shepherd_sessions;
pub mod egregious;
pub mod urgent_lessons;
pub mod watch;
pub mod improvement_runs;
pub mod improvement_import;
pub mod improvement_audit;
pub mod improvement_spend;
pub mod backfill;
pub mod settings;
pub mod sync;
pub mod tag_checks;
pub mod triage;
pub mod verification;
pub mod node_events;
pub mod node_timeline;
pub mod resume_activity;
pub mod node_problems;
pub mod node_requests;
pub mod run_state;
pub mod waits;
pub mod workflow_run;
mod workflow_user_move;
pub mod workflow_actions;
pub mod workflow_catalog;
pub mod workflow_migration;
pub mod workflow_proposals;

/// Agent launch options and live traffic counters live in `tod-agent` (they
/// describe how a session is started and how it is doing, not how it is
/// stored); re-exported so store consumers keep a single import path.
pub use tod_agent::agent_launch;
pub use tod_agent::agent_traffic;

pub use agent_launch::{
    AgentLaunchOptions, CLAUDE_EFFORTS, CLAUDE_MODELS, CURSOR_EFFORTS, CURSOR_MODELS,
    DEFAULT_EFFORT, coerce_effort, coerce_model, default_model_for, effort_for_acp, efforts_for,
    models_for, parse_platform, platform_storage,
};
pub use agent_traffic::SharedAgentTrafficLog;
pub use credentials::{
    CredentialBackend, CredentialError, CredentialKind, CredentialStore, resolve_linear_api_key,
};
pub use install::{InstallConfig, load_data_root, load_install_config, save_data_root};
pub use linear::{LinearError, LinearIssue, fetch_issue};
pub use log_level::LogLevel;
pub use path_util::{canonicalize_if_possible, path_for_storage, path_is_under};
pub use paths::{
    TodPaths, clear_data_root_override, is_data_root_configured, resolve_data_root,
    resolve_startup_data_root, set_data_root,
};
pub use settings::{
    AgentLaunchByPlatform, AgentPlatform, AgentRole, AgentRoleSettings,
    DEFAULT_LOG_MAX_SIZE_KB, InterviewContextSettings, JourneySettings, LifecycleSettings, MAX_LOG_MAX_SIZE_KB, BotFallback, CiCheckFix, ExhaustedPattern, OnSilence, OwnReviewState, PrReadinessSettings, PrReviewBotSettings, UnrelatedCheck, UnrelatedStanding, unrelated_standing, waived_on_earlier_head, RepoProfile, RepoProfileSetting, ReviewSettings, VisualDesignSettings,
    MIN_LOG_MAX_SIZE_KB, PlatformLaunchSettings, TerminalSettings,
    TodSettings, WindowGeometry, WorktreeBackend,
};
