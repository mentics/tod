//! The workflow graph, edited in place (`doc/redesign/lifecycles.md`, "Editing
//! the graph"). Select a step or an arrow and act on it by key or by pointer;
//! every edit is one `edit::*` call on the draft (tod-core), one undo step,
//! and shows at once. What is wrong is marked where it is.
//!
//! Keys, with the graph focused: arrows move the selection; `A` adds a step
//! after the selected one (and names it), `C` connects it to another (arrows
//! pick, Enter connects), Enter renames it, `E` makes it the entry, `]` / `[`
//! step through the arrows out of it. On an arrow: Enter edits its condition
//! as one line, `O` toggles otherwise, `I` inserts a step in it, Alt+arrows
//! reorder, ↑ ↓ go to its ends. Delete removes either; `N` jumps to the next
//! problem; ⌘Z undoes.

use super::*;
use crate::graph_view::GraphView;
use std::cell::RefCell;
use tod_core::lifecycle::workflow::edit::{self, Direction, Layout, Target};
use zgx::{
    style::Styles,
    compose::NodeHandle,
    input::{EventContext, EventPhase, InputEvent, Key, Modifiers},
};

pub(super) const BOX_WIDTH: f32 = 148.;
pub(super) const BOX_HEIGHT: f32 = 54.;
const MARGIN: f32 = 24.;
const COLUMN_STEP: f32 = 176.;
pub(super) const ROW_STEP: f32 = 100.;
const CHIP_HEIGHT: f32 = 18.;
/// Room under a step for its toolbar, kept in view with it.
const TOOLBAR: f32 = 34.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Idle,
    /// A step's name is being typed in its box.
    Rename(String),
    /// An arrow's condition is being typed on it.
    Condition { from: String, route: String },
    /// An arrow is being drawn from a step; `target` is where it would land.
    Connect { from: String, target: String },
}

pub(super) struct Geometry {
    pub layout: Layout,
    pub pos: BTreeMap<String, (f32, f32)>,
    pub width: f32,
    pub height: f32,
    rail: f32,
}

pub(super) fn geometry(draft: &Definition) -> Geometry {
    let layout = edit::layout(draft);
    let pos = layout
        .cells
        .iter()
        .map(|(id, cell)| {
            (
                id.clone(),
                (
                    MARGIN + cell.col as f32 * COLUMN_STEP,
                    MARGIN + cell.rank as f32 * ROW_STEP,
                ),
            )
        })
        .collect();
    let rail = MARGIN + layout.columns.saturating_sub(1) as f32 * COLUMN_STEP + BOX_WIDTH + 16.;
    let width = rail + layout.returns.len().min(8) as f32 * 8. + MARGIN + 40.;
    let height = MARGIN * 2. + layout.ranks.max(1) as f32 * ROW_STEP + 40.;
    Geometry {
        layout,
        pos,
        width,
        height,
        rail,
    }
}

pub(super) struct EdgeShape {
    pub from: String,
    pub route: String,
    pub points: Vec<(f32, f32)>,
    pub chip: (f32, f32),
    pub summary: String,
    pub dangling: bool,
}

fn shape(
    g: &Geometry,
    from: &str,
    to: Option<&str>,
    slot: usize,
    count: usize,
    returning: Option<usize>,
) -> (Vec<(f32, f32)>, (f32, f32)) {
    let (fx, fy) = g.pos[from];
    let spread = (slot as f32 - (count as f32 - 1.) / 2.) * 10.;
    let Some(to) = to.and_then(|to| g.pos.get(to).map(|at| (to, *at))) else {
        let x = fx + BOX_WIDTH / 2. + spread;
        let end = fy + BOX_HEIGHT + 26.;
        return (vec![(x, fy + BOX_HEIGHT), (x, end)], (x, end + CHIP_HEIGHT / 2. + 2.));
    };
    let (to_id, (tx, ty)) = to;
    if let Some(k) = returning {
        let rail = g.rail + k as f32 * 8.;
        let (start_y, end_y) = if to_id == from {
            (fy + BOX_HEIGHT / 2. - 9., fy + BOX_HEIGHT / 2. + 9.)
        } else {
            (fy + BOX_HEIGHT / 2., ty + BOX_HEIGHT / 2.)
        };
        return (
            vec![
                (fx + BOX_WIDTH, start_y),
                (rail, start_y),
                (rail, end_y),
                (tx + BOX_WIDTH, end_y),
            ],
            (rail, (start_y + end_y) / 2.),
        );
    }
    let sx = fx + BOX_WIDTH / 2. + spread;
    let ex = tx + BOX_WIDTH / 2.;
    let mid = ty - 18. - (slot % 3) as f32 * 8.;
    (
        vec![(sx, fy + BOX_HEIGHT), (sx, mid), (ex, mid), (ex, ty)],
        ((sx + ex) / 2., mid),
    )
}

pub(super) fn edges(draft: &Definition, g: &Geometry) -> Vec<EdgeShape> {
    let mut found = Vec::new();
    let mut returns = 0;
    for (id, node) in &draft.nodes {
        if !g.pos.contains_key(id) {
            continue;
        }
        for (slot, route) in node.routes.iter().enumerate() {
            let returning = g
                .layout
                .returns
                .contains(&(id.clone(), route.id.clone()))
                .then(|| {
                    returns += 1;
                    returns - 1
                });
            let dangling = !draft.nodes.contains_key(&route.to);
            let (points, chip) = shape(
                g,
                id,
                (!dangling).then_some(route.to.as_str()),
                slot,
                node.routes.len(),
                returning,
            );
            found.push(EdgeShape {
                from: id.clone(),
                route: route.id.clone(),
                points,
                chip,
                summary: if dangling {
                    "?".into()
                } else {
                    edit::route_summary(draft, route)
                },
                dangling,
            });
        }
    }
    found
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Plain,
    Selected,
    Problem,
    Preview,
}

pub(super) struct Paint {
    pub selected: Option<Selection>,
    pub preview: Option<(String, String)>,
    pub problems: BTreeMap<Target, Vec<String>>,
    /// The step or arrow whose text is being typed, and what it is typed into.
    pub typing: Option<(Selection, Signal<String>)>,
}

/// An arrow dragged from a step's handle with the pointer.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Drag {
    pub from: String,
    /// Where the press was, in the window: a press that never moves is a
    /// click, which starts connecting by key and click instead.
    pub start: (f32, f32),
    /// The pointer, in the graph's own coordinates.
    pub at: (f32, f32),
    /// The step under the pointer.
    pub over: Option<String>,
    pub moved: bool,
}

/// The step whose box holds `point`.
pub(super) fn node_at(pos: &BTreeMap<String, (f32, f32)>, point: (f32, f32)) -> Option<String> {
    pos.iter()
        .find(|(_, (x, y))| {
            let (x, y) = (*x, *y);
            point.0 >= x && point.0 <= x + BOX_WIDTH && point.1 >= y && point.1 <= y + BOX_HEIGHT
        })
        .map(|(id, _)| id.clone())
}

impl Paint {
    pub fn none() -> Self {
        Self {
            selected: None,
            preview: None,
            problems: BTreeMap::new(),
            typing: None,
        }
    }
}

#[derive(Clone)]
pub(super) struct GraphPart {
    pub selection: Selection,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub chip: bool,
    pub selected: bool,
    pub problem: Option<String>,
    pub typing: Option<Signal<String>>,
}

impl PartialEq for GraphPart {
    fn eq(&self, other: &Self) -> bool {
        self.selection == other.selection
            && self.id == other.id
            && self.title == other.title
            && self.subtitle == other.subtitle
            && self.label == other.label
            && (self.x, self.y, self.w, self.h) == (other.x, other.y, other.w, other.h)
            && self.chip == other.chip
            && self.selected == other.selected
            && self.problem == other.problem
            // The one signal typed into is the editor's own.
            && self.typing.is_some() == other.typing.is_some()
    }
}

pub(super) fn graph_item(view: View, part: GraphPart, prefix: &str) -> View {
    let border = if part.selected {
        BLUE
    } else if part.problem.is_some() {
        WARNING
    } else {
        LINE
    };
    let mut label = part.label;
    if let Some(problem) = &part.problem {
        label.push_str(&format!(", problem: {problem}"));
    }
    if part.selected {
        label.push_str(", selected");
    }
    let body: View = match part.typing {
        Some(value) => text_input(if part.chip { "Condition" } else { "Step name" }, value)
            .id(format!("{prefix}-{}-input", part.id))
            .w(part.w - 10.)
            .h(if part.chip { 18. } else { 26. })
            .px(5.)
            .rounded(4.)
            .bg(PANEL)
            .on_mount(|node| {
                // The whole name is selected: typing replaces it.
                if node.focus() {
                    node.select_all();
                }
            }),
        None if part.chip => text(part.title)
            .text_size(10.)
            .text_color(if part.selected { INK } else { MUTED }),
        None => column()
            .items_center()
            .child(
                text(part.title)
                    .text_size(12.)
                    .text_color(INK)
                    .text_wrap(true),
            )
            .child(text(part.subtitle).text_size(10.).text_color(MUTED)),
    };
    let mut view = view
        .id(format!("{prefix}-{}", part.id))
        .accessible_label(label)
        .absolute()
        .left(part.x)
        .top(part.y)
        .w(part.w)
        .h(part.h)
        .items_center()
        .justify_center()
        .rounded(if part.chip { 9. } else { 6. })
        .border(if part.selected { 2. } else { 1. })
        .border_color(border)
        .bg(if part.selected {
            ACCENT
        } else if part.chip {
            PANEL
        } else {
            BACKGROUND
        })
        .px(4.)
        .child(body);
    if let Some(problem) = &part.problem {
        view = view.tooltip(problem.clone());
        view = view.child(
            text("!")
                .text_size(11.)
                .text_color(WARNING)
                .absolute()
                .left(part.w - 14.)
                .top(1.),
        );
    }
    view
}

fn first<'a>(paint: &'a Paint, target: &Target) -> Option<&'a String> {
    paint.problems.get(target).and_then(|all| all.first())
}

/// What the graph shows of a draft: its size, arrows, steps and labels.
pub(super) struct Scene {
    size: (f32, f32),
    lines: Vec<(Vec<(f32, f32)>, Line)>,
    positions: BTreeMap<String, (f32, f32)>,
    /// The arrows' labels, then the steps, each with whether it is marked.
    parts: Vec<(GraphPart, bool)>,
}

impl Scene {
    pub(super) fn marked(mut self, marked: impl Fn(&GraphPart) -> bool) -> Self {
        for (part, mark) in &mut self.parts {
            *mark = marked(part);
        }
        self
    }
}

pub(super) fn scene(draft: &Definition, paint: &Paint) -> Scene {
    let g = geometry(draft);
    let shapes = edges(draft, &g);
    let mut lines: Vec<(Vec<(f32, f32)>, Line)> = Vec::new();
    let mut parts = Vec::new();
    for edge in &shapes {
        let selection = Selection::Route {
            from: edge.from.clone(),
            route: edge.route.clone(),
        };
        let target = Target::Route {
            from: edge.from.clone(),
            route: edge.route.clone(),
        };
        let selected = paint.selected.as_ref() == Some(&selection);
        let problem = first(paint, &target).cloned();
        let style = if selected {
            Line::Selected
        } else if problem.is_some() || edge.dangling {
            Line::Problem
        } else {
            Line::Plain
        };
        lines.push((edge.points.clone(), style));
        let typing = paint
            .typing
            .as_ref()
            .filter(|(typing, _)| typing == &selection)
            .map(|(_, value)| value.clone());
        let node = &draft.nodes[&edge.from];
        let quiet = !edge.dangling && edge.summary == "otherwise" && node.routes.len() == 1;
        let title = if quiet {
            "→".to_owned()
        } else if edge.summary.chars().count() > 24 {
            format!("{}…", edge.summary.chars().take(23).collect::<String>())
        } else {
            edge.summary.clone()
        };
        let width = if typing.is_some() {
            210.
        } else {
            (title.chars().count() as f32 * 6. + 14.).clamp(22., 190.)
        };
        let destination = node
            .routes
            .iter()
            .find(|r| r.id == edge.route)
            .and_then(|r| draft.nodes.get(&r.to))
            .map_or("nowhere", |to| to.label.as_str());
        parts.push((GraphPart {
            selection,
            id: format!("route-{}", edge.route),
            title,
            subtitle: String::new(),
            label: format!(
                "Route from {} to {}, {}",
                node.label, destination, edge.summary
            ),
            x: edge.chip.0 - width / 2.,
            y: edge.chip.1 - CHIP_HEIGHT / 2.,
            w: width,
            h: CHIP_HEIGHT,
            chip: true,
            selected,
            problem,
            typing,
        }, false));
    }
    if let Some((from, target)) = &paint.preview
        && g.pos.contains_key(from)
        && g.pos.contains_key(target)
    {
        let returning = (g.layout.cells[target].rank <= g.layout.cells[from].rank).then_some(g.layout.returns.len());
        lines.push((shape(&g, from, Some(target), 0, 1, returning).0, Line::Preview));
    }
    for (id, node) in &draft.nodes {
        let Some(&(x, y)) = g.pos.get(id) else {
            continue;
        };
        let selection = Selection::Node(id.clone());
        let target = Target::Node(id.clone());
        let typing = paint
            .typing
            .as_ref()
            .filter(|(typing, _)| typing == &selection)
            .map(|(_, value)| value.clone());
        let entry = *id == draft.entry;
        let kind = kind_label(&node.kind);
        parts.push((GraphPart {
            selected: paint.selected.as_ref() == Some(&selection)
                || paint.preview.as_ref().is_some_and(|(_, to)| to == id),
            problem: first(paint, &target).cloned(),
            selection,
            id: format!("node-{id}"),
            title: node.label.clone(),
            subtitle: if entry { format!("Start · {kind}") } else { kind.clone() },
            label: format!("{} · {kind}{}", node.label, if entry { ", start" } else { "" }),
            x,
            y,
            w: BOX_WIDTH,
            h: BOX_HEIGHT,
            chip: false,
            typing,
        }, false));
    }
    Scene {
        size: (g.width, g.height),
        lines,
        positions: g.pos,
        parts,
    }
}

/// The graph as an overlay following `source`: arrows under, then the arrows'
/// labels and the steps, each built again only when it changes.
pub(super) fn draw(
    view: &GraphView,
    runtime: &Runtime,
    drag: Option<Signal<Option<Drag>>>,
    source: impl Fn() -> Scene + 'static,
    item: impl Fn(GraphPart, bool) -> View + 'static,
) -> View {
    let source = Rc::new(source);
    let (sized, lined) = (source.clone(), source.clone());
    let palette = crate::theme::theme();
    let (plain, selected, problem, preview) = (
        rgba(palette.text_secondary),
        rgba(palette.info),
        rgba(palette.warning),
        rgba(palette.info),
    );
    let ground = view.clone();
    overlay()
        .reactive_style(move || {
            let (width, height) = sized().size;
            Styles::new().w(width).h(height)
        })
        .child(
            canvas(move |_| {
                let Scene { lines, positions, .. } = lined();
                let mut canvas = Canvas::new();
                for (points, style) in &lines {
                    let (color, width) = match style {
                        Line::Plain => (plain, 1.4),
                        Line::Selected => (selected, 2.4),
                        Line::Problem => (problem, 1.8),
                        Line::Preview => (preview, 1.8),
                    };
                    arrow(&mut canvas, points, color, width);
                }
                if let Some(drag) = drag.as_ref().and_then(|drag| drag.get())
                    && drag.moved
                    && let Some(&(fx, fy)) = positions.get(&drag.from)
                {
                    let start = (fx + BOX_WIDTH / 2., fy + BOX_HEIGHT);
                    // Over a step the line lands on it, and the step is ringed.
                    let end = match drag.over.as_ref().and_then(|over| positions.get(over)) {
                        Some(&(tx, ty)) => {
                            ring(&mut canvas, (tx, ty), preview);
                            (tx + BOX_WIDTH / 2., ty)
                        }
                        None => drag.at,
                    };
                    dashed(&mut canvas, &[start, end], preview, 1.8);
                }
                canvas
            })
            .on_mount(move |node| ground.ground(node))
            .w_full()
            .h_full(),
        )
        .child(at_origin(crate::list::rows(
            runtime,
            move || {
                source()
                    .parts
                    .into_iter()
                    .map(|(part, mark)| (part.id.clone(), (part, mark)))
                    .collect()
            },
            move |_, (part, mark)| item(part, mark),
        )))
}

/// A box of no size at the graph's origin, for views placed by their own
/// coordinates: it covers none of the ground a drag pans from.
fn at_origin(view: View) -> View {
    view.absolute().left(0.).top(0.).w(0.).h(0.)
}

/// A dashed arrow: the line of an arrow still being drawn.
fn dashed(canvas: &mut Canvas, points: &[(f32, f32)], color: zgx::scene::Color, width: f32) {
    let [(a, b), (x, y)] = points[..] else {
        return;
    };
    let (dx, dy) = (x - a, y - b);
    let length = (dx * dx + dy * dy).sqrt().max(1.);
    let (ux, uy) = (dx / length, dy / length);
    let mut path = Path::builder();
    path.move_to(a, b);
    path.line_to(x, y);
    path.move_to(x - 8. * ux + 4. * uy, y - 8. * uy - 4. * ux);
    path.line_to(x, y);
    path.line_to(x - 8. * ux - 4. * uy, y - 8. * uy + 4. * ux);
    if let Ok(path) = path.build() {
        canvas.stroke(
            path,
            color,
            Stroke {
                width,
                dash: vec![6., 4.],
                ..Stroke::default()
            },
        );
    }
}

/// A ring round the step a dragged arrow would land on.
fn ring(canvas: &mut Canvas, (x, y): (f32, f32), color: zgx::scene::Color) {
    let mut path = Path::builder();
    path.move_to(x - 3., y - 3.);
    path.line_to(x + BOX_WIDTH + 3., y - 3.);
    path.line_to(x + BOX_WIDTH + 3., y + BOX_HEIGHT + 3.);
    path.line_to(x - 3., y + BOX_HEIGHT + 3.);
    path.line_to(x - 3., y - 3.);
    if let Ok(path) = path.build() {
        canvas.stroke(
            path,
            color,
            Stroke {
                width: 2.,
                ..Stroke::default()
            },
        );
    }
}

pub(super) fn arrow(canvas: &mut Canvas, points: &[(f32, f32)], color: zgx::scene::Color, width: f32) {
    if points.len() < 2 {
        return;
    }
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
            color,
            Stroke {
                width,
                ..Stroke::default()
            },
        );
    }
}

/// Why the selected step or arrow cannot be published, in words under it.
fn reason(draft: &Definition, target: Target, x: f32, y: f32) -> Option<View> {
    let message = edit::problems(draft)
        .into_iter()
        .find(|problem| problem.target == target)?
        .message;
    Some(
        text(message)
            .id("workflow-problem-reason")
            .text_size(10.)
            .text_color(WARNING)
            .text_wrap(true)
            .absolute()
            .left(x)
            .top(y)
            .w(260.)
            .live(Live::Polite),
    )
}

fn tool(label: &str, id: String, run: impl Fn() + 'static) -> View {
    button()
        .id(id)
        .focusable(false)
        .accessible_label(label.to_owned())
        .h(22.)
        .px(7.)
        .rounded(4.)
        .bg(PANEL)
        .border(1.)
        .border_color(LINE)
        .hover(|style| style.bg(ACCENT))
        .child(text(label.to_owned()).text_size(11.).text_color(INK))
        .on_click(run)
}

/// The graph's size at 100%.
pub(super) fn content_size(draft: &Definition) -> (f32, f32) {
    let g = geometry(draft);
    (g.width, g.height)
}

/// Every step's box at 100%, for the overview.
pub(super) fn step_boxes(draft: &Definition) -> Vec<(f32, f32, f32, f32)> {
    geometry(draft)
        .pos
        .values()
        .map(|&(x, y)| (x, y, BOX_WIDTH, BOX_HEIGHT))
        .collect()
}

/// Bring a step (with its toolbar) or an arrow's label into `view`.
pub(super) fn reveal_in(view: &GraphView, draft: &Definition, selection: &Selection) {
    let g = geometry(draft);
    let rect = match selection {
        Selection::Node(id) => g
            .pos
            .get(id)
            .map(|&(x, y)| (x, y, BOX_WIDTH, BOX_HEIGHT + TOOLBAR)),
        Selection::Route { from, route } => edges(draft, &g)
            .into_iter()
            .find(|edge| &edge.from == from && &edge.route == route)
            .map(|edge| (edge.chip.0 - 90., edge.chip.1 - CHIP_HEIGHT / 2., 180., CHIP_HEIGHT + TOOLBAR)),
        _ => None,
    };
    if let Some(rect) = rect {
        view.reveal(rect);
    }
}

impl Editor {
    /// The graph pane: the focusable graph, and under it what the keys do here
    /// and what is wrong with the selection.
    pub(super) fn graph_pane(&self) -> View {
        let mount = self.graph_focus.clone();
        let escape = self.clone();
        let keys = self.clone();
        let graph = self.clone();
        let hint = self.clone();
        let problems = self.clone();
        column()
            .grow()
            .min_w(160.)
            .h_full()
            .gap(6.)
            .child(
                column()
                    .id("workflow-graph")
                    .accessible_label("Workflow graph")
                    .focusable(true)
                    .grow()
                    .min_h(0.)
                    .rounded(8.)
                    .bg(PANEL)
                    .border(1.)
                    .border_color(LINE)
                    .on_mount(move |node| {
                        crate::undo_scope::claim(node.node());
                        let escape = escape.clone();
                        crate::undo_scope::claim_escape(
                            node.node(),
                            Rc::new(move || {
                                escape.mode.get() != Mode::Idle
                                    || matches!(escape.selection.get(), Selection::Route { .. })
                            }),
                        );
                        mount.replace(Some(node));
                    })
                    .on_event(move |event| keys.graph_key(event))
                    .child(
                        self.view.frame("workflow-diagram", graph.diagram()),
                    ),
            )
            .child(
                text_signal(move || hint.hint_line())
                    .id("workflow-graph-hint")
                    .text_size(11.)
                    .text_color(MUTED)
                    .text_wrap(true),
            )
            .child(
                text_signal(move || problems.problem_line())
                    .id("workflow-graph-problems")
                    .text_size(11.)
                    .text_color(WARNING)
                    .text_wrap(true)
                    .live(Live::Polite),
            )
    }

    /// The graph, its parts following the draft, and over it the selection's
    /// toolbar.
    fn diagram(&self) -> View {
        let source = self.clone();
        let editor = self.clone();
        let tools = self.clone();
        let shown = (
            self.definition.clone(),
            self.selection.clone(),
            self.mode.clone(),
        );
        draw(
            &self.view,
            &self.drafts.runtime,
            Some(self.drag.clone()),
            move || source.scene(),
            move |part, _| {
                let editor = editor.clone();
                let selection = part.selection.clone();
                graph_item(button(), part, "workflow")
                    .focusable(false)
                    .on_click(move || editor.click(selection.clone()))
            },
        )
        .child(at_origin(switch(
            move || (shown.0.get(), shown.1.get(), shown.2.get()),
            move |(draft, selection, mode), _| {
                let views = if mode == Mode::Idle {
                    let g = geometry(&draft);
                    let shapes = edges(&draft, &g);
                    tools.extras(&selection, &g, &shapes)
                } else {
                    Vec::new()
                };
                div().children_vec(views)
            },
        )))
    }

    fn scene(&self) -> Scene {
        let draft = self.definition.get();
        let selection = self.selection.get();
        let mode = self.mode.get();
        let mut problems: BTreeMap<Target, Vec<String>> = BTreeMap::new();
        for problem in edit::problems(&draft) {
            problems.entry(problem.target).or_default().push(problem.message);
        }
        let typing = match &mode {
            Mode::Rename(id) => Some((Selection::Node(id.clone()), self.typed.clone())),
            Mode::Condition { from, route } => Some((
                Selection::Route {
                    from: from.clone(),
                    route: route.clone(),
                },
                self.typed.clone(),
            )),
            _ => None,
        };
        let paint = Paint {
            selected: Some(selection).filter(|selection| {
                matches!(selection, Selection::Node(_) | Selection::Route { .. })
            }),
            preview: match &mode {
                Mode::Connect { from, target } => Some((from.clone(), target.clone())),
                _ => None,
            },
            problems,
            typing,
        };
        scene(&draft, &paint)
    }

    /// The selection's quiet toolbar, and a handle to draw an arrow from.
    fn extras(&self, selection: &Selection, g: &Geometry, shapes: &[EdgeShape]) -> Vec<View> {
        let draft = self.definition.get();
        let mut views = Vec::new();
        match selection {
            Selection::Node(id) => {
                let (Some(&(x, y)), Some(node)) = (g.pos.get(id), draft.nodes.get(id)) else {
                    return views;
                };
                let mut buttons = Vec::new();
                if node.kind != NodeKind::Finish {
                    let (add, connect) = (self.clone(), self.clone());
                    buttons.push(tool("Add step", "workflow-tool-add".into(), move || {
                        add.add_after_selected();
                    }));
                    buttons.push(tool("Connect", "workflow-tool-connect".into(), move || {
                        connect.start_connect();
                    }));
                }
                let (rename, delete) = (self.clone(), self.clone());
                buttons.push(tool("Rename", "workflow-tool-rename".into(), move || {
                    rename.start_rename();
                }));
                buttons.push(tool("Delete", "workflow-tool-delete".into(), move || {
                    delete.delete_selected();
                }));
                views.push(
                    row()
                        .absolute()
                        .left(x.min((g.width - 250.).max(0.)))
                        .top(y + BOX_HEIGHT + 6.)
                        .gap(4.)
                        .children_vec(buttons),
                );
                views.extend(reason(&draft, Target::Node(id.clone()), x, y + BOX_HEIGHT + 34.));
                if node.kind != NodeKind::Finish {
                    let handle = self.clone();
                    let from = id.clone();
                    views.push(
                        button()
                            .id("workflow-handle")
                            .focusable(false)
                            .focus_on_press(false)
                            .accessible_label("Connect from this step: drag to another step, or press C")
                            .absolute()
                            .left(x + BOX_WIDTH / 2. - 7.)
                            .top(y + BOX_HEIGHT - 7.)
                            .w(14.)
                            .h(14.)
                            .rounded(7.)
                            .bg(BLUE)
                            .on_event(move |event| handle.handle_pointer(&from, event)),
                    );
                }
            }
            Selection::Route { from, route } => {
                let Some(edge) = shapes.iter().find(|e| &e.from == from && &e.route == route) else {
                    return views;
                };
                let mut buttons = Vec::new();
                let (insert, condition, otherwise, delete) =
                    (self.clone(), self.clone(), self.clone(), self.clone());
                if !edge.dangling {
                    buttons.push(tool("Insert step", "workflow-tool-insert".into(), move || {
                        insert.insert_selected();
                    }));
                }
                buttons.push(tool("Condition", "workflow-tool-condition".into(), move || {
                    condition.start_condition();
                }));
                let is_otherwise = draft
                    .nodes
                    .get(from)
                    .and_then(|node| node.routes.iter().find(|r| &r.id == route))
                    .is_some_and(|r| r.when.is_none());
                buttons.push(tool(
                    if is_otherwise { "Make conditional" } else { "Make otherwise" },
                    "workflow-tool-otherwise".into(),
                    move || otherwise.toggle_otherwise(),
                ));
                buttons.push(tool("Delete", "workflow-tool-delete".into(), move || {
                    delete.delete_selected();
                }));
                views.push(
                    row()
                        .absolute()
                        .left((edge.chip.0 - 40.).clamp(4., (g.width - 330.).max(4.)))
                        .top(edge.chip.1 + CHIP_HEIGHT / 2. + 4.)
                        .gap(4.)
                        .children_vec(buttons),
                );
                views.extend(reason(
                    &draft,
                    Target::Route { from: from.clone(), route: route.clone() },
                    (edge.chip.0 - 40.).clamp(4., (g.width - 330.).max(4.)),
                    edge.chip.1 + CHIP_HEIGHT / 2. + 32.,
                ));
            }
            _ => {}
        }
        views
    }

    fn hint_line(&self) -> String {
        let message = self.message.get();
        if !message.is_empty() {
            return message;
        }
        match (self.mode.get(), self.selection.get()) {
            (Mode::Rename(_), _) => "Type the name · Enter keeps it · Esc leaves it as it was".into(),
            (Mode::Condition { .. }, _) => {
                "Type the condition, like findings > 0 and approved = false, or otherwise · Enter keeps it · Esc cancels".into()
            }
            (Mode::Connect { from, .. }, _) => {
                let name = self.definition.with(|d| d.nodes.get(&from).map(|n| n.label.clone()));
                format!(
                    "Connecting {}: arrows or a click choose where it goes · Enter connects · Esc cancels",
                    name.unwrap_or(from)
                )
            }
            (Mode::Idle, Selection::Node(_)) => {
                "A add step · C connect · Enter rename · E make start · ] arrows out · ⌫ delete · N next problem · F fit · ⌘Z undo · ⇧⌘Z redo".into()
            }
            (Mode::Idle, Selection::Route { .. }) => {
                "Enter edit condition · O otherwise · I insert step · ⌥← ⌥→ reorder · ↑ ↓ ends · ⌫ delete · F fit · ⌘Z undo · ⇧⌘Z redo".into()
            }
            _ => "Select a step or an arrow to edit it here.".into(),
        }
    }

    /// What stops publishing, for the selection first.
    fn problem_line(&self) -> String {
        let draft = self.definition.get();
        let problems = edit::problems(&draft);
        if problems.is_empty() {
            return String::new();
        }
        let here = match self.selection.get() {
            Selection::Node(id) => Some(Target::Node(id)),
            Selection::Route { from, route } => Some(Target::Route { from, route }),
            _ => None,
        };
        let shown = problems
            .iter()
            .find(|problem| Some(&problem.target) == here.as_ref())
            .unwrap_or(&problems[0]);
        let others = problems.len() - 1;
        format!(
            "{}{} Publishing waits until {}.",
            shown.message,
            if others > 0 { format!(" (+{others} more, N jumps to the next)") } else { String::new() },
            if problems.len() == 1 { "it is fixed" } else { "they are fixed" }
        )
    }

    // ----- selection

    pub(super) fn select_graph(&self, selection: Selection) {
        self.select(selection.clone());
        self.reveal(&selection);
    }

    /// Keep the selection on screen: the step with its toolbar, or the arrow's
    /// label with its.
    fn reveal(&self, selection: &Selection) {
        reveal_in(&self.view, &self.definition.get(), selection);
    }

    /// A press, drag or release on a step's handle: drag to another step to
    /// connect them (the line follows, the step under it is ringed); a press
    /// that never moves starts connecting by click instead.
    fn handle_pointer(&self, from: &str, event: &mut EventContext) {
        if event.phase == EventPhase::Capture {
            return;
        }
        let point = |x: f32, y: f32| self.view.content_point((x, y));
        match event.event.clone() {
            InputEvent::PointerDown { x, y, button: zgx::input::PointerButton::Primary } => {
                let at = point(x, y).unwrap_or((x, y));
                self.drag.set(Some(Drag {
                    from: from.to_owned(),
                    start: (x, y),
                    at,
                    over: None,
                    moved: false,
                }));
                event.capture_pointer();
            }
            InputEvent::PointerMove { x, y } if self.drag.with_untracked(Option::is_some) => {
                let Some(at) = point(x, y) else {
                    return;
                };
                let over = self.definition.with(|draft| node_at(&geometry(draft).pos, at));
                self.drag.update(|drag| {
                    if let Some(drag) = drag {
                        drag.moved |= (x - drag.start.0).hypot(y - drag.start.1) > 4.;
                        drag.at = at;
                        drag.over = over;
                    }
                });
            }
            InputEvent::PointerUp { .. } if self.drag.with_untracked(Option::is_some) => {
                let drag = self.drag.get();
                self.drag.set(None);
                event.release_pointer();
                if let Some(drag) = drag {
                    self.drop_arrow(drag);
                }
            }
            InputEvent::PointerCancel => {
                self.drag.set(None);
                event.release_pointer();
            }
            _ => return,
        }
        event.prevent_default();
        event.stop_propagation();
    }

    /// The pointer let go: connect to the step it is over, or say that nothing
    /// was connected.
    fn drop_arrow(&self, drag: Drag) {
        if !drag.moved {
            self.start_connect();
            return;
        }
        let Some(to) = drag.over else {
            self.message.set("Drop the arrow on a step to connect it. Nothing was connected.".into());
            self.focus_graph();
            return;
        };
        if let Some(route) = self.apply(|draft| edit::connect(draft, &drag.from, &to)) {
            self.select_graph(Selection::Route { from: drag.from, route });
        }
        self.focus_graph();
    }

    pub(super) fn focus_graph(&self) {
        if let Some(node) = self.graph_focus.borrow().as_ref() {
            node.focus();
        }
    }

    fn selected_node(&self) -> Option<String> {
        match self.selection.get() {
            Selection::Node(id) => Some(id),
            _ => None,
        }
    }

    fn selected_route(&self) -> Option<(String, String)> {
        match self.selection.get() {
            Selection::Route { from, route } => Some((from, route)),
            _ => None,
        }
    }

    fn click(&self, selection: Selection) {
        match (self.mode.get(), &selection) {
            (Mode::Connect { from, .. }, Selection::Node(to)) => {
                self.mode.set(Mode::Connect {
                    from,
                    target: to.clone(),
                });
                self.finish_connect();
            }
            (Mode::Connect { .. }, _) => {}
            (Mode::Idle, _) => self.select_graph(selection),
            _ => {
                self.commit_edit();
                if self.mode.get() == Mode::Idle {
                    self.select_graph(selection);
                }
            }
        }
        self.focus_graph();
    }

    fn move_selection(&self, direction: Direction) {
        let draft = self.definition.get();
        let layout = edit::layout(&draft);
        let next = match self.selection.get() {
            Selection::Node(id) => edit::neighbor(&layout, &id, direction),
            _ => Some(draft.entry.clone()).filter(|entry| draft.nodes.contains_key(entry)),
        };
        if let Some(next) = next {
            self.select_graph(Selection::Node(next));
        } else if !matches!(self.selection.get(), Selection::Node(_)) {
            self.select_graph(Selection::Node(draft.entry.clone()));
        }
    }

    /// `delta` steps through the arrows out of the selected step, or along
    /// the siblings of the selected arrow.
    fn step_route(&self, delta: isize) {
        let draft = self.definition.get();
        let (from, current) = match self.selection.get() {
            Selection::Node(id) => (id, None),
            Selection::Route { from, route } => (from, Some(route)),
            _ => return,
        };
        let Some(node) = draft.nodes.get(&from) else {
            return;
        };
        if node.routes.is_empty() {
            return;
        }
        let at = current.and_then(|route| node.routes.iter().position(|r| r.id == route));
        let next = match at {
            Some(at) => at.saturating_add_signed(delta).min(node.routes.len() - 1),
            None if delta < 0 => node.routes.len() - 1,
            None => 0,
        };
        self.select_graph(Selection::Route {
            from,
            route: node.routes[next].id.clone(),
        });
    }

    fn next_problem(&self) {
        let draft = self.definition.get();
        let found: Vec<Selection> = edit::problems(&draft)
            .into_iter()
            .filter_map(|problem| match problem.target {
                Target::Node(id) => Some(Selection::Node(id)),
                Target::Route { from, route } => Some(Selection::Route { from, route }),
                Target::Workflow => None,
            })
            .collect();
        if found.is_empty() {
            return;
        }
        let here = found.iter().position(|s| *s == self.selection.get());
        self.select_graph(found[here.map_or(0, |at| (at + 1) % found.len())].clone());
    }

    // ----- edits

    pub(super) fn apply<T>(
        &self,
        operation: impl FnOnce(&mut Definition) -> Result<T, edit::EditError>,
    ) -> Option<T> {
        let previous = self.definition.get();
        let mut next = previous.clone();
        match operation(&mut next) {
            Ok(value) => {
                if previous != next {
                    self.remember(previous);
                    self.definition.set(next);
                    self.preview.set(None);
                }
                self.message.set(String::new());
                Some(value)
            }
            Err(error) => {
                self.message.set(error.to_string());
                None
            }
        }
    }

    pub(super) fn add_after_selected(&self) {
        match self.selection.get() {
            Selection::Route { .. } => self.insert_selected(),
            Selection::Node(from) => {
                if let Some(id) = self.apply(|draft| edit::add_after(draft, &from)) {
                    self.select_graph(Selection::Node(id));
                    self.start_rename();
                }
            }
            _ => {
                let id = {
                    let mut created = String::new();
                    self.apply(|draft| {
                        created = edit::add_loose(draft);
                        Ok(())
                    });
                    created
                };
                self.select_graph(Selection::Node(id));
                self.start_rename();
            }
        }
    }

    pub(super) fn insert_selected(&self) {
        let Some((from, route)) = self.selected_route() else {
            return;
        };
        if let Some(id) = self.apply(|draft| edit::insert_on(draft, &from, &route)) {
            self.select_graph(Selection::Node(id));
            self.start_rename();
        }
    }

    pub(super) fn start_rename(&self) {
        let Some(id) = self.selected_node() else {
            return;
        };
        let label = self.definition.with(|draft| draft.nodes.get(&id).map(|n| n.label.clone()));
        let Some(label) = label else {
            return;
        };
        self.typed.set(label);
        self.mode.set(Mode::Rename(id));
    }

    pub(super) fn start_condition(&self) {
        let Some((from, route)) = self.selected_route() else {
            return;
        };
        let draft = self.definition.get();
        let Some(found) = draft
            .nodes
            .get(&from)
            .and_then(|node| node.routes.iter().find(|r| r.id == route))
        else {
            return;
        };
        if let Some(condition) = &found.when
            && !edit::editable_inline(&draft, condition)
        {
            self.message.set(
                "This condition has groups or a not: edit it in the panel beside the graph.".into(),
            );
            return;
        }
        self.message.set(String::new());
        self.typed.set(edit::route_summary(&draft, found));
        self.mode.set(Mode::Condition { from, route });
    }

    pub(super) fn commit_edit(&self) {
        match self.mode.get() {
            Mode::Rename(id) => {
                let text = self.typed.get();
                if self.apply(|draft| edit::rename(draft, &id, &text)).is_some() {
                    self.mode.set(Mode::Idle);
                    self.focus_graph();
                }
            }
            Mode::Condition { from, route } => {
                let text = self.typed.get();
                let text = text.trim();
                let done = self.apply(|draft| {
                    if text.is_empty() || text.eq_ignore_ascii_case("otherwise") {
                        edit::set_otherwise(draft, &from, &route, true)
                    } else {
                        let condition = edit::parse_condition(draft, text)?;
                        edit::set_condition(draft, &from, &route, Some(condition))
                    }
                });
                if done.is_some() {
                    self.mode.set(Mode::Idle);
                    self.focus_graph();
                }
            }
            _ => {}
        }
    }

    pub(super) fn cancel_edit(&self) {
        self.mode.set(Mode::Idle);
        self.message.set(String::new());
        self.focus_graph();
    }

    pub(super) fn start_connect(&self) {
        let Some(from) = self.selected_node() else {
            return;
        };
        let draft = self.definition.get();
        if draft.nodes.get(&from).is_none_or(|node| node.kind == NodeKind::Finish) {
            return;
        }
        let layout = edit::layout(&draft);
        let target = edit::neighbor(&layout, &from, Direction::Down)
            .or_else(|| edit::neighbor(&layout, &from, Direction::Right))
            .or_else(|| edit::neighbor(&layout, &from, Direction::Up))
            .unwrap_or_else(|| from.clone());
        self.message.set(String::new());
        self.mode.set(Mode::Connect { from, target });
        self.focus_graph();
    }

    fn finish_connect(&self) {
        let Mode::Connect { from, target } = self.mode.get() else {
            return;
        };
        if let Some(route) = self.apply(|draft| edit::connect(draft, &from, &target)) {
            self.mode.set(Mode::Idle);
            self.select_graph(Selection::Route { from, route });
        }
        // A refusal says why and stays in connecting, to pick another target.
    }

    pub(super) fn delete_selected(&self) {
        match self.selection.get() {
            Selection::Node(id) => {
                if self.apply(|draft| edit::delete_node(draft, &id)).is_some() {
                    let entry = self.definition.with(|draft| draft.entry.clone());
                    self.select_graph(Selection::Node(entry));
                }
            }
            Selection::Route { from, route } => {
                if self.apply(|draft| edit::delete_route(draft, &from, &route)).is_some() {
                    self.select_graph(Selection::Node(from));
                }
            }
            _ => {}
        }
        self.focus_graph();
    }

    pub(super) fn toggle_otherwise(&self) {
        let Some((from, route)) = self.selected_route() else {
            return;
        };
        let otherwise = self.definition.with(|draft| {
            draft
                .nodes
                .get(&from)
                .and_then(|node| node.routes.iter().find(|r| r.id == route))
                .is_some_and(|r| r.when.is_none())
        });
        self.apply(|draft| edit::set_otherwise(draft, &from, &route, !otherwise));
        self.focus_graph();
    }

    fn move_selected_route(&self, delta: isize) {
        if let Some((from, route)) = self.selected_route() {
            self.apply(|draft| edit::move_route(draft, &from, &route, delta));
        }
    }

    // ----- keys

    fn graph_key(&self, event: &mut EventContext) {
        if event.phase == EventPhase::Bubble {
            return;
        }
        let InputEvent::KeyDown { key, modifiers, repeat } = &event.event else {
            return;
        };
        if self.key(key, *modifiers, *repeat) {
            event.prevent_default();
            event.stop_propagation();
        }
    }

    /// A key pressed in the graph. True when it was used.
    pub(super) fn key(&self, key: &Key, modifiers: Modifiers, repeat: bool) -> bool {
        let direction = match key {
            Key::ArrowUp => Some(Direction::Up),
            Key::ArrowDown => Some(Direction::Down),
            Key::ArrowLeft => Some(Direction::Left),
            Key::ArrowRight => Some(Direction::Right),
            _ => None,
        };
        match self.mode.get() {
            Mode::Rename(_) | Mode::Condition { .. } => match key {
                // The field has the other keys.
                Key::Enter if !repeat => {
                    self.commit_edit();
                    true
                }
                Key::Escape => {
                    self.cancel_edit();
                    true
                }
                _ => false,
            },
            Mode::Connect { from, target } => {
                if let Some(direction) = direction {
                    let layout = self.definition.with(edit::layout);
                    if let Some(next) = edit::neighbor(&layout, &target, direction) {
                        self.mode.set(Mode::Connect { from, target: next });
                    }
                } else {
                    match key {
                        Key::Enter if !repeat => self.finish_connect(),
                        Key::Escape => self.cancel_edit(),
                        _ => {}
                    }
                }
                true
            }
            Mode::Idle => self.idle_key(key, modifiers, repeat, direction),
        }
    }

    fn idle_key(
        &self,
        key: &Key,
        modifiers: Modifiers,
        repeat: bool,
        direction: Option<Direction>,
    ) -> bool {
        if modifiers.primary_shortcut() {
            if let Key::Character(c) = key
                && !repeat
            {
                if c.eq_ignore_ascii_case("z") {
                    if modifiers.shift {
                        self.redo();
                    } else {
                        self.undo();
                    }
                    return true;
                }
                // Ctrl+Y redoes where that is the habit.
                if c.eq_ignore_ascii_case("y") && modifiers.control && !modifiers.shift {
                    self.redo();
                    return true;
                }
            }
            return false;
        }
        let selection = self.selection.get();
        if let Some(direction) = direction {
            match &selection {
                Selection::Route { from, route } => match direction {
                    Direction::Up => self.select_graph(Selection::Node(from.clone())),
                    Direction::Down => {
                        let to = self.definition.with(|draft| {
                            draft
                                .nodes
                                .get(from)
                                .and_then(|node| node.routes.iter().find(|r| &r.id == route))
                                .map(|r| r.to.clone())
                        });
                        if let Some(to) = to.filter(|to| self.definition.with(|d| d.nodes.contains_key(to))) {
                            self.select_graph(Selection::Node(to));
                        }
                    }
                    Direction::Left | Direction::Right if modifiers.alt => {
                        self.move_selected_route(if direction == Direction::Left { -1 } else { 1 });
                    }
                    Direction::Left => self.step_route(-1),
                    Direction::Right => self.step_route(1),
                },
                _ => self.move_selection(direction),
            }
            return true;
        }
        if repeat {
            return false;
        }
        match (key, &selection) {
            (Key::Enter | Key::Function(2), Selection::Node(_)) => self.start_rename(),
            (Key::Enter | Key::Function(2), Selection::Route { .. }) => self.start_condition(),
            (Key::Delete | Key::Backspace, Selection::Node(_) | Selection::Route { .. }) => {
                self.delete_selected();
            }
            (Key::Escape, Selection::Route { from, .. }) => {
                self.select_graph(Selection::Node(from.clone()));
            }
            (Key::Character(c), _) if !modifiers.alt && !modifiers.control && !modifiers.meta => {
                match c.to_lowercase().as_str() {
                    "a" => self.add_after_selected(),
                    "i" => self.insert_selected(),
                    "c" => self.start_connect(),
                    "o" => self.toggle_otherwise(),
                    "e" => {
                        if let Some(id) = self.selected_node() {
                            self.apply(|draft| edit::set_entry(draft, &id));
                        }
                    }
                    "]" => self.step_route(1),
                    "[" => self.step_route(-1),
                    "n" => self.next_problem(),
                    "f" => self.view.fit(),
                    "+" | "=" => self.view.zoom_in(),
                    "-" => self.view.zoom_out(),
                    "0" => self.view.actual_size(),
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }
}

/// Held by the editor: the graph's own handle, to take the keyboard back after
/// a field closes.
pub(super) type GraphFocus = Rc<RefCell<Option<NodeHandle>>>;
