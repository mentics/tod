//! The settings of `tod_store::TodSettings` (`tod.yml` in the data root), as page
//! items. Each reads and writes one field the existing app already has; nothing
//! here invents a setting (`doc/redesign/settings.md`).

use super::model::{Doc, Field, Item, Kind, ListSpec, Section, decode_rows, encode_rows, on_off, parse_int};
use std::path::{Path, PathBuf};
use tod_store::{
    TodPaths, TodSettings,
    agent_launch,
    settings::{AgentRole, AgentPlatform, WorktreeBackend},
};

impl Doc for TodSettings {
    fn load(root: &Path, _store: &super::model::Store) -> Result<Self, String> {
        TodSettings::load_from_path(&TodPaths::at(root).settings_path())
            .map_err(|error| format!("Could not read the settings. {error:#}"))
    }

    fn save(&self, root: &Path, store: &super::model::Store) -> Result<(), String> {
        let paths = TodPaths::at(root);
        let order_was = <Self as Doc>::load(root, store)?.agent_provider_order;
        TodSettings::save(self, &paths).map_err(|error| format!("{error:#}"))?;
        self.sync_treehouse_config(&paths).map_err(|error| format!("Saved, but Treehouse's own settings could not be updated. {error:#}"))?;
        // Tasks already running in the cloud have their own copy of the order.
        if self.agent_provider_order != order_was
            && let Some(access) = store
        {
            access.run(|fleet, root| {
                tod_core::cloud_sync::refresh_cloud_agent_settings(fleet, root)
                    .map_err(|error| format!("Saved here, but not every cloud task has the new order. {error:#}"))
            })?;
        }
        Ok(())
    }

    fn files(root: &Path) -> Vec<PathBuf> {
        vec![TodPaths::at(root).settings_path()]
    }

    fn page() -> &'static str {
        "General"
    }

    fn page_of(id: &str) -> &'static str {
        let on = |sections: &'static [Section<TodSettings>]| sections.iter().any(|section| section.items.iter().any(|item| item.id == id));
        if on(AGENTS) {
            "Agents"
        } else if on(ACCOUNTS) {
            "Accounts"
        } else if on(LOCATION_SETTINGS) {
            "Locations"
        } else if on(SANDBOX_IDLE) {
            "Cloud sandboxes"
        } else if on(REVIEWS) {
            "Reviews and requests"
        } else if on(PULL_REQUESTS) {
            "Pull requests"
        } else if on(DATA) {
            "Data and privacy"
        } else {
            "General"
        }
    }

    fn check(&self) -> Result<(), String> {
        self.validate().map_err(|error| format!("{error:#}"))
    }
}

type S = TodSettings;
type TodItem = Item<S>;

macro_rules! switch {
    ($id:literal, $name:literal, $hint:literal, $($f:ident).+) => {
        Item {
            id: $id, name: $name, hint: $hint, kind: Kind::Switch, needs: None,
            read: |s| on_off(s.$($f).+),
            write: |s, v| { s.$($f).+ = v == "on"; Ok(()) },
        }
    };
}

macro_rules! int {
    ($id:literal, $name:literal, $hint:literal, $min:expr, $max:expr, $unit:literal, $($f:ident).+) => {
        Item {
            id: $id, name: $name, hint: $hint, kind: Kind::Integer { unit: $unit }, needs: None,
            read: |s| s.$($f).+.to_string(),
            write: |s, v| { s.$($f).+ = parse_int(v, $min, $max, $unit)? as _; Ok(()) },
        }
    };
}

/// Text kept as an optional string: empty means unset.
macro_rules! opt_text {
    ($id:literal, $name:literal, $hint:literal, $ph:literal, $($f:ident).+) => {
        Item {
            id: $id, name: $name, hint: $hint, kind: Kind::Text { placeholder: $ph }, needs: None,
            read: |s| s.$($f).+.clone().unwrap_or_default(),
            write: |s, v| { s.$($f).+ = (!v.trim().is_empty()).then(|| v.trim().to_string()); Ok(()) },
        }
    };
}

macro_rules! opt_path {
    ($id:literal, $name:literal, $hint:literal, $ph:literal, $($f:ident).+) => {
        Item {
            id: $id, name: $name, hint: $hint, kind: Kind::Text { placeholder: $ph }, needs: None,
            read: |s| s.$($f).+.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
            write: |s, v| { s.$($f).+ = (!v.trim().is_empty()).then(|| PathBuf::from(v.trim())); Ok(()) },
        }
    };
}

// ---- You ------------------------------------------------------------------

pub static GENERAL: &[Section<S>] = &[
    Section {
        title: "Window",
        note: "",
        advanced: false,
        items: &[switch!("always_on_top", "Keep tod above other windows", "Windows only.", always_on_top)],
    },
    Section {
        title: "Opens with",
        note: "",
        advanced: false,
        items: &[
            opt_text!(
                "terminal",
                "Terminal",
                "Where shells and handed-off agent sessions open. A program name or path.",
                "The system’s terminal",
                terminal.program
            ),
            opt_text!(
                "design_browser",
                "Design browser",
                "Browser for the visual design window. A program name or path.",
                "Find Chrome",
                visual_design.browser
            ),
        ],
    },
];

// ---- Agents ---------------------------------------------------------------

const PLATFORMS: &[(&str, &str)] = &[("claude", "Claude"), ("open_ai", "Codex"), ("cursor", "Cursor"), ("google", "Google")];

fn platform_key(platform: AgentPlatform) -> String {
    agent_launch::platform_storage(platform).to_string()
}

fn parse_platform(text: &str) -> Result<AgentPlatform, String> {
    agent_launch::parse_platform(text).ok_or_else(|| format!("{text} is not an agent provider."))
}

/// Model and effort are chosen from a fixed list for Claude and Cursor; the others
/// take what their adapter reports, so any text is kept.
fn checked(platform: AgentPlatform, value: &str, list: &'static [&'static str], what: &str) -> Result<(), String> {
    let fixed = matches!(platform, AgentPlatform::Claude | AgentPlatform::Cursor);
    if fixed && !list.contains(&value) {
        return Err(format!("{} has no {what} called {value}. Choose one of: {}.", platform.label(), list.join(", ")));
    }
    if value.trim().is_empty() {
        return Err(format!("Enter a {what}."));
    }
    Ok(())
}

macro_rules! role_items {
    ($role:expr, $p:literal, $m:literal, $e:literal, $who:literal, $for:literal) => {
        [
            Item {
                id: $p, name: concat!($who, " provider"), hint: $for, kind: Kind::Segmented(PLATFORMS), needs: None,
                read: |s| platform_key(s.platform_for($role)),
                write: |s, v| { s.set_platform_for($role, parse_platform(v)?); Ok(()) },
            },
            Item {
                id: $m, name: concat!($who, " model"), hint: "A model of that provider.", kind: Kind::Text { placeholder: "Default" }, needs: None,
                read: |s| s.model_for($role).to_string(),
                write: |s, v| {
                    let platform = s.platform_for($role);
                    checked(platform, v.trim(), agent_launch::models_for(platform), "model")?;
                    s.set_model_for($role, v.trim());
                    Ok(())
                },
            },
            Item {
                id: $e, name: concat!($who, " effort"), hint: "How hard it thinks.", kind: Kind::Text { placeholder: "Auto" }, needs: None,
                read: |s| s.effort_for($role).to_string(),
                write: |s, v| {
                    let platform = s.platform_for($role);
                    checked(platform, v.trim(), agent_launch::efforts_for(platform), "effort")?;
                    s.set_effort_for($role, v.trim());
                    Ok(())
                },
            },
        ]
    };
}

static CODING: [TodItem; 3] = role_items!(AgentRole::Default, "coding_provider", "coding_model", "coding_effort", "Coding agent", "For work started from a task.");
static CHAT: [TodItem; 3] = role_items!(AgentRole::Chat, "chat_provider", "chat_model", "chat_effort", "Chat agent", "For conversations you start.");

/// The providers tod can order by usage left: the ones with a usage meter.
const ORDERED: &[(&str, &str)] = &[("claude", "Claude"), ("open_ai", "Codex")];

pub static AGENTS: &[Section<S>] = &[
    Section {
        title: "Providers",
        note: "tod uses the first one that has usage left.",
        advanced: false,
        items: &[Item {
            id: "provider_order",
            name: "Provider order",
            hint: "Remove a provider to keep tod from using it. Drag, or Shift ↑ ↓, to change the order.",
            kind: Kind::Order(ORDERED),
            needs: None,
            read: |s| match &s.agent_provider_order {
                None => "default".to_string(),
                Some(list) => list.iter().map(|p| platform_key(*p)).collect::<Vec<_>>().join(","),
            },
            write: |s, v| {
                s.agent_provider_order = if v == super::model::DEFAULT_ORDER {
                    None
                } else {
                    let keys = super::model::split_keys(v);
                    if keys.is_empty() {
                        return Err("Keep at least one provider, or use each role’s own.".into());
                    }
                    let mut seen = Vec::new();
                    for key in keys {
                        let platform = parse_platform(key)?;
                        if !ORDERED.iter().any(|(k, _)| *k == key) {
                            return Err(format!("{} cannot be ordered by usage left.", platform.label()));
                        }
                        if seen.contains(&platform) {
                            return Err(format!("{} is listed twice.", platform.label()));
                        }
                        seen.push(platform);
                    }
                    Some(seen)
                };
                Ok(())
            },
        }],
    },
    Section { title: "Coding agent", note: "Defaults for work started from a task. A task or a workflow step can override them.", advanced: false, items: &CODING },
    Section { title: "Chat agent", note: "Defaults for conversations you start.", advanced: false, items: &CHAT },
    Section {
        title: "Limits",
        note: "",
        advanced: false,
        items: &[
            int!("parallel", "Sessions at once", "Most agent sessions a batch job runs together.", 1, 16, "", max_parallel_agent_sessions),
            int!(
                "context_budget",
                "Context budget",
                "A conversation starts a fresh session once it passes this.",
                1_000,
                100_000_000,
                "tokens",
                interview_context.context_budget_tokens
            ),
        ],
    },
];

// ---- Accounts (the setting; the secrets are not settings) ------------------

pub static ACCOUNTS: &[Section<S>] = &[Section {
    title: "Storage",
    note: "",
    advanced: true,
    items: &[switch!(
        "credentials_file_only",
        "Keep secrets in encrypted files",
        "Instead of the system keychain.",
        credentials_file_only
    )],
}];

// ---- Workspaces -----------------------------------------------------------

const BACKENDS: &[(&str, &str)] = &[("treehouse_else_git", "Treehouse, else Git"), ("treehouse", "Treehouse"), ("git", "Git")];

fn is_git_worktrees(s: &S) -> bool {
    s.worktree_backend != WorktreeBackend::GitOnly
}

pub static LOCATION_SETTINGS: &[Section<S>] = &[
    Section {
        title: "Branches and worktrees",
        note: "",
        advanced: false,
        items: &[
            Item {
                id: "branch_template",
                name: "Branch name",
                hint: "For a task with no branch yet. Uses {slug}, {title}, {ticket}, {ticket_lower} and {id}; [ ] is left out when empty.",
                kind: Kind::Text { placeholder: "task/{slug}" },
                needs: None,
                read: |s| s.branch_template.clone(),
                write: |s, v| {
                    tod_store::branch_name::validate_template(v.trim()).map_err(|error| format!("{error:#}"))?;
                    s.branch_template = v.trim().to_string();
                    Ok(())
                },
            },
            Item {
                id: "worktree_backend",
                name: "Make worktrees with",
                hint: "Treehouse keeps a pool ready; Git makes one each time.",
                kind: Kind::Segmented(BACKENDS),
                needs: None,
                read: |s| {
                    match s.worktree_backend {
                        WorktreeBackend::TreehouseWithGitFallback => "treehouse_else_git",
                        WorktreeBackend::TreehouseRequired => "treehouse",
                        WorktreeBackend::GitOnly => "git",
                    }
                    .to_string()
                },
                write: |s, v| {
                    s.worktree_backend = match v {
                        "treehouse_else_git" => WorktreeBackend::TreehouseWithGitFallback,
                        "treehouse" => WorktreeBackend::TreehouseRequired,
                        "git" => WorktreeBackend::GitOnly,
                        other => return Err(format!("{other} is not a way to make worktrees.")),
                    };
                    Ok(())
                },
            },
        ],
    },
    Section {
        title: "Treehouse",
        note: "",
        advanced: true,
        items: &[
            Item {
                needs: Some((is_git_worktrees, "Not used with Git worktrees")),
                ..opt_path!("treehouse_exe", "Program", "Where Treehouse is.", "treehouse, on PATH", treehouse_executable)
            },
            Item {
                needs: Some((is_git_worktrees, "Not used with Git worktrees")),
                ..opt_path!("treehouse_root", "Worktrees folder", "Where the pools live.", "Inside the data folder", treehouse_worktrees_root)
            },
        ],
    },
];

pub static SANDBOX_IDLE: &[Section<S>] = &[Section {
    title: "When idle",
    note: "An open connection keeps a sandbox awake and billed. Reconnecting takes under a second.",
    advanced: false,
    items: &[
        int!("park_terminal", "Disconnect a terminal after", "A running command keeps it open. 0 never disconnects.", 0, 86_400, "s", sandbox_idle.terminal_park_secs),
        int!("park_zed", "Disconnect Zed after", "0 never disconnects.", 0, 86_400, "s", sandbox_idle.zed_park_secs),
        int!("park_agent", "Disconnect an agent after", "Counts from the end of its turn.", 0, 86_400, "s", sandbox_idle.agent_idle_secs),
    ],
}];

// ---- Process --------------------------------------------------------------

pub static REVIEWS: &[Section<S>] = &[
    Section {
        title: "Judging work",
        note: "",
        advanced: false,
        items: &[
            switch!(
                "independent_evaluation",
                "Judge each phase with a fresh agent",
                "It can’t edit; it sends fixes back. Off: the agent that did the work decides.",
                lifecycle.independent_evaluation
            ),
            int!("review_rounds", "Review rounds", "Review-and-fix rounds before the run stops and asks you.", 1, 50, "", lifecycle.review_round_limit),
            int!(
                "minor_rounds",
                "Rounds that fix minor findings",
                "After these, only major findings and blockers hold work up. 0 never holds for minor ones.",
                0,
                50,
                "",
                review.minor_rounds
            ),
            int!("quick_fix_turns", "Quick fix turns", "Tries a small agent gets at a failing check before a full fix.", 1, 20, "", lifecycle.quick_fix_turns),
        ],
    },
    Section {
        title: "Requests",
        note: "",
        advanced: false,
        items: &[switch!(
            "triage",
            "Check requests before they reach you",
            "A small agent answers what it can and writes a short brief for the rest.",
            lifecycle.triage
        )],
    },
];

const HOURS: &[(&str, &str)] = &[
    ("0", "00:00"), ("1", "01:00"), ("2", "02:00"), ("3", "03:00"), ("4", "04:00"), ("5", "05:00"),
    ("6", "06:00"), ("7", "07:00"), ("8", "08:00"), ("9", "09:00"), ("10", "10:00"), ("11", "11:00"),
    ("12", "12:00"), ("13", "13:00"), ("14", "14:00"), ("15", "15:00"), ("16", "16:00"), ("17", "17:00"),
    ("18", "18:00"), ("19", "19:00"), ("20", "20:00"), ("21", "21:00"), ("22", "22:00"), ("23", "23:00"),
    ("24", "24:00"),
];

// ---- List settings ---------------------------------------------------------

/// Each list's refusals are the store's own: `PrReadinessSettings::validate`,
/// `RepoProfileSetting`'s repository rule, and the checks `Model` runs on the
/// whole document before it saves.
fn minutes(text: &str, what: &str, min: u64) -> Result<u64, String> {
    parse_int(text, min, 100_000, "").map_err(|error| format!("{what}: {error}"))
}

fn optional(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

static BOT_FIELDS: &[Field] = &[
    Field { id: "name", label: "Bot", placeholder: "greptile", choices: &[] },
    Field { id: "score", label: "Lowest passing score", placeholder: "1 to 5", choices: &[] },
    Field { id: "drafts", label: "Reviews drafts", placeholder: "", choices: &[("auto", "Find out"), ("yes", "Yes"), ("no", "No")] },
    Field { id: "ask", label: "Ask for a review with", placeholder: "The bot’s own words; empty uses its default", choices: &[] },
    Field { id: "wait", label: "Wait before asking (min)", placeholder: "10", choices: &[] },
    Field { id: "every", label: "Ask again after (min)", placeholder: "30", choices: &[] },
    Field { id: "asks", label: "Times to ask", placeholder: "3", choices: &[] },
    Field { id: "silent", label: "If it never answers", placeholder: "", choices: &[("proceed", "Go on without it"), ("ask", "Ask me"), ("own_review", "Use tod’s own review")] },
    Field { id: "exhausted", label: "Out of reviews when it says", placeholder: "A pattern (regular expression); empty for none", choices: &[] },
];

static BOTS: ListSpec = ListSpec {
    noun: "review bot",
    fields: BOT_FIELDS,
    ordered: false,
    summary: |v| format!("{}, passes at {}", if v[0].is_empty() { "New bot" } else { &v[0] }, v[1]),
    blank: || vec!["".into(), "4".into(), "auto".into(), "".into(), "10".into(), "30".into(), "3".into(), "proceed".into(), "".into()],
};

fn read_bots(s: &S) -> String {
    let rows: Vec<Vec<String>> = s
        .pr_readiness
        .bots
        .iter()
        .map(|b| {
            vec![
                b.name.clone(),
                b.min_score.to_string(),
                match b.reviews_drafts {
                    None => "auto",
                    Some(true) => "yes",
                    Some(false) => "no",
                }
                .into(),
                b.ask.clone().unwrap_or_default(),
                b.rerun_after_minutes.to_string(),
                b.ask_every_minutes.to_string(),
                b.max_asks.to_string(),
                match (b.fallback, b.on_silence) {
                    (Some(_), _) => "own_review",
                    (None, tod_store::settings::OnSilence::Ask) => "ask",
                    (None, tod_store::settings::OnSilence::Proceed) => "proceed",
                }
                .into(),
                b.exhausted_pattern.as_ref().map(|p| p.as_str().to_string()).unwrap_or_default(),
            ]
        })
        .collect();
    encode_rows(&rows)
}

fn write_bots(s: &mut S, value: &str) -> Result<(), String> {
    use tod_store::settings::{BotFallback, ExhaustedPattern, OnSilence, PrReviewBotSettings};
    let mut out: Vec<PrReviewBotSettings> = Vec::new();
    for (index, v) in decode_rows(value)?.into_iter().enumerate() {
        let n = index + 1;
        let at = |what: &str| format!("Bot {n}, {what}");
        let name = v[0].trim();
        if name.is_empty() {
            return Err(format!("Bot {n} has no name."));
        }
        if out.iter().any(|b| b.name.eq_ignore_ascii_case(name)) {
            return Err(format!("\"{name}\" is listed twice."));
        }
        let score = parse_int(&v[1], 1, 5, "").map_err(|e| format!("{}: {e}", at("lowest passing score")))? as u8;
        // The rest of an existing bot (what the list does not show) stays as it was.
        let mut bot = s
            .pr_readiness
            .bots
            .iter()
            .find(|b| b.name.eq_ignore_ascii_case(name))
            .cloned()
            .unwrap_or_else(|| PrReviewBotSettings::new(name, score, 10));
        bot.name = name.to_string();
        bot.min_score = score;
        bot.reviews_drafts = match v[2].as_str() {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        };
        bot.ask = optional(&v[3]);
        bot.rerun_after_minutes = minutes(&v[4], &at("wait before asking"), 0)?;
        bot.ask_every_minutes = minutes(&v[5], &at("ask again after"), 1)?;
        bot.max_asks = minutes(&v[6], &at("times to ask"), 1)? as u32;
        match v[7].as_str() {
            "own_review" => bot.fallback = Some(BotFallback::OwnReview),
            "ask" => {
                bot.fallback = None;
                bot.on_silence = OnSilence::Ask;
            }
            _ => {
                bot.fallback = None;
                bot.on_silence = OnSilence::Proceed;
            }
        }
        if bot.fallback.is_none() {
            bot.silent_after_minutes = None;
        }
        bot.exhausted_pattern = match optional(&v[8]) {
            Some(pattern) => Some(ExhaustedPattern::new(&pattern).map_err(|e| format!("{}: {e:#}", at("out of reviews")))?),
            None => None,
        };
        out.push(bot);
    }
    s.pr_readiness.bots = out;
    Ok(())
}

static FIX_FIELDS: &[Field] = &[
    Field { id: "check", label: "Check", placeholder: "As GitHub names it", choices: &[] },
    Field { id: "fix", label: "Command", placeholder: "cargo fmt --all", choices: &[] },
];

static CHECK_FIXES: ListSpec = ListSpec {
    noun: "fix",
    fields: FIX_FIELDS,
    ordered: false,
    summary: |v| format!("{}: {}", if v[0].is_empty() { "New check" } else { &v[0] }, v[1]),
    blank: || vec!["".into(), "".into()],
};

fn write_check_fixes(s: &mut S, value: &str) -> Result<(), String> {
    let mut out: Vec<tod_store::settings::CiCheckFix> = Vec::new();
    for (index, v) in decode_rows(value)?.into_iter().enumerate() {
        let (check, fix) = (v[0].trim(), v[1].trim());
        if check.is_empty() || fix.is_empty() {
            return Err(format!("Fix {} needs both a check and a command.", index + 1));
        }
        if out.iter().any(|f| f.check == check) {
            return Err(format!("\"{check}\" already has a command."));
        }
        out.push(tod_store::settings::CiCheckFix { check: check.to_string(), fix: fix.to_string() });
    }
    s.pr_readiness.check_fixes = out;
    Ok(())
}

static PROFILE_FIELDS: &[Field] = &[
    Field { id: "repo", label: "Repository", placeholder: "owner/repo, owner/* or *", choices: &[] },
    Field {
        id: "profile",
        label: "Released by",
        placeholder: "",
        choices: &[("release", "A GitHub release"), ("merge", "The merge"), ("deploy", "A production deploy")],
    },
];

static REPO_PROFILES: ListSpec = ListSpec {
    noun: "repository",
    fields: PROFILE_FIELDS,
    // The first entry that matches a repository applies.
    ordered: true,
    summary: |v| format!("{}: {}", if v[0].is_empty() { "New repository" } else { &v[0] }, v[1]),
    blank: || vec!["".into(), "release".into()],
};

fn write_repo_profiles(s: &mut S, value: &str) -> Result<(), String> {
    // The store's own parser decides what a repository pattern and a profile are.
    let text = decode_rows(value)?
        .into_iter()
        .map(|v| {
            if v[0].trim().is_empty() {
                return Err("A repository needs a name.".to_string());
            }
            Ok(format!("{}={}", v[0].trim(), v[1]))
        })
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    s.lifecycle.repo_profiles = tod_store::settings::RepoProfileSetting::parse_list(&text)?;
    Ok(())
}

pub static PULL_REQUESTS: &[Section<S>] = &[
    Section {
        title: "Review bots",
        note: "A pull request waits for each of these.",
        advanced: false,
        items: &[Item {
            id: "review_bots",
            name: "Review bots",
            hint: "Who must review, and what to do if they stay silent.",
            kind: Kind::List(&BOTS),
            needs: None,
            read: read_bots,
            write: write_bots,
        }],
    },
    Section {
        title: "Limits",
        note: "",
        advanced: false,
        items: &[
            int!("pr_rounds", "Feedback rounds", "Rounds in a row before tod stops and asks you.", 1, 50, "", pr_readiness.max_rounds),
            int!("thread_rounds", "Rounds on one thread", "Before tod hands that thread to you.", 1, 50, "", pr_readiness.max_thread_rounds),
            int!("infra_reruns", "Reruns of a broken CI job", "When the job was cancelled, timed out or lost its machine.", 0, 10, "", pr_readiness.max_infra_reruns),
        ],
    },
    Section {
        title: "CI checks",
        note: "",
        advanced: false,
        items: &[
            Item {
                id: "check_fixes",
                name: "Commands that fix a check",
                hint: "tod runs the command and commits the result, with no agent.",
                kind: Kind::List(&CHECK_FIXES),
                needs: None,
                read: |s| {
                    encode_rows(&s.pr_readiness.check_fixes.iter().map(|f| vec![f.check.clone(), f.fix.clone()]).collect::<Vec<_>>())
                },
                write: write_check_fixes,
            },
            Item {
                id: "skip_quick_fix",
                name: "Skip the quick fix for",
                hint: "Checks that go straight to a full fix, as GitHub names them, separated by commas.",
                kind: Kind::Text { placeholder: "None" },
                needs: None,
                read: |s| s.pr_readiness.skip_quick_fix.join(", "),
                write: |s, v| {
                    s.pr_readiness.skip_quick_fix =
                        v.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_string).collect();
                    Ok(())
                },
            },
        ],
    },
    Section {
        title: "Shipping",
        note: "",
        advanced: false,
        items: &[Item {
            id: "repo_profiles",
            name: "How repositories ship",
            hint: "When a merged change counts as released. The first match applies; others wait for a GitHub release.",
            kind: Kind::List(&REPO_PROFILES),
            needs: None,
            read: |s| {
                use tod_store::settings::RepoProfile;
                encode_rows(
                    &s.lifecycle
                        .repo_profiles
                        .iter()
                        .map(|p| {
                            let profile = match p.profile {
                                RepoProfile::Release => "release",
                                RepoProfile::Merge => "merge",
                                RepoProfile::Deploy => "deploy",
                            };
                            vec![p.repo.clone(), profile.to_string()]
                        })
                        .collect::<Vec<_>>(),
                )
            },
            write: write_repo_profiles,
        }],
    },
    Section {
        title: "While waiting for a reviewer",
        note: "",
        advanced: true,
        items: &[
            Item {
                id: "day_starts", name: "Working day starts", hint: "Reviewers’ first hour.", kind: Kind::Menu(&HOURS_START), needs: None,
                read: |s| s.pr_readiness.review_schedule.start_hour.to_string(),
                write: |s, v| { s.pr_readiness.review_schedule.start_hour = parse_int(v, 0, 23, "")? as u32; Ok(()) },
            },
            Item {
                id: "day_ends", name: "Working day ends", hint: "Reviewers’ last hour.", kind: Kind::Menu(&HOURS_END), needs: None,
                read: |s| s.pr_readiness.review_schedule.end_hour.to_string(),
                write: |s, v| { s.pr_readiness.review_schedule.end_hour = parse_int(v, 1, 24, "")? as u32; Ok(()) },
            },
            switch!("weekdays_only", "Weekdays only", "Weekends count as off hours.", pr_readiness.review_schedule.weekdays_only),
            int!("look_day", "Look again every", "During the working day.", 1, 1440, "min", pr_readiness.review_schedule.interval_minutes),
            int!("look_night", "Otherwise every", "Outside the working day.", 1, 1440, "min", pr_readiness.review_schedule.off_hours_interval_minutes),
        ],
    },
];

const HOURS_START: [(&str, &str); 24] = hours_slice(0);
const HOURS_END: [(&str, &str); 24] = hours_slice(1);

const fn hours_slice(from: usize) -> [(&'static str, &'static str); 24] {
    let mut out = [("", ""); 24];
    let mut i = 0;
    while i < 24 {
        out[i] = HOURS[from + i];
        i += 1;
    }
    out
}

// ---- Data -----------------------------------------------------------------

/// Every lifecycle phase, in order: what can close a chapter of a journey.
const MILESTONES: &[(&str, &str)] = &[
    ("proposed", "Proposed"),
    ("design", "Design"),
    ("planning", "Planning"),
    ("ready", "Ready"),
    ("active", "Active"),
    ("verifying", "Verifying"),
    ("review", "Review"),
    ("pr", "PR"),
    ("pr_draft", "PR draft"),
    ("pr_review", "PR review"),
    ("approved", "Approved"),
    ("merged", "Merged"),
    ("released", "Released"),
    ("learn", "Learn"),
    ("done", "Done"),
];

const LOG_LEVELS: &[(&str, &str)] = &[("error", "Errors"), ("info", "Normal"), ("debug", "Debug"), ("trace", "Everything")];

pub static DATA: &[Section<S>] = &[
    Section {
        title: "Journeys",
        note: "A record of what you, tod and agents did on each task, used to review problems.",
        advanced: false,
        items: &[
            switch!("journey_record", "Record journeys", "Kept on this computer.", journeys.record),
            Item {
                id: "journey_relay",
                name: "Relay code",
                hint: "Names who can read what you send. Ask them for it.",
                kind: Kind::Text { placeholder: "A relay code" },
                needs: None,
                read: |s| s.journeys.relay_code.clone().unwrap_or_default(),
                write: |s, v| {
                    s.journeys.relay_code = (!v.trim().is_empty()).then(|| v.trim().to_string());
                    Ok(())
                },
            },
            Item {
                needs: Some((|s| s.journeys.record, "Turn on Record journeys first")),
                ..switch!(
                    "journey_send",
                    "Send journeys to development",
                    "Encrypted, but they leave this computer. On a work computer, check that your employer allows it.",
                    journeys.send
                )
            },
            Item {
                needs: Some((|s| s.journeys.send, "Turn on Send journeys first")),
                ..switch!("journey_transcripts", "Include transcripts", "These can hold code and data from your work.", journeys.include_transcripts)
            },
        ],
    },
    Section {
        title: "Journey details",
        note: "",
        advanced: true,
        items: &[
            int!("journey_storage", "Journey storage", "The oldest are removed first.", 1, 1_048_576, "MB", journeys.storage_cap_mb),
            Item {
                id: "journey_milestones",
                name: "Milestones",
                hint: "Entering one of these phases closes a chapter of the journey.",
                kind: Kind::Tags(MILESTONES),
                needs: None,
                read: |s| {
                    MILESTONES.iter().map(|(k, _)| *k).filter(|k| s.journeys.milestone_states.iter().any(|m| m == k)).collect::<Vec<_>>().join(",")
                },
                write: |s, v| {
                    let chosen = super::model::split_keys(v);
                    if let Some(bad) = chosen.iter().find(|k| !MILESTONES.iter().any(|(m, _)| m == *k)) {
                        return Err(format!("{bad} is not a lifecycle phase."));
                    }
                    s.journeys.milestone_states = MILESTONES.iter().map(|(k, _)| *k).filter(|k| chosen.contains(k)).map(str::to_string).collect();
                    Ok(())
                },
            },
        ],
    },
    Section {
        title: "Files",
        note: "",
        advanced: false,
        items: &[
            Item {
                id: "log_level",
                name: "Log detail",
                hint: "More detail helps with a problem, and fills the space sooner.",
                kind: Kind::Menu(LOG_LEVELS),
                needs: None,
                read: |s| s.log_level.as_str().to_string(),
                write: |s, v| {
                    s.log_level = tod_store::LogLevel::ALL
                        .into_iter()
                        .find(|level| level.as_str() == v)
                        .ok_or_else(|| format!("{v} is not a log detail."))?;
                    Ok(())
                },
            },
            Item {
                id: "log_storage",
                name: "Log storage",
                hint: "The oldest are removed first.",
                kind: Kind::Integer { unit: "MB" },
                needs: None,
                read: |s| (s.log_max_size_kb / 1024).max(1).to_string(),
                write: |s, v| {
                    s.log_max_size_kb = parse_int(v, 1, 102_400, "MB")? * 1024;
                    Ok(())
                },
            },
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<&'static Section<S>> {
        [GENERAL, AGENTS, ACCOUNTS, LOCATION_SETTINGS, SANDBOX_IDLE, REVIEWS, PULL_REQUESTS, DATA]
            .into_iter()
            .flat_map(|sections| sections.iter())
            .collect()
    }

    #[test]
    fn every_item_round_trips_its_own_value_and_ids_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        let defaults = S::default();
        for section in all() {
            for item in section.items {
                assert!(seen.insert(item.id), "{} is listed twice", item.id);
                let mut copy = defaults.clone();
                let shown = (item.read)(&copy);
                (item.write)(&mut copy, &shown).unwrap_or_else(|error| panic!("{}: its own value {shown:?} was refused: {error}", item.id));
                assert_eq!((item.read)(&copy), shown, "{}", item.id);
                assert!(copy.validate().is_ok(), "{}", item.id);
            }
        }
    }

    #[test]
    fn a_number_out_of_range_is_refused_and_leaves_the_value() {
        let mut s = S::default();
        let item = &AGENTS[3].items[0];
        assert!((item.write)(&mut s, "99").is_err());
        assert!((item.write)(&mut s, "8").is_ok());
        assert_eq!(s.max_parallel_agent_sessions, 8);
    }

    #[test]
    fn a_branch_name_needs_a_known_variable() {
        let mut s = S::default();
        let item = &LOCATION_SETTINGS[0].items[0];
        assert!((item.write)(&mut s, "task/{nope}").is_err());
        assert!((item.write)(&mut s, "x/{slug}").is_ok());
    }

    #[test]
    fn a_model_is_chosen_from_its_providers_list() {
        let mut s = S::default();
        let item = &CODING[1];
        assert!((item.write)(&mut s, "no-such-model").unwrap_err().contains("Choose one of"));
    }
}
