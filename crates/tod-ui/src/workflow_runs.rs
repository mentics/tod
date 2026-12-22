use std::{collections::BTreeMap, rc::Rc};
use tod_core::lifecycle::workflow::{
    Decision, Definition, Observation, Observations, Revision, Value, ValueType,
    improvement::{CapturedContext, Comparison, Subject},
    metrics::RevisionMetrics,
    migration,
    runner::{ActionRequest, Run, RunStatus, Visit, VisitTrace},
};
use uuid::Uuid;
use zgx::{
    compose::prelude::*,
    reactive::{Runtime, Signal},
};
use zgx_desktop::WindowContext;

use crate::{
    ACCENT, App, BACKGROUND, LINE, MUTED, PANEL, control, lifecycle_editor::Drafts, list,
};

#[derive(Clone, Debug)]
pub enum Command {
    Load,
    RefreshLinear,
    Inspect(Uuid),
    InspectContext {
        run: Uuid,
        visit: u64,
    },
    PickFiles(String),
    CreateFiles {
        name: String,
        repository: String,
        container: String,
        use_worktree: bool,
        repo_on_host: bool,
        treehouse: String,
    },
    PrepareFiles,
    PickAgent(String),
    Answer {
        decision: Uuid,
        option: Option<usize>,
        text: Option<String>,
    },
    RunAgent(Run),
    PauseAgent(Uuid),
    PreviewMigration {
        run: Uuid,
        target: Revision,
    },
    Migrate(migration::Preview),
    PreviewAdoption(Revision),
    Adopt(migration::AdoptionPreview),
    PreviewDetach(Uuid),
    Detach(migration::DetachPreview),
    Assign(Revision),
    Resume {
        run: Run,
        observations: Observations,
    },
    Complete {
        request: ActionRequest,
        values: BTreeMap<String, Value>,
        evidence: String,
    },
    Cancel(Run),
    Replay {
        run: Uuid,
    },
    Lesson {
        run: Uuid,
        sequence: u64,
        subject: String,
        text: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub title: String,
    pub cloud_location: bool,
    pub linear_issue: Option<tod_core::linear_collection::Issue>,
    pub files_location: Option<String>,
    pub files_recipe: Option<String>,
    pub files_worktree_path: Option<String>,
    pub files_use_worktree: bool,
    pub files_choices: Vec<(String, String)>,
    pub agent_provider: Option<String>,
    pub runner_active: bool,
    pub daemon_running: bool,
    pub runner_status: Option<String>,
    pub runner_stopped: bool,
    pub runner_waiting: bool,
    pub recent_choice: Option<(i64, String)>,
    pub resume_fresh_budget: bool,
    pub decisions: Vec<PendingDecision>,
    pub choices: Vec<(String, Revision)>,
    pub mapped_workflows: std::collections::BTreeSet<String>,
    pub run: Option<Run>,
    pub active_run: Option<Uuid>,
    pub history: Vec<Run>,
    pub definition: Option<Definition>,
    pub node_label: String,
    pub request: Option<ActionRequest>,
    pub agent_pending: bool,
    pub action_fields: BTreeMap<String, ValueType>,
    pub manual_fields: BTreeMap<String, ValueType>,
    pub traces: Vec<VisitTrace>,
    pub subjects: BTreeMap<u64, Vec<Subject>>,
    pub metrics: Vec<RevisionMetrics>,
    pub visits: Vec<Visit>,
    pub replay: Option<Comparison>,
    pub captured_context: Option<(u64, Vec<CapturedContext>)>,
    pub migration: Option<migration::Preview>,
    pub adoption: Option<migration::AdoptionPreview>,
    pub detach: Option<migration::DetachPreview>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingDecision {
    pub id: Uuid,
    pub question: String,
    pub options: Vec<String>,
    pub detail: Option<String>,
}

#[derive(Clone)]
pub struct Panel {
    pub task: Signal<Option<(String, String)>>,
    pub state: Signal<Snapshot>,
    pub notice: Signal<String>,
    pub busy: Signal<bool>,
    #[cfg(feature = "live")]
    pub command_revision: Rc<std::cell::Cell<u64>>,
    offset: Signal<f32>,
    technical_history: Signal<bool>,
    configure_files: Signal<bool>,
    show_linear_issue: Signal<bool>,
    /// What is typed and opened on the page, held outside the parts that are
    /// built again when their data changes.
    drafts: Drafts,
    runtime: Runtime,
}

impl Panel {
    pub fn new(cx: &WindowContext) -> Self {
        Self {
            task: cx.ui.signal(None),
            state: cx.ui.signal(Snapshot::default()),
            notice: cx.ui.signal(String::new()),
            busy: cx.ui.signal(false),
            #[cfg(feature = "live")]
            command_revision: Default::default(),
            offset: cx.ui.signal(0.),
            technical_history: cx.ui.signal(false),
            configure_files: cx.ui.signal(false),
            show_linear_issue: cx.ui.signal(false),
            drafts: Drafts::new(&cx.ui.runtime),
            runtime: cx.ui.runtime.clone(),
        }
    }

    pub fn open(&self, task: Option<(String, String)>) {
        #[cfg(feature = "live")]
        self.command_revision.set(self.command_revision.get() + 1);
        self.drafts.clear();
        self.state.set(Snapshot {
            title: task
                .as_ref()
                .map(|(_, title)| title.clone())
                .unwrap_or_default(),
            ..Default::default()
        });
        self.task.set(task);
        self.notice.set(String::new());
        self.offset.set(0.);
        self.technical_history.set(false);
        self.configure_files.set(false);
        self.show_linear_issue.set(false);
    }

    #[cfg(feature = "live")]
    pub fn follows_progress(&self) -> bool {
        !self.busy.get()
            && !self.configure_files.get()
            && !self.technical_history.get()
            && self.state.with(|state| {
                state.run.as_ref().is_some_and(|run| {
                    state.active_run == Some(run.id) && !run.status.is_terminal()
                }) && state.decisions.is_empty()
                    && state.request.is_none()
                    && (state.runner_active || state.runner_waiting || can_start_agent(state))
                    && state.migration.is_none()
                    && state.detach.is_none()
                    && state.captured_context.is_none()
                    && state.replay.is_none()
            })
    }

    pub fn view(&self, app: &App) -> View {
        let current = self.state.clone();
        let panel = self.clone();
        let app = app.clone();
        let notice = self.notice.clone();
        let busy = self.busy.clone();
        let refresh = app.clone();
        let drafts = self.drafts.clone();
        let task = self.task.clone();
        let titled = self.state.clone();
        column()
            .id("workflow-runs")
            .w_full()
            .h_full()
            .gap(10.)
            .child(
                row()
                    .gap(8.)
                    .items_center()
                    .child(text("Workflow run").grow().text_size(20.))
                    .child(
                        control("Refresh")
                            .id("workflow-run-refresh")
                            .on_click(move || refresh.workflow_run_command(Command::Load)),
                    ),
            )
            .child(switch_or_none(
                move || current.with(current_step),
                move |summary, _| {
                    summary.map(|(title, detail)| {
                        section()
                            .id("workflow-current-step")
                            .child(text(title).text_size(17.).text_wrap(true))
                            .children(detail.map(|detail| {
                                text(detail).id("workflow-run-status").text_wrap(true)
                            }))
                    })
                },
            ))
            .child(switch_or_none(
                move || {
                    let message = notice.get();
                    if message.is_empty() && busy.get() {
                        "Working…".into()
                    } else {
                        message
                    }
                },
                move |message, _| {
                    // A recorded lesson's note is done with.
                    if message.starts_with("Recorded lesson ") {
                        drafts.forget("lesson/");
                    }
                    (!message.is_empty())
                        .then(|| text(message).text_wrap(true).text_color(MUTED))
                },
            ))
            .child(
                crate::list::scrolled(self.offset.clone()).id("workflow-run-scroll")
                    .grow()
                    .min_h(0.)
                    .w_full()
                    .child(switch(
                        move || (task.get(), titled.with(|state| state.title.is_empty())),
                        move |(_, untitled), _| panel.content(untitled, &app).px(14.),
                    )),
            )
    }

    /// A part of the page, built again only when what `key` reads changes and
    /// absent while it reads nothing.
    fn part<K: PartialEq + Clone + 'static>(
        &self,
        mut key: impl FnMut(&Snapshot) -> Option<K> + 'static,
        build: impl Fn(K) -> View + 'static,
    ) -> View {
        let state = self.state.clone();
        switch_or_none(move || state.with(&mut key), move |key, _| key.map(&build))
    }

    /// A list on the page, following the snapshot row by row.
    fn list<K, T>(
        &self,
        mut items: impl FnMut(&Snapshot) -> Vec<(K, T)> + 'static,
        row: impl Fn(K, T) -> View + 'static,
    ) -> View
    where
        K: Clone + Eq + std::hash::Hash + 'static,
        T: Clone + PartialEq + 'static,
    {
        let state = self.state.clone();
        list::rows(&self.runtime, move || state.with(&mut items), row)
            .flex_col()
            .w_full()
            .gap(8.)
    }

    /// The page's skeleton: every part keeps its place and follows its own data.
    fn content(&self, untitled: bool, app: &App) -> View {
        if untitled {
            return column().gap(12.).w_full().child(
                text("Open a task in a live workspace to manage its workflow.").text_wrap(true),
            );
        }
        let title = self.state.clone();
        let mut body = column()
            .gap(12.)
            .w_full()
            .child(text_signal(move || title.with(|state| state.title.clone())).text_size(17.));
        body = body
            .child(self.decisions_part(app))
            .child(self.runner_part(app))
            .child(self.form_part(app))
            .child(self.activity_part())
            .child(self.part(
                |state| state.cloud_location.then_some(()),
                |()| {
                    text("Choose a local devcontainer location to run a workflow on this task.")
                        .text_wrap(true)
                },
            ))
            .child(self.linear_part(app))
            .child(self.location_part(app))
            .child(self.choices_part(app))
            .child(self.files_part(app))
            .child(self.providers_part(app))
            .child(self.history_part(app))
            .child(self.metrics_part())
            .child(self.assign_part(app))
            .child(self.previews_and_actions(app))
            .child(self.technical_part(app))
            .child(self.traces_part(app));
        #[cfg(feature = "live")]
        {
            let state = self.state.clone();
            let chat = app.chat.clone();
            let current = self.state.clone();
            let runtime = self.runtime.clone();
            let diagram = switch_or_none(
                move || {
                    if chat.decision_discussion_open() {
                        return None;
                    }
                    state.with(|state| {
                        state.definition.clone().filter(|_| state.run.is_some())
                    })
                },
                move |definition, _| {
                    definition.map(|definition| {
                        let current = current.clone();
                        section().w(430.).child(crate::lifecycle_editor::run_diagram(
                            &runtime,
                            &definition,
                            move || {
                                current.with(|state| {
                                    state.run.as_ref().map(|run| run.node.clone()).unwrap_or_default()
                                })
                            },
                        ))
                    })
                },
            );
            row()
                .gap(12.)
                .w_full()
                .child(diagram)
                .child(body.grow().min_w(0.))
        }
        #[cfg(not(feature = "live"))]
        body
    }

    fn decisions_part(&self, app: &App) -> View {
        let panel = self.clone();
        let app = app.clone();
        self.part(
            |state| (!historical(state) && !state.decisions.is_empty()).then_some(()),
            move |()| {
                let (form, app) = (panel.clone(), app.clone());
                section()
                    .id("workflow-pending-decisions")
                    .child(text("Needs your decision").text_size(17.))
                    .child(panel.list(
                        |state| {
                            state.decisions.iter().map(|d| (d.id, d.clone())).collect()
                        },
                        move |_, decision| {
                            let id = decision.id.to_string();
                            let card = form.decision_form(decision, &app);
                            match &app.collections {
                                Some(panels) => panels.flaggable(format!("workflow-decision-{id}"), &id, card),
                                None => card,
                            }
                        },
                    ))
            },
        )
    }

    /// Pause, or start and resume.
    fn runner_part(&self, app: &App) -> View {
        let app = app.clone();
        let state = self.state.clone();
        self.part(
            |state| {
                let run = local_live_run(state)?;
                if state.runner_active {
                    Some((Some(run.id), ""))
                } else {
                    can_start_agent(state).then(|| (None, start_label(state)))
                }
            },
            move |(pause, label)| {
                let app = app.clone();
                if let Some(id) = pause {
                    control("Pause after current turn")
                        .id("workflow-pause-agent")
                        .on_click(move || app.workflow_run_command(Command::PauseAgent(id)))
                } else {
                    let state = state.clone();
                    control(label).id("workflow-run-agent").on_click(move || {
                        if let Some(run) = state.with(|state| state.run.clone()) {
                            app.workflow_run_command(Command::RunAgent(run))
                        }
                    })
                }
            },
        )
    }

    /// The action's result, or the values to resume with.
    fn form_part(&self, app: &App) -> View {
        let panel = self.clone();
        let app = app.clone();
        self.part(
            |state| {
                let run = local_live_run(state)?;
                if let Some(request) = &state.request {
                    Some((run.id, run.visit, Some(request.clone()), state.action_fields.clone()))
                } else {
                    (!state.agent_pending && !state.runner_active && state.decisions.is_empty())
                        .then(|| (run.id, run.visit, None, state.manual_fields.clone()))
                }
            },
            move |(run, visit, request, fields)| match request {
                Some(request) => panel.action_form(&format!("action/{run}/{visit}"), request, fields, &app),
                None => panel.resume_form(&format!("resume/{run}/{visit}"), fields, &app),
            },
        )
    }

    fn activity_part(&self) -> View {
        let panel = self.clone();
        self.part(
            |state| state.run.as_ref().map(|_| ()),
            move |()| {
                section()
                    .id("workflow-activity")
                    .child(text("Activity").text_size(17.))
                    .child(text("Newest first").text_size(12.).text_color(MUTED))
                    .child(
                        panel
                            .list(
                                |state| {
                                    let Some(run) = &state.run else { return Vec::new() };
                                    let mut seen = BTreeMap::new();
                                    activity(state, run)
                                        .into_iter()
                                        .map(|entry| {
                                            let again = seen.entry(entry.clone()).or_insert(0);
                                            *again += 1;
                                            ((entry, *again), ())
                                        })
                                        .collect()
                                },
                                |((at, message), _), ()| {
                                    let time = chrono::DateTime::from_timestamp_millis(at).map(|time| {
                                        time.with_timezone(&chrono::Local)
                                            .format("%b %-d, %-I:%M %p")
                                            .to_string()
                                    });
                                    column()
                                        .gap(3.)
                                        .py(4.)
                                        .child(text(message).text_wrap(true))
                                        .children(time.map(|time| {
                                            text(time).text_size(12.).text_color(MUTED)
                                        }))
                                },
                            )
                            .gap(0.),
                    )
            },
        )
    }

    fn linear_part(&self, app: &App) -> View {
        let app = app.clone();
        let show_issue = self.show_linear_issue.clone();
        self.part(
            |state| state.linear_issue.clone().filter(|_| !historical(state)),
            move |issue| {
                let app = app.clone();
                let show_issue = show_issue.clone();
                let toggle_issue = show_issue.clone();
                let description = issue
                    .description
                    .clone()
                    .filter(|body| !body.trim().is_empty());
                let source = format!("{} · Updated in Linear {}", issue.state, issue.updated_at);
                column()
                    .gap(12.)
                    .w_full()
                    .child(
                        row()
                            .items_center()
                            .gap(8.)
                            .child(
                                control(issue.identifier.clone())
                                    .id("workflow-linked-linear-issue")
                                    .on_click(move || {
                                        toggle_issue.set(!toggle_issue.get());
                                    }),
                            )
                            .child(
                                control("Refresh Linear issue")
                                    .id("workflow-refresh-linear-issue")
                                    .on_click(move || {
                                        app.workflow_run_command(Command::RefreshLinear)
                                    }),
                            ),
                    )
                    .child(switch_or_none(
                        move || show_issue.get(),
                        move |shown, _| {
                            shown.then(|| {
                                section()
                                    .id("workflow-linear-issue-details")
                                    .child(
                                        text(source.clone()).text_wrap(true).text_color(MUTED),
                                    )
                                    .child(
                                        text(description.clone().unwrap_or_else(|| {
                                            "This issue has no description.".into()
                                        }))
                                        .text_wrap(true),
                                    )
                            })
                        },
                    ))
            },
        )
    }

    /// The task's Files location.
    fn location_part(&self, app: &App) -> View {
        let app = app.clone();
        let configure = self.configure_files.clone();
        self.part(
            |state| {
                let location = state.files_location.clone().filter(|_| !historical(state))?;
                Some((
                    location,
                    state.files_recipe.clone(),
                    state.files_worktree_path.clone(),
                    state.files_use_worktree,
                    !state.runner_active && !state.cloud_location,
                ))
            },
            move |(location, recipe, path, use_worktree, editable)| {
                let mut heading = row()
                    .items_center()
                    .gap(8.)
                    .child(text(format!("Files location · {location}")).text_wrap(true));
                if editable {
                    let (read, toggle) = (configure.clone(), configure.clone());
                    heading = heading.child(
                        live_control(move || {
                            if read.get() { "Close" } else { "Change Files location" }.into()
                        })
                        .id("workflow-files-change")
                        .on_click(move || {
                                toggle.set(!toggle.get());
                            }),
                    );
                }
                let mut files = section().child(heading);
                if let Some(recipe) = recipe {
                    files = files.child(text(recipe).text_wrap(true).text_color(MUTED));
                }
                if let Some(path) = path {
                    files = files.child(
                        text(path)
                            .id("workflow-files-worktree-path")
                            .text_wrap(true),
                    );
                } else if use_worktree && editable {
                    let app = app.clone();
                    files = files.child(
                        control("Prepare worktree")
                            .id("workflow-files-prepare")
                            .on_click(move || app.workflow_run_command(Command::PrepareFiles)),
                    );
                }
                files
            },
        )
    }

    fn choices_part(&self, app: &App) -> View {
        let panel = self.clone();
        let app = app.clone();
        let editing = self.configure_files.clone();
        self.part(
            move |state| {
                (configures_files(state, editing.get()) && !state.files_choices.is_empty())
                    .then_some(())
            },
            move |()| {
                let app = app.clone();
                section()
                    .child(text("Choose a local Files location"))
                    .child(panel.list(
                        |state| state.files_choices.clone(),
                        move |id, label| {
                            let app = app.clone();
                            control(label)
                                .id(format!("workflow-files-{id}"))
                                .on_click(move || {
                                    app.workflow_run_command(Command::PickFiles(id.clone()))
                                })
                        },
                    ))
            },
        )
    }

    fn files_part(&self, app: &App) -> View {
        let panel = self.clone();
        let app = app.clone();
        let editing = self.configure_files.clone();
        self.part(
            move |state| configures_files(state, editing.get()).then_some(()),
            move |()| panel.files_form(&app),
        )
    }

    fn providers_part(&self, app: &App) -> View {
        let app = app.clone();
        let state = self.state.clone();
        self.part(
            |state| (!historical(state) && !state.runner_active).then_some(()),
            move |()| {
                let mut choices = row().gap(6.);
                for (id, label) in [
                    ("codex", "Codex"),
                    ("claude", "Claude"),
                    ("cursor", "Cursor"),
                    ("google", "Google"),
                ] {
                    let app = app.clone();
                    let shown = state.clone();
                    let clicked = state.clone();
                    let current =
                        move |state: &Snapshot| state.agent_provider.as_deref() == Some(id);
                    choices = choices.child(
                        live_control(move || {
                            if shown.with(current) {
                                format!("{label} · Selected")
                            } else {
                                label.to_owned()
                            }
                        })
                        .id(format!("workflow-provider-{id}"))
                        .on_click(move || {
                            if !clicked.with(current) {
                                app.workflow_run_command(Command::PickAgent(id.into()));
                            }
                        }),
                    );
                }
                let defaults = state.clone();
                section()
                    .child(text("Agent provider"))
                    .child(switch_or_none(
                        move || defaults.with(|state| state.agent_provider.is_none()),
                        |unset, _| {
                            unset.then(|| {
                                text("Using the workspace defaults.").text_color(MUTED)
                            })
                        },
                    ))
                    .child(choices)
            },
        )
    }

    fn history_part(&self, app: &App) -> View {
        let panel = self.clone();
        let app = app.clone();
        self.part(
            |state| {
                (state.history.len() > 1
                    || (state.active_run.is_none() && !state.history.is_empty()))
                .then_some(())
            },
            move |()| {
                let back = app.clone();
                let navigate = app.clone();
                section()
                    .child(text("Run history"))
                    .child(panel.part(
                        |state| historical(state).then_some(()),
                        move |()| {
                            let app = back.clone();
                            control("Back to task").on_click(move || {
                                app.workflow_run_command(Command::Load);
                            })
                        },
                    ))
                    .child(panel.list(
                        |state| {
                            state
                                .history
                                .iter()
                                .enumerate()
                                .map(|(index, recorded)| {
                                    let label = format!(
                                        "Run {} · Revision {} · {:?}",
                                        state.history.len() - index,
                                        recorded.revision.number,
                                        recorded.status
                                    );
                                    (recorded.id, label)
                                })
                                .collect()
                        },
                        move |id, label| {
                            let navigate = navigate.clone();
                            control(label)
                                .id(format!("workflow-run-{id}"))
                                .on_click(move || {
                                    navigate.workflow_run_command(Command::Inspect(id))
                                })
                        },
                    ))
            },
        )
    }

    fn metrics_part(&self) -> View {
        let panel = self.clone();
        let technical = self.technical_history.clone();
        self.part(
            move |state| (technical.get() && !state.metrics.is_empty()).then_some(()),
            move |()| {
                section()
                    .child(text("Run totals by workflow revision"))
                    .child(panel.list(
                        |state| {
                            state
                                .metrics
                                .iter()
                                .map(|revision| {
                                    let title = state
                                        .choices
                                        .iter()
                                        .find(|(_, current)| current.id == revision.revision.id)
                                        .map_or(revision.revision.id.as_str(), |(title, _)| {
                                            title.as_str()
                                        });
                                    let line = format!(
                                        "{} · revision {} · {}/{} completed · {} visits ({} repeats) · {} ms waiting · {} input / {} output tokens",
                                        title,
                                        revision.revision.number,
                                        revision.completed_runs,
                                        revision.runs,
                                        revision.visits,
                                        revision.revisits,
                                        revision.wait_ms,
                                        revision.input_tokens,
                                        revision.output_tokens,
                                    );
                                    ((revision.revision.id.clone(), revision.revision.number), line)
                                })
                                .collect()
                        },
                        |_, line| text(line).text_wrap(true),
                    ))
            },
        )
    }

    fn assign_part(&self, app: &App) -> View {
        let panel = self.clone();
        let app = app.clone();
        self.part(
            |state| {
                (!state.cloud_location
                    && !historical(state)
                    && state
                        .run
                        .as_ref()
                        .is_none_or(|run| run.status.is_terminal()))
                .then_some(())
            },
            move |()| {
                let app = app.clone();
                section()
                    .child(text("Assign a published workflow"))
                    .child(panel.part(
                        |state| state.choices.is_empty().then_some(()),
                        |()| {
                            text("Publish a revision from Workflows to assign it here.")
                                .text_wrap(true)
                                .text_color(MUTED)
                        },
                    ))
                    .child(panel.list(
                        |state| {
                            state
                                .choices
                                .iter()
                                .map(|(title, revision)| {
                                    let mapped = state.mapped_workflows.contains(&revision.id);
                                    (
                                        revision.id.clone(),
                                        (title.clone(), revision.clone(), mapped),
                                    )
                                })
                                .collect()
                        },
                        move |id, (title, revision, mapped)| {
                            let app = app.clone();
                            control(format!("{title} · revision {}", revision.number))
                                .id(format!("workflow-assign-{id}"))
                                .on_click(move || {
                                    let command = if mapped {
                                        Command::PreviewAdoption(revision.clone())
                                    } else {
                                        Command::Assign(revision.clone())
                                    };
                                    app.workflow_run_command(command)
                                })
                        },
                    ))
            },
        )
    }

    /// Adoption, migration and detaching, and cancelling the run.
    fn previews_and_actions(&self, app: &App) -> View {
        let state = self.state.clone();
        let adopt = app.clone();
        let next = app.clone();
        let context = app.clone();
        let cancel = app.clone();
        let detach_preview = app.clone();
        let detach = app.clone();
        let migrate = app.clone();
        let technical = self.technical_history.clone();
        column()
            .gap(12.)
            .w_full()
            .child(self.part(
                |state| state.adoption.clone(),
                move |preview| {
                    let mut details = section()
                        .child(text(format!("Adopt from {}", preview.stay.phase)))
                        .child(text(preview.warning.clone()).text_wrap(true));
                    if preview.blocked_by_live_work {
                        details = details.child(text("Stop running work before adopting."));
                    } else {
                        let app = adopt.clone();
                        details = details.child(
                            control("Adopt workflow").id("workflow-adopt").on_click(move || {
                                app.workflow_run_command(Command::Adopt(preview.clone()))
                            }),
                        );
                    }
                    details
                },
            ))
            .child(self.part(
                |state| {
                    let run = local_live_run(state)?;
                    state
                        .choices
                        .iter()
                        .find(|(_, revision)| {
                            revision.id == run.revision.id && revision.number != run.revision.number
                        })
                        .map(|(_, revision)| (run.id, revision.clone()))
                },
                move |(id, target)| {
                    let app = next.clone();
                    control(format!("Preview revision {} migration", target.number))
                        .id("workflow-migration-preview")
                        .on_click(move || {
                            app.workflow_run_command(Command::PreviewMigration {
                                run: id,
                                target: target.clone(),
                            })
                        })
                },
            ))
            .child(self.part(
                move |state| {
                    let run = local_live_run(state)?;
                    (state.agent_pending && technical.get()).then_some((run.id, run.visit))
                },
                move |(run, visit)| context_button(&context, run, visit),
            ))
            .child(self.part(
                |state| local_live_run(state).map(|_| ()),
                move |()| {
                    let app = cancel.clone();
                    let state = state.clone();
                    control("Cancel run")
                        .id("workflow-cancel")
                        .on_click(move || {
                            if let Some(run) = state.with(|state| state.run.clone()) {
                                app.workflow_run_command(Command::Cancel(run))
                            }
                        })
                },
            ))
            .child(self.part(
                |state| state.run.as_ref().filter(|_| !historical(state)).map(|run| run.id),
                move |id| {
                    let app = detach_preview.clone();
                    control("Preview return to legacy runner")
                        .id("workflow-detach-preview")
                        .on_click(move || app.workflow_run_command(Command::PreviewDetach(id)))
                },
            ))
            .child(self.part(
                |state| state.detach.clone(),
                move |preview| {
                    let mut details = section()
                        .child(text("Return to legacy runner"))
                        .child(text(preview.warning.clone()).text_wrap(true));
                    if preview.blocked_by_live_work {
                        details = details.child(text("Stop running work before detaching."));
                    } else {
                        let app = detach.clone();
                        details = details.child(
                            control("Detach workflow").id("workflow-detach").on_click(move || {
                                app.workflow_run_command(Command::Detach(preview.clone()))
                            }),
                        );
                    }
                    details
                },
            ))
            .child(self.part(
                |state| state.migration.clone(),
                move |preview| {
                    let mut changes = section()
                        .child(
                            text(format!("Revision {} migration", preview.target.number))
                                .text_size(17.),
                        )
                        .child(text(preview.warning.clone()).text_wrap(true));
                    for (name, change) in [
                        ("Current node outputs", &preview.outputs),
                        ("Workflow fields", &preview.fields),
                    ] {
                        for (kind, keys) in [
                            ("Added", &change.added),
                            ("Removed", &change.removed),
                            ("Changed", &change.changed),
                        ] {
                            if !keys.is_empty() {
                                changes = changes.child(
                                    text(format!("{name} · {kind} · {}", keys.join(", ")))
                                        .text_wrap(true),
                                );
                            }
                        }
                    }
                    if let Some(reason) = &preview.blocked_by_phase {
                        changes.child(text(reason.clone()).text_wrap(true))
                    } else if preview.blocked_by_live_work {
                        changes.child(
                            text("Stop running work before applying this revision.").text_wrap(true),
                        )
                    } else {
                        let apply = migrate.clone();
                        changes.child(
                            control("Restart on this revision")
                                .id("workflow-migrate")
                                .on_click(move || {
                                    apply.workflow_run_command(Command::Migrate(preview.clone()))
                                }),
                        )
                    }
                },
            ))
    }

    /// The technical history's switch, replay and recorded context.
    fn technical_part(&self, app: &App) -> View {
        let history = self.technical_history.clone();
        let technical = self.technical_history.clone();
        let compare = app.clone();
        let view = app.clone();
        column()
            .gap(12.)
            .w_full()
            .child(self.part(
                |state| {
                    (state.run.is_some() && (!state.traces.is_empty() || state.agent_pending))
                        .then_some(())
                },
                move |()| {
                    let (read, toggle) = (history.clone(), history.clone());
                    live_control(move || {
                        if read.get() { "Hide technical history" } else { "Show technical history" }
                            .into()
                    })
                    .id("workflow-technical-history")
                    .on_click(move || {
                        toggle.set(!toggle.get());
                    })
                },
            ))
            .child(self.part(
                move |state| {
                    state
                        .run
                        .as_ref()
                        .filter(|_| technical.get() && !state.traces.is_empty())
                        .map(|run| run.id)
                },
                move |id| {
                    let compare = compare.clone();
                    control("Compare with current draft")
                        .id("workflow-replay")
                        .on_click(move || compare.workflow_run_command(Command::Replay { run: id }))
                },
            ))
            .child(self.part(
                |state| state.replay.clone().filter(|_| state.run.is_some()),
                replay_report,
            ))
            .child(self.part(
                |state| {
                    let run = state.run.as_ref()?;
                    let (visit, captures) = state.captured_context.clone()?;
                    Some((run.id, visit, captures))
                },
                move |(run_id, visit, captures)| {
                    let view = view.clone();
                    let mut context = section().child(
                        row()
                            .items_center()
                            .gap(8.)
                            .child(text(format!("Recorded launch context · Visit {visit}")).grow())
                            .child(control("Close context").on_click(move || {
                                view.workflow_run_command(Command::Inspect(run_id))
                            })),
                    );
                    if captures.is_empty() {
                        context = context.child(text("This visit has no recorded runtime context."));
                    }
                    for capture in captures {
                        context = context
                            .child(
                                text(format!(
                                    "Conversation {} · Turn {}",
                                    capture.conversation, capture.turn
                                ))
                                .text_wrap(true),
                            )
                            .child(text(capture.text).text_wrap(true));
                    }
                    context
                },
            ))
    }

    fn traces_part(&self, app: &App) -> View {
        let panel = self.clone();
        let app = app.clone();
        let technical = self.technical_history.clone();
        self.part(
            move |state| {
                (technical.get() && state.run.is_some() && !state.traces.is_empty()).then_some(())
            },
            move |()| {
                let (form, app) = (panel.clone(), app.clone());
                panel
                    .list(
                        |state| {
                            let Some(run) = &state.run else { return Vec::new() };
                            state
                                .traces
                                .iter()
                                .rev()
                                .map(|entry| {
                                    let visit = state
                                        .visits
                                        .iter()
                                        .find(|visit| visit.number == entry.trace.visit)
                                        .cloned();
                                    (
                                        (run.id, entry.sequence),
                                        (
                                            entry.clone(),
                                            visit,
                                            state.subjects.get(&entry.sequence).cloned(),
                                        ),
                                    )
                                })
                                .collect()
                        },
                        move |(run, _), (entry, visit, subjects)| {
                            form.trace_row(run, entry, visit, subjects, &app)
                        },
                    )
                    .gap(12.)
            },
        )
    }

    fn trace_row(
        &self,
        run: Uuid,
        entry: VisitTrace,
        visit: Option<Visit>,
        subjects: Option<Vec<Subject>>,
        app: &App,
    ) -> View {
        let mut detail = section()
            .child(
                text(format!(
                    "Visit {} · {}",
                    entry.trace.visit, entry.trace.node
                ))
                .text_size(15.),
            )
            .child(text(describe(&entry.trace.decision)).text_wrap(true));
        if let Some(output) = visit.as_ref().and_then(|visit| visit.output.as_ref()) {
            for revision in &output.assets {
                detail = detail.child(
                    text(format!("{} · revision {}", revision.id, revision.number))
                        .text_wrap(true)
                        .text_color(MUTED),
                );
            }
            let metrics = &output.metrics;
            if output
                .evidence
                .iter()
                .any(|evidence| evidence.starts_with("conversation/"))
            {
                detail = detail.child(context_button(app, run, entry.trace.visit));
            }
            if metrics.duration_ms > 0 || metrics.output_tokens > 0 {
                detail = detail.child(
                    text(format!(
                        "{} ms · {} input tokens · {} output tokens",
                        metrics.duration_ms, metrics.input_tokens, metrics.output_tokens
                    ))
                    .text_wrap(true)
                    .text_color(MUTED),
                );
            }
        }
        for route in entry.trace.routes {
            let result = route.condition.map_or_else(
                || "otherwise".into(),
                |condition| format!("{:?}", condition.state),
            );
            detail = detail.child(
                text(format!("{} · {}", route.route, result))
                    .text_wrap(true)
                    .text_color(MUTED),
            );
        }
        for (field, observation) in entry.trace.observations {
            let result = match observation {
                Observation::Ready { value, evidence } => {
                    format!("{} · {}", display(value), evidence)
                }
                Observation::Waiting { reason } => format!("Waiting · {reason}"),
                Observation::Error { reason } => format!("Error · {reason}"),
            };
            detail = detail.child(text(format!("{field} · {result}")).text_wrap(true));
        }
        let sequence = entry.sequence;
        let note = self.drafts.text(&format!("lesson/{run}/{sequence}"));
        let submit_note = note.clone();
        let app = app.clone();
        let subject = self
            .drafts
            .seeded(&format!("subject/{run}/{sequence}"), "node".to_owned());
        if let Some(subjects) = subjects {
            let labeled = subjects.clone();
            let selected = subject.clone();
            let show = self
                .drafts
                .seeded(&format!("subjects/{run}/{sequence}"), false);
            let toggle = show.clone();
            let close = show.clone();
            detail = detail
                .child(text_signal(move || {
                    let key = selected.get();
                    labeled.iter().find(|item| item.key == key).map_or_else(
                        || "Lesson target · Step".into(),
                        |item| format!("Lesson target · {}", item.label),
                    )
                }))
                .child(control("Choose lesson target").on_click(move || {
                    toggle.set(!toggle.get());
                }));
            let selected = subject.clone();
            detail = detail.child(switch_or_none(
                move || show.get(),
                move |open, _| {
                    open.then(|| {
                        column().gap(4.).children(subjects.iter().map(|item| {
                            let key = item.key.clone();
                            let selected = selected.clone();
                            let close = close.clone();
                            control(item.label.clone()).on_click(move || {
                                selected.set(key.clone());
                                close.set(false);
                            })
                        }))
                    })
                },
            ));
        }
        detail.child(input("What should improve?", note)).child(
            control("Record lesson")
                .id(format!("workflow-lesson-{sequence}"))
                .on_click(move || {
                    app.workflow_run_command(Command::Lesson {
                        run,
                        sequence,
                        subject: subject.get(),
                        text: submit_note.get(),
                    });
                }),
        )
    }

    fn action_form(
        &self,
        draft: &str,
        request: ActionRequest,
        fields: BTreeMap<String, ValueType>,
        app: &App,
    ) -> View {
        let mut form = section().child(text("Record action result"));
        let mut inputs = Vec::new();
        for (name, ty) in fields {
            let value = self.drafts.text(&format!("{draft}/field/{name}"));
            form = form.child(input(
                &format!("{name} ({})", type_label(ty)),
                value.clone(),
            ));
            inputs.push((name, ty, value));
        }
        let evidence = self.drafts.text(&format!("{draft}/evidence"));
        let evidence_to_send = evidence.clone();
        let app = app.clone();
        let status = self.notice.clone();
        form.child(input("Evidence reference", evidence)).child(
            control("Complete action")
                .id("workflow-complete")
                .on_click(move || match collect(&inputs, false) {
                    Ok(values) => app.workflow_run_command(Command::Complete {
                        request: request.clone(),
                        values,
                        evidence: evidence_to_send.get(),
                    }),
                    Err(error) => {
                        status.set(error);
                    }
                }),
        )
    }

    fn files_form(&self, app: &App) -> View {
        let name = self.drafts.text("files/name");
        let repository = self.drafts.text("files/repository");
        let container = self.drafts.text("files/container");
        let use_worktree = self.drafts.seeded("files/worktree", true);
        let repo_on_host = self.drafts.seeded("files/mounted", false);
        let treehouse = self.drafts.text("files/treehouse");
        let create_name = name.clone();
        let create_repository = repository.clone();
        let create_container = container.clone();
        let create_worktree = use_worktree.clone();
        let create_repo_on_host = repo_on_host.clone();
        let create_treehouse = treehouse.clone();
        let container_options = container.clone();
        let container_treehouse = treehouse.clone();
        let treehouse_visible = repo_on_host.clone();
        let worktree_options = use_worktree.clone();
        let app = app.clone();
        section()
            .child(text("Add a Files location"))
            .child(input_with_id("Location name", name, "workflow-files-name"))
            .child(input_with_id("Workspace repository path", repository, "workflow-files-repository"))
            .child(input_with_id("Docker container (optional)", container, "workflow-files-container"))
            .child(checkbox("A worktree for each task", use_worktree).id("workflow-files-use-worktree"))
            .child(text("Enter the existing workspace repository. With a worktree selected, TOD prepares the task's checkout and its submodules.").text_wrap(true).text_color(MUTED))
            .child(switch_or_none(
                move || !container_options.with(|value| value.trim().is_empty()),
                move |in_container, _| in_container.then(|| {
                    let worktree = worktree_options.clone();
                    let mounted = treehouse_visible.clone();
                    let treehouse = container_treehouse.clone();
                    column()
                        .gap(8.)
                        .child(checkbox("Repository path is on this machine and mounted in the container", repo_on_host.clone())
                            .id("workflow-files-mounted"))
                        .child(switch_or_none(
                            move || worktree.get() && !mounted.get(),
                            move |show, _| show.then(|| input_with_id(
                                "Treehouse path in the container (optional)",
                                treehouse.clone(),
                                "workflow-files-treehouse",
                            )),
                        ))
                }),
            ))
            .child(
                control("Add and select location")
                    .id("workflow-files-add")
                    .on_click(move || app.workflow_run_command(Command::CreateFiles {
                        name: create_name.get(),
                        repository: create_repository.get(),
                        container: create_container.get(),
                        use_worktree: create_worktree.get(),
                        repo_on_host: create_repo_on_host.get(),
                        treehouse: create_treehouse.get(),
                    })),
            )
    }

    fn decision_form(&self, decision: PendingDecision, app: &App) -> View {
        let id = decision.id;
        let task = self.task.with_untracked(|task| task.as_ref().map(|(id, _)| id.clone()));
        let open = task.and_then(|task| app.collections.as_ref().and_then(|panels| panels.opener(&task)));
        let mut form = section()
            .id(format!("workflow-decision-{id}"))
            .child(crate::markdown::linked(&decision.question, &format!("workflow-decision-{id}-question"), crate::theme::TEXT_MD, 500, open.clone()));
        if let Some(detail) = decision.detail {
            form = form.child(crate::markdown::linked(&detail, &format!("workflow-decision-{id}-detail"), crate::theme::TEXT_SM, 400, open));
        }
        #[cfg(feature = "live")]
        {
            let app = app.clone();
            form = form.child(
                control("Discuss with an agent")
                    .id(format!("workflow-decision-{id}-discuss"))
                    .on_click(move || app.open_decision_chat(id)),
            );
        }
        let has_options = !decision.options.is_empty();
        for (index, label) in decision.options.into_iter().enumerate() {
            let app = app.clone();
            form = form.child(
                control(label)
                    .id(format!("workflow-decision-{id}-option-{}", index + 1))
                    .on_click(move || {
                        app.workflow_run_command(Command::Answer {
                            decision: id,
                            option: Some(index + 1),
                            text: None,
                        });
                    }),
            );
        }
        if has_options {
            return form;
        }
        let answer = self.drafts.text(&format!("answer/{id}"));
        let value = answer.clone();
        let enabled = answer.clone();
        let app = app.clone();
        form.child(input_with_id(
            "Answer",
            answer,
            format!("workflow-decision-{id}-answer"),
        ))
        .child(
            control("Submit answer")
                .id(format!("workflow-decision-{id}-submit"))
                .disabled_when(move || enabled.with(|answer| answer.trim().is_empty()))
                .on_click(move || {
                    app.workflow_run_command(Command::Answer {
                        decision: id,
                        option: None,
                        text: Some(value.get().trim().to_owned()),
                    })
                }),
        )
    }

    fn resume_form(&self, draft: &str, fields: BTreeMap<String, ValueType>, app: &App) -> View {
        let mut form = section();
        let mut inputs = Vec::new();
        for (name, ty) in fields {
            let value = self.drafts.text(&format!("{draft}/field/{name}"));
            form = form.child(input(
                &format!("{name} ({})", type_label(ty)),
                value.clone(),
            ));
            inputs.push((name, ty, value));
        }
        let state = self.state.clone();
        let app = app.clone();
        let status = self.notice.clone();
        form.child(
            control("Run or check gates")
                .id("workflow-resume")
                .on_click(move || match collect(&inputs, true) {
                    Ok(values) => {
                        let Some(run) = state.with(|state| state.run.clone()) else {
                            return;
                        };
                        let task = run.task;
                        let observations = values
                            .into_iter()
                            .map(|(field, value)| {
                                let observation = Observation::Ready {
                                    value,
                                    evidence: format!("operator:{task}#{field}"),
                                };
                                (field, observation)
                            })
                            .collect();
                        app.workflow_run_command(Command::Resume { run, observations });
                    }
                    Err(error) => {
                        status.set(error);
                    }
                }),
        )
    }
}

/// An earlier run is shown, not the task's current one.
fn historical(state: &Snapshot) -> bool {
    state
        .run
        .as_ref()
        .is_some_and(|run| state.active_run != Some(run.id))
}

/// The current run, while it can still be worked on this machine.
fn local_live_run(state: &Snapshot) -> Option<&Run> {
    state
        .run
        .as_ref()
        .filter(|run| !historical(state) && !state.cloud_location && !run.status.is_terminal())
}

/// Whether the page offers to choose or add a Files location.
fn configures_files(state: &Snapshot, editing: bool) -> bool {
    !historical(state)
        && !state.runner_active
        && (editing || state.files_location.is_none() || state.cloud_location)
}

/// [`control`] whose words follow their data, the button staying as it is.
fn live_control(label: impl FnMut() -> String + 'static) -> View {
    button()
        .h(30.)
        .px(10.)
        .rounded(5.)
        .bg(PANEL)
        .hover(|style| style.bg(ACCENT))
        .child(text_signal(label))
}

fn replay_report(comparison: Comparison) -> View {
    let changed = comparison
        .visits
        .iter()
        .filter(|visit| visit.changed == Some(true))
        .count();
    let unevaluated = comparison
        .visits
        .iter()
        .filter(|visit| visit.changed.is_none())
        .count();
    let mut report = section().child(text("Draft replay").text_size(17.)).child(
        text(format!(
            "{changed} changed decisions · {unevaluated} unavailable comparisons"
        ))
        .text_wrap(true),
    );
    for entry in comparison.visits {
        let result = entry
            .replay
            .as_ref()
            .map(|trace| describe(&trace.decision))
            .unwrap_or_else(|| {
                if matches!(
                    entry.recorded.decision,
                    tod_core::lifecycle::workflow::Decision::OperatorMove { .. }
                ) {
                    "Operator move".into()
                } else {
                    "Node removed".into()
                }
            });
        report = report.child(
            text(format!(
                "Visit {} · {} → {}",
                entry.recorded.visit,
                describe(&entry.recorded.decision),
                result
            ))
            .text_wrap(true),
        );
        if !entry.missing_fields.is_empty() {
            report = report.child(
                text(format!(
                    "Missing observations · {}",
                    entry.missing_fields.join(", ")
                ))
                .text_wrap(true)
                .text_color(MUTED),
            );
        }
    }
    report
}

fn context_button(app: &App, run: Uuid, visit: u64) -> View {
    let app = app.clone();
    control("View recorded context")
        .on_click(move || app.workflow_run_command(Command::InspectContext { run, visit }))
}

fn section() -> View {
    column()
        .w_full()
        .p(12.)
        .gap(8.)
        .rounded(7.)
        .bg(PANEL)
        .border(1.)
        .border_color(LINE)
}

fn input(label: &str, value: Signal<String>) -> View {
    input_with_id(label, value, label.to_owned())
}

fn input_with_id(label: &str, value: Signal<String>, id: impl Into<String>) -> View {
    column()
        .gap(3.)
        .child(text(label.to_owned()).text_size(12.).text_color(MUTED))
        .child(
            text_input(label.to_owned(), value)
                .id(id.into())
                .h(32.)
                .px(8.)
                .bg(BACKGROUND)
                .border(1.)
                .border_color(LINE),
        )
}

fn collect(
    fields: &[(String, ValueType, Signal<String>)],
    optional: bool,
) -> Result<BTreeMap<String, Value>, String> {
    fields
        .iter()
        .filter_map(|(name, ty, value)| {
            let raw = value.get();
            if optional && raw.trim().is_empty() {
                return None;
            }
            let value = match ty {
                ValueType::Text => Some(Value::Text(raw)),
                ValueType::Boolean => raw.trim().parse().ok().map(Value::Boolean),
                ValueType::Integer => raw.trim().parse().ok().map(Value::Integer),
            };
            Some(
                value
                    .map(|value| (name.clone(), value))
                    .ok_or_else(|| format!("{name} must be {}.", type_label(*ty))),
            )
        })
        .collect()
}

fn type_label(kind: ValueType) -> &'static str {
    match kind {
        ValueType::Text => "text",
        ValueType::Boolean => "true or false",
        ValueType::Integer => "a whole number",
    }
}

fn start_label(state: &Snapshot) -> &'static str {
    if state.resume_fresh_budget {
        "Resume with a fresh budget"
    } else {
        "Start or resume agent"
    }
}

fn can_start_agent(state: &Snapshot) -> bool {
    state.agent_pending
        && state.request.is_none()
        && state.daemon_running
        && state.files_location.is_some()
        && state.decisions.is_empty()
        && !state.runner_waiting
}

fn step_name<'a>(definition: &'a Definition, node: &'a str) -> &'a str {
    definition
        .task_phases
        .get(node)
        .or_else(|| definition.nodes.get(node).map(|step| &step.label))
        .map_or(node, String::as_str)
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    chars.next().map_or_else(String::new, |first| {
        format!("{}{}", first.to_uppercase(), chars.as_str())
    })
}

fn current_step(state: &Snapshot) -> Option<(String, Option<String>)> {
    let run = state.run.as_ref()?;
    let name = state
        .definition
        .as_ref()
        .map_or(state.node_label.as_str(), |definition| {
            step_name(definition, &run.node)
        });
    let reason = state.runner_status.as_deref();
    let (status, detail) = match run.status {
        RunStatus::Complete => ("Complete", None),
        RunStatus::Cancelled => ("Cancelled", None),
        RunStatus::LimitReached => ("Run limit reached", reason),
        _ if state.active_run != Some(run.id) => ("Past run", None),
        _ if !state.decisions.is_empty() => (
            "Needs your decision",
            Some(
                "Choose an answer below. Open the decision chat if you’d like to talk it through.",
            ),
        ),
        _ if state.request.is_some() => (
            "Needs your input",
            Some("Complete the action below to continue."),
        ),
        _ if state.runner_waiting => ("Waiting", reason),
        _ if state.runner_active => (
            "Running",
            Some("The agent is working on this step. Progress updates here automatically."),
        ),
        _ if state.cloud_location => (
            "Needs a local Files location",
            Some("Choose a local devcontainer below."),
        ),
        _ if state.agent_pending && !state.daemon_running => (
            "Runner unavailable",
            Some("Start the TOD daemon for this workspace to run the agent."),
        ),
        _ if state.agent_pending && state.files_location.is_none() => (
            "Needs a Files location",
            Some("Choose where the agent will work below."),
        ),
        _ if state.runner_stopped => ("Stopped", reason),
        RunStatus::Blocked => (
            "Blocked",
            reason.or(Some("The workflow could not find a route forward.")),
        ),
        RunStatus::Conflict => (
            "Needs attention",
            reason.or(Some("More than one workflow route matched.")),
        ),
        RunStatus::Error => (
            "Failed",
            reason.or(Some("The workflow could not evaluate this step.")),
        ),
        _ if can_start_agent(state) => (
            "Ready to continue",
            Some(if state.resume_fresh_budget {
                "Click Resume with a fresh budget to continue this step."
            } else {
                "Click Start or resume agent to continue this step."
            }),
        ),
        RunStatus::Waiting => ("Waiting", reason),
        RunStatus::Active => ("Ready", None),
    };
    Some((
        format!("{} · {status}", capitalize(name)),
        detail.map(str::to_owned),
    ))
}

fn activity(state: &Snapshot, run: &Run) -> Vec<(i64, String)> {
    let mut entries = vec![(run.started_at, "Workflow started".to_owned())];
    if let Some((at, choice)) = &state.recent_choice {
        entries.push((*at, choice.clone()));
    }
    if let Some(definition) = &state.definition {
        let mut previous = None;
        for entry in &state.traces {
            let trace = &entry.trace;
            let from = step_name(definition, &trace.node);
            let message = match (&trace.decision, entry.resulting_status) {
                (_, RunStatus::LimitReached) => "Workflow reached its run limit".into(),
                (Decision::Take { to, .. } | Decision::OperatorMove { to, .. }, _) => {
                    let to = step_name(definition, to);
                    previous = None;
                    if from == to {
                        continue;
                    }
                    format!("{} → {}", capitalize(from), capitalize(to))
                }
                (Decision::Complete, _) => "Workflow completed".into(),
                (Decision::Blocked, _) => {
                    format!("{} stopped without a route forward", capitalize(from))
                }
                (Decision::Waiting, _) => format!(
                    "{} paused for input or an external result",
                    capitalize(from)
                ),
                (Decision::Error, _) => {
                    format!("{} could not evaluate the next step", capitalize(from))
                }
                (Decision::Conflict { .. }, _) => {
                    format!("More than one route matched in {}", capitalize(from))
                }
            };
            if previous.as_ref() != Some(&message) {
                entries.push((entry.recorded_at, message.clone()));
            }
            previous = Some(message);
        }
    }
    if run.status == RunStatus::Cancelled {
        entries.push((run.updated_at, "Workflow cancelled".into()));
    }
    entries.sort_by(|left, right| right.0.cmp(&left.0));
    entries
}

fn describe(decision: &tod_core::lifecycle::workflow::Decision) -> String {
    match decision {
        Decision::Take { route, to } => format!("{route} → {to}"),
        Decision::OperatorMove { to, reason } => reason.as_ref().map_or_else(
            || format!("Operator moved to {to}"),
            |reason| format!("Operator moved to {to} · {reason}"),
        ),
        Decision::Complete => "Completed".into(),
        Decision::Blocked => "No route matches".into(),
        Decision::Waiting => "Waiting for observations".into(),
        Decision::Error => "Evaluation error".into(),
        Decision::Conflict { routes } => format!("Multiple routes match · {}", routes.join(", ")),
    }
}

fn display(value: Value) -> String {
    match value {
        Value::Text(value) => value,
        Value::Boolean(value) => value.to_string(),
        Value::Integer(value) => value.to_string(),
    }
}
