//! Settings pages beyond Appearance (`doc/redesign/settings.md`): the pages drawn
//! from lists of items over `tod.yml`, Notifications, command shortcuts, the
//! Locations manager, Cloud sandboxes and "Changed from default". The page list,
//! search and frame are `shell/settings.rs`.
//!
//! Pages owned elsewhere: Shepherding and Self-improvement (their own modules),
//! and the workflow editor (`lifecycle_settings`).

pub mod command_keys;
pub mod claude_adapter;
pub mod golden_refresh;
mod blaxel_check;
mod cloud_vms;
mod cloudflare;
mod chips;
mod databases;
mod dyn_secrets;
mod github_tokens;
pub mod jobs;
mod list_editor;
mod locations;
pub mod model;
mod notifications;
mod presets;
mod notify_tools;
mod sandbox_account;
mod secrets;
mod services;
mod tod_items;
mod view;

use crate::{
    appearance::Shortcut,
    live::FleetAccess,
    shell::{
        settings::{Page, card, keyed_card, section_block, setting_row},
        view::Shell,
    },
    theme,
};
use command_keys::{COMMANDS, CommandKeys};
use model::{Model, Section};
use std::{path::PathBuf, rc::Rc};
use tod_store::TodSettings;
use zgx::{
    compose::{View, button, column, prelude::*, row, switch, switch_keeping_focus, switch_or_none, text},
    input::{Key, Modifiers},
    reactive::Signal,
    theme::tok,
};
use zgx_desktop::WindowContext;

/// Words a search finds a page by: every setting's name and description on it.
fn keywords<S: 'static>(extra: &str, sections: &[&'static [Section<S>]]) -> &'static str {
    let mut words = extra.to_string();
    for section in sections.iter().flat_map(|group| group.iter()) {
        words.push(' ');
        words.push_str(section.title);
        for item in section.items {
            words.push(' ');
            words.push_str(item.name);
            words.push(' ');
            words.push_str(item.hint);
        }
    }
    Box::leak(words.into_boxed_str())
}

thread_local! {
    /// The window's `tod.yml` model, for the smoke test to give a document and drive.
    static SMOKE_MODEL: std::cell::RefCell<Option<Model<TodSettings>>> = const { std::cell::RefCell::new(None) };
}

/// Whether this window registered the data-root pages.
pub fn has_model() -> bool {
    SMOKE_MODEL.with(|slot| slot.borrow().is_some())
}

/// The window's smoke check of the keyboard controls: toggle tags and the ordered
/// list take keys over a document the check provides (nothing is read or saved).
pub fn smoke_controls(ui: &mut zgx::widgets::Ui, view: &zgx::compose::ViewHandle, shell: &Shell) {
    let model = SMOKE_MODEL.with(|slot| slot.borrow().clone()).expect("the pages are registered");
    let press = |ui: &mut zgx::widgets::Ui, key: Key, shift: bool| {
        let modifiers = Modifiers { shift, ..Default::default() };
        ui.dispatch(zgx::input::InputEvent::KeyDown { key: key.clone(), modifiers, repeat: false });
        ui.dispatch(zgx::input::InputEvent::KeyUp { key, modifiers });
        ui.prepare_frame();
    };
    let mut doc = TodSettings::default();
    doc.agent_provider_order = Some(vec![tod_agent::AgentPlatform::Claude, tod_agent::AgentPlatform::OpenAi]);
    model.doc.set(Some(doc));

    // Provider order: an ordered list, moved by keys.
    shell.show_settings_page("Agents");
    ui.prepare_frame();
    assert!(view.find("setting-provider_order-row-claude").is_some() && view.find("setting-provider_order-row-open_ai").is_some(), "the providers are an ordered list");
    assert!(view.find("setting-provider_order-grip-claude").is_some(), "each can be dragged");
    let list = view.find("setting-provider_order").expect("the list is one control");
    assert!(ui.input.focus(&ui.scene, Some(list)), "the list takes the keyboard");
    press(ui, Key::ArrowDown, false);
    assert_eq!(model.cursor("provider_order"), 1, "↓ moves over the items");
    press(ui, Key::ArrowUp, false);
    assert_eq!(model.cursor("provider_order"), 0);
    // A new saved order moves the rows; none is built again.
    let row = view.find("setting-provider_order-row-claude");
    let mut doc = model.doc.with_untracked(Clone::clone).expect("the document given above");
    doc.agent_provider_order = Some(vec![tod_agent::AgentPlatform::OpenAi, tod_agent::AgentPlatform::Claude]);
    model.doc.set(Some(doc));
    ui.prepare_frame();
    assert_eq!(view.find("setting-provider_order-row-claude"), row, "the row moves, kept");
    assert_eq!(view.find("setting-provider_order"), Some(list), "the list is kept");

    // Milestones: toggle tags, moved over and toggled by keys.
    shell.show_settings_page("Data and privacy");
    ui.prepare_frame();
    let advanced = view.find("settings-advanced-journey-details").expect("Journey details is folded");
    let bounds = ui.scene.borrow().visible_bounds(advanced).expect("on screen");
    let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
    let button = zgx::input::PointerButton::Primary;
    ui.dispatch(zgx::input::InputEvent::PointerDown { x, y, button });
    ui.dispatch(zgx::input::InputEvent::PointerUp { x, y, button });
    ui.prepare_frame();
    assert!(view.find("setting-journey_milestones-review").is_some(), "every phase is a tag");
    let strip = view.find("setting-journey_milestones").expect("the tags are one control");
    assert!(ui.input.focus(&ui.scene, Some(strip)), "the tags take the keyboard");
    press(ui, Key::ArrowRight, false);
    press(ui, Key::ArrowRight, false);
    assert_eq!(model.cursor("journey_milestones"), 2, "→ moves over the tags");
    press(ui, Key::ArrowLeft, false);
    assert_eq!(model.cursor("journey_milestones"), 1);
    // The cursor moved without the tags being built again.
    assert_eq!(view.find("setting-journey_milestones"), Some(strip), "the tags are kept");

    // A list: a refused Save keeps what is being edited.
    let click = |ui: &mut zgx::widgets::Ui, id: &str| {
        let node = view.find(id).unwrap_or_else(|| panic!("{id} is shown"));
        // A button that stayed keeps the keyboard, and `focus` says nothing changed.
        if ui.input.focused() != Some(node) {
            assert!(ui.input.focus(&ui.scene, Some(node)), "{id} takes the keyboard");
        }
        press(ui, Key::Enter, false);
    };
    let mut doc = model.doc.with_untracked(Clone::clone).expect("the document given above");
    doc.pr_readiness.bots.clear();
    model.doc.set(Some(doc));
    shell.show_settings_page("Pull requests");
    ui.prepare_frame();
    click(ui, "review_bots-add");
    click(ui, "review_bots-add");
    let name = view.find("review_bots-1-name").expect("the new entry is open");
    assert!(ui.input.focus(&ui.scene, Some(name)), "its name takes the keyboard");
    ui.dispatch(zgx::input::InputEvent::Text("typed".into()));
    ui.prepare_frame();
    // The first entry has no name, so the list is refused.
    click(ui, "review_bots-save");
    assert!(view.find("review_bots-error").is_some(), "the refusal is said");
    assert_eq!(view.find("review_bots-1-name"), Some(name), "the open entry and its field are kept");
    assert!(view.find("review_bots-0-summary").is_some(), "no unsaved entry is lost");
    model.errors.update(|errors| {
        errors.clear();
    });
    model.doc.set(None);
}

/// The words a search also finds `item` by: its section and its choices.
fn choice_words<S: 'static>(section: &str, item: &model::Item<S>) -> String {
    use model::Kind;
    let labels: Vec<&str> = match &item.kind {
        Kind::Segmented(options) | Kind::Menu(options) | Kind::Tags(options) | Kind::Order(options) => options.iter().map(|(_, label)| *label).collect(),
        _ => Vec::new(),
    };
    format!("{section} {}", labels.join(" "))
}

/// Every item of `sections` as a search result: the control itself, over `model`.
fn entries<S: model::Doc>(page: &'static str, model: &Model<S>, sections: &'static [Section<S>]) -> Vec<crate::shell::settings::SearchEntry> {
    let mut out = Vec::new();
    for section in sections {
        for item in section.items {
            let model = model.clone();
            out.push(crate::shell::settings::SearchEntry {
                page,
                name: item.name.to_string(),
                hint: item.hint.to_string(),
                words: choice_words(section.title, item),
                build: Rc::new(move || {
                    model.ensure_loaded();
                    view::item_row(&model, item)
                }),
            });
        }
    }
    out
}

/// The titles of the sections of `lists`, in order (a section with none is not one a person can name).
fn titles<S: 'static>(lists: &[&'static [Section<S>]]) -> Vec<&'static str> {
    lists.iter().flat_map(|sections| sections.iter()).map(|section| section.title).filter(|title| !title.is_empty()).collect()
}

/// `first` and then `more`.
fn with(mut first: Vec<&'static str>, more: &[&'static str]) -> Vec<&'static str> {
    first.extend_from_slice(more);
    first
}

/// The sections of the Cloud sandboxes page, in page order: the account's
/// (`sandbox_account::SECTIONS`) with the API key after the workspace and the
/// golden refresh after them, then the idle limits.
pub const CLOUD_SANDBOX_SECTIONS: &[&str] = &["Workspace", "API key", "New sandboxes", "Commit author", "Replaced commands", "Golden sandboxes", "When idle", "Machine and orchestrator"];

/// Register every page this module owns. `links` is the General page's `tod://`
/// link registration (the app's own, which needs the platform).
pub fn register(shell: &Shell, cx: &mut WindowContext, root: PathBuf, access: Option<FleetAccess>, files: Option<crate::files_impact::FilesImpact>, links: Rc<dyn Fn() -> View>) -> CommandKeysUi {
    let tod: Model<TodSettings> = Model::new(cx, root.clone(), access.clone());
    SMOKE_MODEL.with(|slot| *slot.borrow_mut() = Some(tod.clone()));
    // Every setting a search can show as its own control (REQ-SETTINGS-01).
    let mut found = Vec::new();
    found.extend(entries("General", &tod, tod_items::GENERAL));
    found.extend(entries("Agents", &tod, tod_items::AGENTS));
    found.extend(entries("Accounts", &tod, tod_items::ACCOUNTS));
    found.extend(entries("Locations", &tod, tod_items::LOCATION_SETTINGS));
    found.extend(entries("Cloud sandboxes", &tod, tod_items::SANDBOX_IDLE));
    found.extend(entries("Reviews and requests", &tod, tod_items::REVIEWS));
    found.extend(entries("Pull requests", &tod, tod_items::PULL_REQUESTS));
    found.extend(entries("Data and privacy", &tod, tod_items::DATA));
    let page = |group: &'static str, name: &'static str, about: &'static str, keywords: &'static str, sections: Vec<&'static str>, build: Rc<dyn Fn() -> View>| {
        shell.add_settings_page(Page { group, name, about, keywords, sections, build });
    };

    let m = tod.clone();
    page(
        "You",
        "General",
        "The window, and the apps tod hands things to.",
        keywords("link tod:// scheme open", &[tod_items::GENERAL]),
        with(titles(&[tod_items::GENERAL]), &["Links"]),
        Rc::new(move || column().w_full().gap(14.).child(view::page_view(&m, tod_items::GENERAL)).child(links()).into()),
    );

    let prefs: Model<notifications::Prefs> = Model::new(cx, root.clone(), access.clone());
    found.extend(entries("Notifications", &prefs, notifications::SECTIONS));
    let notify = notify_tools::Tools::new(cx, access.clone());
    page(
        "You",
        "Notifications",
        "What tod tells you about, and how. A notification names the task, and clicking it opens it.",
        keywords("desktop alert quiet hours sound badge", &[notifications::SECTIONS]),
        with(titles(&[notifications::SECTIONS]), &["Desktop delivery"]),
        Rc::new(move || {
            column()
                .w_full()
                .gap(14.)
                .child(view::page_view(&prefs, notifications::SECTIONS))
                .child(notify.view())
                .child(
                    text("These choices are saved in this data root and read by tod-agentd, which sends the desktop ones. Install terminal-notifier (brew install terminal-notifier) so a click opens the task and a settled one is cleared; without it the desktop notification cannot do either. Muting a task is in its inspector. The work still counts in the status bar however you choose.")
                        .id("notify-note")
                        .w_full()
                        .text_wrap(true)
                        .text_size(theme::TEXT_SM)
                        .text_color(tok::TEXT_TERTIARY),
                )
                .into()
        }),
    );

    let m = tod.clone();
    let checks = access.is_some();
    let adapter = claude_adapter::Adapter::new(cx, tod_store::install::claude_adapter_dir());
    page(
        "Agents",
        "Agents",
        "Which agents do the work, and how many at once. A task or a workflow step can override the agent.",
        keywords("provider model effort claude codex sessions context budget acp adapter npm install", &[tod_items::AGENTS]),
        with(titles(&[tod_items::AGENTS]), &["Adapters"]),
        Rc::new(move || {
            // It asks npm: not with no data root, as in the smoke test.
            if checks {
                adapter.ensure_checked();
            }
            column()
                .w_full()
                .gap(14.)
                .child(view::page_view(&m, tod_items::AGENTS))
                .child(section_block("Adapters", vec![card(vec![adapter.row()]).into()]))
                .into()
        }),
    );
    let secrets = Rc::new(secrets::Secrets::new(cx, root.clone(), access.clone()));
    let github: Model<github_tokens::Tokens> = Model::new(cx, root.clone(), access.clone());
    let token_rows = dyn_secrets::DynSecrets::new(cx, "github-token", root.clone(), access.clone(), std::sync::Arc::new(github_tokens::Names));
    let github_tools = github_tokens::Tools::new(cx, root.clone());
    let sites = cloudflare::Sites::new(cx, root.clone(), access.clone());
    let m = tod.clone();
    let s = secrets.clone();
    page(
        "Agents",
        "Accounts",
        "Every sign-in and key in one place. Secrets are kept in the system keychain, can be replaced or removed, and are never shown again.",
        Box::leak(
            format!(
                "{} {}",
                keywords("keychain secret token key linear github claude codex openai", &[tod_items::ACCOUNTS]),
                keywords("repository owner organization cloudflare access site sign in cloudflared", &[github_tokens::SECTIONS])
            )
            .into_boxed_str(),
        ),
        with(
            vec!["Work tracking and code"],
            &["A token for each repository or owner", "Sites behind Cloudflare Access", "Agents in the cloud", "Storage"],
        ),
        Rc::new(move || {
            github.ensure_loaded();
            sites.refresh();
            let (github_model, github_secrets, tools, sites_view) = (github.clone(), token_rows.clone(), github_tools.view(), sites.view());
            // The token rows follow the list: one for each entry that is saved.
            let tokens = github_secrets.view_following("Add an entry above, then add its token here.", github.doc.clone());
            column()
                .w_full()
                .gap(14.)
                .child(section_block("Work tracking and code", vec![card(secrets::rows(&s, &[&secrets::LINEAR, &secrets::GITHUB])).into()]))
                .child(view::page_view(&github_model, github_tokens::SECTIONS))
                .child(tokens)
                .child(tools)
                .child(section_block("Sites behind Cloudflare Access", vec![sites_view]))
                .child(section_block(
                    "Agents in the cloud",
                    vec![
                        text("Agents on this computer use their own sign-in.")
                            .w_full()
                            .text_wrap(true)
                            .text_size(theme::TEXT_SM)
                            .text_color(tok::TEXT_TERTIARY)
                            .into(),
                        card(secrets::rows(&s, &[&secrets::CLAUDE, &secrets::CODEX_SUBSCRIPTION, &secrets::CODEX_API])).into(),
                    ],
                ))
                .child(view::page_view(&m, tod_items::ACCOUNTS))
                .into()
        }),
    );

    if let (Some(access), Some(files)) = (access.clone(), files) {
        let places = locations::Locations::new(cx, access, files);
        let m = tod.clone();
        page(
            "Workspaces",
            "Locations",
            "Where a task’s files come from. A task picks one, and everything under it inherits the choice.",
            keywords("files worktree container sandbox repository branch treehouse", &[tod_items::LOCATION_SETTINGS]),
            with(vec!["Locations"], &titles(&[tod_items::LOCATION_SETTINGS])),
            Rc::new(move || {
                places.reload();
                column()
                    .w_full()
                    .gap(14.)
                    .child(section_block("Locations", vec![places.view()]))
                    .child(view::page_view(&m, tod_items::LOCATION_SETTINGS))
                    .into()
            }),
        );
    }

    let account: Model<sandbox_account::Account> = Model::new(cx, root.clone(), access.clone());
    let connection = blaxel_check::Connection::new(cx, root.clone());
    connection.watch(cx, &account, &secrets);
    let golden = golden_refresh::Golden::new(cx, root.clone());
    found.extend(entries("Cloud sandboxes", &account, sandbox_account::SECTIONS));
    let blaxel = secrets.clone();
    let m = tod.clone();
    page(
        "Workspaces",
        "Cloud sandboxes",
        "Sandboxes that run tasks in the cloud. Each task gets its own.",
        Box::leak(format!("{} {}", keywords("blaxel workspace image commit author email golden refresh remake", &[sandbox_account::SECTIONS]), keywords("idle disconnect terminal zed", &[tod_items::SANDBOX_IDLE])).into_boxed_str()),
        CLOUD_SANDBOX_SECTIONS.to_vec(),
        Rc::new(move || {
            column()
                .w_full()
                .gap(14.)
                .child(view::page_view(&account, &sandbox_account::SECTIONS[..1]))
                .child(section_block("API key", vec![card({
                    let mut rows = secrets::rows(&blaxel, &[&secrets::BLAXEL]);
                    rows.push(connection.row());
                    rows
                }).into()]))
                .child(view::page_view(&account, &sandbox_account::SECTIONS[1..4]))
                .child(section_block("Golden sandboxes", vec![card(vec![golden.row()]).into()]))
                .child(view::page_view(&m, tod_items::SANDBOX_IDLE))
                .child(view::page_view(&account, &sandbox_account::SECTIONS[4..]))
                .into()
        }),
    );

    if let Some(access) = access.clone() {
        let open = shell.clone();
        let vms = cloud_vms::CloudVms::new(cx, access, Rc::new(move |task| {
            // Settings covers the panels the task is shown in.
            open.set_settings(false);
            open.show_task(task);
        }));
        page(
            "Workspaces",
            "Cloud VMs",
            "The workspace’s sandboxes: how each is billed, and the task it belongs to. Looking wakes none.",
            "blaxel sandbox vm virtual machine billing standby orphan golden delete list",
            vec!["Sandboxes"],
            Rc::new(move || {
                vms.reload();
                section_block("Sandboxes", vec![vms.view()])
            }),
        );
    }

    let databases: Model<databases::Databases> = Model::new(cx, root.clone(), access.clone());
    let services: Model<services::Services> = Model::new(cx, root.clone(), access.clone());
    let service_rows = dyn_secrets::DynSecrets::new(cx, "service-credential", root.clone(), access.clone(), std::sync::Arc::new(services::Credentials));
    found.extend(entries("Databases and services", &databases, databases::SECTIONS));
    page(
        "Workspaces",
        "Databases and services",
        "What agents in the cloud can reach through this computer. Nothing here is stored in a sandbox.",
        Box::leak(
            format!(
                "{} {}",
                keywords("database postgres aws rds login", &[databases::SECTIONS]),
                keywords("hatchet redis api credential token", &[services::SECTIONS])
            )
            .into_boxed_str(),
        ),
        with(with(titles(&[databases::SECTIONS]), &titles(&[services::SECTIONS])), &["Service credentials"]),
        Rc::new(move || {
            services.ensure_loaded();
            let credentials = service_rows.view_following("Add a service above, then add its credential here.", services.doc.clone());
            column()
                .w_full()
                .gap(14.)
                .child(view::page_view(&databases, databases::SECTIONS))
                .child(view::page_view(&services, services::SECTIONS))
                .child(section_block("Service credentials", vec![credentials]))
                .into()
        }),
    );

    let presets: Model<presets::Presets> = Model::new(cx, root.clone(), access.clone());
    page(
        "Workspaces",
        "Environment presets",
        "Ready-made services to add to a task’s environment. The secret itself is entered on the task.",
        keywords("environment variable host header bearer basic test service", &[presets::SECTIONS]),
        titles(&[presets::SECTIONS]),
        Rc::new(move || {
            column()
                .w_full()
                .gap(14.)
                .child(view::page_view(&presets, presets::SECTIONS))
                .child(
                    text(format!("tod ships these: {}. A preset of yours with the same id replaces it.", presets::bundled_ids()))
                        .id("presets-bundled")
                        .w_full()
                        .text_wrap(true)
                        .selectable(true)
                        .text_size(theme::TEXT_SM)
                        .text_color(tok::TEXT_TERTIARY),
                )
                .into()
        }),
    );

    let m = tod.clone();
    page(
        "Process",
        "Reviews and requests",
        "How work is judged, and what reaches you. Checks, skills and agents belong to each workflow step.",
        keywords("review rounds quick fix triage evaluate", &[tod_items::REVIEWS]),
        titles(&[tod_items::REVIEWS]),
        Rc::new(move || view::page_view(&m, tod_items::REVIEWS)),
    );
    let m = tod.clone();
    page(
        "Process",
        "Pull requests",
        "What makes a pull request ready, and how long tod keeps working on it.",
        keywords("review bots feedback rounds ci reruns working day", &[tod_items::PULL_REQUESTS]),
        titles(&[tod_items::PULL_REQUESTS]),
        Rc::new(move || view::page_view(&m, tod_items::PULL_REQUESTS)),
    );

    let m = tod.clone();
    page(
        "Data",
        "Data and privacy",
        "What tod keeps on this computer, and what leaves it.",
        keywords("journeys relay transcripts logs storage privacy data folder root", &[tod_items::DATA]),
        with(titles(&[tod_items::DATA]), &["Folders"]),
        Rc::new({
            let root = root.clone();
            move || {
                column()
                    .w_full()
                    .gap(14.)
                    .child(view::page_view(&m, tod_items::DATA))
                    .child(section_block("Folders", vec![card(vec![
                        setting_row("Data folder", "Tasks, settings and history. Chosen when tod starts.", path_text("data-folder", &root)),
                        setting_row("Log folder", "Diagnostic logs.", path_text("log-folder", &tod_store::TodPaths::at(&root).log_dir())),
                    ]).into()]))
                    .into()
            }
        }),
    );

    let m = tod.clone();
    page(
        "Data",
        "Changed from default",
        "Every setting you have moved off its default, wherever it lives.",
        "reset default changed modified",
        Vec::new(),
        Rc::new(move || changed_page(&m)),
    );

    shell.add_settings_entries(found);

    // Keyboard shortcuts: the commands that have no key, each with its own field.
    let keys = CommandKeysUi::new(cx, root, access.clone(), shell.clone());
    let shown = keys.clone();
    shell.extend_settings_page("Keyboard shortcuts", Rc::new(move || shown.view()));
    keys
}

fn path_text(id: &str, path: &std::path::Path) -> View {
    text(path.display().to_string()).id(id.to_string()).max_w(360.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).into()
}

/// The sections of `tod.yml` a "Changed from default" page covers, in page order.
fn all_tod_sections() -> Vec<&'static Section<TodSettings>> {
    [
        tod_items::GENERAL,
        tod_items::AGENTS,
        tod_items::ACCOUNTS,
        tod_items::LOCATION_SETTINGS,
        tod_items::SANDBOX_IDLE,
        tod_items::REVIEWS,
        tod_items::PULL_REQUESTS,
        tod_items::DATA,
    ]
    .into_iter()
    .flat_map(|sections| sections.iter())
    .collect()
}

/// What "Changed from default" shows.
#[derive(Clone, PartialEq)]
enum Changed {
    Failed(String),
    Loading,
    Nothing,
    Rows,
}

fn changed_page(model: &Model<TodSettings>) -> View {
    model.ensure_loaded();
    let watch = model.clone();
    let model = model.clone();
    switch(
        move || {
            let error = watch.load_error.get();
            if !error.is_empty() {
                Changed::Failed(error)
            } else if watch.doc.with(Option::is_none) {
                Changed::Loading
            } else if watch.changed(&all_tod_sections()).is_empty() {
                Changed::Nothing
            } else {
                Changed::Rows
            }
        },
        move |state, cx| match state {
            Changed::Failed(error) => text(error).selectable(true).text_wrap(true).text_color(tok::DANGER),
            Changed::Loading => text("Loading…").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
            Changed::Nothing => text("Everything is at its default.").id("nothing-changed").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
            Changed::Rows => {
                let (read, rows) = (model.clone(), model.clone());
                let list = keyed_card(
                    &cx.runtime(),
                    move || {
                        let default = TodSettings::default();
                        let changed = read.changed(&all_tod_sections());
                        read.doc.with(|doc| {
                            let Some(doc) = doc else { return Vec::new() };
                            changed
                                .iter()
                                .map(|item| (item.id, (item.describe(&(item.read)(doc)), item.describe(&(item.read)(&default)))))
                                .collect()
                        })
                    },
                    move |id, (now, was)| changed_row(&rows, id, &now, &was),
                );
                column().w_full().gap(8.).child(list)
            }
        },
    )
}

fn changed_row(model: &Model<TodSettings>, id: &'static str, now: &str, was: &str) -> View {
    let Some(item) = all_tod_sections().into_iter().flat_map(|section| section.items.iter()).find(|item| item.id == id) else {
        return column();
    };
    let reset = model.clone();
    let use_default = button()
        .id(format!("reset-{}", item.id))
        .accessible_label(format!("Put back the default of {}", item.name))
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text("Use the default").text_size(theme::TEXT_SM))
        .on_click(move || reset.reset(item));
    setting_row(
        item.name,
        &format!("Now {}. Default {}.", shown_value(now), shown_value(was)),
        column().gap(4.).items_end().child(use_default).child(view::error_line(model, item)).into(),
    )
}

fn shown_value(value: &str) -> String {
    match value {
        "" => "empty".to_string(),
        other => other.to_string(),
    }
}

/// The page's "Commands without a key" section: one shortcut field each.
#[derive(Clone)]
pub struct CommandKeysUi {
    root: PathBuf,
    store: model::Store,
    shell: Shell,
    keys: Signal<Option<CommandKeys>>,
    /// The command waiting for new keys, and why the last were refused.
    recording: Signal<Option<(&'static str, String)>>,
    error: Signal<String>,
    saving: Rc<std::sync::Mutex<()>>,
    tasks: zgx_desktop::TaskSpawner,
}

impl CommandKeysUi {
    fn new(cx: &WindowContext, root: PathBuf, store: model::Store, shell: Shell) -> Self {
        Self {
            root,
            store,
            shell,
            keys: cx.ui.signal(None),
            recording: cx.ui.signal(None),
            error: cx.ui.signal(String::new()),
            saving: Rc::new(std::sync::Mutex::new(())),
            tasks: cx.tasks.clone(),
        }
    }

    /// Read the saved keys, off the UI thread, unless they are read.
    pub fn load(&self) {
        if self.keys.with_untracked(Option::is_some) {
            return;
        }
        let (root, store, me) = (self.root.clone(), self.store.clone(), self.clone());
        jobs::run(&self.tasks, move || CommandKeys::load(&root, &store), move |result| match result {
            Ok(keys) => {
                me.keys.set(Some(keys));
            }
            Err(error) => {
                me.error.set(error);
            }
        });
    }

    /// The saved keys: `None` until read.
    pub fn keys(&self) -> Signal<Option<CommandKeys>> {
        self.keys.clone()
    }

    /// The palette command whose key is this one, by its palette id.
    pub fn command_for(&self, key: &str, primary: bool, alt: bool, shift: bool) -> Option<String> {
        self.keys.with_untracked(|keys| {
            keys.as_ref()?.keys.iter().find(|(_, shortcut)| shortcut.matches(key, primary, alt, shift)).map(|(id, _)| command_keys::palette_id(id))
        })
    }

    /// The label of the key of palette command `palette_id`.
    pub fn label_of(&self, palette_id: &str) -> Option<String> {
        let id = command_keys::storage_id(palette_id);
        self.keys.with_untracked(|keys| keys.as_ref()?.keys.get(&id).map(|shortcut| shortcut.label()))
    }

    /// Give palette command `palette_id` the key, or say why not (a key in use
    /// names its owner). Saved off the UI thread.
    pub fn give(&self, palette_id: &str, shortcut: Shortcut) -> Result<(), String> {
        crate::live::refuse_write("Giving a shortcut")?;
        let mut keys = self.keys.with_untracked(|k| k.clone()).ok_or_else(|| "The shortcuts are still loading.".to_string())?;
        keys.assign(&command_keys::storage_id(palette_id), shortcut, self.follow())?;
        self.write(keys);
        Ok(())
    }

    /// Take the key of palette command `palette_id` away. Saved off the UI thread.
    pub fn take_away(&self, palette_id: &str) -> Result<(), String> {
        crate::live::refuse_write("Removing a shortcut")?;
        let mut keys = self.keys.with_untracked(|k| k.clone()).ok_or_else(|| "The shortcuts are still loading.".to_string())?;
        keys.remove(&command_keys::storage_id(palette_id));
        self.write(keys);
        Ok(())
    }

    fn follow(&self) -> Shortcut {
        self.shell.state.with_untracked(|s| s.appearance.follow_key)
    }

    /// Save `next` off the UI thread; the window shows it once it is written.
    fn write(&self, next: CommandKeys) {
        let (store, me) = (self.store.clone(), self.clone());
        let _turn = self.saving.clone();
        jobs::run(&self.tasks, move || next.save(&store).map(|()| next), move |result| match result {
            Ok(saved) => {
                me.error.set(String::new());
                me.keys.set(Some(saved));
            }
            Err(error) => {
                me.error.set(format!("Not saved. {error}"));
            }
        });
    }

    fn start(&self, id: &'static str) {
        self.recording.set(Some((id, String::new())));
        self.error.set(String::new());
        let me = self.clone();
        // The window's key handler gives the next key to this recorder first.
        self.shell.set_key_hook(Some(Rc::new(move |key: &Key, modifiers: Modifiers| me.record(key, modifiers))));
    }

    fn stop(&self) {
        self.recording.set(None);
        self.shell.set_key_hook(None);
    }

    /// Esc keeps the old keys; a modifier alone waits; anything else is set or
    /// refused with the reason. True when the key was this recorder's.
    fn record(&self, key: &Key, modifiers: Modifiers) -> bool {
        let Some((id, _)) = self.recording.with_untracked(Clone::clone) else { return false };
        match key {
            Key::Escape => self.stop(),
            Key::Character(c) => {
                let outcome = Shortcut::record(c, modifiers.primary_shortcut(), modifiers.alt, modifiers.shift).and_then(|shortcut| {
                    let mut keys = self.keys.with_untracked(|k| k.clone()).ok_or_else(|| "The shortcuts are still loading.".to_string())?;
                    keys.assign(id, shortcut, self.follow())?;
                    Ok(keys)
                });
                match outcome {
                    Ok(keys) => {
                        self.stop();
                        self.write(keys);
                    }
                    Err(refused) => {
                        self.recording.set(Some((id, refused)));
                    }
                }
            }
            Key::Delete | Key::Backspace => {
                if let Some(mut keys) = self.keys.with_untracked(|k| k.clone()) {
                    keys.remove(id);
                    self.stop();
                    self.write(keys);
                }
            }
            _ => {}
        }
        true
    }

    /// The sections and their rows are built once: a new key, a refusal or a
    /// recording changes only its own row.
    fn view(&self) -> View {
        self.load();
        let error = self.error.clone();
        let error = switch_or_none(
            move || error.get(),
            move |error, _| {
                (!error.is_empty())
                    .then(|| text(error).id("command-keys-error").selectable(true).text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::DANGER))
            },
        );
        let me = self.clone();
        let (keys, failed) = (self.keys.clone(), self.error.clone());
        let groups = switch(
            move || {
                let loaded = keys.with(Option::is_some);
                (loaded, !loaded && failed.with(|e| !e.is_empty()))
            },
            move |(loaded, failed), _| {
                // Never "Loading…" for good: a failed read says so (above) and can be tried again.
                if failed {
                    let again = me.clone();
                    return button()
                        .id("command-keys-retry")
                        .h(theme::CONTROL_HEIGHT_SM + 4.)
                        .px(10.)
                        .rounded(theme::RADIUS_MD)
                        .items_center()
                        .bg(tok::BUTTON_BG)
                        .child(text("Try again").text_size(theme::TEXT_SM))
                        .on_click(move || {
                            again.error.set(String::new());
                            again.load();
                        });
                }
                if !loaded {
                    return text("Loading…").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY);
                }
                me.command_groups()
            },
        );
        section_block(
            "Commands you can give a key",
            vec![
                text("A command with no key can be given one here. Enter on Change, then press the keys; Esc keeps the old one, Delete removes it. Any other palette command can be given a key from the palette: highlight it and press Shift+Enter. The palette runs a command by its key.")
                    .w_full()
                    .text_wrap(true)
                    .text_size(theme::TEXT_SM)
                    .text_color(tok::TEXT_TERTIARY)
                    .into(),
                column().w_full().gap(8.).child(error).child(groups).into(),
            ],
        )
    }

    /// Each group of commands is a section of its own.
    fn command_groups(&self) -> View {
        let mut groups: Vec<(&'static str, Vec<View>)> = Vec::new();
        for command in COMMANDS {
            let row = self.command_row(command);
            match groups.last_mut() {
                Some((group, rows)) if *group == command.group => rows.push(row),
                _ => groups.push((command.group, vec![row])),
            }
        }
        let mut out = column().w_full().gap(8.);
        for (group, rows) in groups {
            out = out.child(section_block(group, vec![card(rows)]));
        }
        // Keys given from the palette to commands this page does not list.
        let others = |keys: &Option<CommandKeys>| -> Vec<String> {
            keys.iter().flat_map(|keys| keys.keys.keys()).filter(|id| !COMMANDS.iter().any(|c| c.id == id.as_str())).cloned().collect()
        };
        let (me, keys) = (self.clone(), self.keys.clone());
        out.child(switch_or_none(
            move || keys.with(|keys| !others(keys).is_empty()),
            move |any, cx| {
                any.then(|| {
                    let (keys, names, rows) = (me.keys.clone(), me.clone(), me.clone());
                    let runtime = cx.runtime();
                    let untracked = runtime.clone();
                    let list = keyed_card(
                        &runtime,
                        move || {
                            let ids = keys.with(others);
                            let offered = untracked.untracked(|| names.shell.palette_offer().commands);
                            ids.into_iter()
                                .map(|id| {
                                    let name = offered
                                        .iter()
                                        .find(|c| c.id == command_keys::palette_id(&id))
                                        .map_or_else(|| command_keys::readable(&id), |c| c.label.clone());
                                    (id, name)
                                })
                                .collect()
                        },
                        move |id: String, name: String| rows.command_row(other_command(&id, &name)),
                    );
                    section_block("Other palette commands", vec![list])
                })
            },
        ))
    }

    fn command_row(&self, command: &'static command_keys::Command) -> View {
        let start = self.clone();
        let (keys, recording) = (self.keys.clone(), self.recording.clone());
        let stack = switch_keeping_focus(
            move || {
                let key = keys.with(|keys| keys.as_ref().and_then(|keys| keys.keys.get(command.id).copied()));
                let refused = recording.with(|r| r.as_ref().filter(|(id, _)| *id == command.id).map(|(_, say)| say.clone()));
                (key, refused)
            },
            move |(key, recording), _| {
                let start = start.clone();
                let shown = match (&recording, key) {
                    (Some(_), _) => "Press the new keys…  Esc cancels".to_string(),
                    (None, Some(key)) => key.label(),
                    (None, None) => "None".to_string(),
                };
                let mut stack = column().gap(4.).items_end().child(
                    row()
                        .gap(8.)
                        .items_center()
                        .child(text(shown).id(format!("key-{}", command.id)).text_size(theme::TEXT_MD))
                        .child(
                            button()
                                .id(format!("key-{}-change", command.id))
                                .accessible_label(format!("Change the shortcut of {}", command.name))
                                .h(theme::CONTROL_HEIGHT_SM + 4.)
                                .px(10.)
                                .rounded(theme::RADIUS_MD)
                                .items_center()
                                .bg(tok::BUTTON_BG)
                                .hover(|style| style.bg(tok::BUTTON_HOVER))
                                .child(text("Change").text_size(theme::TEXT_SM))
                                .on_click(move || start.start(command.id)),
                        ),
                );
                if let Some(refused) = recording.filter(|say| !say.is_empty()) {
                    stack = stack.child(text(refused).id(format!("key-{}-error", command.id)).max_w(300.).text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::DANGER));
                }
                stack
            },
        );
        setting_row(command.name, command.hint, stack)
    }
}

/// The window's smoke checks for Settings' data: every item reads and writes its own
/// value, notification defaults are the doc's, and a shortcut in use names its owner.
pub fn smoke_check() {
    secrets_smoke();
    account_lists_smoke();
    let defaults = TodSettings::default();
    for section in all_tod_sections() {
        for item in section.items {
            let mut copy = defaults.clone();
            let shown = (item.read)(&copy);
            (item.write)(&mut copy, &shown).unwrap_or_else(|error| panic!("{} refused its own value: {error}", item.id));
        }
    }
    assert_eq!(notifications::Prefs::default().delivery("decision"), tod_store::machine_settings::Delivery::Desktop);
    let mut keys = CommandKeys::default();
    let key = Shortcut { key: 'j', primary: true, alt: true, shift: false };
    keys.assign("defer", key, Shortcut::follow()).expect("a free combination");
    assert!(keys.assign("resume", key, Shortcut::follow()).unwrap_err().contains("Defer task"));
}

/// The settings document: the one list of pages and sections.
const SETTINGS_DOC: &str = include_str!("../../../../doc/redesign/settings.md");

/// The pages `settings.md` lists under "Pages and sections", each with its group
/// and sections, in the document's order.
pub fn documented_index(text: &str) -> Vec<(String, String, Vec<String>)> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("## ") {
            inside = line.trim() == "## Pages and sections";
            continue;
        }
        if !inside || !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.trim().trim_matches('|').split('|').map(str::trim).collect();
        let [group, page, sections] = cells[..] else { continue };
        if group == "Group" || group.starts_with('-') {
            continue;
        }
        let sections = if sections == "none" { Vec::new() } else { sections.split(';').map(|s| s.trim().to_string()).collect() };
        out.push((group.to_string(), page.to_string(), sections));
    }
    out
}

/// The window's pages and sections are the ones `settings.md` lists, in its order.
pub fn smoke_index(shell: &Shell) {
    let documented = documented_index(SETTINGS_DOC);
    let built: Vec<(String, String, Vec<String>)> = shell
        .settings_index()
        .into_iter()
        .map(|(group, page, sections)| (group.to_string(), page.to_string(), sections.into_iter().map(str::to_string).collect()))
        .collect();
    assert_eq!(built, documented, "the Settings pages and sections are the list in doc/redesign/settings.md");
    // Every one is a palette result that opens it.
    let offer = shell.palette_offer();
    assert_eq!(offer.pages.len(), documented.len());
    assert_eq!(offer.sections.len(), documented.iter().map(|(_, _, s)| s.len()).sum::<usize>());
}

/// Each list the account and environment pages edit reads its own empty value back, and the
/// words of an expiry and of the Blaxel sign-in choice are the ones the doc names.
fn account_lists_smoke() {
    fn round_trips<S: model::Doc>(sections: &'static [Section<S>]) {
        for section in sections {
            for item in section.items {
                let mut doc = S::default();
                let shown = (item.read)(&doc);
                (item.write)(&mut doc, &shown).unwrap_or_else(|error| panic!("{} refused its own value: {error}", item.id));
                assert_eq!((item.read)(&doc), shown, "{} does not read back what it wrote", item.id);
            }
        }
    }
    round_trips(github_tokens::SECTIONS);
    round_trips(services::SECTIONS);
    round_trips(presets::SECTIONS);
    round_trips(sandbox_account::SECTIONS);
    assert_eq!(cloudflare::expiry_words(Some(10), 10), "Expired: sign in again");
    assert!(blaxel_check::check(std::path::Path::new("/nonexistent-tod-smoke-root")).is_err());
}

/// A command given a key from the palette that Settings does not list, as a row.
/// Kept for the life of the program, one for each id and name.
fn other_command(id: &str, name: &str) -> &'static command_keys::Command {
    thread_local! {
        static KNOWN: std::cell::RefCell<std::collections::BTreeMap<(String, String), &'static command_keys::Command>> = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
    }
    KNOWN.with(|known| {
        *known.borrow_mut().entry((id.to_string(), name.to_string())).or_insert_with(|| {
            Box::leak(Box::new(command_keys::Command {
                id: crate::intern(id),
                name: crate::intern(name),
                hint: "Given a key from the palette.",
                group: "Other palette commands",
            }))
        })
    })
}

/// Every secret the Accounts page offers has its own id, and a value with a space is refused before it is sent.
fn secrets_smoke() {
    let mut seen = std::collections::BTreeSet::new();
    for spec in secrets::ALL {
        assert!(seen.insert(spec.id), "{} is listed twice", spec.id);
    }
    assert!(secrets::check_value("a b").is_err());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_documented_pages_are_the_page_order_and_the_sections_of_the_pages_drawn_from_settings_lists() {
        let documented = documented_index(SETTINGS_DOC);
        let names: Vec<&str> = documented.iter().map(|(_, page, _)| page.as_str()).collect();
        assert_eq!(names, crate::shell::settings::PAGE_ORDER, "the page list shows the pages in the document's order");
        let groups: Vec<&str> = documented.iter().map(|(group, ..)| group.as_str()).collect();
        assert!(groups.windows(2).all(|w| ["You", "Agents", "Workspaces", "Process", "Data"].iter().position(|g| *g == w[0]) <= ["You", "Agents", "Workspaces", "Process", "Data"].iter().position(|g| *g == w[1])));
        let sections = |page: &str| documented.iter().find(|(_, p, _)| p == page).map(|(_, _, s)| s.clone()).unwrap_or_else(|| panic!("{page} is not documented"));
        let as_strings = |titles: Vec<&'static str>| titles.into_iter().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(sections("General")[..2], as_strings(titles(&[tod_items::GENERAL]))[..]);
        assert_eq!(sections("Agents"), as_strings(with(titles(&[tod_items::AGENTS]), &["Adapters"])));
        assert_eq!(sections("Notifications")[..3], as_strings(titles(&[notifications::SECTIONS]))[..]);
        assert_eq!(sections("Locations")[1..], as_strings(titles(&[tod_items::LOCATION_SETTINGS]))[..]);
        assert_eq!(sections("Cloud sandboxes"), CLOUD_SANDBOX_SECTIONS);
        assert_eq!(sections("Databases and services")[..2], as_strings(with(titles(&[databases::SECTIONS]), &titles(&[services::SECTIONS])))[..]);
        assert_eq!(sections("Environment presets"), as_strings(titles(&[presets::SECTIONS])));
        assert_eq!(sections("Reviews and requests"), as_strings(titles(&[tod_items::REVIEWS])));
        assert_eq!(sections("Pull requests"), as_strings(titles(&[tod_items::PULL_REQUESTS])));
        assert_eq!(sections("Data and privacy")[..3], as_strings(titles(&[tod_items::DATA]))[..]);
        // The account's own sections are the page's, with the API key after the first and the rest after it.
        let account = titles(&[sandbox_account::SECTIONS]);
        assert_eq!(account, ["Workspace", "New sandboxes", "Commit author", "Replaced commands", "Machine and orchestrator"]);
        assert_eq!(titles(&[tod_items::SANDBOX_IDLE]), ["When idle"]);
    }

    #[test]
    fn every_section_title_of_a_page_is_unique_on_it() {
        for (_, page, sections) in documented_index(SETTINGS_DOC) {
            let mut seen = std::collections::BTreeSet::new();
            for section in sections {
                assert!(seen.insert(crate::shell::settings::section_key(&section)), "{page} has {section} twice");
            }
        }
    }
}
