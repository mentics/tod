use crate::interview::TodPaths;
use crate::interview::agent::AgentPlatform;
use crate::interview::settings::{
    MAX_LOG_MAX_SIZE_KB, MIN_LOG_MAX_SIZE_KB, TodSettings, WorktreeBackend,
};
use crate::ui::app_nav::{AppDestination, AppNavMenu, HasAppNav};
use crate::ui::key_context;
use crate::ui::list::{ListArrowDown, ListArrowUp};
use crate::ui::style;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyBinding, ParentElement, Pixels, Render, SharedString, Styled, Subscription,
    Window, actions, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::scroll::ScrollableElement;
use gpui_component::select::{Select, SelectEvent, SelectState};
use gpui_component::{ActiveTheme, Disableable, IndexPath, Selectable, StyledExt, h_flex, v_flex};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tod_core::logging;
use tod_journey::RelayCode;
use tod_store::fleet::default_terminal_hint;
use tod_store::branch_name::DEFAULT_BRANCH_TEMPLATE;
use tod_store::settings::{DEFAULT_TREEHOUSE_EXECUTABLE, JourneySettings, PrReviewBotSettings, RepoProfileSetting};
use tod_store::{AgentRole, efforts_for, models_for, parse_platform};

const SAVE_DEBOUNCE: Duration = Duration::from_secs(2);
const SIDEBAR_WIDTH: f32 = 200.0;
const SIDEBAR_MIN: f32 = 140.0;
const PANEL_MIN: f32 = 320.0;
const SETTINGS_CONTEXT: &str = "Settings";

const SECTIONS: [SettingsSection; 12] = [
    SettingsSection::Agents,
    SettingsSection::Lifecycle,
    SettingsSection::SelfImprovement,
    SettingsSection::AgentContext,
    SettingsSection::Workspaces,
    SettingsSection::CloudSandboxes,
    SettingsSection::Databases,
    SettingsSection::OrchestratorGithub,
    SettingsSection::EnvironmentPresets,
    SettingsSection::Logging,
    SettingsSection::Journeys,
    SettingsSection::Advanced,
];

/// Spec §9.1's first warning callout, verbatim.
const JOURNEYS_WARNING: &str = "Journeys leave this computer. They are encrypted so that only the receiving computer can read them, but they are delivered to a computer that is not managed by your employer. If this is a work computer, make sure your employer's policy allows it before turning this on. Transcripts are left out unless you include them below.";

/// Spec §9.1's shorter warning, repeated beside Include transcripts.
const JOURNEYS_TRANSCRIPTS_WARNING: &str = "Transcripts can contain anything you or the agent typed or read, including code and data from your work.";

actions!(
    settings,
    [
        SettingsSectionPrev,
        SettingsSectionNext,
        SettingsNavUp,
        SettingsNavDown,
        SettingsFocusSidebar,
        SettingsFocusPanel,
        SettingsDecrease,
        SettingsIncrease,
        SettingsActivate,
        SettingsEscape,
    ]
);

pub fn register_settings_keyboard_bindings(cx: &mut App) {
    let context = Some(key_context::excluding_input(SETTINGS_CONTEXT));
    // `including_input` also matches the search box inside an open agent
    // Select's dropdown (it carries the same generic `Input` context marker).
    // Exclude that case so Enter/Escape there reach the select's own
    // Confirm/Cancel handling instead of our text-field commit/exit.
    let input_context_outside_select = Some(Box::leak(
        format!("({SETTINGS_CONTEXT} > {}) && !Select", key_context::INPUT).into_boxed_str(),
    ) as &'static str);
    cx.bind_keys([
        KeyBinding::new("[", SettingsSectionPrev, context),
        KeyBinding::new("]", SettingsSectionNext, context),
        KeyBinding::new("up", SettingsNavUp, context),
        KeyBinding::new("down", SettingsNavDown, context),
        KeyBinding::new("left", SettingsFocusSidebar, context),
        KeyBinding::new("right", SettingsFocusPanel, context),
        // Ctrl+arrows cross panels everywhere in the app; accept them here too.
        KeyBinding::new("ctrl-left", SettingsFocusSidebar, context),
        KeyBinding::new("ctrl-right", SettingsFocusPanel, context),
        KeyBinding::new("-", SettingsDecrease, context),
        KeyBinding::new("=", SettingsIncrease, context),
        KeyBinding::new("enter", SettingsActivate, context),
        KeyBinding::new("space", SettingsActivate, context),
        // Single-line fields: Enter commits and exits edit (same as Escape).
        KeyBinding::new("enter", SettingsEscape, input_context_outside_select),
        KeyBinding::new("escape", SettingsEscape, context),
        KeyBinding::new("escape", SettingsEscape, input_context_outside_select),
    ]);
    crate::views::orchestrator_github_editor::register_keyboard_bindings(cx);
    crate::views::databases_editor::register_keyboard_bindings(cx);
}



#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsFocus {
    Sidebar,
    Panel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsSection {
    Agents,
    Lifecycle,
    SelfImprovement,
    AgentContext,
    Workspaces,
    CloudSandboxes,
    Databases,
    OrchestratorGithub,
    EnvironmentPresets,
    Logging,
    Journeys,
    Advanced,
}

impl SettingsSection {
    fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agents",
            Self::Lifecycle => "Lifecycle",
            Self::SelfImprovement => "Self-improvement",
            Self::AgentContext => "Agent context",
            Self::Workspaces => "Workspaces",
            Self::CloudSandboxes => "Cloud sandboxes",
            Self::Databases => "Databases",
            Self::OrchestratorGithub => "Orchestrator GitHub",
            Self::EnvironmentPresets => "Environment presets",
            Self::Logging => "Logging",
            Self::Journeys => "Journeys",
            Self::Advanced => "Advanced",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Lifecycle => "lifecycle",
            Self::SelfImprovement => "self-improvement",
            Self::AgentContext => "agent-context",
            Self::Workspaces => "workspaces",
            Self::CloudSandboxes => "cloud-sandboxes",
            Self::Databases => "databases",
            Self::OrchestratorGithub => "orchestrator-github",
            Self::EnvironmentPresets => "environment-presets",
            Self::Logging => "logging",
            Self::Journeys => "journeys",
            Self::Advanced => "advanced",
        }
    }

    fn fields(self) -> &'static [SettingField] {
        use SettingField::*;
        match self {
            Self::Agents => &[
                Agent(AgentRole::Default),
                Agent(AgentRole::Chat),
                ClaudeAdapter,
                MaxParallelSessions,
            ],
            Self::Lifecycle => &[LifecycleIndependentEvaluation, LifecycleTriage, LifecycleReviewRoundLimit, LifecycleRepoProfiles, PrReviewBots],
            Self::SelfImprovement => &[SelfImprovement],
            Self::AgentContext => &[ContextBudget],
            Self::Workspaces => &[
                WorktreeBackend,
                TreehouseExecutable,
                TreehouseWorktreesRoot,
                BranchTemplate,
                TerminalProgram,
                VisualDesignBrowser,
            ],
            Self::CloudSandboxes => &[
                SandboxWorkspace,
                SandboxSignIn,
                SandboxApiKey,
                SandboxDefaultImage,
                SandboxGitName,
                SandboxGitEmail,
                SandboxCommandRedirects,
                SandboxGoldenRefresh,
                SandboxCodexCachedSignIn,
                SandboxCodexSubscription,
                SandboxCodexSubscriptionClear,
                SandboxCodexKey,
                SandboxCodexClear,
                SandboxClaudeToken,
                SandboxClaudeGetToken,
                SandboxClaudeClear,
                SandboxCloudflareApp,
                SandboxCloudflareSignIn,
            ],
            Self::Databases => &[Databases],
            Self::OrchestratorGithub => &[OrchestratorGithub],
            Self::EnvironmentPresets => &[EnvironmentPresetsFile],
            Self::Logging => &[LogLevel, LogMaxSize],
            Self::Journeys => &[
                JourneysRecord,
                JourneysSend,
                JourneysIncludeTranscripts,
                JourneysRelayCode,
                JourneysSendTest,
                JourneysMilestoneStates,
                JourneysStorageCap,
            ],
            Self::Advanced => &[SandboxTerminalPark, SandboxZedPark, SandboxAgentIdle],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingField {
    /// One line per role: platform, model, effort. `-`/`=` cycle the platform.
    Agent(AgentRole),
    /// Claude's ACP adapter: what is installed, and installing it for tod.
    ClaudeAdapter,
    ContextBudget,
    SelfImprovement,
    WorktreeBackend,
    TreehouseExecutable,
    TreehouseWorktreesRoot,
    /// `branch_template`: the name a node's branch gets.
    BranchTemplate,
    TerminalProgram,
    /// `visual_design.browser`: the browser the design window opens in.
    VisualDesignBrowser,
    /// The databases cloud nodes may log in to through this machine (edited by `DatabasesEditor`).
    Databases,
    /// The orchestrator's GitHub tokens (edited by `OrchestratorGithubEditor`).
    OrchestratorGithub,
    /// The user's environment presets file (edited by `PresetsEditor`).
    EnvironmentPresetsFile,
    /// The Blaxel workspace cloud sandboxes live in (`sandboxes.toml`).
    SandboxWorkspace,
    /// An API key or `bl login`.
    SandboxSignIn,
    /// The API key, kept in the credential store (never shown again).
    SandboxApiKey,
    /// The image a new sandbox starts from unless one is given.
    SandboxDefaultImage,
    /// The git author name sandbox commits carry (the user's database).
    SandboxGitName,
    /// The git author email sandbox commits carry (the user's database).
    SandboxGitEmail,
    /// Commands agents in a sandbox are turned away from, and what to run
    /// instead (`sandboxes.toml`).
    SandboxCommandRedirects,
    /// Makes the golden sandboxes again, so a change reaches new sandboxes.
    SandboxGoldenRefresh,
    /// The Claude subscription token for autonomous nodes, kept in the
    /// credential store (never shown).
    SandboxClaudeToken,
    /// Opens a terminal running `claude setup-token`.
    SandboxClaudeGetToken,
    /// Forgets the stored Claude subscription token.
    SandboxClaudeClear,
    SandboxCodexCachedSignIn,
    SandboxCodexSubscription,
    SandboxCodexSubscriptionClear,
    SandboxCodexKey,
    SandboxCodexClear,
    /// An app behind Cloudflare Access to sign in to (its URL; Enter signs in).
    SandboxCloudflareApp,
    /// Signs in again to every app behind Cloudflare Access signed in to.
    SandboxCloudflareSignIn,
    LogLevel,
    LogMaxSize,
    MaxParallelSessions,
    JourneysRecord,
    JourneysSend,
    JourneysIncludeTranscripts,
    JourneysRelayCode,
    JourneysSendTest,
    JourneysMilestoneStates,
    JourneysStorageCap,
    /// `lifecycle.independent_evaluation`.
    LifecycleIndependentEvaluation,
    /// `lifecycle.triage`.
    LifecycleTriage,
    /// `lifecycle.review_round_limit`.
    LifecycleReviewRoundLimit,
    /// `lifecycle.repo_profiles`, as text.
    LifecycleRepoProfiles,
    /// `pr_readiness.bots`, as text.
    PrReviewBots,
    /// Seconds an idle sandbox terminal keeps its connection.
    SandboxTerminalPark,
    /// Seconds an idle Zed on a sandbox keeps its connection.
    SandboxZedPark,
    /// Seconds an idle sandbox agent keeps its connection between turns.
    SandboxAgentIdle,
}

impl SettingField {
    fn id(self) -> &'static str {
        match self {
            Self::Agent(AgentRole::Default) => "default-agent",
            Self::Agent(AgentRole::Chat) => "chat-agent",
            Self::ClaudeAdapter => "claude-adapter",
            Self::ContextBudget => "context-budget",
            Self::SelfImprovement => "self-improvement",
            Self::WorktreeBackend => "worktree-backend",
            Self::TreehouseExecutable => "treehouse-executable",
            Self::TreehouseWorktreesRoot => "treehouse-worktrees-root",
            Self::BranchTemplate => "branch-template",
            Self::TerminalProgram => "terminal-program",
            Self::VisualDesignBrowser => "visual-design-browser",
            Self::SandboxWorkspace => "sandbox-workspace",
            Self::EnvironmentPresetsFile => "environment-presets-file",
            Self::OrchestratorGithub => "orchestrator-github",
            Self::Databases => "databases",
            Self::SandboxSignIn => "sandbox-sign-in",
            Self::SandboxApiKey => "sandbox-api-key",
            Self::SandboxDefaultImage => "sandbox-default-image",
            Self::SandboxGitName => "sandbox-git-name",
            Self::SandboxGitEmail => "sandbox-git-email",
            Self::SandboxCommandRedirects => "sandbox-command-redirects",
            Self::SandboxGoldenRefresh => "sandbox-golden-refresh",
            Self::SandboxClaudeToken => "sandbox-claude-token",
            Self::SandboxCodexCachedSignIn => "sandbox-codex-cached-sign-in",
            Self::SandboxCodexSubscription => "sandbox-codex-subscription",
            Self::SandboxCodexSubscriptionClear => "sandbox-codex-subscription-clear",
            Self::SandboxCodexKey => "sandbox-codex-key",
            Self::SandboxCodexClear => "sandbox-codex-clear",
            Self::SandboxClaudeGetToken => "sandbox-claude-get-token",
            Self::SandboxClaudeClear => "sandbox-claude-clear",
            Self::SandboxCloudflareApp => "sandbox-cloudflare-app",
            Self::SandboxCloudflareSignIn => "sandbox-cloudflare-sign-in",
            Self::LogLevel => "log-level",
            Self::LogMaxSize => "log-max-size",
            Self::MaxParallelSessions => "max-parallel-sessions",
            Self::JourneysRecord => "journeys-record",
            Self::JourneysSend => "journeys-send",
            Self::JourneysIncludeTranscripts => "journeys-include-transcripts",
            Self::JourneysRelayCode => "journeys-relay-code",
            Self::JourneysSendTest => "journeys-send-test",
            Self::JourneysMilestoneStates => "journeys-milestone-states",
            Self::JourneysStorageCap => "journeys-storage-cap",
            Self::LifecycleIndependentEvaluation => "lifecycle-independent-evaluation",
            Self::LifecycleTriage => "lifecycle-triage",
            Self::LifecycleReviewRoundLimit => "lifecycle-review-round-limit",
            Self::LifecycleRepoProfiles => "lifecycle-repo-profiles",
            Self::PrReviewBots => "pr-review-bots",
            Self::SandboxTerminalPark => "sandbox-terminal-park",
            Self::SandboxZedPark => "sandbox-zed-park",
            Self::SandboxAgentIdle => "sandbox-agent-idle",
        }
    }
}

const PLATFORM_ORDER: [AgentPlatform; 4] = [AgentPlatform::Claude, AgentPlatform::Cursor, AgentPlatform::OpenAi, AgentPlatform::Google];
const ORDERABLE_PROVIDERS: [AgentPlatform; 2] = [AgentPlatform::Claude, AgentPlatform::OpenAi];
/// Platform, model, effort — the dropdowns in one agent role row.
const AGENT_ROW_COLUMNS: usize = 3;
/// The fields edited as text, each in its own input (`SettingsView::text_input`).
const TEXT_FIELDS: [SettingField; 19] = [
    SettingField::TreehouseExecutable,
    SettingField::TreehouseWorktreesRoot,
    SettingField::BranchTemplate,
    SettingField::TerminalProgram,
    SettingField::VisualDesignBrowser,
    SettingField::SandboxWorkspace,
    SettingField::SandboxApiKey,
    SettingField::SandboxDefaultImage,
    SettingField::SandboxGitName,
    SettingField::SandboxGitEmail,
    SettingField::SandboxCommandRedirects,
    SettingField::SandboxClaudeToken,
    SettingField::SandboxCodexSubscription,
    SettingField::SandboxCodexKey,
    SettingField::SandboxCloudflareApp,
    SettingField::JourneysRelayCode,
    SettingField::JourneysMilestoneStates,
    SettingField::LifecycleRepoProfiles,
    SettingField::PrReviewBots,
];

/// Platform / model / effort dropdowns for one agent role's settings line.
struct AgentRoleSelects {
    role: AgentRole,
    platform: Entity<SelectState<Vec<String>>>,
    model: Entity<SelectState<Vec<String>>>,
    effort: Entity<SelectState<Vec<String>>>,
    _subscriptions: [Subscription; 3],
}

impl AgentRoleSelects {
    fn new(
        role: AgentRole,
        settings: &TodSettings,
        window: &mut Window,
        cx: &mut Context<SettingsView>,
    ) -> Self {
        let platform = settings.platform_for(role);
        let platforms: Vec<String> = PLATFORM_ORDER
            .iter()
            .map(|p| p.label().to_string())
            .collect();
        let platform_select = cx.new(|cx| SelectState::new(platforms, None, window, cx));
        let model_select = cx.new(|cx| {
            SelectState::new(catalog_strings(models_for(platform)), None, window, cx)
                .searchable(true)
        });
        let effort_select = cx.new(|cx| {
            SelectState::new(catalog_strings(efforts_for(platform)), None, window, cx)
                .searchable(true)
        });
        let platform_label = platform.label().to_string();
        let model = settings.model_for(role).to_string();
        let effort = settings.effort_for(role).to_string();
        platform_select.update(cx, |select, cx| {
            select.set_selected_value(&platform_label, window, cx);
        });
        model_select.update(cx, |select, cx| {
            select.set_selected_value(&model, window, cx);
        });
        effort_select.update(cx, |select, cx| {
            select.set_selected_value(&effort, window, cx);
        });

        let _subscriptions = [
            cx.subscribe(
                &platform_select,
                move |this, _, event: &SelectEvent<Vec<String>>, cx| {
                    if let SelectEvent::Confirm(Some(value)) = event {
                        if let Some(platform) = parse_platform(value) {
                            this.set_platform_for(role, platform, cx);
                        }
                    }
                },
            ),
            cx.subscribe(
                &model_select,
                move |this, _, event: &SelectEvent<Vec<String>>, cx| {
                    if let SelectEvent::Confirm(Some(value)) = event {
                        this.settings.set_model_for(role, value.clone());
                        this.schedule_save("model", cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe(
                &effort_select,
                move |this, _, event: &SelectEvent<Vec<String>>, cx| {
                    if let SelectEvent::Confirm(Some(value)) = event {
                        this.settings.set_effort_for(role, value.clone());
                        this.schedule_save("effort", cx);
                        cx.notify();
                    }
                },
            ),
        ];

        Self {
            role,
            platform: platform_select,
            model: model_select,
            effort: effort_select,
            _subscriptions,
        }
    }
}

pub struct SettingsView {
    paths: TodPaths,
    settings: TodSettings,
    self_improvement: Entity<super::self_improvement_settings::Editor>,
    provider_order_status: Option<SharedString>,
    provider_order_generation: u64,
    log_dir_display: SharedString,
    terminal_program_input: Entity<InputState>,
    visual_design_browser_input: Entity<InputState>,
    treehouse_worktrees_root_input: Entity<InputState>,
    treehouse_executable_input: Entity<InputState>,
    relay_code_input: Entity<InputState>,
    milestone_states_input: Entity<InputState>,
    repo_profiles_input: Entity<InputState>,
    /// Why the text in `repo_profiles_input` was not saved.
    repo_profiles_error: Option<String>,
    pr_review_bots_input: Entity<InputState>,
    /// Why the text in `pr_review_bots_input` was not saved.
    pr_review_bots_error: Option<String>,
    branch_template_input: Entity<InputState>,
    /// Why the text in `branch_template_input` was not saved.
    branch_template_error: Option<String>,
    /// Cloud sandboxes: kept in `sandboxes.toml` (shared with `tod-sandbox`),
    /// not in the settings file; saved when leaving the field.
    sandbox_workspace_input: Entity<InputState>,
    sandbox_image_input: Entity<InputState>,
    /// The git author a sandbox's commits carry: kept in the user's database
    /// (`tod_store::git_identity`), saved when leaving the field.
    git_name_input: Entity<InputState>,
    git_email_input: Entity<InputState>,
    /// `COMMAND=PATH; …` (`sandboxes.toml`), saved when leaving the field. A
    /// change reaches only sandboxes made from a refreshed golden, so saving
    /// one offers that refresh.
    command_redirects_input: Entity<InputState>,
    /// A command redirect changed and the golden sandboxes are not yet
    /// refreshed: the refresh button is the primary action.
    golden_refresh_offered: bool,
    golden_refresh_running: bool,
    /// Whether any repository has a golden of its own to refresh.
    goldens_exist: bool,
    golden_refresh_status: Option<Result<SharedString, SharedString>>,
    fleet: Arc<tod_store::fleet::FleetStore>,
    sandbox_key_input: Entity<InputState>,
    sandbox_auth: tod_store::fleet::sandbox::AuthMode,
    /// Whether an API key is stored; `None` until the keyring has been read
    /// (off the UI thread: it can prompt).
    sandbox_has_key: Option<bool>,
    /// Drops a sign-in check superseded by a later change.
    sandbox_check_generation: u64,
    sandbox_status: Option<Result<SharedString, SharedString>>,
    codex_cached_sign_in: bool,
    codex_subscription_input: Entity<InputState>,
    codex_subscription_set: bool,
    codex_key_input: Entity<InputState>,
    codex_key_set: bool,
    codex_key_busy: bool,
    codex_key_status: Option<Result<SharedString, SharedString>>,
    /// The Claude subscription token for autonomous nodes' sandboxes: pasted
    /// here, stored in the credential store, never shown.
    claude_token_input: Entity<InputState>,
    /// Where a Claude token is kept; `Some(None)` when there is none, `None`
    /// until the keyring has been read (off the UI thread).
    claude_token_backend: Option<Option<tod_store::credentials::CredentialBackend>>,
    claude_status: Option<Result<SharedString, SharedString>>,
    /// An app URL to sign in to behind Cloudflare Access.
    cloudflare_app_input: Entity<InputState>,
    /// The apps signed in to; `None` until read from the credential store.
    cloudflare_apps: Option<Vec<tod_store::cloudflare_access::AppStatus>>,
    cloudflare_status: Option<Result<SharedString, SharedString>>,
    /// A sign-in is running (it waits on the browser).
    cloudflare_busy: bool,
    agent_selects: Vec<AgentRoleSelects>,
    focus_handle: FocusHandle,
    app_nav: AppNavMenu,
    focus_region: SettingsFocus,
    active_section: SettingsSection,
    presets_editor: Entity<crate::views::environment_editor::PresetsEditor>,
    orchestrator_github_editor:
        Entity<crate::views::orchestrator_github_editor::OrchestratorGithubEditor>,
    databases_editor: Entity<crate::views::databases_editor::DatabasesEditor>,
    selected_field_index: usize,
    /// The text field being edited, if any (edit mode); see [`TEXT_FIELDS`].
    editing: Option<SettingField>,
    /// Edit mode was entered and its input is focused on the next frame.
    edit_focus_pending: bool,
    selected_agent_column: usize,
    pending_launch_select_sync: bool,
    save_generation: u64,
    /// Setting keys changed since the last flush, recorded to the app
    /// journey when the debounce actually writes them (spec §7, §8).
    pending_changed_keys: Vec<String>,
    /// Result of the last "Send a test" click, if any (spec §9.1, §9.7).
    journeys_test_status: Option<Result<SharedString, SharedString>>,
    journeys_test_sending: bool,
    /// Bytes journeys occupy on disk, or why it could not be measured.
    journeys_storage_bytes: std::io::Result<u64>,
    _terminal_subscription: Subscription,
    _visual_design_browser_subscription: Subscription,
    _treehouse_worktrees_root_subscription: Subscription,
    _treehouse_executable_subscription: Subscription,
    _relay_code_subscription: Subscription,
    _milestone_states_subscription: Subscription,
    _repo_profiles_subscription: Subscription,
    _pr_review_bots_subscription: Subscription,
    _branch_template_subscription: Subscription,
    _orchestrator_github_subscription: Subscription,
    _databases_subscription: Subscription,
    _claude_adapter_subscription: Subscription,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, fleet: Arc<tod_store::fleet::FleetStore>) -> Self {
        let paths = TodPaths::discover().expect("failed to resolve tod paths");
        let presets_root = paths.data_root().to_path_buf();
        let settings = TodSettings::load_for_fleet(&paths.settings_path(), fleet.paths().root())
            .expect("failed to load tod settings");
        let log_dir_display = SharedString::from(
            logging::absolute_log_dir(&paths.log_dir())
                .display()
                .to_string(),
        );
        let treehouse_worktrees_root_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter to edit · Default: pools under TREEHOUSE_HOME")
                .default_value(
                    settings
                        .treehouse_worktrees_root
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                )
        });
        let (sandbox_workspace, sandbox_image) =
            tod_store::fleet::sandbox::account_settings(paths.data_root());
        let sandbox_workspace_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter to edit · Not set up")
                .default_value(sandbox_workspace)
        });
        let git_identity = fleet.read(|conn| tod_store::git_identity::get(conn)).ok().flatten();
        let git_name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter to edit · Not set")
                .default_value(git_identity.as_ref().map(|i| i.name.clone()).unwrap_or_default())
        });
        let git_email_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter to edit · Not set")
                .default_value(git_identity.map(|i| i.email).unwrap_or_default())
        });
        let command_redirects_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter to edit · None. Example: db-query=/usr/local/bin/db-query")
                .default_value(tod_store::fleet::sandbox::command_redirects(paths.data_root()))
        });
        let goldens_exist = !tod_store::fleet::sandbox::golden_repos(paths.data_root()).is_empty();
        let sandbox_image_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(format!(
                    "Enter to edit · Default: {}",
                    tod_store::fleet::sandbox::DEFAULT_IMAGE
                ))
                .default_value(sandbox_image)
        });
        let sandbox_key_input = cx.new(|cx| {
            InputState::new(window, cx).masked(true).placeholder("Enter to edit · Paste a Blaxel API key")
        });
        let sandbox_auth = tod_store::fleet::sandbox::sign_in_mode(paths.data_root());
        let codex_cached_sign_in = tod_store::fleet::codex_cloud_auth::enabled(fleet.paths().root());
        {
            let root = paths.data_root().to_path_buf();
            cx.spawn(async move |this, cx| {
                let (has_key, claude, codex, subscription, cloudflare) = cx
                    .background_spawn(async move {
                        (
                            tod_store::fleet::sandbox::has_api_key(&root),
                            tod_store::fleet::sandbox::claude_token_backend(&root),
                            tod_store::credentials::CredentialStore::from_data_root(&root)
                                .backend(tod_store::credentials::CredentialKind::CodexCloudApiKey).is_some(),
                            tod_store::credentials::CredentialStore::from_data_root(&root)
                                .backend(tod_store::credentials::CredentialKind::CodexCloudSubscription).is_some(),
                            tod_store::cloudflare_access::status(&tod_store::credentials::CredentialStore::from_data_root(&root)),
                        )
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.sandbox_has_key = Some(has_key);
                    this.claude_token_backend = Some(claude);
                    if !this.codex_key_busy && this.codex_key_status.is_none() {
                        this.codex_key_set = codex;
                        this.codex_subscription_set = subscription;
                    }
                    this.cloudflare_apps = Some(cloudflare);
                    cx.notify();
                });
            })
            .detach();
        }
        let cloudflare_app_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Enter to edit · An app's URL, e.g. https://dagster.cofactr.com (Enter signs in)")
        });
        let codex_subscription_input = cx.new(|cx| {
            InputState::new(window, cx).masked(true).placeholder("Paste a Codex personal access token")
        });
        let codex_key_input = cx.new(|cx| {
            InputState::new(window, cx).masked(true).placeholder("Enter to edit · Paste an OpenAI project API key")
        });
        let claude_token_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Enter to edit · Paste the token `claude setup-token` printed")
        });
        let treehouse_executable_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(format!(
                    "Enter to edit · Default: {DEFAULT_TREEHOUSE_EXECUTABLE} (on PATH)"
                ))
                .default_value(
                    settings
                        .treehouse_executable
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                )
        });
        let _treehouse_executable_subscription =
            cx.subscribe(&treehouse_executable_input, |this, _, event, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.apply_text_field(SettingField::TreehouseExecutable, cx);
                }
            });
        let terminal_program_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter to edit · Auto (OS default)")
                .default_value(settings.terminal.program.clone().unwrap_or_default())
        });
        let visual_design_browser_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter to edit · Default: find Chrome")
                .default_value(settings.visual_design.browser.clone().unwrap_or_default())
        });
        let _visual_design_browser_subscription =
            cx.subscribe(&visual_design_browser_input, |this, _, event, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.apply_text_field(SettingField::VisualDesignBrowser, cx);
                }
            });
        let _terminal_subscription =
            cx.subscribe(&terminal_program_input, |this, _, event, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.apply_text_field(SettingField::TerminalProgram, cx);
                }
            });
        let _treehouse_worktrees_root_subscription =
            cx.subscribe(&treehouse_worktrees_root_input, |this, _, event, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.apply_text_field(SettingField::TreehouseWorktreesRoot, cx);
                }
            });

        let relay_code_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter to edit · Paste a relay code (todj1:…)")
                .default_value(settings.journeys.relay_code.clone().unwrap_or_default())
        });
        let _relay_code_subscription =
            cx.subscribe(&relay_code_input, |this, _, event, cx| {
                // Applied on every change as well as on blur/Enter: the code is
                // pasted whole, and the toggles below depend on whether it parses,
                // so they must not wait for a blur that may never come.
                if matches!(
                    event,
                    InputEvent::Change | InputEvent::Blur | InputEvent::PressEnter { .. }
                ) {
                    this.apply_text_field(SettingField::JourneysRelayCode, cx);
                }
            });
        let milestone_states_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Comma-separated lifecycle states")
                .default_value(settings.journeys.milestone_states.join(", "))
        });
        let repo_profiles_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("owner/repo=deploy, owner/*=release")
                .default_value(RepoProfileSetting::format_list(&settings.lifecycle.repo_profiles))
        });
        let _repo_profiles_subscription = cx.subscribe(&repo_profiles_input, |this, _, event, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.apply_text_field(SettingField::LifecycleRepoProfiles, cx);
            }
        });
        let pr_review_bots_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("greptile=4")
                .default_value(PrReviewBotSettings::format_list(&settings.pr_readiness.bots))
        });
        let _pr_review_bots_subscription = cx.subscribe(&pr_review_bots_input, |this, _, event, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.apply_text_field(SettingField::PrReviewBots, cx);
            }
        });
        let branch_template_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(format!("Enter to edit · Default: {DEFAULT_BRANCH_TEMPLATE}"))
                .default_value(settings.branch_template.clone())
        });
        let _branch_template_subscription = cx.subscribe(&branch_template_input, |this, _, event, cx| {
            if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                this.apply_text_field(SettingField::BranchTemplate, cx);
            }
        });
        let claude_adapter = crate::ui::claude_adapter::state(cx);
        let _claude_adapter_subscription = cx.observe(&claude_adapter, |_, _, cx| cx.notify());
        let _milestone_states_subscription =
            cx.subscribe(&milestone_states_input, |this, _, event, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.apply_text_field(SettingField::JourneysMilestoneStates, cx);
                }
            });

        let orchestrator_github_editor = {
            let root = paths.data_root().to_path_buf();
            cx.new(|cx| {
                crate::views::orchestrator_github_editor::OrchestratorGithubEditor::new(
                    root, window, cx,
                )
            })
        };
        let _orchestrator_github_subscription = cx.subscribe_in(
            &orchestrator_github_editor,
            window,
            |this, _, _: &crate::views::orchestrator_github_editor::Leave, window, cx| {
                this.focus_region = SettingsFocus::Panel;
                this.focus_handle.focus(window, cx);
                cx.notify();
            },
        );

        let databases_editor = {
            let root = paths.data_root().to_path_buf();
            cx.new(|cx| crate::views::databases_editor::DatabasesEditor::new(root, window, cx))
        };
        let _databases_subscription = cx.subscribe_in(
            &databases_editor,
            window,
            |this, _, _: &crate::views::databases_editor::Leave, window, cx| {
                this.focus_region = SettingsFocus::Panel;
                this.focus_handle.focus(window, cx);
                cx.notify();
            },
        );

        let agent_selects = AgentRole::ALL
            .into_iter()
            .map(|role| AgentRoleSelects::new(role, &settings, window, cx))
            .collect();

        let self_improvement = cx.new(|cx| {
            super::self_improvement_settings::Editor::new(fleet.paths().root().to_path_buf(), window, cx)
        });
        Self {
            paths,
            settings,
            self_improvement,
            provider_order_status: None,
            provider_order_generation: 0,
            log_dir_display,
            terminal_program_input,
            visual_design_browser_input,
            treehouse_worktrees_root_input,
            treehouse_executable_input,
            sandbox_workspace_input,
            sandbox_image_input,
            git_name_input,
            git_email_input,
            command_redirects_input,
            golden_refresh_offered: false,
            golden_refresh_running: false,
            goldens_exist,
            golden_refresh_status: None,
            fleet,
            sandbox_key_input,
            sandbox_auth,
            sandbox_has_key: None,
            sandbox_check_generation: 0,
            sandbox_status: None,
            codex_cached_sign_in,
            codex_subscription_input,
            codex_subscription_set: false,
            codex_key_input,
            codex_key_set: false,
            codex_key_busy: false,
            codex_key_status: None,
            claude_token_input,
            claude_token_backend: None,
            claude_status: None,
            cloudflare_app_input,
            cloudflare_apps: None,
            cloudflare_status: None,
            cloudflare_busy: false,
            relay_code_input,
            milestone_states_input,
            repo_profiles_input,
            repo_profiles_error: None,
            pr_review_bots_input,
            pr_review_bots_error: None,
            branch_template_input,
            branch_template_error: None,
            agent_selects,
            focus_handle: cx.focus_handle(),
            app_nav: AppNavMenu::default(),
            focus_region: SettingsFocus::Panel,
            active_section: SettingsSection::Agents,
            presets_editor: {
                let root = presets_root;
                cx.new(|cx| crate::views::environment_editor::PresetsEditor::new(root, window, cx))
            },
            selected_field_index: 0,
            editing: None,
            edit_focus_pending: false,
            selected_agent_column: 0,
            pending_launch_select_sync: false,
            save_generation: 0,
            pending_changed_keys: Vec::new(),
            journeys_test_status: None,
            journeys_test_sending: false,
            journeys_storage_bytes: Ok(0),
            _terminal_subscription,
            _visual_design_browser_subscription,
            _treehouse_worktrees_root_subscription,
            _treehouse_executable_subscription,
            _relay_code_subscription,
            _milestone_states_subscription,
            _repo_profiles_subscription,
            _pr_review_bots_subscription,
            _branch_template_subscription,
            _orchestrator_github_subscription,
            orchestrator_github_editor,
            _databases_subscription,
            databases_editor,
            _claude_adapter_subscription,
        }
    }

    /// Parses a comma-separated milestone-state list, validating each name
    /// the same way `TodSettings::validate` does (via a probe
    /// `JourneySettings`, since `tod-store`'s valid-states list is private).
    fn apply_milestone_states_input(&mut self, raw: String, cx: &mut Context<Self>) {
        let states: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !Self::milestone_states_valid(&states) {
            tracing::warn!("invalid journeys milestone states: {raw}");
            return;
        }
        if self.settings.journeys.milestone_states == states {
            return;
        }
        self.settings.journeys.milestone_states = states;
        self.schedule_save("journeys.milestone_states", cx);
        cx.notify();
    }

    /// Saves the review bots text, or says why it was not saved.
    fn apply_pr_review_bots_input(&mut self, raw: String, cx: &mut Context<Self>) {
        let parsed = PrReviewBotSettings::parse_list(&raw, &self.settings.pr_readiness.bots).and_then(|list| {
            match list.iter().find(|b| tod_core::pr_readiness::builtin_bot(&b.name).is_none()) {
                Some(unknown) => Err(format!(
                    "\"{}\" is not a bot tod knows (greptile)",
                    unknown.name
                )),
                None => Ok(list),
            }
        });
        match parsed {
            Ok(list) => {
                self.pr_review_bots_error = None;
                if self.settings.pr_readiness.bots != list {
                    self.settings.pr_readiness.bots = list;
                    self.schedule_save("pr_readiness.bots", cx);
                }
            }
            Err(why) => self.pr_review_bots_error = Some(why),
        }
        cx.notify();
    }

    /// Saves the repo profiles text, or says why it was not saved.
    fn apply_repo_profiles_input(&mut self, raw: String, cx: &mut Context<Self>) {
        match RepoProfileSetting::parse_list(&raw) {
            Ok(list) => {
                self.repo_profiles_error = None;
                if self.settings.lifecycle.repo_profiles != list {
                    self.settings.lifecycle.repo_profiles = list;
                    self.schedule_save("lifecycle.repo_profiles", cx);
                }
            }
            Err(why) => self.repo_profiles_error = Some(why),
        }
        cx.notify();
    }


    /// Saves the branch template, or says why it was not saved. Empty means
    /// the default. Only nodes with no branch yet are affected.
    fn apply_branch_template_input(&mut self, raw: String, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        let next = if trimmed.is_empty() { DEFAULT_BRANCH_TEMPLATE } else { trimmed };
        match tod_store::branch_name::validate_template(next) {
            Ok(()) => {
                self.branch_template_error = None;
                if self.settings.branch_template != next {
                    self.settings.branch_template = next.to_string();
                    self.schedule_save("branch_template", cx);
                }
            }
            Err(why) => self.branch_template_error = Some(format!("{why:#}")),
        }
        cx.notify();
    }

    fn milestone_states_valid(states: &[String]) -> bool {
        let probe = JourneySettings {
            send: false,
            milestone_states: states.to_vec(),
            ..JourneySettings::default()
        };
        probe.validate().is_ok()
    }

    fn relay_code_valid(&self) -> bool {
        self.settings
            .journeys
            .relay_code
            .as_deref()
            .is_some_and(|code| RelayCode::parse(code).is_ok())
    }

    fn apply_treehouse_worktrees_root_input(&mut self, raw: String, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        let next = if trimmed.is_empty() {
            None
        } else {
            match tod_store::fleet::paths::normalize_absolute(PathBuf::from(trimmed).as_path()) {
                Ok(path) => Some(path),
                Err(err) => {
                    tracing::warn!("invalid treehouse worktrees root: {err:#}");
                    return;
                }
            }
        };
        if self.settings.treehouse_worktrees_root == next {
            return;
        }
        self.settings.treehouse_worktrees_root = next;
        self.schedule_save("treehouse_worktrees_root", cx);
        cx.notify();
    }





    fn text_input(&self, field: SettingField) -> Option<Entity<InputState>> {
        Some(
            match field {
                SettingField::TreehouseExecutable => &self.treehouse_executable_input,
                SettingField::TreehouseWorktreesRoot => &self.treehouse_worktrees_root_input,
                SettingField::BranchTemplate => &self.branch_template_input,
                SettingField::TerminalProgram => &self.terminal_program_input,
                SettingField::VisualDesignBrowser => &self.visual_design_browser_input,
                SettingField::SandboxWorkspace => &self.sandbox_workspace_input,
                SettingField::SandboxApiKey => &self.sandbox_key_input,
                SettingField::SandboxDefaultImage => &self.sandbox_image_input,
                SettingField::SandboxGitName => &self.git_name_input,
                SettingField::SandboxGitEmail => &self.git_email_input,
                SettingField::SandboxCommandRedirects => &self.command_redirects_input,
                SettingField::SandboxClaudeToken => &self.claude_token_input,
                SettingField::SandboxCodexSubscription if !self.codex_key_busy => &self.codex_subscription_input,
                SettingField::SandboxCodexKey if !self.codex_key_busy => &self.codex_key_input,
                SettingField::SandboxCloudflareApp => &self.cloudflare_app_input,
                SettingField::JourneysRelayCode => &self.relay_code_input,
                SettingField::JourneysMilestoneStates => &self.milestone_states_input,
                SettingField::LifecycleRepoProfiles => &self.repo_profiles_input,
                SettingField::PrReviewBots => &self.pr_review_bots_input,
                _ => return None,
            }
            .clone(),
        )
    }

    fn text_editing(&self) -> bool {
        self.editing.is_some()
    }

    fn field_editing(&self, field: SettingField) -> bool {
        self.editing == Some(field)
    }

    /// Select `field` in the panel, as a click or the arrows would.
    fn select_field(&mut self, field: SettingField) {
        if let Some(index) = self
            .active_section
            .fields()
            .iter()
            .position(|candidate| *candidate == field)
        {
            self.selected_field_index = index;
        }
        self.focus_region = SettingsFocus::Panel;
    }

    /// Select a text field and put it in edit mode: the one way into a
    /// field, from Enter, a click on its row, or focus reaching its input.
    /// Leaves any other field first, so its value is kept.
    fn enter_text_edit(&mut self, field: SettingField, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.text_input(field) else {
            return;
        };
        self.select_field(field);
        if self.editing != Some(field) {
            self.leave_text_edit(window, cx);
            self.editing = Some(field);
        }
        cx.notify();
        if input.read(cx).focus_handle(cx).is_focused(window) {
            return;
        }
        // Enabled by the next render; focus it then. Until it is focused,
        // `reconcile_text_focus` must not read the unfocused input as the
        // user having left it.
        self.edit_focus_pending = true;
        cx.on_next_frame(window, move |this, window, cx| {
            this.edit_focus_pending = false;
            if this.editing == Some(field) {
                input.update(cx, |input, cx| input.focus(window, cx));
            }
        });
    }

    /// End edit mode without moving focus, saving the field. Inputs also
    /// save on Enter and blur, but gpui reports blur only while the window
    /// is active, so leaving a field never depends on it.
    fn leave_text_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.editing.take() else {
            return;
        };
        self.edit_focus_pending = false;
        match field {
            SettingField::SandboxApiKey => self.save_sandbox_key(window, cx),
            SettingField::SandboxClaudeToken => self.save_claude_token(window, cx),
            SettingField::SandboxCodexSubscription | SettingField::SandboxCodexKey => {
                let subscription = field == SettingField::SandboxCodexSubscription;
                let input = if subscription { &self.codex_subscription_input } else { &self.codex_key_input };
                let value = input.read(cx).text().to_string();
                input.update(cx, |input, cx| input.set_value("", window, cx));
                if !value.trim().is_empty() {
                    self.change_codex_credential(subscription, Some(value.trim().into()), cx);
                }
            }
            SettingField::SandboxCloudflareApp => self.add_cloudflare_app(window, cx),
            SettingField::SandboxWorkspace | SettingField::SandboxDefaultImage => {
                self.save_sandbox_account(cx)
            }
            SettingField::SandboxGitName | SettingField::SandboxGitEmail => self.save_git_identity(cx),
            SettingField::SandboxCommandRedirects => self.save_command_redirects(cx),
            field => self.apply_text_field(field, cx),
        }
        cx.notify();
    }

    /// Take a settings-file text field's value from its input, saving it if
    /// it changed. Cloud sandbox fields are kept elsewhere (see
    /// `leave_text_edit`).
    fn apply_text_field(&mut self, field: SettingField, cx: &mut Context<Self>) {
        let Some(input) = self.text_input(field) else {
            return;
        };
        let text = input.read(cx).text().to_string();
        let trimmed = text.trim();
        let next = (!trimmed.is_empty()).then(|| trimmed.to_string());
        match field {
            SettingField::TerminalProgram => {
                if self.settings.terminal.program != next {
                    self.settings.terminal.program = next;
                    self.schedule_save("terminal.program", cx);
                }
            }
            SettingField::VisualDesignBrowser => {
                if self.settings.visual_design.browser != next {
                    self.settings.visual_design.browser = next;
                    self.schedule_save("visual_design.browser", cx);
                }
            }
            SettingField::TreehouseExecutable => {
                // A bare name is looked up on PATH, so it is kept as typed.
                let next = next.map(PathBuf::from);
                if self.settings.treehouse_executable != next {
                    self.settings.treehouse_executable = next;
                    self.schedule_save("treehouse_executable", cx);
                }
            }
            SettingField::TreehouseWorktreesRoot => {
                self.apply_treehouse_worktrees_root_input(text, cx)
            }
            SettingField::JourneysRelayCode => {
                if self.settings.journeys.relay_code != next {
                    self.settings.journeys.relay_code = next;
                    self.schedule_save("journeys.relay_code", cx);
                }
                cx.notify();
            }
            SettingField::JourneysMilestoneStates => self.apply_milestone_states_input(text, cx),
            SettingField::LifecycleRepoProfiles => self.apply_repo_profiles_input(text, cx),
            SettingField::PrReviewBots => self.apply_pr_review_bots_input(text, cx),
            SettingField::BranchTemplate => self.apply_branch_template_input(text, cx),
            _ => {}
        }
    }

    /// Enter or Escape in a field: end edit mode and give the keyboard back
    /// to navigation, on the same row.
    fn exit_text_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_text_edit(window, cx);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Keep edit mode in step with where focus really is. Focus that reached
    /// an input some other way (Tab, a click straight on it) puts its field
    /// in edit mode, so what the user sees focused is always the field
    /// being edited.
    fn reconcile_text_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // And focus that left the field being edited (a click elsewhere)
        // ends its edit, so the arrows and Enter keep working.
        if let Some(field) = self.editing
            && !self.edit_focus_pending
            && let Some(input) = self.text_input(field)
            && !input.read(cx).focus_handle(cx).contains_focused(window, cx)
        {
            self.leave_text_edit(window, cx);
        }
        for field in TEXT_FIELDS {
            let Some(input) = self.text_input(field) else {
                continue;
            };
            let focus = input.read(cx).focus_handle(cx);
            key_context::set_input_tab_stop(&input, self.field_editing(field), cx);
            if !self.field_editing(field) && focus.is_focused(window) {
                self.enter_text_edit(field, window, cx);
            }
        }
    }

    /// Store a pasted API key and sign in with it. The field is cleared: the
    /// key is never shown again.
    fn save_sandbox_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.sandbox_key_input.read(cx).text().to_string().trim().to_string();
        if key.is_empty() {
            return;
        }
        self.sandbox_key_input.update(cx, |input, cx| input.set_value("", window, cx));
        self.sandbox_auth = tod_store::fleet::sandbox::AuthMode::ApiKey;
        self.sandbox_has_key = Some(true);
        self.apply_sandbox_sign_in(Some(key), cx);
    }

    fn toggle_codex_cached_sign_in(&mut self, cx: &mut Context<Self>) {
        if self.codex_key_busy {
            return;
        }
        let enabled = !self.codex_cached_sign_in;
        self.codex_key_busy = true;
        self.codex_key_status = Some(Ok("Updating cloud sign-in…".into()));
        let fleet = self.fleet.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (active, result) = cx.background_spawn(async move {
                let root = fleet.paths().root();
                let changed = tod_store::fleet::codex_cloud_auth::set_enabled(root, enabled);
                let result = changed.and_then(|()| {
                    if !enabled {
                        tod_store::fleet::provision::clear_cloud_codex_cached_sign_in(&fleet)?;
                    }
                    tod_store::fleet::provision::rotate_cloud_codex_credentials(&fleet)?;
                    Ok(())
                });
                (tod_store::fleet::codex_cloud_auth::enabled(root), result)
            }).await;
            let _ = this.update(cx, |this, cx| {
                this.codex_cached_sign_in = active;
                this.codex_key_busy = false;
                this.codex_key_status = Some(result.map(|()| {
                    if active { "Cached Codex sign-in enabled." } else { "Cached Codex sign-in disabled." }.into()
                }).map_err(|err| format!("{err:#}").into()));
                cx.notify();
            });
        }).detach();
    }

    fn can_clear_codex_credential(&self, subscription: bool) -> bool {
        let is_set = if subscription { self.codex_subscription_set } else { self.codex_key_set };
        !self.codex_key_busy && (is_set || self.codex_key_status.as_ref().is_some_and(Result::is_err))
    }

    fn change_codex_credential(&mut self, subscription: bool, value: Option<String>, cx: &mut Context<Self>) {
        if self.codex_key_busy {
            return;
        }
        self.codex_key_busy = true;
        self.codex_key_status = Some(Ok("Updating cloud credentials…".into()));
        cx.notify();
        let root = self.paths.data_root().to_path_buf();
        let fleet = self.fleet.clone();
        cx.spawn(async move |this, cx| {
            let (is_set, message) = cx.background_spawn(async move {
                use tod_store::credentials::{CredentialKind, CredentialStore};
                let store = CredentialStore::from_data_root(&root);
                let kind = if subscription { CredentialKind::CodexCloudSubscription } else { CredentialKind::CodexCloudApiKey };
                let clearing = value.is_none();
                let changed: anyhow::Result<()> = match value {
                    Some(token) if subscription => store.set_codex_cloud_subscription(&token).map(|_| ()),
                    Some(key) if !key.chars().any(char::is_whitespace) && !key.chars().any(char::is_control) => {
                        store.set(kind, &key).map(|_| ()).map_err(Into::into)
                    }
                    Some(_) => Err(anyhow::anyhow!("An API key cannot contain whitespace or control characters.")),
                    None => store.delete(kind).map_err(Into::into),
                };
                let is_set = store.backend(kind).is_some();
                let message = changed.and_then(|()| {
                    anyhow::ensure!(!clearing || !is_set, "The credential store still holds the Codex credential.");
                    tod_store::fleet::provision::rotate_cloud_codex_credentials(&fleet)
                });
                (is_set, message)
            }).await;
            let _ = this.update(cx, |this, cx| {
                this.codex_key_busy = false;
                if subscription {
                    this.codex_subscription_set = is_set;
                } else {
                    this.codex_key_set = is_set;
                }
                this.codex_key_status = Some(message.map(|count| {
                    let credential = if subscription { "Codex subscription token" } else { "Codex API key" };
                    let action = if is_set { "saved" } else { "cleared" };
                    format!("{credential} {action}. Updated {count} existing cloud VM(s).").into()
                }).map_err(|err| format!("{err:#}").into()));
                cx.notify();
            });
        }).detach();
    }

    /// Store a pasted Claude token, off the UI thread (the keyring). The
    /// field is cleared: the token is never shown again.
    fn save_claude_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let token: String = self.claude_token_input.read(cx).text().to_string();
        let token: String = token.trim().chars().filter(|c| !c.is_control()).collect();
        if token.is_empty() {
            return;
        }
        self.claude_token_input.update(cx, |input, cx| input.set_value("", window, cx));
        record_claude_action(cx, "claude_token_save", ClaudeRow::Token, self.claude_token_is_set());
        self.claude_status = Some(Ok("Saving…".into()));
        cx.notify();
        let root = self.paths.data_root().to_path_buf();
        let looks_right = token.starts_with("sk-ant-");
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { tod_store::fleet::sandbox::set_claude_token(&root, &token) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.claude_status = Some(match result {
                    Ok(backend) => {
                        this.claude_token_backend = Some(Some(backend));
                        if looks_right {
                            Ok("Saved. Autonomous nodes' sandboxes created from now on use it.".into())
                        } else {
                            Err("Saved, but it does not look like a token from `claude setup-token` (those start with sk-ant-).".into())
                        }
                    }
                    Err(err) => Err(format!("{err:#}").into()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn claude_token_is_set(&self) -> bool {
        matches!(self.claude_token_backend, Some(Some(_)))
    }

    /// Open a terminal on this machine running `claude setup-token`, which
    /// signs in in the browser and prints a long-lived token to paste above.
    fn get_claude_token(&mut self, source: crate::ui::journey::Source, cx: &mut Context<Self>) {
        record_claude_action_from(cx, "claude_token_get", ClaudeRow::GetToken, self.claude_token_is_set(), source);
        self.claude_status = Some(Ok("Opening a terminal…".into()));
        cx.notify();
        let paths = self.paths.clone();
        let settings = self.settings.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tod_store::fleet::open_host_terminal_command(
                        &paths,
                        &settings,
                        paths.data_root(),
                        &[],
                        CLAUDE_SETUP_TOKEN_COMMAND,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.claude_status = Some(match result {
                    Ok(()) => Ok("A terminal is running `claude setup-token`. Sign in in the browser it opens, then copy the token it prints and paste it above.".into()),
                    Err(err) => Err(format!("Could not open a terminal: {err:#}").into()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Forget the stored Claude token, off the UI thread (the keyring).
    fn clear_claude_token(&mut self, source: crate::ui::journey::Source, cx: &mut Context<Self>) {
        // The button is disabled then; Enter on its row does nothing either.
        if !self.claude_token_is_set() {
            return;
        }
        record_claude_action_from(cx, "claude_token_clear", ClaudeRow::Clear, self.claude_token_is_set(), source);
        let root = self.paths.data_root().to_path_buf();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { tod_store::fleet::sandbox::clear_claude_token(&root) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.claude_status = Some(match result {
                    Ok(None) => {
                        this.claude_token_backend = Some(None);
                        Ok("Cleared.".into())
                    }
                    Ok(Some(backend)) => {
                        this.claude_token_backend = Some(Some(backend));
                        Err("Cleared the stored token, but CLAUDE_CODE_OAUTH_TOKEN is set in the environment tod was started from, and is used instead.".into())
                    }
                    Err(err) => Err(format!("{err:#}").into()),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Sign in to the app whose URL was typed, then clear the field.
    fn add_cloudflare_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app: String = self.cloudflare_app_input.read(cx).text().to_string();
        let app = app.trim().to_string();
        if app.is_empty() {
            return;
        }
        if let Err(err) = tod_store::cloudflare_access::app_host(&app) {
            self.cloudflare_status = Some(Err(format!("{err:#}").into()));
            cx.notify();
            return;
        }
        self.cloudflare_app_input.update(cx, |input, cx| input.set_value("", window, cx));
        self.sign_in_cloudflare(vec![app], crate::ui::journey::Source::Keyboard, cx);
    }

    /// Sign in to `apps` through `cloudflared`, or with none, again to every
    /// app already signed in to. It opens the browser and waits, so it runs off
    /// the UI thread; the apps and their expiry are read again after.
    fn sign_in_cloudflare(&mut self, apps: Vec<String>, source: crate::ui::journey::Source, cx: &mut Context<Self>) {
        if self.cloudflare_busy {
            return;
        }
        let any = !self.cloudflare_apps.as_ref().is_none_or(Vec::is_empty);
        record_cloudflare_action(cx, "cloudflare_sign_in", any, source);
        self.cloudflare_busy = true;
        self.cloudflare_status = Some(Ok("Signing in… your browser may open; the sign-in finishes by itself.".into()));
        cx.notify();
        let root = self.paths.data_root().to_path_buf();
        cx.spawn(async move |this, cx| {
            let (nothing, failures, apps) = cx
                .background_spawn(async move {
                    let store = tod_store::credentials::CredentialStore::from_data_root(&root);
                    let results: Vec<(String, anyhow::Result<tod_store::cloudflare_access::AppStatus>)> = if apps.is_empty() {
                        tod_store::cloudflare_access::login_all(&store)
                    } else {
                        apps.into_iter().map(|a| (a.clone(), tod_store::cloudflare_access::login(&store, &a))).collect()
                    };
                    let nothing = results.is_empty();
                    let failures: Vec<String> = results
                        .into_iter()
                        .filter_map(|(app, r)| r.err().map(|e| format!("{app}: {e:#}")))
                        .collect();
                    (nothing, failures, tod_store::cloudflare_access::status(&store))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cloudflare_busy = false;
                this.cloudflare_apps = Some(apps);
                this.cloudflare_status = Some(if nothing {
                    Err("No app yet: type an app's URL above (for example https://dagster.cofactr.com) and press Enter.".into())
                } else if failures.is_empty() {
                    Ok("Signed in. Sandboxes created from now on use it.".into())
                } else {
                    Err(failures.join("\n").into())
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn cycle_sandbox_sign_in(&mut self, cx: &mut Context<Self>) {
        use tod_store::fleet::sandbox::AuthMode;
        self.sandbox_auth = match self.sandbox_auth {
            AuthMode::ApiKey => AuthMode::Bl,
            AuthMode::Bl => AuthMode::ApiKey,
        };
        self.apply_sandbox_sign_in(None, cx);
    }

    /// Record how to sign in (and a new key), then check it against Blaxel,
    /// all off the UI thread (the keyring, `bl`, and the network).
    fn apply_sandbox_sign_in(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.sandbox_check_generation += 1;
        let generation = self.sandbox_check_generation;
        let auth = self.sandbox_auth;
        let root = self.paths.data_root().to_path_buf();
        self.sandbox_status = Some(Ok("Saving…".into()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tod_store::fleet::sandbox::set_sign_in(&root, auth, key.as_deref())?;
                    Ok::<_, anyhow::Error>(check_sandbox_sign_in(&root))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.sandbox_check_generation == generation {
                    this.sandbox_status = Some(match result {
                        Ok(status) => status,
                        Err(err) => Err(format!("Could not save: {err:#}").into()),
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Check the sign-in after the workspace changed.
    fn recheck_sandbox_sign_in(&mut self, cx: &mut Context<Self>) {
        self.sandbox_check_generation += 1;
        let generation = self.sandbox_check_generation;
        let root = self.paths.data_root().to_path_buf();
        cx.spawn(async move |this, cx| {
            let status = cx.background_spawn(async move { check_sandbox_sign_in(&root) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.sandbox_check_generation == generation {
                    this.sandbox_status = Some(status);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Write the workspace and default image to `sandboxes.toml`.
    fn save_sandbox_account(&mut self, cx: &mut Context<Self>) {
        let workspace = self.sandbox_workspace_input.read(cx).text().to_string();
        let image = self.sandbox_image_input.read(cx).text().to_string();
        if (workspace.trim().to_string(), image.trim().to_string())
            == tod_store::fleet::sandbox::account_settings(self.paths.data_root())
        {
            return;
        }
        self.sandbox_status = Some(
            match tod_store::fleet::sandbox::set_account_settings(
                self.paths.data_root(),
                &workspace,
                &image,
            ) {
                Ok(()) if workspace.trim().is_empty() => {
                    Ok("Saved. Cloud sandboxes are off until a workspace is set.".into())
                }
                Ok(()) => {
                    self.recheck_sandbox_sign_in(cx);
                    Ok("Saved. Checking the sign-in…".into())
                }
                Err(err) => Err(format!("Could not save: {err:#}").into()),
            },
        );
        cx.notify();
    }

    /// Write the command redirects to `sandboxes.toml`. They reach only
    /// sandboxes made from a refreshed golden, so a change offers that
    /// refresh right here.
    fn save_command_redirects(&mut self, cx: &mut Context<Self>) {
        let text = self.command_redirects_input.read(cx).text().to_string();
        match tod_store::fleet::sandbox::set_command_redirects(self.paths.data_root(), &text) {
            Ok(false) => {}
            Ok(true) => {
                self.goldens_exist = !tod_store::fleet::sandbox::golden_repos(self.paths.data_root()).is_empty();
                self.golden_refresh_offered = self.goldens_exist;
                self.golden_refresh_status = Some(Ok(if self.goldens_exist {
                    "Saved. It does not take effect until the golden sandbox is made again: only sandboxes forked from a refreshed golden have it. Refresh now?".into()
                } else {
                    "Saved. It applies to sandboxes made from now on.".into()
                }));
            }
            Err(err) => self.golden_refresh_status = Some(Err(format!("Not saved: {err:#}").into())),
        }
        cx.notify();
    }

    /// Makes every golden sandbox again on this build, off the UI thread (it
    /// takes minutes: a fork, the install, the checks).
    fn refresh_goldens(&mut self, cx: &mut Context<Self>) {
        if self.golden_refresh_running || !self.goldens_exist {
            return;
        }
        self.golden_refresh_running = true;
        self.golden_refresh_status = Some(Ok("Refreshing the golden sandboxes… this takes a few minutes.".into()));
        cx.notify();
        let root = self.paths.data_root().to_path_buf();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tod_core::cloud_sync::golden::refresh_all_goldens(&root, &mut |m| tracing::info!("golden refresh: {m}"))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.golden_refresh_running = false;
                match result {
                    Ok(names) => {
                        this.golden_refresh_offered = false;
                        this.golden_refresh_status =
                            Some(Ok(format!("Done: {}. New sandboxes have the change.", names.join(", ")).into()));
                    }
                    Err(err) => this.golden_refresh_status = Some(Err(format!("Refresh failed: {err:#}").into())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Save the git name and email sandbox commits carry to the database.
    /// Both are required: a bad value is shown, and the stored one stays.
    fn save_git_identity(&mut self, cx: &mut Context<Self>) {
        let name = self.git_name_input.read(cx).text().to_string();
        let email = self.git_email_input.read(cx).text().to_string();
        let stored = self.fleet.read(|conn| tod_store::git_identity::get(conn)).ok().flatten();
        let identity = match tod_store::git_identity::GitIdentity::validated(&name, &email) {
            Ok(identity) => identity,
            Err(err) => {
                // Unset and untouched: nothing to complain about yet.
                if stored.is_some() || !(name.trim().is_empty() && email.trim().is_empty()) {
                    self.sandbox_status = Some(Err(format!("Git identity not saved: {err:#}").into()));
                }
                cx.notify();
                return;
            }
        };
        if stored.as_ref() == Some(&identity) {
            return;
        }
        let saved = self
            .fleet
            .enqueue(tod_store::fleet::FleetMutation::SetGitIdentity {
                name: identity.name.clone(),
                email: identity.email.clone(),
            })
            .map_err(anyhow::Error::from)
            .and_then(|()| self.fleet.writer().flush().map_err(anyhow::Error::from));
        self.sandbox_status = Some(match saved {
            Ok(()) => Ok("Saved. Sandboxes made or replaced from now on commit as this author.".into()),
            Err(err) => Err(format!("Could not save the git identity: {err:#}").into()),
        });
        cx.notify();
    }

    fn activate_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_text_edit(window, cx);
        self.active_section = section;
        self.refresh_journeys_storage();
        self.selected_field_index = 0;
        self.selected_agent_column = 0;
        self.focus_region = SettingsFocus::Sidebar;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// True when the panel is on an Agents row, where left/right move across
    /// that row's platform/model/effort dropdowns instead of the sidebar.
    fn on_agent_field(&self) -> bool {
        self.focus_region == SettingsFocus::Panel
            && self.active_section == SettingsSection::Agents
            && matches!(self.selected_field(), SettingField::Agent(_))
    }

    fn focus_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_editing() {
            return;
        }
        if self.on_agent_field() && self.selected_agent_column > 0 {
            self.selected_agent_column -= 1;
            cx.notify();
            return;
        }
        self.focus_region = SettingsFocus::Sidebar;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn focus_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_editing() {
            return;
        }
        if self.on_agent_field() {
            if self.selected_agent_column + 1 < AGENT_ROW_COLUMNS {
                self.selected_agent_column += 1;
                cx.notify();
            }
            return;
        }
        self.focus_region = SettingsFocus::Panel;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn move_section(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_editing() {
            return;
        }
        let idx = SECTIONS
            .iter()
            .position(|s| *s == self.active_section)
            .unwrap_or(0);
        let len = SECTIONS.len() as i32;
        let next = ((idx as i32 + delta).rem_euclid(len)) as usize;
        self.leave_text_edit(window, cx);
        self.active_section = SECTIONS[next];
        self.refresh_journeys_storage();
        self.selected_field_index = 0;
        self.focus_region = SettingsFocus::Sidebar;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn move_field(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_editing() {
            return;
        }
        let fields = self.active_section.fields();
        if fields.is_empty() {
            return;
        }
        let len = fields.len() as i32;
        self.selected_field_index =
            ((self.selected_field_index as i32 + delta).rem_euclid(len)) as usize;
        self.focus_region = SettingsFocus::Panel;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn navigate_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.focus_region {
            SettingsFocus::Sidebar => self.move_section(-1, window, cx),
            SettingsFocus::Panel => self.move_field(-1, window, cx),
        }
    }

    fn navigate_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.focus_region {
            SettingsFocus::Sidebar => self.move_section(1, window, cx),
            SettingsFocus::Panel => self.move_field(1, window, cx),
        }
    }

    fn selected_field(&self) -> SettingField {
        let fields = self.active_section.fields();
        fields
            .get(self.selected_field_index)
            .copied()
            .unwrap_or(fields[0])
    }

    fn field_selected(&self, field: SettingField) -> bool {
        self.focus_region == SettingsFocus::Panel && self.selected_field() == field
    }

    fn section_focused(&self, section: SettingsSection) -> bool {
        self.focus_region == SettingsFocus::Sidebar && self.active_section == section
    }

    /// One second per step, never below 1: 0 (never close) is left to
    /// `tod.yml`, since it keeps the sandbox awake for as long as the
    /// terminal or Zed is open.
    fn step_sandbox_idle(
        &mut self,
        field: fn(&mut tod_store::settings::SandboxIdleSettings) -> &mut u64,
        key: &str,
        delta: i32,
        cx: &mut Context<Self>,
    ) {
        let secs = field(&mut self.settings.sandbox_idle);
        *secs = if delta >= 0 {
            secs.saturating_add(1)
        } else {
            secs.saturating_sub(1).max(1)
        };
        self.schedule_save(key, cx);
        cx.notify();
    }

    fn adjust_selected(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.text_editing() || self.focus_region != SettingsFocus::Panel {
            return;
        }
        match self.selected_field() {
            SettingField::EnvironmentPresetsFile | SettingField::OrchestratorGithub | SettingField::Databases | SettingField::SelfImprovement => {}
            SettingField::Agent(role) => self.cycle_platform_for(role, delta, cx),
            SettingField::ContextBudget => self.step_context_budget(delta, cx),
            SettingField::WorktreeBackend => self.cycle_worktree_backend(delta, cx),
            SettingField::MaxParallelSessions => self.step_max_parallel_sessions(delta, cx),
            SettingField::TreehouseExecutable
            | SettingField::TreehouseWorktreesRoot
            | SettingField::TerminalProgram
            | SettingField::VisualDesignBrowser
            | SettingField::SandboxWorkspace
            | SettingField::SandboxApiKey
            | SettingField::SandboxDefaultImage
            | SettingField::SandboxGitName
            | SettingField::SandboxGitEmail
            | SettingField::SandboxCommandRedirects
            | SettingField::SandboxGoldenRefresh
            | SettingField::SandboxClaudeToken
            | SettingField::SandboxClaudeGetToken
            | SettingField::SandboxClaudeClear
            | SettingField::SandboxCodexCachedSignIn
            | SettingField::SandboxCodexSubscription
            | SettingField::SandboxCodexSubscriptionClear
            | SettingField::SandboxCodexKey
            | SettingField::SandboxCodexClear
            | SettingField::SandboxCloudflareApp
            | SettingField::SandboxCloudflareSignIn => {}
            SettingField::SandboxSignIn => self.cycle_sandbox_sign_in(cx),
            SettingField::LogLevel => self.step_log_level(delta, cx),
            SettingField::LogMaxSize => {
                let step = if delta >= 0 { 1024 } else { -1024 };
                self.step_log_max_size(step, cx);
            }
            SettingField::JourneysRecord => self.toggle_journeys_record(cx),
            SettingField::JourneysSend => self.toggle_journeys_send(cx),
            SettingField::JourneysIncludeTranscripts => {
                self.toggle_journeys_include_transcripts(cx)
            }
            SettingField::LifecycleIndependentEvaluation => {
                self.toggle_lifecycle_independent_evaluation(cx)
            }
            SettingField::LifecycleTriage => self.toggle_lifecycle_triage(cx),
            SettingField::JourneysStorageCap => {
                let step = if delta >= 0 { 64 } else { -64 };
                self.step_journeys_storage_cap(step, cx);
            }
            SettingField::LifecycleReviewRoundLimit => {
                self.step_lifecycle_review_round_limit(if delta >= 0 { 1 } else { -1 }, cx);
            }
            SettingField::JourneysRelayCode
            | SettingField::JourneysSendTest
            | SettingField::JourneysMilestoneStates
            | SettingField::LifecycleRepoProfiles
            | SettingField::PrReviewBots
            | SettingField::BranchTemplate
            | SettingField::ClaudeAdapter => {}
            SettingField::SandboxTerminalPark => self.step_sandbox_idle(
                |idle| &mut idle.terminal_park_secs,
                "sandbox_idle.terminal_park_secs",
                delta,
                cx,
            ),
            SettingField::SandboxZedPark => self.step_sandbox_idle(
                |idle| &mut idle.zed_park_secs,
                "sandbox_idle.zed_park_secs",
                delta,
                cx,
            ),
            SettingField::SandboxAgentIdle => self.step_sandbox_idle(
                |idle| &mut idle.agent_idle_secs,
                "sandbox_idle.agent_idle_secs",
                delta,
                cx,
            ),
        }
    }

    fn activate_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_editing() {
            return;
        }
        if self.focus_region == SettingsFocus::Sidebar {
            self.focus_panel(window, cx);
            return;
        }
        match self.selected_field() {
            SettingField::EnvironmentPresetsFile => {
                let editor = self.presets_editor.clone();
                editor.update(cx, |e, cx| e.focus(window, cx));
            }
            SettingField::OrchestratorGithub => {
                let editor = self.orchestrator_github_editor.clone();
                editor.update(cx, |e, cx| e.focus(window, cx));
            }
            SettingField::SelfImprovement => {
                self.self_improvement.update(cx, |editor, cx| editor.focus(window, cx));
            }
            SettingField::Databases => {
                let editor = self.databases_editor.clone();
                editor.update(cx, |e, cx| e.focus(window, cx));
            }
            field if self.text_input(field).is_some() => self.enter_text_edit(field, window, cx),
            SettingField::SandboxGoldenRefresh => self.refresh_goldens(cx),
            SettingField::SandboxClaudeGetToken => {
                self.get_claude_token(crate::ui::journey::Source::Keyboard, cx)
            }
            SettingField::SandboxClaudeClear => {
                self.clear_claude_token(crate::ui::journey::Source::Keyboard, cx)
            }
            SettingField::SandboxCodexCachedSignIn => self.toggle_codex_cached_sign_in(cx),
            field @ (SettingField::SandboxCodexSubscriptionClear | SettingField::SandboxCodexClear) => {
                let subscription = field == SettingField::SandboxCodexSubscriptionClear;
                if self.can_clear_codex_credential(subscription) {
                    self.change_codex_credential(subscription, None, cx);
                }
            }
            SettingField::SandboxCloudflareSignIn => {
                self.sign_in_cloudflare(Vec::new(), crate::ui::journey::Source::Keyboard, cx)
            }
            SettingField::Agent(role) => self.focus_agent_select(role, window, cx),
            SettingField::JourneysSendTest => self.send_journeys_test(cx),
            SettingField::ClaudeAdapter => self.activate_claude_adapter(cx),
            SettingField::JourneysRecord => self.toggle_journeys_record(cx),
            SettingField::JourneysSend => self.toggle_journeys_send(cx),
            SettingField::JourneysIncludeTranscripts => {
                self.toggle_journeys_include_transcripts(cx)
            }
            SettingField::LifecycleIndependentEvaluation => {
                self.toggle_lifecycle_independent_evaluation(cx)
            }
            SettingField::LifecycleTriage => self.toggle_lifecycle_triage(cx),
            _ => {
                // Cycle/step fields: Enter bumps forward like `=`.
                self.adjust_selected(1, cx);
            }
        }
    }

    /// Focus the platform/model/effort dropdown under the current column
    /// highlight; the select's own key handling then opens it on the next
    /// Enter/Space/arrow press.
    ///
    /// A synthetic follow-up "enter" keystroke (dispatched via `dispatch_keystroke`,
    /// whether nested synchronously, via `defer_in`, or from a spawned task
    /// tick) was tried to open the dropdown in one step, but it leaves GPUI's
    /// focus/dispatch-tree tracking corrupted for subsequent real keystrokes
    /// (arrow keys silently stop resolving to any binding). Only a genuine,
    /// top-level user keystroke or mouse click reliably keeps keyboard nav
    /// working afterward, so we settle for focusing here and let the second
    /// Enter/Space (or a click) open it.
    fn focus_agent_select(&mut self, role: AgentRole, window: &mut Window, cx: &mut Context<Self>) {
        let selects = self.agent_selects(role);
        let select = match self.selected_agent_column {
            0 => &selects.platform,
            1 => &selects.model,
            _ => &selects.effort,
        }
        .clone();
        select.update(cx, |select, cx| select.focus(window, cx));
    }

    /// Move the highlighted row in an open agent select dropdown and apply it
    /// immediately. The app globally shadows gpui-component's own List
    /// up/down handling (see `ui::list::register_list_keyboard_bindings`) so
    /// arrow keys reach `ListArrowUp`/`ListArrowDown` here instead of the
    /// select's internal navigation; drive the select's public API and
    /// re-emit `Confirm` so the existing per-role subscriptions still apply
    /// the value. Returns false (and leaves the action to propagate) when no
    /// agent select is focused.
    fn move_agent_select_highlight(
        &mut self,
        delta: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.on_agent_field() {
            return false;
        }
        let SettingField::Agent(role) = self.selected_field() else {
            return false;
        };
        let platform = self.settings.platform_for(role);
        let items: Vec<String> = match self.selected_agent_column {
            0 => PLATFORM_ORDER
                .iter()
                .map(|p| p.label().to_string())
                .collect(),
            1 => catalog_strings(models_for(platform)),
            _ => catalog_strings(efforts_for(platform)),
        };
        if items.is_empty() {
            return false;
        }
        let selects = self.agent_selects(role);
        let select = match self.selected_agent_column {
            0 => &selects.platform,
            1 => &selects.model,
            _ => &selects.effort,
        }
        .clone();
        let current = select
            .read(cx)
            .selected_index(cx)
            .map(|ix| ix.row)
            .unwrap_or(0);
        let len = items.len() as i32;
        let next = ((current as i32 + delta).rem_euclid(len)) as usize;
        let value = items[next].clone();
        select.update(cx, |select, cx| {
            select.set_selected_index(Some(IndexPath::default().row(next)), window, cx);
            cx.emit(SelectEvent::Confirm(Some(value)));
        });
        true
    }







    /// Toggles "Record journeys on this computer". Turning it off also turns
    /// off sending, which has nothing stored to send.
    fn toggle_journeys_record(&mut self, cx: &mut Context<Self>) {
        self.settings.journeys.record = !self.settings.journeys.record;
        if !self.settings.journeys.record {
            self.settings.journeys.send = false;
            self.settings.journeys.include_transcripts = false;
        }
        tod_core::journey::set_recording(self.settings.journeys.record);
        self.schedule_save("journeys.record", cx);
        cx.notify();
    }

    /// Re-measures what the journeys occupy on disk (shown beside the cap).
    fn refresh_journeys_storage(&mut self) {
        self.journeys_storage_bytes =
            tod_journey::retention::total_size(&self.paths.journeys_dir());
    }

    /// Toggles "Send journeys to development". Disabled (no-op) until the
    /// relay code parses (spec §9.1: "Sending cannot be turned on until a
    /// valid code is entered"). Turning it off also turns off "Include
    /// transcripts", which is only meaningful while sending is on.
    fn toggle_journeys_send(&mut self, cx: &mut Context<Self>) {
        if !self.settings.journeys.send
            && (!self.settings.journeys.record || !self.relay_code_valid())
        {
            return;
        }
        self.settings.journeys.send = !self.settings.journeys.send;
        if !self.settings.journeys.send {
            self.settings.journeys.include_transcripts = false;
        }
        self.schedule_save("journeys.send", cx);
        cx.notify();
    }

    /// Toggles "Include transcripts". Disabled while sending is off.
    fn toggle_journeys_include_transcripts(&mut self, cx: &mut Context<Self>) {
        if !self.settings.journeys.send {
            return;
        }
        self.settings.journeys.include_transcripts = !self.settings.journeys.include_transcripts;
        self.schedule_save("journeys.include_transcripts", cx);
        cx.notify();
    }

    /// Toggles "Require independent evaluation for lifecycle transitions".
    fn toggle_lifecycle_independent_evaluation(&mut self, cx: &mut Context<Self>) {
        self.settings.lifecycle.independent_evaluation =
            !self.settings.lifecycle.independent_evaluation;
        self.schedule_save("lifecycle.independent_evaluation", cx);
        cx.notify();
    }

    /// Toggles "Read requests before they reach you" (`lifecycle.triage`).
    fn toggle_lifecycle_triage(&mut self, cx: &mut Context<Self>) {
        self.settings.lifecycle.triage = !self.settings.lifecycle.triage;
        self.schedule_save("lifecycle.triage", cx);
        cx.notify();
    }

    /// Steps `lifecycle.review_round_limit` by one, never below 1.
    fn step_lifecycle_review_round_limit(&mut self, delta: i32, cx: &mut Context<Self>) {
        let limit = &mut self.settings.lifecycle.review_round_limit;
        *limit = if delta >= 0 { limit.saturating_add(1) } else { limit.saturating_sub(1).max(1) };
        self.schedule_save("lifecycle.review_round_limit", cx);
        cx.notify();
    }

    fn step_journeys_storage_cap(&mut self, delta_mb: i64, cx: &mut Context<Self>) {
        let cap = &mut self.settings.journeys.storage_cap_mb;
        *cap = if delta_mb >= 0 {
            cap.saturating_add(delta_mb as u64)
        } else {
            cap.saturating_sub((-delta_mb) as u64).max(1)
        };
        self.schedule_save("journeys.storage_cap_mb", cx);
        cx.notify();
    }

    /// "Send a test" (spec §9.1, §9.7): seals a tiny payload and `put`s it to
    /// the configured relay on a background thread, then shows the result
    /// inline next to the button.
    fn send_journeys_test(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.selected_field(), SettingField::JourneysSendTest) {
            return;
        }
        if self.journeys_test_sending {
            return;
        }
        let Some(code) = self.settings.journeys.relay_code.clone() else {
            self.journeys_test_status = Some(Err(SharedString::from("No relay code configured")));
            cx.notify();
            return;
        };
        self.journeys_test_sending = true;
        self.journeys_test_status = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result: anyhow::Result<()> = cx
                .background_spawn(async move {
                    use tod_core::journey::Relay;
                    let relay = tod_core::journey::NtfyRelay::parse(&code)?;
                    // An empty but well-formed bundle, so `tod-journeys pull`
                    // opens, files, and acknowledges it like a real one.
                    let payload = tod_journey::bundle::BundleWriter::new()?.finish()?;
                    let sealed = tod_journey::seal::seal(relay.recipient(), &payload)?;
                    let name = format!("test-{}.journey.age", uuid::Uuid::new_v4().simple());
                    relay.put(&name, &sealed)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.journeys_test_sending = false;
                this.journeys_test_status = Some(match result {
                    Ok(()) => Ok(SharedString::from("Test bundle accepted by the relay")),
                    Err(err) => Err(SharedString::from(format!("Failed: {err:#}"))),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Enter on the Claude adapter row: install it for tod when tod has no
    /// install of its own, else check again.
    fn activate_claude_adapter(&mut self, cx: &mut Context<Self>) {
        let adapter = crate::ui::claude_adapter::state(cx);
        let (busy, for_tod) = {
            let adapter = adapter.read(cx);
            (adapter.busy(), adapter.installed_for_tod())
        };
        if busy {
            return;
        }
        if for_tod {
            crate::ui::claude_adapter::check(cx).detach();
        } else {
            crate::ui::claude_adapter::install_for_tod(cx);
        }
    }

    fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_editing() {
            self.exit_text_edit(window, cx);
            return;
        }
        // Reclaim focus in case an agent dropdown (focused via Enter/Space)
        // still holds it after closing, so arrow-key navigation resumes.
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Schedules a debounce-autosave (`doc/../explicit-save-not-on-blur.md`)
    /// and notes `key` as changed, so the actual write — when the debounce
    /// fires — can record every key that changed since the last one.
    fn schedule_save(&mut self, key: &str, cx: &mut Context<Self>) {
        self.pending_changed_keys.push(key.to_string());
        self.save_generation = self.save_generation.wrapping_add(1);
        let generation = self.save_generation;
        let entity = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let _ = entity.update(cx, |this, cx| {
                if this.save_generation == generation {
                    this.flush_save(cx);
                }
            });
        })
        .detach();
    }

    fn flush_save(&mut self, cx: &mut Context<Self>) -> bool {
        if let Err(err) = tod_core::self_improvement::settings::save_other_settings(&self.paths, &mut self.settings) {
            tracing::error!("failed to save settings: {err:#}");
            return false;
        }
        if let Err(err) = self.settings.sync_treehouse_config(&self.paths) {
            tracing::warn!("failed to sync treehouse config: {err:#}");
        }
        let _ = logging::reload_level(self.settings.log_level);
        let _ = logging::set_max_size_kb(self.settings.log_max_size_kb);
        self.refresh_journeys_storage();
        crate::ui::report_problem::set_available_from(&self.settings.journeys, cx);
        for key in std::mem::take(&mut self.pending_changed_keys) {
            crate::ui::journey::record_settings_changed(cx, key, "");
        }
        cx.notify();
        true
    }

    fn provider_order(&self) -> Vec<AgentPlatform> {
        self.settings.agent_provider_order.clone().unwrap_or_else(|| {
            let mut order = ORDERABLE_PROVIDERS.to_vec();
            if self.settings.platform_for(AgentRole::Default) == AgentPlatform::OpenAi {
                order.swap(0, 1);
            }
            order
        })
    }

    fn save_provider_order(&mut self, order: Vec<AgentPlatform>, cx: &mut Context<Self>) {
        let previous = self.settings.agent_provider_order.replace(order);
        // Provider removal takes effect as soon as it is saved.
        let fleet_settings = self.fleet.paths().root().join(tod_store::paths::SETTINGS_FILE);
        let saved = if fleet_settings == self.paths.settings_path() {
            self.pending_changed_keys.push("agent_provider_order".into());
            let saved = self.flush_save(cx);
            if !saved {
                self.pending_changed_keys.pop();
            }
            saved
        } else {
            let result = TodSettings::load_from_path(&fleet_settings).and_then(|mut settings| {
                settings.agent_provider_order = self.settings.agent_provider_order.clone();
                settings.save_to_path(&fleet_settings)
            });
            match result {
                Ok(()) => {
                    crate::ui::journey::record_settings_changed(cx, "agent_provider_order", "");
                    true
                }
                Err(err) => {
                    tracing::error!("failed to save the fleet provider order: {err:#}");
                    false
                }
            }
        };
        if !saved {
            self.settings.agent_provider_order = previous;
            self.provider_order_status = Some("Could not save the provider order.".into());
            cx.notify();
            return;
        }
        self.provider_order_generation = self.provider_order_generation.wrapping_add(1);
        let generation = self.provider_order_generation;
        self.provider_order_status = Some("Updating any cloud agents…".into());
        let fleet = self.fleet.clone();
        let root = self.paths.data_root().to_path_buf();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move {
                tod_core::cloud_sync::refresh_cloud_agent_settings(&fleet, &root)
            }).await;
            let _ = this.update(cx, |this, cx| {
                if this.provider_order_generation == generation {
                    this.provider_order_status = result.err().map(|err| {
                        format!("Saved locally. Could not update all cloud agents: {err:#}").into()
                    });
                    cx.notify();
                }
            });
        }).detach();
        cx.notify();
    }

    fn step_context_budget(&mut self, delta: i32, cx: &mut Context<Self>) {
        let budget = &mut self.settings.interview_context.context_budget_tokens;
        *budget = if delta >= 0 {
            budget.saturating_add(10_000)
        } else {
            budget.saturating_sub(10_000).max(10_000)
        };
        self.schedule_save("interview_context.context_budget_tokens", cx);
        cx.notify();
    }

    fn step_max_parallel_sessions(&mut self, delta: i32, cx: &mut Context<Self>) {
        let (min, max) = tod_store::settings::MAX_PARALLEL_AGENT_SESSIONS_RANGE;
        let value = &mut self.settings.max_parallel_agent_sessions;
        *value = if delta >= 0 {
            value.saturating_add(1)
        } else {
            value.saturating_sub(1)
        }
        .clamp(min, max);
        self.schedule_save("max_parallel_agent_sessions", cx);
        cx.notify();
    }

    fn step_log_level(&mut self, delta: i32, cx: &mut Context<Self>) {
        self.settings.log_level = self.settings.log_level.step(delta);
        self.schedule_save("log_level", cx);
        cx.notify();
    }

    fn step_log_max_size(&mut self, delta: i64, cx: &mut Context<Self>) {
        let next = if delta >= 0 {
            self.settings.log_max_size_kb.saturating_add(delta as u64)
        } else {
            self.settings
                .log_max_size_kb
                .saturating_sub((-delta) as u64)
        };
        self.settings.log_max_size_kb = TodSettings::clamp_log_max_size_kb(next);
        self.schedule_save("log_max_size_kb", cx);
        cx.notify();
    }

    fn cycle_platform_for(&mut self, role: AgentRole, delta: i32, cx: &mut Context<Self>) {
        let idx = PLATFORM_ORDER
            .iter()
            .position(|p| *p == self.settings.platform_for(role))
            .unwrap_or(0);
        let len = PLATFORM_ORDER.len() as i32;
        let next = ((idx as i32 + delta).rem_euclid(len)) as usize;
        self.set_platform_for(role, PLATFORM_ORDER[next], cx);
    }

    fn set_platform_for(
        &mut self,
        role: AgentRole,
        platform: AgentPlatform,
        cx: &mut Context<Self>,
    ) {
        if self.settings.platform_for(role) == platform {
            return;
        }
        self.settings.set_platform_for(role, platform);
        self.pending_launch_select_sync = true;
        self.schedule_save("platform", cx);
        cx.notify();
    }

    #[cfg(feature = "agent-socket")]
    pub(crate) fn cycle_agent_platform(&mut self, delta: i32, cx: &mut Context<Self>) {
        self.cycle_platform_for(AgentRole::Default, delta, cx);
    }

    #[cfg(feature = "agent-socket")]
    pub fn set_agent_platform(&mut self, platform: AgentPlatform, cx: &mut Context<Self>) {
        self.set_platform_for(AgentRole::Default, platform, cx);
    }

    #[cfg(feature = "agent-socket")]
    pub fn agent_platform(&self) -> AgentPlatform {
        self.settings.platform_for(AgentRole::Default)
    }

    fn agent_selects(&self, role: AgentRole) -> &AgentRoleSelects {
        self.agent_selects
            .iter()
            .find(|selects| selects.role == role)
            .expect("selects exist for every agent role")
    }

    /// Point every role's dropdowns at its current platform's catalog.
    fn sync_agent_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for selects in &self.agent_selects {
            let role = selects.role;
            let platform = self.settings.platform_for(role);
            let platform_label = platform.label().to_string();
            let models = catalog_strings(models_for(platform));
            let efforts = catalog_strings(efforts_for(platform));
            let model = self.settings.model_for(role).to_string();
            let effort = self.settings.effort_for(role).to_string();
            selects.platform.update(cx, |select, cx| {
                select.set_selected_value(&platform_label, window, cx);
            });
            selects.model.update(cx, |select, cx| {
                select.set_items(models, window, cx);
                select.set_selected_value(&model, window, cx);
            });
            selects.effort.update(cx, |select, cx| {
                select.set_items(efforts, window, cx);
                select.set_selected_value(&effort, window, cx);
            });
        }
    }

    fn cycle_worktree_backend(&mut self, delta: i32, cx: &mut Context<Self>) {
        const ORDER: [WorktreeBackend; 3] = [
            WorktreeBackend::TreehouseWithGitFallback,
            WorktreeBackend::TreehouseRequired,
            WorktreeBackend::GitOnly,
        ];
        let idx = ORDER
            .iter()
            .position(|b| *b == self.settings.worktree_backend)
            .unwrap_or(0);
        let len = ORDER.len() as i32;
        let next = ((idx as i32 + delta).rem_euclid(len)) as usize;
        self.settings.worktree_backend = ORDER[next];
        self.schedule_save("worktree_backend", cx);
        cx.notify();
    }

    fn worktree_backend_label(backend: WorktreeBackend) -> &'static str {
        match backend {
            WorktreeBackend::TreehouseWithGitFallback => "Treehouse default, Git fallback",
            WorktreeBackend::TreehouseRequired => "Treehouse required",
            WorktreeBackend::GitOnly => "Git worktree only",
        }
    }

}

/// Sign in to the workspace and say what came back. Network, and maybe
/// `bl`: never on the UI thread.
/// What "Get a token" runs: a line saying what to do with the output, then
/// `claude setup-token`. Valid in PowerShell and a POSIX shell alike.
const CLAUDE_SETUP_TOKEN_COMMAND: &str = "echo 'tod: sign in in the browser that opens. Then copy the token printed below (sk-ant-oat01-...) and paste it in tod: Settings, Cloud sandboxes, Claude subscription.'; claude setup-token";

/// The Claude subscription row's help: whether a token is kept, and where.
/// Never the token itself.
fn claude_token_help(
    backend: Option<Option<tod_store::credentials::CredentialBackend>>,
) -> &'static str {
    use tod_store::credentials::CredentialBackend;
    match backend {
        None => "The token autonomous nodes' sandboxes run Claude Code with, from `claude setup-token`. Kept in the OS keyring (else an encrypted file), where agents cannot read it.",
        Some(None) => "Not set. Nodes that run in the cloud need it: get one below, then paste it here. It is kept in the OS keyring (else an encrypted file), where agents cannot read it.",
        Some(Some(CredentialBackend::Environment)) => "Set, from CLAUDE_CODE_OAUTH_TOKEN in the environment tod was started from. Paste a token to store one instead.",
        Some(Some(_)) => "Set, in the OS keyring (else an encrypted file), where agents cannot read it. Paste a new one to replace it. Existing node sandboxes keep the one they were created with.",
    }
}

/// What the Cloudflare Access row says: each app and how long its sign-in has left.
fn cloudflare_help(apps: &Option<Vec<tod_store::cloudflare_access::AppStatus>>) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let intro = "Sites of yours behind Cloudflare Access (Dagster, an admin console) need a sign-in that cloud nodes' agents cannot make. Signing in here (needs `cloudflared`: `brew install cloudflared`) keeps it encrypted on this machine and has each new sandbox's proxy add it for that site only; agents never see it. It expires, and an agent that hits the login page asks you to sign in again. Each site is its own app, so add each once.";
    match apps {
        None => intro.to_string(),
        Some(apps) if apps.is_empty() => format!("{intro}\n\nNo app signed in yet."),
        Some(apps) => {
            let lines: Vec<String> = apps
                .iter()
                .map(|a| match a.expires_at {
                    Some(_) if a.expired(now) => format!("{}: EXPIRED", a.host),
                    Some(e) => {
                        let left = (e - now) / 60;
                        if left >= 48 * 60 {
                            format!("{}: signed in, {} days left", a.host, left / (24 * 60))
                        } else {
                            format!("{}: signed in, {}h {}m left", a.host, left / 60, left % 60)
                        }
                    }
                    None => format!("{}: signed in", a.host),
                })
                .collect();
            format!("{intro}\n\n{}", lines.join("\n"))
        }
    }
}

/// A `UserAction` for the Cloudflare Access rows: "Sign in" primary once an
/// app is listed.
fn record_cloudflare_action(cx: &mut App, action: &str, any_app: bool, source: crate::ui::journey::Source) {
    let entry = |id: &str, label: &str, primary: bool| tod_journey::PresentedAction {
        id: id.to_string(),
        label: label.to_string(),
        primary,
        disabled: false,
    };
    let presented = tod_journey::Presented {
        actions: vec![
            entry("cloudflare_app", "Cloudflare Access app", false),
            entry("cloudflare_sign_in", "Sign in", any_app),
        ],
        focused: Some(action.to_string()),
        notices: Vec::new(),
    };
    crate::ui::journey::record_action(
        cx,
        tod_store::conversation::Focus::Project,
        action,
        source,
        "settings_cloud_sandboxes",
        presented,
    );
}

/// The Claude subscription rows, for the journey's `Presented` snapshot.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClaudeRow {
    Token,
    GetToken,
    Clear,
}

fn record_claude_action(cx: &mut App, action: &str, row: ClaudeRow, token_set: bool) {
    record_claude_action_from(cx, action, row, token_set, crate::ui::journey::Source::Keyboard);
}

/// A `UserAction` for the Claude subscription rows, with what was on screen:
/// the token field and both buttons, "Get a token" primary while no token is
/// set, Clear disabled then.
fn record_claude_action_from(
    cx: &mut App,
    action: &str,
    row: ClaudeRow,
    token_set: bool,
    source: crate::ui::journey::Source,
) {
    let entry = |id: &str, label: &str, primary: bool, disabled: bool| tod_journey::PresentedAction {
        id: id.to_string(),
        label: label.to_string(),
        primary,
        disabled,
    };
    let focused = match row {
        ClaudeRow::Token => "claude_token_save",
        ClaudeRow::GetToken => "claude_token_get",
        ClaudeRow::Clear => "claude_token_clear",
    };
    let presented = tod_journey::Presented {
        actions: vec![
            entry("claude_token_save", "Claude subscription", false, false),
            entry("claude_token_get", "Get a token", !token_set, false),
            entry("claude_token_clear", "Clear", false, !token_set),
        ],
        focused: Some(focused.to_string()),
        notices: Vec::new(),
    };
    crate::ui::journey::record_action(
        cx,
        tod_store::conversation::Focus::Project,
        action,
        source,
        "settings_cloud_sandboxes",
        presented,
    );
}

/// A row with one button (the Claude subscription's "Get a token" and
/// "Clear"): Enter on the row, or a click on the button, runs `on_click`.
#[allow(clippy::too_many_arguments)]
fn claude_button_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    field: SettingField,
    label: &'static str,
    help: impl Into<SharedString>,
    primary: bool,
    disabled: bool,
    theme: &gpui_component::Theme,
    on_click: impl Fn(&mut SettingsView, &mut Context<SettingsView>) + 'static,
) -> impl IntoElement {
    let selected = view.field_selected(field);
    let button = Button::new(SharedString::from(format!("{}-button", field.id())))
        .label(label)
        .disabled(disabled)
        .tab_stop(false)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.focus_region = SettingsFocus::Panel;
            this.focus_handle.focus(window, cx);
            on_click(this, cx);
        }));
    h_flex()
        .w_full()
        .gap_4()
        .px_3()
        .py_3()
        .rounded_md()
        .items_center()
        .when(selected, |el| {
            el.bg(theme.list_active)
                .border_1()
                .border_color(theme.list_active_border)
        })
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(select_field_listener(field)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(theme.muted_foreground)
                .whitespace_normal()
                .child(help.into()),
        )
        .child(if primary { button.primary() } else { button })
}

fn check_sandbox_sign_in(root: &std::path::Path) -> Result<SharedString, SharedString> {
    let (workspace, _) = tod_store::fleet::sandbox::account_settings(root);
    if workspace.trim().is_empty() {
        return Ok("Saved. Set the workspace to sign in.".into());
    }
    match tod_store::fleet::sandbox::check_sign_in(root) {
        Ok(count) => Ok(format!(
            "Signed in to {workspace}: {count} sandbox{} there.",
            if count == 1 { "" } else { "es" }
        )
        .into()),
        Err(err) => Err(format!("Saved, but signing in failed: {err:#}").into()),
    }
}

fn catalog_strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::SettingsView;

    #[test]
    fn milestone_states_valid_accepts_known_lifecycle_states() {
        let states = vec!["active".to_string(), "review".to_string()];
        assert!(SettingsView::milestone_states_valid(&states));
    }

    #[test]
    fn milestone_states_valid_rejects_unknown_state() {
        let states = vec!["active".to_string(), "not-a-real-state".to_string()];
        assert!(!SettingsView::milestone_states_valid(&states));
    }

    #[test]
    fn milestone_states_valid_accepts_empty_list() {
        assert!(SettingsView::milestone_states_valid(&[]));
    }
}


impl HasAppNav for SettingsView {
    fn app_nav_mut(&mut self) -> &mut AppNavMenu {
        &mut self.app_nav
    }

    fn app_nav_current(&self) -> Option<AppDestination> {
        Some(AppDestination::Settings)
    }

    fn app_nav_fallback_focus(&self) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.pending_launch_select_sync {
            self.sync_agent_selects(window, cx);
            self.pending_launch_select_sync = false;
        }
        self.reconcile_text_focus(window, cx);

        let theme = cx.theme().clone();
        let focus = self.focus_handle.clone();
        let border = theme.border;
        let muted = theme.muted_foreground;

        let root = v_flex()
            .size_full()
            .bg(theme.background)
            .key_context(SETTINGS_CONTEXT)
            .track_focus(&focus)
            .on_action(cx.listener(|this, _: &SettingsSectionPrev, window, cx| {
                this.move_section(-1, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsSectionNext, window, cx| {
                this.move_section(1, window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsNavUp, window, cx| {
                this.navigate_up(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsNavDown, window, cx| {
                this.navigate_down(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsFocusSidebar, window, cx| {
                this.focus_sidebar(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsFocusPanel, window, cx| {
                this.focus_panel(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsDecrease, _, cx| {
                this.adjust_selected(-1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsIncrease, _, cx| {
                this.adjust_selected(1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsActivate, window, cx| {
                this.activate_selected(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsEscape, window, cx| {
                if key_context::focus_in_menu(window, SETTINGS_CONTEXT) {
                    cx.propagate();
                    return;
                }
                this.handle_escape(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &ListArrowUp, window, cx| {
                if this.move_agent_select_highlight(-1, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &ListArrowDown, window, cx| {
                if this.move_agent_select_highlight(1, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(self.render_app_nav(window, cx)),
            )
            .child(
                div().flex_1().min_h_0().min_w_0().overflow_hidden().child(
                    h_resizable("settings-columns")
                        .child(
                            resizable_panel()
                                .size(px(SIDEBAR_WIDTH))
                                .size_range(px(SIDEBAR_MIN)..Pixels::MAX)
                                .child(self.render_section_sidebar(cx, &theme)),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(PANEL_MIN)..Pixels::MAX)
                                .child(self.render_section_panel(window, cx, &theme)),
                        ),
                ),
            )
            .child(
                h_flex()
                    .items_center()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(border)
                    .child(div().text_xs().text_color(muted).child(
                        "←→ sidebar/fields · ↑↓ move · −/= adjust · Enter/Space activate · Enter/Esc exit edit",
                    )),
            );

        self.bind_app_nav_toggle(root, cx)
    }
}

impl SettingsView {
    fn render_section_sidebar(
        &self,
        cx: &mut Context<Self>,
        theme: &gpui_component::Theme,
    ) -> impl IntoElement {
        let sidebar_focused = self.focus_region == SettingsFocus::Sidebar;
        v_flex()
            .h_full()
            .min_w_0()
            .bg(theme.sidebar)
            .py_2()
            .when(sidebar_focused, |el| {
                el.border_r_2().border_color(theme.list_active_border)
            })
            .children(SECTIONS.iter().map(|section| {
                let selected = self.active_section == *section;
                let focused = self.section_focused(*section);
                Button::new(SharedString::from(format!(
                    "settings-section-{}",
                    section.id()
                )))
                .label(section.label())
                .ghost()
                .w_full()
                .selected(selected || focused)
                .tab_stop(false)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.activate_section(*section, window, cx);
                }))
                .into_any_element()
            }))
    }

    fn render_section_panel(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        theme: &gpui_component::Theme,
    ) -> impl IntoElement {
        v_flex()
            .flex_1()
            .min_w_0()
            .overflow_y_scrollbar()
            .p_6()
            .gap_4()
            .child(
                div()
                    .text_lg()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child(self.active_section.label()),
            )
            .child(self.render_active_section(window, cx, theme))
    }

    fn render_active_section(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        theme: &gpui_component::Theme,
    ) -> impl IntoElement {
        match self.active_section {
            SettingsSection::Agents => {
                let mut rows = v_flex().gap_1().child(provider_order_editor(cx, self, theme));
                for role in AgentRole::ALL {
                    rows = rows.child(agent_role_row(cx, self, role, theme));
                }
                rows = rows.child(claude_adapter_row(window, cx, self, theme));
                rows = rows.child(stepper_row(
                    cx,
                    self,
                    SettingField::MaxParallelSessions,
                    self.settings.max_parallel_agent_sessions.to_string(),
                    "Parallel agent sessions",
                    "Most agent sessions a batch job runs at once, such as checking incoming changes on several nodes. Default 4.",
                    theme,
                    |this, _, cx| this.step_max_parallel_sessions(-1, cx),
                    |this, _, cx| this.step_max_parallel_sessions(1, cx),
                ));
                rows.into_any_element()
            }
            SettingsSection::AgentContext => v_flex()
                .gap_1()
                .child(stepper_row(
                    cx,
                    self,
                    SettingField::ContextBudget,
                    self.settings
                        .interview_context
                        .context_budget_tokens
                        .to_string(),
                    "Context budget (tokens)",
                    "An agent conversation starts a fresh session when its estimated context passes this. Default 100000.",
                    theme,
                    |this, _, cx| this.step_context_budget(-1, cx),
                    |this, _, cx| this.step_context_budget(1, cx),
                ))
                .into_any_element(),
            SettingsSection::Workspaces => v_flex()
                .gap_1()
                .child(cycle_row(
                    cx,
                    self,
                    SettingField::WorktreeBackend,
                    Self::worktree_backend_label(self.settings.worktree_backend),
                    "Worktree backend",
                    "How agent workspaces are provisioned: Treehouse with optional Git fallback (default), Treehouse only, or Git worktree only.",
                    theme,
                    |this, _, cx| this.cycle_worktree_backend(-1, cx),
                    |this, _, cx| this.cycle_worktree_backend(1, cx),
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::TreehouseExecutable,
                    "Treehouse executable",
                    "The Treehouse program tod runs for worktree pools. A bare name is looked up on PATH; empty uses \"treehouse\".",
                    &self.treehouse_executable_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::TreehouseWorktreesRoot,
                    "Treehouse worktrees root",
                    "Parent directory for Treehouse worktree pools (TREEHOUSE_WORKTREES). Empty uses TREEHOUSE_HOME ({data_root}/treehouse).",
                    &self.treehouse_worktrees_root_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::BranchTemplate,
                    "Branch name",
                    match &self.branch_template_error {
                        Some(why) => format!("Not saved: {why}."),
                        None => branch_template_help(),
                    },
                    &self.branch_template_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::TerminalProgram,
                    "Terminal program",
                    default_terminal_hint(),
                    &self.terminal_program_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::VisualDesignBrowser,
                    "Design browser",
                    "Path of the browser the visual-design window opens in (Chrome). Empty finds Chrome automatically.",
                    &self.visual_design_browser_input,
                    theme,
                ))
                .into_any_element(),
            SettingsSection::CloudSandboxes => v_flex()
                .gap_1()
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxWorkspace,
                    "Blaxel workspace",
                    "The Blaxel workspace nodes' cloud sandboxes live in. A team shares one workspace, and each person signs in as themselves. Empty turns cloud sandboxes off.",
                    &self.sandbox_workspace_input,
                    theme,
                ))
                .child(cycle_row(
                    cx,
                    self,
                    SettingField::SandboxSignIn,
                    match self.sandbox_auth {
                        tod_store::fleet::sandbox::AuthMode::ApiKey => "API key",
                        tod_store::fleet::sandbox::AuthMode::Bl => "bl login",
                    },
                    "Sign in with",
                    "An API key needs nothing else installed: create one in the Blaxel console and paste it below. `bl login` signs you in through the Blaxel CLI in a browser; its tokens are short-lived and no key is stored.",
                    theme,
                    |this, _, cx| this.cycle_sandbox_sign_in(cx),
                    |this, _, cx| this.cycle_sandbox_sign_in(cx),
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxApiKey,
                    "API key",
                    match self.sandbox_has_key {
                        Some(true) => "A key is stored, in the OS keyring (else an encrypted file), where agents cannot read it. Paste a new one to replace it.",
                        Some(false) => "No key is stored. A key pasted here is kept in the OS keyring (else an encrypted file), where agents cannot read it, and is used to sign in.",
                        None => "Kept in the OS keyring (else an encrypted file), where agents cannot read it.",
                    },
                    &self.sandbox_key_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxDefaultImage,
                    "Default image",
                    "What a new sandbox starts from unless the Files capability names another image. A baked image (`tod-sandbox bake`) is ready in seconds. Any other image is set up the first time, which takes a minute or more.",
                    &self.sandbox_image_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxGitName,
                    "Git name",
                    "The author name on commits made in your cloud sandboxes (`git config user.name`). It started as this machine's git config and is kept in your database, so a sandbox replaced while the app is closed still uses it.",
                    &self.git_name_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxGitEmail,
                    "Git email",
                    "The author email on those commits (`git config user.email`).",
                    &self.git_email_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxCommandRedirects,
                    "Command redirects",
                    "Commands agents in your cloud sandboxes are turned away from, each with what to run instead: `db-query=/usr/local/bin/db-query; other=/path`. A project's own scripts and skills may name a command that cannot work in a sandbox; this overrides them without the project knowing, and is set up in the sandbox's user-level Claude settings. It reaches only sandboxes made from a refreshed golden.",
                    &self.command_redirects_input,
                    theme,
                ))
                .child(claude_button_row(
                    cx,
                    self,
                    SettingField::SandboxGoldenRefresh,
                    if self.golden_refresh_running { "Refreshing…" } else { "Refresh golden sandboxes" },
                    "Makes each repository's golden sandbox again so new sandboxes get what changed here. Sandboxes already made keep their golden's copy; a node's own sandbox catches up the next time it is idle at launch.",
                    self.golden_refresh_offered,
                    self.golden_refresh_running || !self.goldens_exist,
                    theme,
                    |this, cx| this.refresh_goldens(cx),
                ))
                .when_some(self.golden_refresh_status.clone(), |el, status| {
                    let (color, text) = match status {
                        Ok(text) => (theme.muted_foreground, text),
                        Err(text) => (theme.danger, text),
                    };
                    el.child(
                        div()
                            .px_3()
                            .text_sm()
                            .text_color(color)
                            .child(crate::ui::selectable_text::selectable_text(
                                "settings-golden-refresh-status",
                                text,
                                window,
                                cx,
                            )),
                    )
                })
                .when_some(self.sandbox_status.clone(), |el, status| {
                    let (color, text) = match status {
                        Ok(text) => (theme.muted_foreground, text),
                        Err(text) => (theme.danger, text),
                    };
                    el.child(
                        div()
                            .px_3()
                            .text_sm()
                            .text_color(color)
                            .child(crate::ui::selectable_text::selectable_text(
                                "settings-sandbox-status",
                                text,
                                window,
                                cx,
                            )),
                    )
                })
                .child(claude_button_row(
                    cx,
                    self,
                    SettingField::SandboxCodexCachedSignIn,
                    if self.codex_cached_sign_in { "Stop using this computer’s Codex sign-in" } else { "Use this computer’s Codex sign-in" },
                    "Copies the current ChatGPT access credential to each new Blaxel node VM after creation. Golden sandboxes and dev containers use their own setup.",
                    false,
                    self.codex_key_busy,
                    theme,
                    |this, cx| this.toggle_codex_cached_sign_in(cx),
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxCodexSubscription,
                    "Codex ChatGPT subscription",
                    if self.codex_cached_sign_in {
                        "This computer’s cached sign-in takes precedence while enabled."
                    } else if self.codex_subscription_set {
                        "Stored. Replace it with a Codex personal access token for the same ChatGPT workspace to rotate it."
                    } else {
                        "Paste a Codex personal access token issued by your ChatGPT workspace. It takes precedence over a stored Codex API key."
                    },
                    &self.codex_subscription_input,
                    theme,
                ))
                .child(claude_button_row(
                    cx,
                    self,
                    SettingField::SandboxCodexSubscriptionClear,
                    "Clear Codex subscription token",
                    if self.codex_key_set {
                        "Clears the subscription token. Future launches use the configured OpenAI API project."
                    } else {
                        "Clears the subscription token from TOD and its cloud proxies."
                    },
                    false,
                    !self.can_clear_codex_credential(true),
                    theme,
                    |this, cx| this.change_codex_credential(true, None, cx),
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxCodexKey,
                    "Codex API key",
                    if self.codex_key_set {
                        "Stored. Enter a replacement to rotate it on existing cloud VMs. Usage is billed to the OpenAI API project."
                    } else {
                        "Optional. Uses the cloud proxy and bills the OpenAI API project. Device sign-in is available for ChatGPT subscriptions."
                    },
                    &self.codex_key_input,
                    theme,
                ))
                .child(claude_button_row(
                    cx,
                    self,
                    SettingField::SandboxCodexClear,
                    "Clear Codex key",
                    "Removes the managed key from TOD and its cloud proxies.",
                    false,
                    !self.can_clear_codex_credential(false),
                    theme,
                    |this, cx| this.change_codex_credential(false, None, cx),
                ))
                .when_some(self.codex_key_status.clone(), |el, status| {
                    let (color, text) = match status {
                        Ok(text) => (theme.muted_foreground, text),
                        Err(text) => (theme.danger, text),
                    };
                    el.child(div().px_3().text_sm().text_color(color).child(text))
                })
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxClaudeToken,
                    "Claude subscription",
                    claude_token_help(self.claude_token_backend),
                    &self.claude_token_input,
                    theme,
                ))
                .child(claude_button_row(
                    cx,
                    self,
                    SettingField::SandboxClaudeGetToken,
                    "Get a token",
                    "Opens a terminal running `claude setup-token` (Claude Code must be installed here). Sign in in the browser it opens; it prints a long-lived token (sk-ant-oat01-…). Paste that above. Once per machine, not per sandbox.",
                    !self.claude_token_is_set(),
                    false,
                    theme,
                    |this, cx| this.get_claude_token(crate::ui::journey::Source::Click, cx),
                ))
                .child(claude_button_row(
                    cx,
                    self,
                    SettingField::SandboxClaudeClear,
                    "Clear",
                    "Forgets the stored token. Nodes already running keep the one their sandbox was created with.",
                    false,
                    !self.claude_token_is_set(),
                    theme,
                    |this, cx| this.clear_claude_token(crate::ui::journey::Source::Click, cx),
                ))
                .when_some(self.claude_status.clone(), |el, status| {
                    let (color, text) = match status {
                        Ok(text) => (theme.muted_foreground, text),
                        Err(text) => (theme.danger, text),
                    };
                    el.child(
                        div()
                            .px_3()
                            .text_sm()
                            .text_color(color)
                            .child(crate::ui::selectable_text::selectable_text(
                                "settings-claude-status",
                                text,
                                window,
                                cx,
                            )),
                    )
                })
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::SandboxCloudflareApp,
                    "Cloudflare Access: add an app",
                    "The URL of a site behind Cloudflare Access; Enter signs in to it.",
                    &self.cloudflare_app_input,
                    theme,
                ))
                .child(claude_button_row(
                    cx,
                    self,
                    SettingField::SandboxCloudflareSignIn,
                    if self.cloudflare_busy { "Signing in…" } else { "Sign in" },
                    cloudflare_help(&self.cloudflare_apps),
                    self.cloudflare_apps.as_ref().is_some_and(|a| !a.is_empty()),
                    self.cloudflare_busy,
                    theme,
                    |this, cx| this.sign_in_cloudflare(Vec::new(), crate::ui::journey::Source::Click, cx),
                ))
                .when_some(self.cloudflare_status.clone(), |el, status| {
                    let (color, text) = match status {
                        Ok(text) => (theme.muted_foreground, text),
                        Err(text) => (theme.danger, text),
                    };
                    el.child(
                        div()
                            .px_3()
                            .text_sm()
                            .text_color(color)
                            .child(crate::ui::selectable_text::selectable_text(
                                "settings-cloudflare-status",
                                text,
                                window,
                                cx,
                            )),
                    )
                })
                .into_any_element(),
            SettingsSection::Advanced => {
                use tod_store::settings::{
                    DEFAULT_AGENT_IDLE_SECS, DEFAULT_TERMINAL_PARK_SECS, DEFAULT_ZED_PARK_SECS,
                };
                let idle = &self.settings.sandbox_idle;
                let secs = |secs: u64| {
                    if secs == 0 { "never".to_string() } else { format!("{secs} s") }
                };
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .px_3()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .whitespace_normal()
                            .child("A cloud sandbox stays awake while any connection to it is open, and goes to standby about 14 s after the last one closes. These set how long an idle connection stays open. Reopening one takes about 0.1 s while the sandbox is awake, and about 0.5 s once it is in standby. Changes apply to connections opened afterward."),
                    )
                    .child(stepper_row(
                        cx,
                        self,
                        SettingField::SandboxTerminalPark,
                        secs(idle.terminal_park_secs),
                        "Sandbox terminal idle",
                        format!("A terminal with no input, no output, and no running command closes its connection after this long. A running command keeps it open. Default {DEFAULT_TERMINAL_PARK_SECS} s."),
                        theme,
                        |this, _, cx| this.step_sandbox_idle(|i| &mut i.terminal_park_secs, "sandbox_idle.terminal_park_secs", -1, cx),
                        |this, _, cx| this.step_sandbox_idle(|i| &mut i.terminal_park_secs, "sandbox_idle.terminal_park_secs", 1, cx),
                    ))
                    .child(stepper_row(
                        cx,
                        self,
                        SettingField::SandboxZedPark,
                        secs(idle.zed_park_secs),
                        "Sandbox Zed idle",
                        format!("Zed's connection closes after this long with nothing sent either way. While it is closed, what the sandbox sends on its own, such as new diagnostics, waits for Zed's next request. Default {DEFAULT_ZED_PARK_SECS} s."),
                        theme,
                        |this, _, cx| this.step_sandbox_idle(|i| &mut i.zed_park_secs, "sandbox_idle.zed_park_secs", -1, cx),
                        |this, _, cx| this.step_sandbox_idle(|i| &mut i.zed_park_secs, "sandbox_idle.zed_park_secs", 1, cx),
                    ))
                    .child(stepper_row(
                        cx,
                        self,
                        SettingField::SandboxAgentIdle,
                        secs(idle.agent_idle_secs),
                        "Sandbox agent idle",
                        format!("An agent's connection closes after this long between turns. The agent keeps running, and the next turn reconnects. Default {DEFAULT_AGENT_IDLE_SECS} s."),
                        theme,
                        |this, _, cx| this.step_sandbox_idle(|i| &mut i.agent_idle_secs, "sandbox_idle.agent_idle_secs", -1, cx),
                        |this, _, cx| this.step_sandbox_idle(|i| &mut i.agent_idle_secs, "sandbox_idle.agent_idle_secs", 1, cx),
                    ))
                    .into_any_element()
            }
            SettingsSection::Logging => v_flex()
                .gap_1()
                .child(read_only_row(
                    window,
                    cx,
                    self,
                    "log-dir-path",
                    "Log directory",
                    self.log_dir_display.clone(),
                    theme,
                ))
                .child(cycle_row(
                    cx,
                    self,
                    SettingField::LogLevel,
                    self.settings.log_level.to_string(),
                    "Log verbosity",
                    "Minimum diagnostic log level (error, info, debug, trace). Default is info.",
                    theme,
                    |this, _, cx| this.step_log_level(-1, cx),
                    |this, _, cx| this.step_log_level(1, cx),
                ))
                .child(stepper_row(
                    cx,
                    self,
                    SettingField::LogMaxSize,
                    format!("{} KB", self.settings.log_max_size_kb),
                    "Max log storage (KB)",
                    format!(
                        "Maximum on-disk diagnostic log size in kilobytes ({MIN_LOG_MAX_SIZE_KB}–{MAX_LOG_MAX_SIZE_KB}). Default 51200 KB."
                    ),
                    theme,
                    |this, _, cx| this.step_log_max_size(-1024, cx),
                    |this, _, cx| this.step_log_max_size(1024, cx),
                ))
                .into_any_element(),
            SettingsSection::SelfImprovement => self.self_improvement.clone().into_any_element(),
            SettingsSection::Databases => self.databases_editor.clone().into_any_element(),
            SettingsSection::OrchestratorGithub => {
                self.orchestrator_github_editor.clone().into_any_element()
            }
            SettingsSection::EnvironmentPresets => self.presets_editor.clone().into_any_element(),
            SettingsSection::Lifecycle => v_flex()
                .gap_1()
                .child(toggle_row(
                    cx,
                    self,
                    SettingField::LifecycleIndependentEvaluation,
                    self.settings.lifecycle.independent_evaluation,
                    false,
                    "Require independent evaluation for lifecycle transitions",
                    "A fresh agent session, separate from the one that did the phase's work, judges whether each phase is done. It cannot edit; it sends fixes back to the phase agent.",
                    theme,
                    |this, cx| this.toggle_lifecycle_independent_evaluation(cx),
                ))
                .child(toggle_row(
                    cx,
                    self,
                    SettingField::LifecycleTriage,
                    self.settings.lifecycle.triage,
                    false,
                    "Triage requests before they reach you",
                    "A small agent session reads each judgment request an agent files and answers it, converts it or hands it to you with a short brief. Off: those requests come to you as the agent asked them. Default on.",
                    theme,
                    |this, cx| this.toggle_lifecycle_triage(cx),
                ))
                .child(stepper_row(
                    cx,
                    self,
                    SettingField::LifecycleReviewRoundLimit,
                    self.settings.lifecycle.review_round_limit.to_string(),
                    "Review rounds before stopping",
                    "The most review-and-fix rounds one stay in review runs before the run stops and asks you. Running the node again starts a fresh set. Default 5.",
                    theme,
                    |this, _, cx| this.step_lifecycle_review_round_limit(-1, cx),
                    |this, _, cx| this.step_lifecycle_review_round_limit(1, cx),
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::LifecycleRepoProfiles,
                    "How repositories ship",
                    match &self.repo_profiles_error {
                        Some(why) => format!("Not saved: {why}."),
                        None => "Comma-separated owner/repo=profile (also owner/* or *); the first match wins. release: wait for a published release naming the pull request. deploy: wait for a successful deploy.yaml run that includes it. merge: merging is shipping. Cofactr/ui defaults to deploy, and other repositories default to release.".to_string(),
                    },
                    &self.repo_profiles_input,
                    theme,
                ))
                .child(text_input_row(
                    cx,
                    self,
                    SettingField::PrReviewBots,
                    "Review bots to wait for",
                    match &self.pr_review_bots_error {
                        Some(why) => format!("Not saved: {why}."),
                        None => "Comma-separated name=minimum score (1 to 5), like greptile=4. In pr_draft and pr_review a pull request waits for the bot's review of its current head, and a score below the minimum is work for the PR agent. tod never asks the bot to review: that is your project's skill.".to_string(),
                    },
                    &self.pr_review_bots_input,
                    theme,
                ))
                .into_any_element(),
            SettingsSection::Journeys => {
                let journeys = &self.settings.journeys;
                let relay_valid = self.relay_code_valid();
                let mut rows = v_flex()
                    .gap_1()
                    .child(journeys_warning_callout(JOURNEYS_WARNING, theme))
                    .child(toggle_row(
                        cx,
                        self,
                        SettingField::JourneysRecord,
                        journeys.record,
                        false,
                        "Record journeys on this computer",
                        "Track what happens and keep it on this computer's disk, for local analysis. Nothing leaves this computer unless sending is also on. While off, nothing new is recorded (journeys already stored stay) and sending is unavailable.",
                        theme,
                        |this, cx| this.toggle_journeys_record(cx),
                    ))
                    .child(toggle_row(
                        cx,
                        self,
                        SettingField::JourneysSend,
                        journeys.send,
                        !relay_valid || !journeys.record,
                        "Send journeys to development",
                        "While off, journeys are still recorded locally but nothing leaves this computer. Requires recording and a valid relay code below.",
                        theme,
                        |this, cx| this.toggle_journeys_send(cx),
                    ))
                    .child(journeys_include_transcripts_row(cx, self, theme));
                rows = rows
                    .child(relay_code_row(
                        cx,
                        self,
                        &self.relay_code_input,
                        theme,
                    ))
                    .child(journeys_send_test_row(cx, self, theme))
                    .child(text_input_row(
                        cx,
                        self,
                        SettingField::JourneysMilestoneStates,
                        "Milestone states",
                        "Comma-separated lifecycle states that trigger a milestone bundle. Default: active, verifying, review, approved, done.",
                        &self.milestone_states_input,
                        theme,
                    ))
                    .child(stepper_row(
                        cx,
                        self,
                        SettingField::JourneysStorageCap,
                        format!(
                            "{} used / {} MB",
                            match &self.journeys_storage_bytes {
                                Ok(bytes) => format_storage(*bytes),
                                Err(err) => format!("unknown ({err})"),
                            },
                            journeys.storage_cap_mb
                        ),
                        "Journey storage cap",
                        "Total on-disk cap across every journey before the oldest are pruned. Default 1024 MB.",
                        theme,
                        |this, _, cx| this.step_journeys_storage_cap(-64, cx),
                        |this, _, cx| this.step_journeys_storage_cap(64, cx),
                    ));
                if let Some(err) = tod_core::journey::worker_last_error() {
                    rows = rows.child(
                        div()
                            .px_3()
                            .text_sm()
                            .text_color(theme.danger)
                            .whitespace_normal()
                            .child(format!("Last delivery error: {err}")),
                    );
                }
                rows.into_any_element()
            }
        }
    }
}

/// Bytes as MB (one decimal), or KB below a tenth of a MB.
fn format_storage(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 100 * 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / MB)
    }
}

fn select_field_listener(
    field: SettingField,
) -> impl Fn(&mut SettingsView, &gpui::MouseDownEvent, &mut Window, &mut Context<SettingsView>) {
    move |this, _, window, cx| {
        if let Some(index) = this
            .active_section
            .fields()
            .iter()
            .position(|candidate| *candidate == field)
        {
            this.selected_field_index = index;
        }
        this.focus_region = SettingsFocus::Panel;
        this.focus_handle.focus(window, cx);
        cx.notify();
    }
}

fn stepper_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    field: SettingField,
    value: impl Into<SharedString>,
    label: impl Into<SharedString>,
    help: impl Into<SharedString>,
    theme: &gpui_component::Theme,
    on_dec: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
    on_inc: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> impl IntoElement {
    let selected = view.field_selected(field);
    let id = field.id();
    let value = value.into();
    let label = label.into();
    let help = help.into();

    h_flex()
        .w_full()
        .gap_4()
        .px_3()
        .py_3()
        .rounded_md()
        .items_start()
        .when(selected, |el| {
            el.bg(theme.list_active)
                .border_1()
                .border_color(theme.list_active_border)
        })
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(select_field_listener(field)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(label),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(help),
                ),
        )
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .flex_shrink_0()
                .child(
                    Button::new(SharedString::from(format!("{id}-dec")))
                        .label("−")
                        .w(px(36.))
                        .tab_stop(false)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.focus_region = SettingsFocus::Panel;
                            this.focus_handle.focus(window, cx);
                            on_dec(this, window, cx);
                        })),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-value")))
                        .min_w(px(48.))
                        .px_2()
                        .py_1p5()
                        .text_sm()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .text_center()
                        .child(value),
                )
                .child(
                    Button::new(SharedString::from(format!("{id}-inc")))
                        .label("+")
                        .w(px(36.))
                        .tab_stop(false)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.focus_region = SettingsFocus::Panel;
                            this.focus_handle.focus(window, cx);
                            on_inc(this, window, cx);
                        })),
                ),
        )
}

fn cycle_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    field: SettingField,
    value: impl Into<SharedString>,
    label: impl Into<SharedString>,
    help: impl Into<SharedString>,
    theme: &gpui_component::Theme,
    on_dec: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
    on_inc: impl Fn(&mut SettingsView, &mut Window, &mut Context<SettingsView>) + 'static,
) -> impl IntoElement {
    stepper_row(cx, view, field, value, label, help, theme, on_dec, on_inc)
}

const AGENT_ROLE_LABEL_WIDTH: f32 = 130.0;
const AGENT_PLATFORM_SELECT_WIDTH: f32 = 110.0;
const AGENT_LAUNCH_SELECT_WIDTH: f32 = 160.0;

fn provider_order_editor(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    let order = view.provider_order();
    let configured = view.settings.agent_provider_order.is_some();
    let mut rows = v_flex()
        .gap_2()
        .px_3()
        .py_3()
        .child(div().text_sm().font_semibold().child("Provider order"))
        .child(div().text_sm().text_color(theme.muted_foreground).child(
            "TOD tries enabled providers from top to bottom as usage limits are reached. Remove a provider to keep TOD from using it.",
        ));
    if order.is_empty() {
        rows = rows.child(div().text_sm().child("Agent turns are disabled until you add a provider."));
    }
    for (index, provider) in order.iter().copied().enumerate() {
        let mut row = h_flex()
            .gap_1()
            .items_center()
            .child(div().flex_1().text_sm().child(provider.label()));
        for (delta, label) in [(-1, "Move up"), (1, "Move down")] {
            let target = index.checked_add_signed(delta).filter(|target| *target < order.len());
            row = row.child(
                Button::new(SharedString::from(format!("provider-{index}-{delta}")))
                    .label(label)
                    .disabled(target.is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut order = this.provider_order();
                        if let Some(index) = order.iter().position(|entry| *entry == provider)
                            && let Some(target) = index.checked_add_signed(delta).filter(|target| *target < order.len())
                        {
                            order.swap(index, target);
                            this.save_provider_order(order, cx);
                        }
                    })),
            );
        }
        rows = rows.child(row.child(
            Button::new(SharedString::from(format!("provider-{index}-remove")))
                .label("Remove")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut order = this.provider_order();
                    order.retain(|entry| *entry != provider);
                    this.save_provider_order(order, cx);
                })),
        ));
    }
    let mut actions = h_flex().gap_2();
    for provider in ORDERABLE_PROVIDERS {
        if !order.contains(&provider) {
            actions = actions.child(
                Button::new(SharedString::from(format!("add-provider-{}", provider.label())))
                    .label(SharedString::from(format!("Add {}", provider.label())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut order = this.provider_order();
                        if !order.contains(&provider) {
                            order.push(provider);
                            this.save_provider_order(order, cx);
                        }
                    })),
            );
        }
    }
    if !configured {
        actions = actions.child(Button::new("enable-provider-order").label("Use this order")
            .on_click(cx.listener(|this, _, _, cx| this.save_provider_order(this.provider_order(), cx))));
    }
    rows.child(actions).when_some(view.provider_order_status.clone(), |rows, status| {
        rows.child(div().text_sm().whitespace_normal().child(status))
    }).child(
        div().text_sm().text_color(theme.muted_foreground).child(if configured {
            "The agent settings below supply model and effort preferences. TOD translates them when it changes providers."
        } else {
            "Apply the order to both agent roles by using it or editing the list."
        }),
    )
}

/// One line per agent role: label, then platform / model / effort.
fn agent_role_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    role: AgentRole,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    let field = SettingField::Agent(role);
    let row_selected = view.field_selected(field);
    let selects = view.agent_selects(role);
    h_flex()
        .w_full()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_md()
        .items_center()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(select_field_listener(field)),
        )
        .child(
            div()
                .w(px(AGENT_ROLE_LABEL_WIDTH))
                .flex_shrink_0()
                .text_sm()
                .font_semibold()
                .text_color(theme.foreground)
                .child(role.label()),
        )
        .child(select_control(
            &selects.platform,
            if view.settings.agent_provider_order.is_some() { "Model catalog" } else { "Platform" },
            AGENT_PLATFORM_SELECT_WIDTH,
            row_selected && view.selected_agent_column == 0,
            theme,
        ))
        .child(select_control(
            &selects.model,
            "Model",
            AGENT_LAUNCH_SELECT_WIDTH,
            row_selected && view.selected_agent_column == 1,
            theme,
        ))
        .child(select_control(
            &selects.effort,
            "Effort",
            AGENT_LAUNCH_SELECT_WIDTH,
            row_selected && view.selected_agent_column == 2,
            theme,
        ))
}

fn select_control(
    select: &Entity<SelectState<Vec<String>>>,
    placeholder: &'static str,
    width: f32,
    selected: bool,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    div()
        .w(px(width))
        .flex_shrink_0()
        .rounded_md()
        .when(selected, |el| {
            el.border_1().border_color(theme.list_active_border)
        })
        .child(
            Select::new(select)
                .placeholder(placeholder)
                .search_placeholder("Filter…")
                .menu_width(px(width)),
        )
}

fn text_input_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    field: SettingField,
    label: impl Into<SharedString>,
    help: impl Into<SharedString>,
    input: &Entity<InputState>,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    let selected = view.field_selected(field);
    let editing = view.field_editing(field);
    let label = label.into();
    let help = help.into();

    v_flex()
        .w_full()
        .gap_2()
        .px_3()
        .py_3()
        .rounded_md()
        .cursor_text()
        .when(selected, |el| {
            el.bg(theme.list_active)
                .border_1()
                .border_color(theme.list_active_border)
        })
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |this, _, window, cx| {
                this.enter_text_edit(field, window, cx);
                // The row's input is focused (now, or next frame): the
                // view's own click-to-focus must not take it back.
                window.prevent_default();
            }),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(label),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(help),
                ),
        )
        .child(
            Input::new(input)
                .disabled(!editing)
                .focus_bordered(editing)
                .w_full(),
        )
}

/// An On/Off row (spec §9.1, implementation plan step 8d): unlike
/// `cycle_row`/`stepper_row` (which step through an ordered list with
/// `-`/`=`), this has exactly two states and is flipped by Enter, Space, or a
/// click on the pill — `-`/`=` also flip it, via `adjust_selected`, so the
/// keyboard story matches every other row. `disabled` greys the row out and
/// makes the toggle a no-op (the caller's `on_toggle` is expected to already
/// guard the transition, e.g. `toggle_journeys_send`; this only affects
/// rendering and the mouse click here).
#[allow(clippy::too_many_arguments)]
fn toggle_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    field: SettingField,
    value: bool,
    disabled: bool,
    label: impl Into<SharedString>,
    help: impl Into<SharedString>,
    theme: &gpui_component::Theme,
    on_toggle: impl Fn(&mut SettingsView, &mut Context<SettingsView>) + 'static,
) -> impl IntoElement {
    let selected = view.field_selected(field);
    let id = field.id();
    let label = label.into();
    let help = help.into();

    h_flex()
        .w_full()
        .gap_4()
        .px_3()
        .py_3()
        .rounded_md()
        .items_start()
        .when(disabled, |el| el.opacity(0.5))
        .when(selected, |el| {
            el.bg(theme.list_active)
                .border_1()
                .border_color(theme.list_active_border)
        })
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(select_field_listener(field)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(label),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(help),
                ),
        )
        .child(
            Button::new(SharedString::from(format!("{id}-toggle")))
                .label(if value { "On" } else { "Off" })
                .selected(value)
                .disabled(disabled)
                .tab_stop(false)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus_region = SettingsFocus::Panel;
                    this.focus_handle.focus(window, cx);
                    on_toggle(this, cx);
                })),
        )
}

fn journeys_warning_callout(text: &str, theme: &gpui_component::Theme) -> impl IntoElement {
    let _ = theme;
    style::callout_warning(v_flex().w_full()).child(
        style::callout_warning_title(div()).child(SharedString::from(text.to_string())),
    )
}

fn journeys_include_transcripts_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    let send_on = view.settings.journeys.send;
    let on = view.settings.journeys.include_transcripts;
    v_flex()
        .w_full()
        .gap_2()
        .child(toggle_row(
            cx,
            view,
            SettingField::JourneysIncludeTranscripts,
            on,
            !send_on,
            "Include transcripts",
            "Off by default. What the user typed, what the agent read and wrote, and its prompts are the most likely place for sensitive data.",
            theme,
            |this, cx| this.toggle_journeys_include_transcripts(cx),
        ))
        .when(on, |el| {
            el.child(
                div()
                    .px_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .whitespace_normal()
                    .child(JOURNEYS_TRANSCRIPTS_WARNING),
            )
        })
}

fn relay_code_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    input: &Entity<InputState>,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    let code = view.settings.journeys.relay_code.clone();
    let error = code.as_deref().and_then(|c| {
        if c.trim().is_empty() {
            None
        } else {
            RelayCode::parse(c).err().map(|e| format!("{e:#}"))
        }
    });
    v_flex()
        .w_full()
        .gap_1()
        .child(text_input_row(
            cx,
            view,
            SettingField::JourneysRelayCode,
            "Relay code",
            "One pasted string holding the recipient's public key, the relay server, and the two topics. Sending cannot be turned on until this parses.",
            input,
            theme,
        ))
        .when_some(error, |el, err| {
            el.child(
                div()
                    .px_3()
                    .text_sm()
                    .text_color(theme.danger)
                    .whitespace_normal()
                    .child(format!("Invalid relay code: {err}")),
            )
        })
}

fn journeys_send_test_row(
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    let field = SettingField::JourneysSendTest;
    let selected = view.field_selected(field);
    let sending = view.journeys_test_sending;
    let disabled = view.settings.journeys.relay_code.is_none() || sending;
    let status = view.journeys_test_status.clone();

    h_flex()
        .w_full()
        .gap_4()
        .px_3()
        .py_3()
        .rounded_md()
        .items_center()
        .when(selected, |el| {
            el.bg(theme.list_active)
                .border_1()
                .border_color(theme.list_active_border)
        })
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(select_field_listener(field)),
        )
        .child(
            v_flex().flex_1().min_w_0().gap_1().child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child("Send a test"),
            ),
        )
        .child(
            Button::new("journeys-send-test-button")
                .label(if sending { "Sending…" } else { "Send a test" })
                .disabled(disabled)
                .tab_stop(false)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.focus_region = SettingsFocus::Panel;
                    this.focus_handle.focus(window, cx);
                    this.send_journeys_test(cx);
                })),
        )
        .when_some(status, |el, status| match status {
            Ok(msg) => el.child(
                div()
                    .text_sm()
                    .text_color(theme.foreground)
                    .whitespace_normal()
                    .child(msg),
            ),
            Err(msg) => el.child(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .whitespace_normal()
                    .child(msg),
            ),
        })
}

/// Claude's ACP adapter: what is installed, the command that installs or
/// updates it, and installing it for tod.
fn claude_adapter_row(
    window: &mut Window,
    cx: &mut Context<SettingsView>,
    view: &SettingsView,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    use crate::ui::claude_adapter::{self, Severity};
    let field = SettingField::ClaudeAdapter;
    let selected = view.field_selected(field);
    let adapter = claude_adapter::state(cx);
    let (summary, busy, installing, for_tod, error) = {
        let adapter = adapter.read(cx);
        (
            adapter.summary(),
            adapter.busy(),
            adapter.installing(),
            adapter.installed_for_tod(),
            adapter.error().map(str::to_string),
        )
    };
    let (text, command, color) = match &summary {
        Some(summary) => (
            summary.text.clone(),
            summary.command.clone(),
            match summary.severity {
                Severity::Fine => theme.muted_foreground,
                Severity::Warning => style::color::callout_warning_text(),
                Severity::Error => theme.danger,
            },
        ),
        None => ("Checking…".into(), None, theme.muted_foreground),
    };
    let button_label = match (installing, for_tod, busy) {
        (true, _, _) => "Installing…",
        (false, true, true) => "Checking…",
        (false, true, false) => "Check again",
        (false, false, _) => "Install for tod only",
    };
    let copy_command = command.clone();

    h_flex()
        .w_full()
        .gap_4()
        .px_3()
        .py_3()
        .rounded_md()
        .items_start()
        .when(selected, |el| {
            el.bg(theme.list_active)
                .border_1()
                .border_color(theme.list_active_border)
        })
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(select_field_listener(field)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child("Claude ACP adapter"),
                )
                .child(
                    div().text_sm().whitespace_normal().text_color(color).child(
                        crate::ui::selectable_text::selectable_text(
                            "settings-claude-adapter-status",
                            text,
                            window,
                            cx,
                        ),
                    ),
                )
                .when_some(command, |el, command| {
                    el.child(
                        div()
                            .text_sm()
                            .font_family("monospace")
                            .text_color(theme.foreground)
                            .child(crate::ui::selectable_text::selectable_text(
                                "settings-claude-adapter-command",
                                command,
                                window,
                                cx,
                            )),
                    )
                })
                .when_some(error, |el, error| {
                    el.child(
                        div().text_sm().whitespace_normal().text_color(theme.danger).child(
                            crate::ui::selectable_text::selectable_text(
                                "settings-claude-adapter-error",
                                error,
                                window,
                                cx,
                            ),
                        ),
                    )
                }),
        )
        .when_some(copy_command, |el, command| {
            el.child(
                Button::new("settings-claude-adapter-copy")
                    .label("Copy command")
                    .tab_stop(false)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.to_string()));
                    })),
            )
        })
        .child(
            Button::new("settings-claude-adapter-button")
                .label(button_label)
                .disabled(busy)
                .tab_stop(false)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.focus_region = SettingsFocus::Panel;
                    this.focus_handle.focus(window, cx);
                    this.activate_claude_adapter(cx);
                })),
        )
}

fn read_only_row(
    window: &mut Window,
    cx: &mut Context<SettingsView>,
    _view: &SettingsView,
    id: &'static str,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    theme: &gpui_component::Theme,
) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_4()
        .px_3()
        .py_3()
        .rounded_md()
        .items_start()
        .child(
            v_flex().flex_1().min_w_0().gap_1().child(
                div()
                    .text_sm()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .child(label.into()),
            ),
        )
        .child(
            div().id(id).text_sm().whitespace_normal().child(
                crate::ui::selectable_text::selectable_text(
                    SharedString::from(format!("{id}-selectable-value")),
                    value.into(),
                    window,
                    cx,
                )
                .text_color(theme.muted_foreground),
            ),
        )
}

/// The branch template's explanation: what it is for and each variable with
/// where its value comes from.
fn branch_template_help() -> String {
    let variables: Vec<String> = tod_store::branch_name::BRANCH_VARIABLES
        .iter()
        .map(|(name, what)| format!("{{{name}}} is {what}"))
        .collect();
    format!(
        "The name of the git branch a node works on, made when the node first needs one; a node that already has a branch keeps it. Empty uses {DEFAULT_BRANCH_TEMPLATE}. \
         Text in [ ] is optional: it is kept only if every variable inside it has a value, and left out otherwise. \
         For example task/[{{ticket_lower}}-]{{title}} is task/tod-142-fix-login for a node with a ticket and task/fix-login for one without. \
         A variable outside [ ] that a node has no value for is an error when its branch is made. Variables: {}.",
        variables.join("; ")
    )
}
