use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tod_core::linear_collection::{Collection, Issue};
use tod_palette::{Item, Kind};
use uuid::Uuid;
use zgx::{compose::prelude::*, reactive::Signal};
use zgx_desktop::WindowContext;

use crate::{ACCENT, App, BACKGROUND, LINE, MUTED, PANEL, Surface, control};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Source {
    LinearAssignedToMe,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Self::LinearAssignedToMe => "Linear · Assigned to me",
        }
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
struct Config {
    id: Uuid,
    name: String,
    source: Source,
}

impl Config {
    fn palette_id(&self) -> String {
        format!("linear-collection-{}", self.id)
    }
}

fn load_configs(path: &Path) -> io::Result<Vec<Config>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

const REFRESH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub(crate) struct Panel {
    path: PathBuf,
    configs: Signal<Vec<Config>>,
    active: Signal<Option<Uuid>>,
    edit: Signal<Option<Uuid>>,
    name: Signal<String>,
    source: Signal<Option<Source>>,
    query: Signal<String>,
    selected: Signal<Option<String>>,
    collection: Signal<Collection>,
    checked: Signal<Option<Instant>>,
    busy: Signal<Option<&'static str>>,
    notice: Signal<String>,
    config_error: Signal<Option<String>>,
    list_scroll: Signal<f32>,
    detail_scroll: Signal<f32>,
}

impl Panel {
    pub(crate) fn new(cx: &WindowContext, path: PathBuf) -> Self {
        let (configs, config_error) = match load_configs(&path) {
            Ok(configs) => (configs, None),
            Err(error) => (
                Vec::new(),
                Some(format!("Could not load saved collection configs. {error}")),
            ),
        };
        let active = configs.first().map(|config| config.id);
        Self {
            path,
            configs: cx.ui.signal(configs),
            active: cx.ui.signal(active),
            edit: cx.ui.signal(None),
            name: cx.ui.signal(String::new()),
            source: cx.ui.signal(None),
            query: cx.ui.signal(String::new()),
            selected: cx.ui.signal(None),
            collection: cx.ui.signal(Collection {
                issues: Vec::new(),
                checked_at: None,
            }),
            checked: cx.ui.signal(None),
            busy: cx.ui.signal(None),
            notice: cx.ui.signal(String::new()),
            config_error: cx.ui.signal(config_error),
            list_scroll: cx.ui.signal(0.),
            detail_scroll: cx.ui.signal(0.),
        }
    }

    pub(crate) fn show(&self, app: &App) {
        if self.active.get().is_some()
            && self
                .checked
                .get()
                .is_none_or(|time| time.elapsed() >= REFRESH_INTERVAL)
        {
            self.refresh(app, self.checked.get().is_none());
        }
    }

    pub(crate) fn search_items(&self) -> Vec<Item> {
        self.configs.with(|configs| {
            configs
                .iter()
                .map(|config| Item {
                    id: config.palette_id(),
                    title: config.name.clone(),
                    kind: Kind::Collection,
                    scope: Some(config.source.label().into()),
                })
                .collect()
        })
    }

    pub(crate) fn open_saved(&self, target: &str, app: &App) -> bool {
        let Some(id) = target
            .strip_prefix("linear-collection-")
            .and_then(|id| Uuid::parse_str(id).ok())
            .filter(|id| {
                self.configs
                    .with(|configs| configs.iter().any(|config| config.id == *id))
            })
        else {
            return false;
        };
        app.open.set(false);
        app.surface.set(Surface::LinearCollections);
        self.open_config(id, app);
        true
    }

    pub(crate) fn start_new(&self) {
        self.start_edit(None);
    }

    fn start_edit(&self, config: Option<Config>) {
        self.notice.set(String::new());
        if let Some(config) = config {
            self.name.set(config.name);
            self.source.set(Some(config.source));
            self.edit.set(Some(config.id));
        } else {
            self.name.set(String::new());
            self.source.set(None);
            self.edit.set(Some(Uuid::new_v4()));
        }
    }

    fn save_config(&self, app: &App) {
        let (Some(id), Some(source)) = (self.edit.get(), self.source.get()) else {
            self.notice.set("Choose a collection source.".into());
            return;
        };
        let name = self.name.get().trim().to_owned();
        if name.is_empty() {
            self.notice.set("Enter a collection name.".into());
            return;
        }
        if let Some(error) = self.config_error.get() {
            self.notice.set(error);
            return;
        }
        let mut configs = self.configs.get();
        if configs
            .iter()
            .any(|config| config.id != id && config.name.eq_ignore_ascii_case(&name))
        {
            self.notice
                .set("A collection with that name already exists.".into());
            return;
        }
        let config = Config { id, name, source };
        if let Some(existing) = configs.iter_mut().find(|config| config.id == id) {
            *existing = config;
        } else {
            configs.push(config);
        }
        if let Err(error) = super::model::save_json(&self.path, &configs) {
            self.notice
                .set(format!("Could not save collection config. {error}"));
            return;
        }
        self.configs.set(configs);
        self.notice.set(String::new());
        self.open_config(id, app);
    }

    fn open_config(&self, id: Uuid, app: &App) {
        if self.active.get() != Some(id) {
            self.query.set(String::new());
            self.selected.set(None);
            self.list_scroll.set(0.);
        }
        self.edit.set(None);
        self.active.set(Some(id));
        self.show(app);
    }

    fn refresh(&self, app: &App, read_cache: bool) {
        let Some(backend) = app.backend.clone() else {
            return;
        };
        if self.busy.get().is_some() {
            return;
        }
        self.busy.set(Some("Checking Linear…"));
        self.notice.set(String::new());
        let panel = self.clone();
        app.tasks.spawn(async move {
            if read_cache && let Ok(Ok(cached)) = backend.linear_assigned(false).await {
                panel.collection.set(cached);
            }
            panel.busy.set(Some("Refreshing assigned Linear tickets…"));
            let notice = match backend.linear_assigned(true).await {
                Ok(Ok(collection)) => {
                    let removed = panel.selected.with(|selected| {
                        selected.as_ref().is_some_and(|id| {
                            !collection.issues.iter().any(|issue| &issue.id == id)
                        })
                    });
                    panel.collection.set(collection);
                    panel.checked.set(Some(Instant::now()));
                    if removed {
                        panel.selected.set(None);
                        "The selected ticket is no longer in your assigned tickets.".into()
                    } else {
                        String::new()
                    }
                }
                Ok(Err(error)) => format!("Could not refresh Linear. {error}"),
                Err(error) => format!("Linear refresh worker failed. {error}"),
            };
            panel.notice.set(notice);
            panel.busy.set(None);
        });
    }

    fn refresh_issue(&self, app: &App, id: String) {
        let Some(backend) = &app.backend else {
            return;
        };
        if self.busy.get().is_some() {
            return;
        }
        self.busy.set(Some("Checking for ticket updates…"));
        self.notice.set(String::new());
        let task = backend.linear_refresh_issue(id.clone());
        let panel = self.clone();
        app.tasks.spawn(async move {
            let notice = match task.await {
                Ok(Ok(issue)) => {
                    panel.collection.update(|collection| {
                        if let Some(slot) = collection.issues.iter_mut().find(|item| item.id == id)
                        {
                            *slot = issue;
                        }
                    });
                    "Checked for ticket updates.".into()
                }
                Ok(Err(error)) => format!("Could not refresh ticket. {error}"),
                Err(error) => format!("Ticket refresh worker failed. {error}"),
            };
            panel.notice.set(notice);
            panel.busy.set(None);
        });
    }

    fn accept(&self, app: &App, id: String) {
        let Some(backend) = &app.backend else {
            return;
        };
        if self.busy.get().is_some() {
            return;
        }
        self.busy.set(Some("Accepting ticket…"));
        self.notice.set(String::new());
        let task = backend.linear_accept(id.clone());
        let panel = self.clone();
        let workspace = app.workspace.clone();
        app.tasks.spawn(async move {
            let notice = match task.await {
                Ok(Ok(task_id)) => {
                    panel.collection.update(|collection| {
                        if let Some(issue) =
                            collection.issues.iter_mut().find(|issue| issue.id == id)
                        {
                            issue.task = Some(task_id);
                            workspace.update(|workspace| {
                                workspace.register_linear_task(
                                    &task_id.to_string(),
                                    issue.identifier.clone(),
                                    issue.title.clone(),
                                );
                            });
                        }
                    });
                    "Ticket accepted as a TOD task.".into()
                }
                Ok(Err(error)) => format!("Could not accept ticket. {error}"),
                Err(error) => format!("Ticket acceptance worker failed. {error}"),
            };
            panel.notice.set(notice);
            panel.busy.set(None);
        });
    }

    pub(crate) fn view(&self, app: &App) -> View {
        let panel = self.clone();
        let status = self.clone();
        let add = self.clone();
        let active_panel = self.clone();
        let app = app.clone();
        column()
            .id("linear-collections")
            .w_full()
            .h_full()
            .gap(10.)
            .child(
                row()
                    .items_center()
                    .gap(8.)
                    .child(text("Collections").text_size(20.).grow())
                    .child(
                        control("New collection")
                            .id("new-linear-collection")
                            .on_click(move || add.start_new()),
                    ),
            )
            .child(
                text_signal(move || {
                    status
                        .busy
                        .get()
                        .map(str::to_owned)
                        .or_else(|| status.config_error.get())
                        .unwrap_or_else(|| status.notice.get())
                })
                .id("linear-collection-status")
                .text_color(rgb(MUTED))
                .text_wrap(true),
            )
            .child(
                row()
                    .grow()
                    .min_h(0.)
                    .w_full()
                    .gap(14.)
                    .child(self.collection_list(&app))
                    .child(switch(
                        move || (panel.edit.get(), panel.active.get(), panel.configs.get()),
                        move |(edit, active, configs), _| {
                            if edit.is_some() {
                                return active_panel.editor(&app);
                            }
                            if let Some(config) =
                                configs.into_iter().find(|config| Some(config.id) == active)
                            {
                                active_panel.collection_view(config, &app)
                            } else {
                                text("Create a collection to view your assigned Linear tickets.")
                                    .grow()
                                    .text_wrap(true)
                                    .text_color(rgb(MUTED))
                            }
                        },
                    )),
            )
    }

    fn collection_list(&self, app: &App) -> View {
        let state = self.clone();
        let selection = self.clone();
        let app = app.clone();
        column().w(154.).gap(6.).child(switch(
            move || (state.configs.get(), state.active.get()),
            move |(configs, active), _| {
                column().gap(5.).children(configs.into_iter().map(|config| {
                    let panel = selection.clone();
                    let app = app.clone();
                    let id = config.palette_id();
                    control(config.name)
                        .id(id)
                        .bg(rgb(if Some(config.id) == active {
                            ACCENT
                        } else {
                            PANEL
                        }))
                        .on_click(move || panel.open_config(config.id, &app))
                }))
            },
        ))
    }

    fn editor(&self, app: &App) -> View {
        let source = self.source.clone();
        let choose = self.source.clone();
        let save = self.clone();
        let cancel = self.edit.clone();
        let app = app.clone();
        column()
            .grow()
            .min_w(0.)
            .gap(10.)
            .child(text("Collection name"))
            .child(
                input(
                    "Collection name",
                    "linear-collection-name",
                    self.name.clone(),
                )
                .on_mount(|node| {
                    let later = node.clone();
                    node.after_layout(move || {
                        later.focus();
                    });
                }),
            )
            .child(text("Source"))
            .child(
                control(Source::LinearAssignedToMe.label())
                    .id("linear-assigned-source")
                    .reactive_style(move || {
                        Styles::new().bg(rgb(if source.get().is_some() {
                            ACCENT
                        } else {
                            PANEL
                        }))
                    })
                    .on_click(move || {
                        choose.set(Some(Source::LinearAssignedToMe));
                    }),
            )
            .child(
                row()
                    .gap(8.)
                    .child(
                        control("Save collection")
                            .id("save-linear-collection")
                            .on_click(move || save.save_config(&app)),
                    )
                    .child(control("Cancel").on_click(move || {
                        cancel.set(None);
                    })),
            )
    }

    fn collection_view(&self, config: Config, app: &App) -> View {
        let edit = self.clone();
        let name = config.name.clone();
        let source = config.source.label();
        let refresh = self.clone();
        let refresh_app = app.clone();
        column()
            .grow()
            .min_w(0.)
            .gap(8.)
            .child(
                row()
                    .gap(6.)
                    .items_center()
                    .child(text(name).text_size(18.).grow().text_wrap(true))
                    .child(
                        control("Edit")
                            .id("edit-linear-collection")
                            .accessible_label("Edit collection")
                            .on_click(move || edit.start_edit(Some(config.clone()))),
                    )
                    .child(
                        control("Refresh tickets")
                            .id("refresh-linear-collection")
                            .on_click(move || refresh.refresh(&refresh_app, false)),
                    ),
            )
            .child(text(source).text_color(rgb(MUTED)))
            .child(input(
                "Filter tickets by ID or title",
                "filter-linear-tickets",
                self.query.clone(),
            ))
            .child(
                row()
                    .grow()
                    .min_h(0.)
                    .w_full()
                    .gap(10.)
                    .child(self.issue_rows())
                    .child(self.issue_inspector(app)),
            )
    }

    fn issue_rows(&self) -> View {
        let data = self.clone();
        let panel = self.clone();
        scroll(self.list_scroll.clone())
            .id("linear-ticket-list")
            .grow()
            .min_w(0.)
            .min_h(0.)
            .child(switch(
                move || (data.collection.get(), data.query.get(), data.selected.get()),
                move |(collection, query, selected), _| {
                    let query = query.trim().to_lowercase();
                    let mut list = column().w_full().gap(5.);
                    let mut found = false;
                    for issue in collection.issues.into_iter().filter(|issue| {
                        issue.identifier.to_lowercase().contains(&query)
                            || issue.title.to_lowercase().contains(&query)
                    }) {
                        found = true;
                        let panel = panel.clone();
                        let label = format!("{} · {}", issue.identifier, issue.title);
                        list = list.child(
                            button()
                                .id(format!("linear-issue-{}", issue.identifier))
                                .accessible_label(label.clone())
                                .w_full()
                                .p(7.)
                                .rounded(5.)
                                .bg(rgb(if selected.as_ref() == Some(&issue.id) {
                                    ACCENT
                                } else {
                                    PANEL
                                }))
                                .child(text(label).text_wrap(true))
                                .on_click(move || {
                                    panel.selected.set(Some(issue.id.clone()));
                                    panel.detail_scroll.set(0.);
                                }),
                        );
                    }
                    if !found {
                        let message = if collection.checked_at.is_none() {
                            "Refresh tickets to load your Linear assignments."
                        } else if query.is_empty() {
                            "No tickets are assigned to you in Linear."
                        } else {
                            "No assigned tickets match this filter."
                        };
                        list = list.child(text(message).p(7.).text_wrap(true));
                    }
                    list
                },
            ))
    }

    fn issue_inspector(&self, app: &App) -> View {
        let state = self.clone();
        let panel = self.clone();
        let app = app.clone();
        scroll(self.detail_scroll.clone())
            .id("linear-ticket-detail")
            .grow()
            .min_w(0.)
            .min_h(0.)
            .bg(rgb(PANEL))
            .rounded(6.)
            .child(switch(
                move || {
                    state.selected.get().and_then(|id| {
                        state.collection.with(|collection| {
                            collection
                                .issues
                                .iter()
                                .find(|issue| issue.id == id)
                                .cloned()
                        })
                    })
                },
                move |issue, _| {
                    let Some(issue) = issue else {
                        return text("Select a ticket to view its details.")
                            .p(9.)
                            .text_wrap(true)
                            .text_color(rgb(MUTED));
                    };
                    panel.issue_detail(issue, &app)
                },
            ))
    }

    fn issue_detail(&self, issue: Issue, app: &App) -> View {
        let refresh = self.clone();
        let refresh_app = app.clone();
        let refresh_id = issue.id.clone();
        let mut actions = row().gap(7.);
        if let Some(task) = issue.task {
            let workspace = app.clone();
            let workflow = app.clone();
            let task = task.to_string();
            let workflow_task = task.clone();
            let identifier = issue.identifier.clone();
            let workflow_identifier = identifier.clone();
            let title = issue.title.clone();
            let issue_title = title.clone();
            actions = actions
                .child(
                    control("Open task")
                        .id("open-accepted-linear-task")
                        .on_click(move || {
                            workspace.workspace.update(|workspace| {
                                workspace.register_linear_task(
                                    &task,
                                    identifier.clone(),
                                    title.clone(),
                                );
                                workspace.open_linear_task(task.clone());
                            });
                            workspace.show_workspace();
                        }),
                )
                .child(
                    control("Open workflow")
                        .id("open-accepted-linear-workflow")
                        .on_click(move || {
                            workflow.workspace.update(|workspace| {
                                workspace.register_linear_task(
                                    &workflow_task,
                                    workflow_identifier.clone(),
                                    issue_title.clone(),
                                );
                                workspace.open_linear_task(workflow_task.clone());
                            });
                            let title = workflow.workspace.with(|workspace| {
                                workspace.record(&workflow_task).map_or_else(
                                    || issue_title.clone(),
                                    |record| record.item.title.clone(),
                                )
                            });
                            workflow.show_workflow_run_for_task((workflow_task.clone(), title));
                        }),
                );
        } else {
            let accept = self.clone();
            let accept_app = app.clone();
            let id = issue.id;
            actions = actions.child(
                control("Accept ticket")
                    .id("accept-linear-ticket")
                    .on_click(move || accept.accept(&accept_app, id.clone())),
            );
        }
        column()
            .w_full()
            .p(9.)
            .gap(8.)
            .child(text(format!("{} · {}", issue.identifier, issue.state)).text_color(rgb(MUTED)))
            .child(text(issue.title).text_size(18.).text_wrap(true))
            .child(actions)
            .child(
                control("Check for updates")
                    .id("refresh-linear-ticket")
                    .on_click(move || refresh.refresh_issue(&refresh_app, refresh_id.clone())),
            )
            .child(
                text(
                    issue
                        .description
                        .unwrap_or_else(|| "This ticket has no description.".into()),
                )
                .text_wrap(true),
            )
    }
}

fn input(label: &str, id: &str, value: Signal<String>) -> View {
    text_input(label.to_owned(), value)
        .id(id.to_owned())
        .h(32.)
        .px(8.)
        .bg(rgb(BACKGROUND))
        .border(1.)
        .border_color(rgb(LINE))
}
