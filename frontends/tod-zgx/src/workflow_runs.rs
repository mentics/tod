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

use crate::{App, BACKGROUND, LINE, MUTED, PANEL, control};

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
            runtime: cx.ui.runtime.clone(),
        }
    }

    pub fn open(&self, task: Option<(String, String)>) {
        #[cfg(feature = "live")]
        self.command_revision.set(self.command_revision.get() + 1);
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
        let state = self.state.clone();
        let current = self.state.clone();
        let panel = self.clone();
        let app = app.clone();
        let notice = self.notice.clone();
        let busy = self.busy.clone();
        let refresh = app.clone();
        let configure_files = self.configure_files.clone();
        let chat = app.chat.clone();
        let technical = self.technical_history.clone();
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
                |message, _| {
                    (!message.is_empty())
                        .then(|| text(message).text_wrap(true).text_color(rgb(MUTED)))
                },
            ))
            .child(
                scroll(self.offset.clone())
                    .id("workflow-run-scroll")
                    .scrollbar_style(zgx::compose::ScrollbarStyle {
                        platform: Some(false),
                        strip: Some(14.),
                        hint: Some(Rc::new(|| true)),
                        track_fill: Some(true),
                        ..Default::default()
                    })
                    .grow()
                    .min_h(0.)
                    .w_full()
                    .child(switch(
                        move || {
                            (
                                state.get(),
                                configure_files.get(),
                                chat.decision_discussion_open(),
                                technical.get(),
                            )
                        },
                        move |(state, configure_files, discussing, technical), _| {
                            panel
                                .content(state, configure_files, discussing, technical, &app)
                                .px(14.)
                        },
                    )),
            )
    }

    fn content(
        &self,
        state: Snapshot,
        edit_files: bool,
        _discussing: bool,
        technical: bool,
        app: &App,
    ) -> View {
        let mut body = column().gap(12.).w_full();
        if state.title.is_empty() {
            return body.child(
                text("Open a task in a live workspace to manage its workflow.").text_wrap(true),
            );
        }
        body = body.child(text(state.title.clone()).text_size(17.));
        let historical = state
            .run
            .as_ref()
            .is_some_and(|run| state.active_run != Some(run.id));
        if !historical && !state.decisions.is_empty() {
            let mut decisions = section()
                .id("workflow-pending-decisions")
                .child(text("Needs your decision").text_size(17.));
            for decision in &state.decisions {
                decisions = decisions.child(self.decision_form(decision.clone(), app));
            }
            body = body.child(decisions);
        }
        if let Some(run) = &state.run {
            if !historical && !state.cloud_location && !run.status.is_terminal() {
                if state.runner_active {
                    let pause = app.clone();
                    let id = run.id;
                    body = body.child(
                        control("Pause after current turn")
                            .id("workflow-pause-agent")
                            .on_click(move || pause.workflow_run_command(Command::PauseAgent(id))),
                    );
                } else if can_start_agent(&state) {
                    let start = app.clone();
                    let selected = run.clone();
                    body = body.child(
                        control(start_label(&state))
                            .id("workflow-run-agent")
                            .on_click(move || {
                                start.workflow_run_command(Command::RunAgent(selected.clone()))
                            }),
                    );
                }
                if let Some(request) = &state.request {
                    body = body.child(self.action_form(
                        request.clone(),
                        state.action_fields.clone(),
                        app,
                    ));
                } else if !state.agent_pending && !state.runner_active && state.decisions.is_empty()
                {
                    body =
                        body.child(self.resume_form(run.clone(), state.manual_fields.clone(), app));
                }
            }
            body = body.child(activity(&state, run));
        }
        if state.cloud_location {
            body = body.child(
                text("Choose a local devcontainer location to run a workflow on this task.")
                    .text_wrap(true),
            );
        }
        if !historical {
            if let Some(issue) = &state.linear_issue {
                let app = app.clone();
                let show_issue = self.show_linear_issue.clone();
                let toggle_issue = show_issue.clone();
                let description = issue
                    .description
                    .clone()
                    .filter(|body| !body.trim().is_empty());
                let source = format!("{} · Updated in Linear {}", issue.state, issue.updated_at);
                body = body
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
                                        text(source.clone()).text_wrap(true).text_color(rgb(MUTED)),
                                    )
                                    .child(
                                        text(description.clone().unwrap_or_else(|| {
                                            "This issue has no description.".into()
                                        }))
                                        .text_wrap(true),
                                    )
                            })
                        },
                    ));
            }
            if let Some(location) = &state.files_location {
                let mut heading = row()
                    .items_center()
                    .gap(8.)
                    .child(text(format!("Files location · {location}")).text_wrap(true));
                if !state.runner_active && !state.cloud_location {
                    let configure = self.configure_files.clone();
                    let label = if edit_files {
                        "Close"
                    } else {
                        "Change Files location"
                    };
                    heading = heading.child(control(label).id("workflow-files-change").on_click(
                        move || {
                            configure.set(!edit_files);
                        },
                    ));
                }
                let mut files = section().child(heading);
                if let Some(recipe) = &state.files_recipe {
                    files =
                        files.child(text(recipe.clone()).text_wrap(true).text_color(rgb(MUTED)));
                }
                if let Some(path) = &state.files_worktree_path {
                    files = files.child(
                        text(path.clone())
                            .id("workflow-files-worktree-path")
                            .text_wrap(true),
                    );
                } else if state.files_use_worktree && !state.runner_active && !state.cloud_location
                {
                    let app = app.clone();
                    files = files.child(
                        control("Prepare worktree")
                            .id("workflow-files-prepare")
                            .on_click(move || app.workflow_run_command(Command::PrepareFiles)),
                    );
                }
                body = body.child(files);
            }
            let configure_files = !state.runner_active
                && (edit_files || state.files_location.is_none() || state.cloud_location);
            if configure_files && !state.files_choices.is_empty() {
                let mut files = section().child(text("Choose a local Files location"));
                for (id, label) in &state.files_choices {
                    let app = app.clone();
                    let place = id.clone();
                    files = files.child(
                        control(label.clone())
                            .id(format!("workflow-files-{id}"))
                            .on_click(move || {
                                app.workflow_run_command(Command::PickFiles(place.clone()))
                            }),
                    );
                }
                body = body.child(files);
            }
            if configure_files {
                body = body.child(self.files_form(app));
            }
            if !state.runner_active {
                let mut providers = section().child(text("Agent provider"));
                let mut choices = row().gap(6.);
                for (id, label) in [
                    ("codex", "Codex"),
                    ("claude", "Claude"),
                    ("cursor", "Cursor"),
                    ("google", "Google"),
                ] {
                    let app = app.clone();
                    let current = state.agent_provider.as_deref() == Some(id);
                    let label = if current {
                        format!("{label} · Selected")
                    } else {
                        label.to_owned()
                    };
                    choices = choices.child(
                        control(label)
                            .id(format!("workflow-provider-{id}"))
                            .on_click(move || {
                                if !current {
                                    app.workflow_run_command(Command::PickAgent(id.into()));
                                }
                            }),
                    );
                }
                if state.agent_provider.is_none() {
                    providers = providers
                        .child(text("Using the workspace defaults.").text_color(rgb(MUTED)));
                }
                body = body.child(providers.child(choices));
            }
        }
        if state.history.len() > 1 || (state.active_run.is_none() && !state.history.is_empty()) {
            let mut history = section().child(text("Run history"));
            if historical {
                let app = app.clone();
                history = history.child(control("Back to task").on_click(move || {
                    app.workflow_run_command(Command::Load);
                }));
            }
            for (index, recorded) in state.history.iter().enumerate() {
                let id = recorded.id;
                let navigate = app.clone();
                let number = state.history.len() - index;
                history = history.child(
                    control(format!(
                        "Run {number} · Revision {} · {:?}",
                        recorded.revision.number, recorded.status
                    ))
                    .id(format!("workflow-run-{id}"))
                    .on_click(move || navigate.workflow_run_command(Command::Inspect(id))),
                );
            }
            body = body.child(history);
        }
        if technical && !state.metrics.is_empty() {
            let mut metrics = section().child(text("Run totals by workflow revision"));
            for revision in &state.metrics {
                let title = state
                    .choices
                    .iter()
                    .find(|(_, current)| current.id == revision.revision.id)
                    .map_or(revision.revision.id.as_str(), |(title, _)| title.as_str());
                metrics = metrics.child(
                    text(format!(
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
                    ))
                    .text_wrap(true),
                );
            }
            body = body.child(metrics);
        }
        let allow_assignment = !state.cloud_location
            && !historical
            && state
                .run
                .as_ref()
                .is_none_or(|run| run.status.is_terminal());
        if allow_assignment {
            let mut choices = section().child(text("Assign a published workflow"));
            if state.choices.is_empty() {
                choices = choices.child(
                    text("Publish a revision from Workflows to assign it here.")
                        .text_wrap(true)
                        .text_color(rgb(MUTED)),
                );
            }
            for (title, revision) in state.choices.iter().cloned() {
                let app = app.clone();
                let id = format!("workflow-assign-{}", revision.id);
                let mapped = state.mapped_workflows.contains(&revision.id);
                choices = choices.child(
                    control(format!("{title} · revision {}", revision.number))
                        .id(id)
                        .on_click(move || {
                            let command = if mapped {
                                Command::PreviewAdoption(revision.clone())
                            } else {
                                Command::Assign(revision.clone())
                            };
                            app.workflow_run_command(command)
                        }),
                );
            }
            body = body.child(choices);
        }
        if let Some(preview) = state.adoption {
            let mut details = section()
                .child(text(format!("Adopt from {}", preview.stay.phase)))
                .child(text(preview.warning.clone()).text_wrap(true));
            if preview.blocked_by_live_work {
                details = details.child(text("Stop running work before adopting."));
            } else {
                let app = app.clone();
                details =
                    details.child(control("Adopt workflow").id("workflow-adopt").on_click(
                        move || app.workflow_run_command(Command::Adopt(preview.clone())),
                    ));
            }
            body = body.child(details);
        }
        let Some(run) = state.run else { return body };
        if !state.cloud_location && !historical && !run.status.is_terminal() {
            if let Some((_, next)) = state.choices.iter().find(|(_, revision)| {
                revision.id == run.revision.id && revision.number != run.revision.number
            }) {
                let app = app.clone();
                let id = run.id;
                let target = next.clone();
                body = body.child(
                    control(format!("Preview revision {} migration", next.number))
                        .id("workflow-migration-preview")
                        .on_click(move || {
                            app.workflow_run_command(Command::PreviewMigration {
                                run: id,
                                target: target.clone(),
                            })
                        }),
                );
            }
            if state.agent_pending && technical {
                body = body.child(context_button(app, run.id, run.visit));
            }
            let cancel = app.clone();
            let active = run.clone();
            body = body.child(
                control("Cancel run")
                    .id("workflow-cancel")
                    .on_click(move || cancel.workflow_run_command(Command::Cancel(active.clone()))),
            );
        }
        if !historical {
            let id = run.id;
            let app = app.clone();
            body = body.child(
                control("Preview return to legacy runner")
                    .id("workflow-detach-preview")
                    .on_click(move || app.workflow_run_command(Command::PreviewDetach(id))),
            );
        }
        if let Some(preview) = state.detach {
            let mut details = section()
                .child(text("Return to legacy runner"))
                .child(text(preview.warning.clone()).text_wrap(true));
            if preview.blocked_by_live_work {
                details = details.child(text("Stop running work before detaching."));
            } else {
                let app = app.clone();
                details =
                    details.child(control("Detach workflow").id("workflow-detach").on_click(
                        move || app.workflow_run_command(Command::Detach(preview.clone())),
                    ));
            }
            body = body.child(details);
        }
        if let Some(preview) = state.migration {
            let mut changes = section()
                .child(text(format!("Revision {} migration", preview.target.number)).text_size(17.))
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
                            text(format!("{name} · {kind} · {}", keys.join(", "))).text_wrap(true),
                        );
                    }
                }
            }
            body = if let Some(reason) = &preview.blocked_by_phase {
                body.child(changes.child(text(reason.clone()).text_wrap(true)))
            } else if preview.blocked_by_live_work {
                body.child(changes.child(
                    text("Stop running work before applying this revision.").text_wrap(true),
                ))
            } else {
                let apply = app.clone();
                body.child(
                    changes.child(
                        control("Restart on this revision")
                            .id("workflow-migrate")
                            .on_click(move || {
                                apply.workflow_run_command(Command::Migrate(preview.clone()))
                            }),
                    ),
                )
            };
        }
        if !state.traces.is_empty() || state.agent_pending {
            let history = self.technical_history.clone();
            body = body.child(
                control(if technical {
                    "Hide technical history"
                } else {
                    "Show technical history"
                })
                .id("workflow-technical-history")
                .on_click(move || {
                    history.set(!technical);
                }),
            );
        }
        if technical && !state.traces.is_empty() {
            let compare = app.clone();
            let id = run.id;
            body = body.child(
                control("Compare with current draft")
                    .id("workflow-replay")
                    .on_click(move || compare.workflow_run_command(Command::Replay { run: id })),
            );
        }
        if let Some(comparison) = state.replay {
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
                        .text_color(rgb(MUTED)),
                    );
                }
            }
            body = body.child(report);
        }
        if let Some((visit, captures)) = state.captured_context {
            let view = app.clone();
            let run_id = run.id;
            let mut context = section().child(
                row()
                    .items_center()
                    .gap(8.)
                    .child(text(format!("Recorded launch context · Visit {visit}")).grow())
                    .child(
                        control("Close context")
                            .on_click(move || view.workflow_run_command(Command::Inspect(run_id))),
                    ),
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
            body = body.child(context);
        }
        for entry in state.traces.into_iter().rev().filter(|_| technical) {
            let mut detail = section()
                .child(
                    text(format!(
                        "Visit {} · {}",
                        entry.trace.visit, entry.trace.node
                    ))
                    .text_size(15.),
                )
                .child(text(describe(&entry.trace.decision)).text_wrap(true));
            if let Some(output) = state
                .visits
                .iter()
                .find(|visit| visit.number == entry.trace.visit)
                .and_then(|visit| visit.output.as_ref())
            {
                for revision in &output.assets {
                    detail = detail.child(
                        text(format!("{} · revision {}", revision.id, revision.number))
                            .text_wrap(true)
                            .text_color(rgb(MUTED)),
                    );
                }
                let metrics = &output.metrics;
                if output
                    .evidence
                    .iter()
                    .any(|evidence| evidence.starts_with("conversation/"))
                {
                    detail = detail.child(context_button(app, run.id, entry.trace.visit));
                }
                if metrics.duration_ms > 0 || metrics.output_tokens > 0 {
                    detail = detail.child(
                        text(format!(
                            "{} ms · {} input tokens · {} output tokens",
                            metrics.duration_ms, metrics.input_tokens, metrics.output_tokens
                        ))
                        .text_wrap(true)
                        .text_color(rgb(MUTED)),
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
                        .text_color(rgb(MUTED)),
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
            let note = self.runtime.signal(String::new());
            let submit_note = note.clone();
            let app = app.clone();
            let id = run.id;
            let sequence = entry.sequence;
            let subject = self.runtime.signal("node".to_owned());
            if let Some(subjects) = state.subjects.get(&sequence) {
                let labeled = subjects.clone();
                let selected = subject.clone();
                let show = self.runtime.signal(false);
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
                let choices = subjects.clone();
                let selected = subject.clone();
                detail = detail.child(switch(
                    move || show.get(),
                    move |open, _| {
                        column()
                            .gap(4.)
                            .children(choices.iter().filter(|_| open).map(|item| {
                                let key = item.key.clone();
                                let selected = selected.clone();
                                let close = close.clone();
                                control(item.label.clone()).on_click(move || {
                                    selected.set(key.clone());
                                    close.set(false);
                                })
                            }))
                    },
                ));
            }
            body = body.child(
                detail.child(input("What should improve?", note)).child(
                    control("Record lesson")
                        .id(format!("workflow-lesson-{sequence}"))
                        .on_click(move || {
                            app.workflow_run_command(Command::Lesson {
                                run: id,
                                sequence,
                                subject: subject.get(),
                                text: submit_note.get(),
                            });
                        }),
                ),
            );
        }
        #[cfg(feature = "live")]
        if !_discussing && let Some(definition) = &state.definition {
            return row()
                .gap(12.)
                .w_full()
                .child(
                    section()
                        .w(430.)
                        .child(crate::lifecycle_editor::run_diagram(definition, &run.node)),
                )
                .child(body.grow().min_w(0.));
        }
        body
    }

    fn action_form(
        &self,
        request: ActionRequest,
        fields: BTreeMap<String, ValueType>,
        app: &App,
    ) -> View {
        let mut form = section().child(text("Record action result"));
        let mut inputs = Vec::new();
        for (name, ty) in fields {
            let value = self.runtime.signal(String::new());
            form = form.child(input(
                &format!("{name} ({})", type_label(ty)),
                value.clone(),
            ));
            inputs.push((name, ty, value));
        }
        let evidence = self.runtime.signal(String::new());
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
        let name = self.runtime.signal(String::new());
        let repository = self.runtime.signal(String::new());
        let container = self.runtime.signal(String::new());
        let use_worktree = self.runtime.signal(true);
        let repo_on_host = self.runtime.signal(false);
        let treehouse = self.runtime.signal(String::new());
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
            .child(text("Enter the existing workspace repository. With a worktree selected, TOD prepares the task's checkout and its submodules.").text_wrap(true).text_color(rgb(MUTED)))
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
        let mut form = section()
            .id(format!("workflow-decision-{id}"))
            .child(text(decision.question).text_wrap(true));
        if let Some(detail) = decision.detail {
            form = form.child(text(detail).text_wrap(true));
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
        let answer = self.runtime.signal(String::new());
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

    fn resume_form(&self, run: Run, fields: BTreeMap<String, ValueType>, app: &App) -> View {
        let mut form = section();
        let mut inputs = Vec::new();
        for (name, ty) in fields {
            let value = self.runtime.signal(String::new());
            form = form.child(input(
                &format!("{name} ({})", type_label(ty)),
                value.clone(),
            ));
            inputs.push((name, ty, value));
        }
        let task = run.task;
        let app = app.clone();
        let status = self.notice.clone();
        form.child(
            control("Run or check gates")
                .id("workflow-resume")
                .on_click(move || match collect(&inputs, true) {
                    Ok(values) => {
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
                        app.workflow_run_command(Command::Resume {
                            run: run.clone(),
                            observations,
                        });
                    }
                    Err(error) => {
                        status.set(error);
                    }
                }),
        )
    }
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
        .bg(rgb(PANEL))
        .border(1.)
        .border_color(rgb(LINE))
}

fn input(label: &str, value: Signal<String>) -> View {
    input_with_id(label, value, label.to_owned())
}

fn input_with_id(label: &str, value: Signal<String>, id: impl Into<String>) -> View {
    column()
        .gap(3.)
        .child(text(label.to_owned()).text_size(12.).text_color(rgb(MUTED)))
        .child(
            text_input(label.to_owned(), value)
                .id(id.into())
                .h(32.)
                .px(8.)
                .bg(rgb(BACKGROUND))
                .border(1.)
                .border_color(rgb(LINE)),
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

fn activity(state: &Snapshot, run: &Run) -> View {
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
    section()
        .id("workflow-activity")
        .child(text("Activity").text_size(17.))
        .child(text("Newest first").text_size(12.).text_color(rgb(MUTED)))
        .children(entries.into_iter().map(|(at, message)| {
            let time = chrono::DateTime::from_timestamp_millis(at).map(|time| {
                time.with_timezone(&chrono::Local)
                    .format("%b %-d, %-I:%M %p")
                    .to_string()
            });
            column()
                .gap(3.)
                .py(4.)
                .child(text(message).text_wrap(true))
                .children(time.map(|time| text(time).text_size(12.).text_color(rgb(MUTED))))
        }))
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
