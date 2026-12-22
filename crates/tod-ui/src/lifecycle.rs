use std::collections::BTreeMap;
use tod_core::lifecycle::flow::{self, WorkAction, WorkCycle};
use zgx::{
    canvas::{Canvas, Path, Stroke},
    compose::prelude::*,
    reactive::{Runtime, Signal},
    semantics::Live,
};
use zgx_desktop::WindowContext;

use crate::lifecycle_form::{Edit, Form};
use tod_core::task_setup::phases::PhaseEdit;
use crate::{ACCENT, App, BACKGROUND, INK, LINE, MUTED, PANEL, control};

const GRAPH_WIDTH: f32 = 412.;
const NODE_WIDTH: f32 = 106.;
const NODE_HEIGHT: f32 = 30.;
const HOP: f32 = 132.;
const ROW: f32 = 107.;
const FIRST_X: f32 = 74.;
const FIRST_Y: f32 = 48.;
const BLUE: zgx::theme::ColorToken = zgx::theme::tok::INFO;
const AMBER: zgx::theme::ColorToken = zgx::theme::tok::WARNING;

/// An arrow's colour, resolved when it is drawn (a canvas takes no token).
#[derive(Clone, Copy)]
enum Edge {
    Quiet,
    Amber,
}

impl Edge {
    fn color(self) -> u32 {
        let t = crate::theme::theme();
        match self {
            Edge::Quiet => t.text_secondary,
            Edge::Amber => t.warning,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Agent {
    pub takes_skills: bool,
    pub takes_checks: bool,
    /// What this task sets itself.
    pub own: PhaseEdit,
    pub effective_skills: String,
    pub effective_agent: String,
    pub checks: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Criterion {
    pub label: String,
    pub outcome: String,
    pub detail: Option<String>,
}

/// On or off, and who says so.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Switch {
    pub on: bool,
    /// This task sets it itself.
    pub own: bool,
    /// "from <task>" when an ancestor does.
    pub from: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Data {
    pub node: Option<String>,
    pub title: String,
    pub phase: String,
    pub editable: bool,
    pub review_pr_changes: Switch,
    pub delete_sandbox: Switch,
    /// The task's own checks, for the YAML box.
    pub checks_yaml: String,
    pub gates: BTreeMap<&'static str, Vec<Criterion>>,
    pub agents: BTreeMap<&'static str, Agent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selection {
    Phase(&'static str),
    Gate(&'static str),
    Action(&'static str, WorkAction),
    Return(usize),
    SupportingAgents,
    /// Every check of the task's own, as YAML.
    Checks,
}

#[derive(Clone)]
pub struct Panel {
    pub data: Signal<Data>,
    pub notice: Signal<String>,
    pub busy: Signal<bool>,
    selection: Signal<Selection>,
    diagram_offset: Signal<f32>,
    details_offset: Signal<f32>,
    editing: Signal<Option<&'static str>>,
    form: Form,
    yaml: Signal<String>,
    runtime: Runtime,
}

impl Panel {
    pub fn new(cx: &WindowContext) -> Self {
        Self {
            data: cx.ui.signal(Data::default()),
            notice: cx.ui.signal(String::new()),
            busy: cx.ui.signal(false),
            selection: cx.ui.signal(Selection::Phase(flow::PHASES[0].id)),
            diagram_offset: cx.ui.signal(0.),
            details_offset: cx.ui.signal(0.),
            editing: cx.ui.signal(None),
            form: Form::new(&cx.ui.runtime),
            yaml: cx.ui.signal(String::new()),
            runtime: cx.ui.runtime.clone(),
        }
    }

    pub fn open(&self, data: Data) {
        let phase = flow::find_phase(&data.phase).unwrap_or(&flow::PHASES[0]);
        self.data.set(data);
        self.select(Selection::Phase(phase.id));
        self.diagram_offset
            .set((position(phase.id).1 - 140.).max(0.));
    }

    /// The data changed: show the node's new state in place. The selection and
    /// scroll stay; nothing changes while a save is running or a field is
    /// being edited (the next change shows it), or when nothing differs.
    #[cfg(feature = "live")]
    pub fn refresh(&self, data: Data) {
        if self.busy.get() || self.editing.get().is_some() {
            return;
        }
        if self.data.with(|current| current.node != data.node || *current == data) {
            return;
        }
        self.data.set(data);
    }

    fn select(&self, selection: Selection) {
        self.selection.set(selection);
        self.details_offset.set(0.);
        self.editing.set(None);
        self.notice.set(String::new());
    }

    #[cfg(feature = "live")]
    pub fn saved(&self) {
        self.editing.set(None);
        self.notice.set("Saved lifecycle settings.".into());
    }

    pub fn view(&self, app: &App) -> View {
        let graph_panel = self.clone();
        let detail_state = self.selection.clone();
        let detail_panel = self.clone();
        let title = self.data.clone();
        let notice = self.notice.clone();
        let app = app.clone();
        let run_panel = app.clone();
        let support = self.clone();
        let checks = self.clone();
        column()
            .id("lifecycle-workspace")
            .w_full()
            .h_full()
            .gap(10.)
            .child(
                row()
                    .items_center()
                    .gap(12.)
                    .child(
                        column()
                            .grow()
                            .gap(3.)
                            .child(text("Default lifecycle").text_size(20.))
                            .child(
                                text_signal(move || title.with(|data| data.title.clone()))
                                    .text_size(12.)
                                    .text_color(MUTED),
                            ),
                    )
                    .child(
                        control("Task workflow run")
                            .id("show-workflow-run")
                            .on_click(move || run_panel.show_workflow_run()),
                    )
                    .child(
                        control("Checks as YAML")
                            .id("lifecycle-checks-yaml")
                            .on_click(move || {
                                if !checks.busy.get() {
                                    checks.yaml.set(checks.data.with(|data| data.checks_yaml.clone()));
                                    checks.select(Selection::Checks);
                                }
                            }),
                    )
                    .child(
                        control("Supporting agents")
                            .id("lifecycle-support")
                            .on_click(move || {
                                if !support.busy.get() {
                                    support.select(Selection::SupportingAgents);
                                }
                            }),
                    ),
            )
            .child(
                row()
                    .grow()
                    .min_h(0.)
                    .gap(12.)
                    .child(
                        crate::list::scrolled(self.diagram_offset.clone())
                            .id("lifecycle-diagram-scroll")
                            .w(GRAPH_WIDTH + 18.)
                            .h_full()
                            .rounded(8.)
                            .bg(PANEL)
                            .border(1.)
                            .border_color(LINE)
                            .child(graph_panel.diagram()),
                    )
                    .child(
                        column()
                            .id("lifecycle-inspector")
                            .grow()
                            .min_w(0.)
                            .h_full()
                            .rounded(8.)
                            .bg(PANEL)
                            .border(1.)
                            .border_color(LINE)
                            .child(text("Details").text_size(12.).text_color(MUTED).p(12.))
                            .child(div().w_full().h(1.).bg(LINE))
                            .child(
                                crate::list::scrolled(self.details_offset.clone())
                                    .id("lifecycle-details-scroll")
                                    .grow()
                                    .min_h(0.)
                                    .w_full()
                                    .child(switch(
                                        move || detail_state.get(),
                                        move |selection, _| detail_panel.inspector(selection, &app),
                                    )),
                            )
                            .child(switch_or_none(
                                move || notice.get(),
                                |status, _| {
                                    (!status.is_empty()).then(|| {
                                        text(status).p(12.).text_wrap(true).live(Live::Polite)
                                    })
                                },
                            )),
                    ),
            )
    }

    /// The graph: its arrows follow the node's settings, and only the steps
    /// whose own state changed are built again.
    fn diagram(&self) -> View {
        let shape = self.data.clone();
        let steps = self.data.clone();
        let nodes = self.clone();
        let last = position(flow::PHASES.last().expect("Default has phases").id);
        overlay()
            .w(GRAPH_WIDTH)
            .h(last.1 + 29.)
            .child(
                canvas(move |_| {
                    let (edges, _) = shape.with(|data| plan(&data.phase, data.review_pr_changes.on));
                    let mut drawing = Canvas::new();
                    for (points, color) in &edges {
                        arrow(&mut drawing, points, color.color());
                    }
                    drawing
                })
                .w_full()
                .h_full(),
            )
            .child(
                crate::list::rows(
                    &self.runtime,
                    move || {
                        steps
                            .with(|data| plan(&data.phase, data.review_pr_changes.on))
                            .1
                            .into_iter()
                            .map(|step| (step.id.clone(), step))
                            .collect()
                    },
                    move |_, step| nodes.node(step),
                )
                .absolute()
                .left(0.)
                .top(0.)
                .w(0.)
                .h(0.),
            )
    }

    fn node(&self, step: Step) -> View {
        let Step { selection, id, title, label, at: (x, y), size: (w, h), current } = step;
        let active = self.selection.clone();
        let panel = self.clone();
        let edge = matches!(selection, Selection::Return(_));
        let gate = matches!(selection, Selection::Gate(_));
        button()
            .id(id)
            .accessible_label(label)
            .absolute()
            .left(x - w / 2.)
            .top(y - h / 2.)
            .w(w)
            .h(h)
            .items_center()
            .justify_center()
            .rounded(if gate || edge { 12. } else { 6. })
            .bg(if gate { PANEL } else { BACKGROUND })
            .border(1.)
            .border_color(LINE)
            .reactive_style(move || {
                let selected = active.get() == selection;
                Styles::new()
                    .bg(if selected {
                        ACCENT
                    } else if gate {
                        PANEL
                    } else {
                        BACKGROUND
                    })
                    .border_color(if selected || current {
                        BLUE
                    } else if edge {
                        AMBER
                    } else {
                        LINE
                    })
            })
            .child(
                text(title)
                    .text_size(if gate { 20. } else { 12. })
                    .text_color(if edge { AMBER } else { INK }),
            )
            .on_click(move || {
                if !panel.busy.get() {
                    panel.select(selection);
                }
            })
    }

    fn inspector(&self, selected: Selection, app: &App) -> View {
        let (title, description, keys) = match selected {
            Selection::Phase(id) => {
                let phase = flow::find_phase(id).expect("valid phase");
                (name(id), phase.work.to_owned(), phase.settings)
            }
            Selection::Gate(id) => {
                let phase = flow::find_phase(id).expect("valid gate phase");
                let next = flow::next_phase(id).expect("valid gate destination");
                (
                    phase.gate.into(),
                    format!("{} → {}", name(id), name(next.id)),
                    &[][..],
                )
            }
            Selection::Action(id, action) => {
                let cycle = flow::REVIEW_CYCLE;
                let condition = if action == cycle.check {
                    cycle.retry_when
                } else {
                    cycle.rework_when
                };
                let content = detail(action.label(), &format!("{} · {condition}", name(id)));
                return content.child(self.agent(action.settings_key(), app));
            }
            Selection::Return(index) => {
                let path = &flow::RETURN_PATHS[index];
                (
                    format!("{} → {}", name(path.from), name(path.to)),
                    path.when.into(),
                    &[][..],
                )
            }
            Selection::SupportingAgents => (
                "Supporting agents".into(),
                String::new(),
                flow::SUPPORTING_AGENTS,
            ),
            Selection::Checks => return self.checks_yaml(app),
        };
        let mut content = match selected {
            // Whether it is the current phase follows the node.
            Selection::Phase(id) => {
                let data = self.data.clone();
                detail(&title, "").child(
                    text_signal(move || {
                        if data.with(|data| data.phase == id) {
                            format!("Current phase · {description}")
                        } else {
                            description.clone()
                        }
                    })
                    .text_wrap(true)
                    .text_color(MUTED),
                )
            }
            _ => detail(&title, &description),
        };
        for key in keys {
            content = content.child(self.agent(key, app));
        }
        if let Selection::Gate(id) = selected {
            let data = self.data.clone();
            let panel = self.clone();
            content = content.child(switch_or_none(
                move || data.with(|data| data.gates.get(id).is_some_and(|criteria| !criteria.is_empty())),
                move |any, _| any.then(|| panel.criteria(id)),
            ));
        }
        if selected == Selection::Phase("done") {
            content = content.child(self.switch_row(
                "delete-sandbox",
                "Delete sandbox",
                "When a task reaches done, its cloud sandbox is deleted (uncommitted work is kept).",
                |data| &data.delete_sandbox,
                Edit::DeleteSandbox,
                app,
            ));
        }
        if selected == Selection::Phase("pr_draft") {
            content = content.child(self.switch_row(
                "review-pr",
                "Include review steps",
                "Changes made to the pull request are reviewed before they are pushed.",
                |data| &data.review_pr_changes,
                Edit::ReviewPrChanges,
                app,
            ));
        }
        content
    }

    /// A setting that is on or off here, or as an ancestor has it.
    fn switch_row(
        &self,
        id: &'static str,
        title: &'static str,
        about: &'static str,
        read: fn(&Data) -> &Switch,
        edit: fn(Option<bool>) -> Edit,
        app: &App,
    ) -> View {
        let (data, app) = (self.data.clone(), app.clone());
        switch(
            move || data.with(|data| (read(data).clone(), data.editable)),
            move |(now, editable), _| {
                let on = now.on;
                let mut card = section().child(text(title).text_size(13.)).child(text(about).text_wrap(true).text_color(MUTED));
                if editable {
                    let change = app.clone();
                    card = card.child(crate::shell::settings::toggle(&format!("lifecycle-{id}"), move || on, move |on| {
                        change.save_lifecycle(edit(Some(on)));
                    }));
                } else {
                    card = card.child(text(if on { "On" } else { "Off" }));
                }
                if !now.from.is_empty() {
                    card = card.child(text(now.from).selectable(true).text_wrap(true).text_color(MUTED));
                }
                if editable && now.own {
                    let inherit = app.clone();
                    card = card.child(
                        control("Use inherited").id(format!("lifecycle-{id}-inherit")).on_click(move || inherit.save_lifecycle(edit(None))),
                    );
                }
                card
            },
        )
    }

    fn checks_yaml(&self, app: &App) -> View {
        let (data, yaml, app) = (self.data.clone(), self.yaml.clone(), app.clone());
        let boxed = crate::text_box::text_box("Checks as YAML", self.yaml.clone(), 320., |area| {
            area.id("lifecycle-yaml").p(8.).rounded(4.).border(1.).border_color(LINE).bg(BACKGROUND).font_family("Geist Mono").text_size(12.)
        });
        detail("Checks as YAML", "This task’s own checks, by phase. Copy them to another task, or replace them all here.").child(boxed).child(switch_or_none(
            move || data.with(|data| data.editable),
            move |editable, _| {
                let (yaml, app) = (yaml.clone(), app.clone());
                editable.then(|| {
                    control("Replace this task’s checks")
                        .id("lifecycle-yaml-save")
                        .on_click(move || app.save_lifecycle(Edit::Checks(yaml.with_untracked(String::clone))))
                })
            },
        ))
    }

    /// A gate's criteria, each card following its own outcome.
    fn criteria(&self, gate: &'static str) -> View {
        let data = self.data.clone();
        crate::list::rows(
            &self.runtime,
            move || {
                data.with(|data| {
                    let mut seen = BTreeMap::new();
                    data.gates
                        .get(gate)
                        .into_iter()
                        .flatten()
                        .map(|check| {
                            let again = seen.entry(check.label.clone()).or_insert(0);
                            *again += 1;
                            ((check.label.clone(), *again), check.clone())
                        })
                        .collect()
                })
            },
            |_, check: Criterion| {
                let mut card = section()
                    .child(text(check.label.clone()).text_wrap(true))
                    .child(text(check.outcome.clone()).text_size(12.).text_color(MUTED));
                if let Some(description) = &check.detail {
                    card = card.child(text(description.clone()).text_wrap(true));
                }
                card
            },
        )
        .flex_col()
        .w_full()
        .gap(10.)
    }

    /// One agent's card, built again only when its own settings or its
    /// editing change.
    fn agent(&self, key: &'static str, app: &App) -> View {
        let data = self.data.clone();
        let editing = self.editing.clone();
        let panel = self.clone();
        let app = app.clone();
        switch(
            move || {
                let editing = editing.get() == Some(key);
                data.with(|data| {
                    let agent = data.agents.get(key).cloned().unwrap_or_default();
                    (agent, data.editable, editing)
                })
            },
            move |(agent, editable, editing), _| panel.agent_card(key, agent, editable, editing, &app),
        )
    }

    fn agent_card(
        &self,
        key: &'static str,
        agent: Agent,
        editable: bool,
        editing: bool,
        app: &App,
    ) -> View {
        let title = tod_core::task_setup::phases::label(key);
        let mut card = section().child(text(title).text_size(13.));
        if let Some(about) = tod_core::task_setup::phases::blurb(key) {
            card = card.child(text(about).text_size(12.).text_wrap(true).text_color(MUTED));
        }
        if !agent.effective_skills.is_empty() {
            card = card.child(
                text(agent.effective_skills.clone())
                    .selectable(true)
                    .text_wrap(true)
                    .text_color(MUTED),
            );
        }
        if !agent.effective_agent.is_empty() {
            card = card.child(
                text(agent.effective_agent.clone())
                    .selectable(true)
                    .text_wrap(true)
                    .text_color(MUTED),
            );
        }
        for check in &agent.checks {
            card = card.child(text(check.clone()).selectable(true).text_wrap(true).text_color(MUTED));
        }
        if editing {
            let (save, cancel) = (app.clone(), self.clone());
            card.child(self.form.view(
                key,
                agent.takes_skills,
                agent.takes_checks,
                move |change| save.save_lifecycle(Edit::Phase(key, change)),
                move || {
                    if !cancel.busy.get() {
                        cancel.editing.set(None);
                    }
                },
            ))
        } else if editable {
            let form = self.clone();
            card.child(
                control("Edit")
                    .id(format!("lifecycle-edit-{key}"))
                    .on_click(move || {
                        if !form.busy.get() {
                            form.form.fill(&agent.own);
                            form.editing.set(Some(key));
                        }
                    }),
            )
        } else {
            card
        }
    }
}

/// One button of the graph.
#[derive(Clone, PartialEq)]
struct Step {
    selection: Selection,
    id: String,
    title: String,
    label: String,
    at: (f32, f32),
    size: (f32, f32),
    current: bool,
}

impl Step {
    fn new(
        selection: Selection,
        id: String,
        title: String,
        label: String,
        at: (f32, f32),
        size: (f32, f32),
        current: bool,
    ) -> Self {
        Self { selection, id, title, label, at, size, current }
    }
}

type Edges = Vec<(Vec<(f32, f32)>, Edge)>;

/// The graph's arrows and buttons for a node in `current`.
fn plan(current: &str, review_pr_changes: bool) -> (Edges, Vec<Step>) {
    let mut edges = Vec::new();
    let mut nodes = Vec::new();
    for phase in &flow::PHASES {
        let id = phase.id;
        let start = position(id);
        let title = name(id);
        let label = if current == id {
            format!("{title}, current phase")
        } else {
            title.clone()
        };
        nodes.push(Step::new(
            Selection::Phase(id),
            format!("lifecycle-phase-{id}"),
            title,
            label,
            start,
            (NODE_WIDTH, NODE_HEIGHT),
            current == id,
        ));
        let Some(next) = flow::next_phase(id) else {
            continue;
        };
        let end = position(next.id);
        let horizontal = start.1 == end.1;
        let cycle = phase.cycle.or_else(|| {
            (review_pr_changes && tod_core::pr_draft_review::reviews_on_pr(id))
                .then_some(flow::REVIEW_CYCLE)
        });
        let mut gate = middle(start, end);
        if !horizontal && cycle.is_some() {
            // Leave room for the in-phase cycle under the phase box.
            gate.0 += 61.;
            let direction = (end.1 - start.1).signum();
            edges.push((
                vec![
                    (start.0 + NODE_WIDTH / 2., start.1),
                    (gate.0, start.1),
                    (gate.0, gate.1 - 9. * direction),
                ],
                Edge::Quiet,
            ));
            edges.push((
                vec![
                    (gate.0, gate.1 + 9. * direction),
                    (gate.0, end.1),
                    (end.0 + NODE_WIDTH / 2., end.1),
                ],
                Edge::Quiet,
            ));
        } else {
            let entry = boundary(end, start, NODE_WIDTH / 2., NODE_HEIGHT / 2.);
            edges.push((vec![boundary(gate, end, 9., 9.), entry], Edge::Quiet));
            if phase.cycle.is_none() {
                let exit = boundary(start, end, NODE_WIDTH / 2., NODE_HEIGHT / 2.);
                edges.push((vec![exit, boundary(gate, start, 9., 9.)], Edge::Quiet));
            }
        }

        nodes.push(Step::new(
            Selection::Gate(id),
            format!("lifecycle-gate-{id}"),
            "◇".into(),
            phase.gate.into(),
            gate,
            (22., 24.),
            false,
        ));
        if let Some(cycle) = cycle {
            add_cycle(id, start, cycle, &mut edges, &mut nodes);
            if phase.cycle.is_some() && horizontal {
                let direction = (gate.0 - start.0).signum();
                let from = (start.0 + direction * 43., start.1 + 34.);
                let lane = gate.0 - direction * 7.;
                edges.push((vec![from, (lane, from.1), (lane, gate.1)], Edge::Quiet));
            }
        }
    }
    for (index, route) in flow::RETURN_PATHS.iter().enumerate() {
        let (from, to) = (position(route.from), position(route.to));
        let (points, button) = if from.1 == to.1 {
            let y = from.1 - 30.;
            (
                vec![
                    (from.0, from.1 - 15.),
                    (from.0, y),
                    (to.0, y),
                    (to.0, to.1 - 15.),
                ],
                (middle(from, to).0, y),
            )
        } else {
            let rail = 12.;
            let y = FIRST_Y - 27.;
            (
                vec![
                    (from.0 - 53., from.1),
                    (rail, from.1),
                    (rail, y),
                    (to.0, y),
                    (to.0, to.1 - 15.),
                ],
                (rail, (from.1 + y) / 2.),
            )
        };
        edges.push((points, Edge::Amber));
        nodes.push(Step::new(
            Selection::Return(index),
            format!("lifecycle-return-{index}"),
            "↶".into(),
            format!("{} → {}", route.when, name(route.to)),
            button,
            (22., 24.),
            false,
        ));
    }
    (edges, nodes)
}

fn add_cycle(
    id: &'static str,
    phase: (f32, f32),
    cycle: WorkCycle,
    edges: &mut Vec<(Vec<(f32, f32)>, Edge)>,
    nodes: &mut Vec<Step>,
) {
    let (x, y) = phase;
    let check = y + 34.;
    let fix = y + 72.;
    edges.push((vec![(x, y + 15.), (x, check - 12.)], Edge::Quiet));
    edges.push((vec![(x, check + 12.), (x, fix - 12.)], Edge::Amber));
    edges.push((
        vec![
            (x - 43., fix),
            (x - 56., fix),
            (x - 56., check),
            (x - 43., check),
        ],
        Edge::Amber,
    ));
    for (action, at, key, title) in [
        (cycle.check, check, "check", "Run review"),
        (cycle.rework, fix, "rework", "Fix findings"),
    ] {
        nodes.push(Step::new(
            Selection::Action(id, action),
            format!("lifecycle-{key}-{id}"),
            title.into(),
            action.label().into(),
            (x, at),
            (86., 24.),
            false,
        ));
    }
}

fn section() -> View {
    column()
        .w_full()
        .gap(7.)
        .p(10.)
        .rounded(6.)
        .bg(BACKGROUND)
        .border(1.)
        .border_color(LINE)
}

fn detail(title: &str, description: &str) -> View {
    let body = column()
        .w_full()
        .p(12.)
        .gap(10.)
        .child(text(title.to_owned()).text_size(18.).text_wrap(true));
    if description.is_empty() {
        body
    } else {
        body.child(
            text(description.to_owned())
                .text_wrap(true)
                .text_color(MUTED),
        )
    }
}

fn name(id: &str) -> String {
    tod_core::collection::model::phase_label(id)
}

fn position(id: &str) -> (f32, f32) {
    let index = flow::PHASES
        .iter()
        .position(|phase| phase.id == id)
        .expect("known phase");
    let row = index / 3;
    let col = if row % 2 == 0 {
        index % 3
    } else {
        2 - index % 3
    };
    (FIRST_X + col as f32 * HOP, FIRST_Y + row as f32 * ROW)
}

fn middle((x, y): (f32, f32), (a, b): (f32, f32)) -> (f32, f32) {
    ((x + a) / 2., (y + b) / 2.)
}

fn boundary((x, y): (f32, f32), (a, b): (f32, f32), w: f32, h: f32) -> (f32, f32) {
    (
        x + (a - x).clamp(-1., 1.) * w,
        y + (b - y).clamp(-1., 1.) * h,
    )
}

fn arrow(canvas: &mut Canvas, points: &[(f32, f32)], color: u32) {
    let mut path = Path::builder();
    let (x, y) = points[0];
    path.move_to(x, y);
    for &(x, y) in &points[1..] {
        path.line_to(x, y);
    }
    let [(a, b), (x, y)] = points[points.len() - 2..] else {
        return;
    };
    let dx = (x - a).clamp(-1., 1.);
    let dy = (y - b).clamp(-1., 1.);
    path.move_to(x - 5. * dx + 3. * dy, y - 5. * dy - 3. * dx);
    path.line_to(x, y);
    path.line_to(x - 5. * dx - 3. * dy, y - 5. * dy + 3. * dx);
    if let Ok(path) = path.build() {
        canvas.stroke(
            path,
            rgba(color),
            Stroke {
                width: 1.4,
                ..Stroke::default()
            },
        );
    }
}
