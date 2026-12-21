use std::{
    any::Any,
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};
use tod_core::lifecycle::workflow::{
    edit,
    Comparison, Condition, Decision, Definition, FORMAT_VERSION, Field, Node, NodeKind,
    Observation, Observations, Operand, Revision, Route, Source, Trace, Value, ValueType,
    builtin::{ACTIONS, MANUAL, PROVIDERS},
    native,
};
use zgx::{
    canvas::{Canvas, Path, Stroke},
    compose::{Context, prelude::*},
    reactive::{Runtime, Signal},
    semantics::Live,
};
use zgx_desktop::WindowContext;

use crate::{ACCENT, BACKGROUND, INK, LINE, MUTED, PANEL, control};

const BLUE: zgx::theme::ColorToken = zgx::theme::tok::INFO;
const WARNING: zgx::theme::ColorToken = zgx::theme::tok::WARNING;

/// What the draft's undo keeps (`doc/redesign/undo-and-activity.md`).
const UNDO_LIMIT: usize = 512;

mod graph;
use graph::{GraphFocus, Mode};

#[derive(Clone, Debug)]
pub enum Event {
    Load(String),
    Refresh,
    ManageActions,
    Save {
        title: String,
        definition: Definition,
    },
    Publish {
        title: String,
        definition: Definition,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryEntry {
    pub id: String,
    pub title: String,
    pub revision: Option<u64>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Export {
    title: String,
    definition: Definition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Selection {
    Node(String),
    Route { from: String, route: String },
    Fields,
    Preview,
}

/// What is typed and opened on a page, by what it belongs to, held outside the
/// parts that are built again when their data changes.
#[derive(Clone)]
pub(crate) struct Drafts {
    runtime: Runtime,
    held: Rc<RefCell<HashMap<String, Box<dyn Any>>>>,
}

impl Drafts {
    pub(crate) fn new(runtime: &Runtime) -> Self {
        Self {
            runtime: runtime.clone(),
            held: Rc::default(),
        }
    }

    /// The draft `key`, starting as `seed` and starting over only when the
    /// value it starts from changes.
    pub(crate) fn seeded<T: Clone + PartialEq + 'static>(&self, key: &str, seed: T) -> Signal<T> {
        let held = self
            .held
            .borrow()
            .get(key)
            .and_then(|held| held.downcast_ref::<(Signal<T>, T)>())
            .cloned();
        if let Some((signal, from)) = &held
            && *from == seed
        {
            return signal.clone();
        }
        let signal = match held {
            Some((signal, _)) => {
                signal.set(seed.clone());
                signal
            }
            None => self.runtime.signal(seed.clone()),
        };
        self.held
            .borrow_mut()
            .insert(key.to_owned(), Box::new((signal.clone(), seed)));
        signal
    }

    /// The text draft `key`, starting empty.
    pub(crate) fn text(&self, key: &str) -> Signal<String> {
        self.seeded(key, String::new())
    }

    /// Forget the drafts whose key starts with `prefix`.
    pub(crate) fn forget(&self, prefix: &str) {
        self.held.borrow_mut().retain(|key, _| !key.starts_with(prefix));
    }

    pub(crate) fn clear(&self) {
        self.held.borrow_mut().clear();
    }
}

#[derive(Clone)]
pub struct Editor {
    definition: Signal<Definition>,
    title: Signal<String>,
    selection: Signal<Selection>,
    library: Signal<Vec<LibraryEntry>>,
    browsing: Signal<bool>,
    transferring: Signal<bool>,
    transfer: Signal<String>,
    busy: Signal<bool>,
    starter: Signal<Option<Definition>>,
    actions: Signal<Vec<(String, Revision)>>,
    message: Signal<String>,
    /// The graph's frame: pan, zoom, fit.
    view: crate::graph_view::GraphView,
    /// An arrow being dragged from a step's handle.
    drag: Signal<Option<graph::Drag>>,
    details_offset: Signal<f32>,
    examples: Signal<Observations>,
    preview: Signal<Option<Trace>>,
    undo: Signal<Vec<Definition>>,
    /// What undo took back, for redo; a new edit empties it.
    redo: Signal<Vec<Definition>>,
    /// What the graph is doing besides showing: typing a name or a condition,
    /// or drawing an arrow.
    mode: Signal<Mode>,
    /// The text being typed in the graph.
    typed: Signal<String>,
    graph_focus: GraphFocus,
    /// What is typed in the inspector.
    drafts: Drafts,
}

type Dispatch = Rc<dyn Fn(Event)>;

impl Editor {
    pub fn new(cx: &WindowContext) -> Self {
        Self::in_runtime(&cx.ui.runtime)
    }

    fn in_runtime(runtime: &Runtime) -> Self {
        let definition = blank();
        let signal = runtime.signal(definition.clone());
        let size = signal.clone();
        Self {
            view: {
                let boxes = signal.clone();
                crate::graph_view::GraphView::new(runtime, move || size.with(graph::content_size))
                    .with_boxes(move || boxes.with(graph::step_boxes))
            },
            drag: runtime.signal(None),
            selection: runtime.signal(Selection::Node(definition.entry.clone())),
            definition: signal,
            title: runtime.signal("Untitled workflow".into()),
            library: runtime.signal(Vec::new()),
            browsing: runtime.signal(false),
            transferring: runtime.signal(false),
            transfer: runtime.signal(String::new()),
            busy: runtime.signal(false),
            starter: runtime.signal(None),
            actions: runtime.signal(Vec::new()),
            message: runtime.signal(String::new()),
            details_offset: runtime.signal(0.),
            examples: runtime.signal(BTreeMap::new()),
            preview: runtime.signal(None),
            undo: runtime.signal(Vec::new()),
            redo: runtime.signal(Vec::new()),
            mode: runtime.signal(Mode::Idle),
            typed: runtime.signal(String::new()),
            graph_focus: GraphFocus::default(),
            drafts: Drafts::new(runtime),
        }
    }

    /// The id of the workflow the editor has open; empty until it is saved.
    pub fn workflow_id(&self) -> String {
        self.definition.with(|definition| definition.revision.id.clone())
    }

    /// The open workflow's id as a signal, to follow it changing.
    pub fn workflow_signal(&self) -> Signal<Definition> {
        self.definition.clone()
    }

    pub fn open(&self, title: String, definition: Definition) {
        let preserve = self.definition.with(|current| {
            current.revision.id == definition.revision.id
                || (current.revision.id.is_empty()
                    && current.nodes == definition.nodes
                    && current.fields == definition.fields)
        });
        self.title.set(title);
        if !preserve {
            self.select(Selection::Node(definition.entry.clone()));
            self.view.reset();
            self.examples.set(BTreeMap::new());
            self.preview.set(None);
            self.undo.set(Vec::new());
            self.redo.set(Vec::new());
            self.mode.set(Mode::Idle);
            self.drafts.clear();
        }
        self.definition.set(definition);
        self.browsing.set(false);
    }

    pub fn set_starter(&self, mut starter: Definition) {
        starter.revision = Revision {
            id: String::new(),
            number: 1,
        };
        self.starter.set(Some(starter));
    }

    pub fn set_busy(&self, busy: bool) {
        self.busy.set(busy);
    }

    pub fn set_actions(&self, actions: Vec<(String, Revision)>) {
        self.actions.set(actions);
    }

    pub fn accept_saved(&self, title: String, saved: Definition, submitted: Definition) {
        if self.definition.with(|draft| *draft == submitted) {
            // Typing a new name while the write was running is an edit even
            // when the graph itself matches the submitted draft.
            if self.title.with(|current| current.trim() == title) {
                self.title.set(title);
            }
            self.definition.set(saved);
        } else {
            self.definition.update(|draft| {
                if draft.revision.id == submitted.revision.id {
                    draft.revision = saved.revision;
                }
            });
        }
        self.preview.set(None);
    }

    pub fn update_library(&self, library: Vec<LibraryEntry>) {
        self.library.set(library);
    }

    pub fn status(&self, text: String) {
        self.message.set(text);
    }

    fn select(&self, selection: Selection) {
        self.selection.set(selection);
        self.details_offset.set(0.);
    }

    /// One step on the draft's own undo stack, the last `UNDO_LIMIT` kept.
    fn remember(&self, previous: Definition) {
        // A new edit ends what could have been redone.
        self.redo.set(Vec::new());
        self.undo.update(|history| {
            history.push(previous);
            if history.len() > UNDO_LIMIT {
                history.remove(0);
            }
        });
    }

    fn change(&self, edit: impl FnOnce(&mut Definition)) {
        let previous = self.definition.get();
        let mut next = previous.clone();
        edit(&mut next);
        if previous != next {
            self.remember(previous);
            self.definition.set(next);
            self.preview.set(None);
            self.message.set(String::new());
        }
    }

    fn undo(&self) {
        let mut history = self.undo.get();
        let Some(previous) = history.pop() else {
            return;
        };
        self.undo.set(history);
        let current = self.definition.get();
        self.redo.update(|redo| {
            redo.push(current);
            if redo.len() > UNDO_LIMIT {
                redo.remove(0);
            }
        });
        self.restore(previous);
        self.status("Undid the last edit.".into());
    }

    fn redo(&self) {
        let mut redo = self.redo.get();
        let Some(next) = redo.pop() else {
            return;
        };
        self.redo.set(redo);
        let current = self.definition.get();
        self.undo.update(|history| {
            history.push(current);
            if history.len() > UNDO_LIMIT {
                history.remove(0);
            }
        });
        self.restore(next);
        self.status("Redid the edit.".into());
    }

    /// Put a draft from either stack back, keeping what is selected if it
    /// is still there.
    fn restore(&self, mut previous: Definition) {
        // Saving can install the catalog's identity while the stacks still
        // contain edits made on an unsaved draft.
        previous.revision = self.definition.with(|draft| draft.revision.clone());
        let kept = match self.selection.get() {
            Selection::Node(id) if previous.nodes.contains_key(&id) => Selection::Node(id),
            Selection::Route { from, route }
                if previous
                    .nodes
                    .get(&from)
                    .is_some_and(|node| node.routes.iter().any(|r| r.id == route)) =>
            {
                Selection::Route { from, route }
            }
            Selection::Fields => Selection::Fields,
            Selection::Preview => Selection::Preview,
            _ => Selection::Node(previous.entry.clone()),
        };
        self.mode.set(Mode::Idle);
        self.select(kept);
        self.definition.set(previous);
        self.preview.set(None);
    }

    fn reset(&self, title: String, definition: Definition) {
        self.view.reset();
        self.examples.set(BTreeMap::new());
        self.preview.set(None);
        self.undo.set(Vec::new());
        self.redo.set(Vec::new());
        self.mode.set(Mode::Idle);
        self.drafts.clear();
        self.select(Selection::Node(definition.entry.clone()));
        self.title.set(title);
        self.definition.set(definition);
        self.message.set(String::new());
    }

    #[cfg(test)]
    /// A new loose step, selected (the toolbar's Add step with nothing to add it after).
    fn add_node(&self) {
        let mut created = String::new();
        self.apply(|draft| {
            created = edit::add_loose(draft);
            Ok(())
        });
        self.select_graph(Selection::Node(created));
    }

    fn submit(&self, publish: bool, dispatch: &Dispatch) {
        if self.busy.get() {
            return;
        }
        let definition = self.definition.get();
        let title = self.title.get().trim().to_owned();
        if title.is_empty() {
            self.status("Enter a workflow name.".into());
            return;
        }
        if publish {
            let problems = edit::problems(&definition);
            if let Some(first) = problems.first() {
                // Marked on the graph where it is; the selection goes there.
                let place = problems.iter().find_map(|problem| match &problem.target {
                    edit::Target::Node(id) => Some(Selection::Node(id.clone())),
                    edit::Target::Route { from, route } => Some(Selection::Route {
                        from: from.clone(),
                        route: route.clone(),
                    }),
                    edit::Target::Workflow => None,
                });
                if let Some(place) = place {
                    self.select_graph(place);
                }
                self.status(format!(
                    "Not published: {} ({} problem{} marked on the graph.)",
                    first.message,
                    problems.len(),
                    if problems.len() == 1 { "" } else { "s" }
                ));
                return;
            }
        }
        dispatch(if publish {
            Event::Publish { title, definition }
        } else {
            Event::Save { title, definition }
        });
    }

    pub fn view(&self, dispatch: impl Fn(Event) + 'static) -> View {
        let dispatch: Dispatch = Rc::new(dispatch);
        let details = self.clone();
        let data = self.definition.clone();
        let selected = self.selection.clone();
        let notice = self.message.clone();
        column()
            .id("workflow-editor")
            .w_full()
            .h_full()
            .gap(10.)
            .child(self.toolbar(&dispatch))
            .child(
                row()
                    .grow()
                    .min_h(0.)
                    .gap(12.)
                    .child(self.graph_pane())
                    .child(
                        column()
                            .id("workflow-inspector")
                            .w(340.)
                            .min_w(0.)
                            .h_full()
                            .rounded(8.)
                            .bg(PANEL)
                            .border(1.)
                            .border_color(LINE)
                            .child(
                                crate::list::scrolled(self.details_offset.clone())
                                    .w_full()
                                    .grow()
                                    .min_h(0.)
                                    .child(switch(
                                        move || {
                                            // Saving changes only the revision, which
                                            // the form does not show.
                                            let mut shown = data.get();
                                            shown.revision = Revision {
                                                id: String::new(),
                                                number: 1,
                                            };
                                            (shown, selected.get())
                                        },
                                        move |(definition, selection), cx| {
                                            details.inspector(&definition, selection, cx)
                                        },
                                    )),
                            )
                            .child(
                                text_signal(move || notice.get())
                                    .text_color(WARNING)
                                    .text_wrap(true)
                                    .live(Live::Polite)
                                    .px(12.),
                            ),
                    ),
            )
            .child(self.library_view(&dispatch))
            .child(self.transfer_view())
    }

    fn toolbar(&self, dispatch: &Dispatch) -> View {
        let browse = self.browsing.clone();
        let refresh = dispatch.clone();
        let add = self.clone();
        let undo = self.clone();
        let history = self.undo.clone();
        let redo = self.clone();
        let redone = self.redo.clone();
        let editor = self.clone();
        let save = dispatch.clone();
        let saving = self.busy.clone();
        let publisher = self.clone();
        let publish = dispatch.clone();
        let publishing = self.busy.clone();
        let actions = dispatch.clone();
        row()
            .w_full()
            .gap(6.)
            .items_center()
            .child(
                control("Workflows")
                    .id("workflow-library")
                    .on_click(move || {
                        browse.set(true);
                        refresh(Event::Refresh);
                    }),
            )
            .child(
                text_input("Workflow name", self.title.clone())
                    .id("workflow-name")
                    .grow()
                    .min_w(80.)
                    .h(34.)
                    .px(9.)
                    .rounded(5.)
                    .bg(PANEL),
            )
            .child(
                control("Add step")
                    .id("workflow-add-node")
                    .on_click(move || {
                        add.add_after_selected();
                        add.focus_graph();
                    }),
            )
            .child(
                control("Undo")
                    .id("workflow-undo")
                    .disabled_when(move || history.with(Vec::is_empty))
                    .on_click(move || undo.undo()),
            )
            .child(
                control("Redo")
                    .id("workflow-redo")
                    .disabled_when(move || redone.with(Vec::is_empty))
                    .on_click(move || redo.redo()),
            )
            .child(self.tab("Data sources", Selection::Fields))
            .child(
                control("Agent actions")
                    .id("workflow-agent-actions")
                    .on_click(move || actions(Event::ManageActions)),
            )
            .child(self.tab("Preview", Selection::Preview))
            .child(
                control("Save draft")
                    .id("workflow-save")
                    .disabled_when(move || saving.get())
                    .on_click(move || editor.submit(false, &save)),
            )
            .child(
                control("Publish")
                    .id("workflow-publish")
                    .disabled_when(move || publishing.get())
                    .on_click(move || publisher.submit(true, &publish)),
            )
    }

    fn tab(&self, label: &str, selection: Selection) -> View {
        let editor = self.clone();
        control(label)
            .id(format!(
                "workflow-tab-{}",
                label.to_lowercase().replace(' ', "-")
            ))
            .on_click(move || editor.select(selection.clone()))
    }

    fn library_view(&self, dispatch: &Dispatch) -> View {
        let editor = self.clone();
        let starter = self.starter.clone();
        let from_template = self.clone();
        let from_default = self.clone();
        let from_automated = self.clone();
        let automated_busy = self.busy.clone();
        let entries = self.library.clone();
        let no_entries = self.library.clone();
        let select = dispatch.clone();
        let loading = self.busy.clone();
        let library_message = self.message.clone();
        let busy = self.busy.clone();
        let duplicate = self.clone();
        let transfer = self.clone();
        modal("Workflows", self.browsing.clone())
            .w(560.)
            .p(15.)
            .gap(9.)
            .rounded(10.)
            .bg(BACKGROUND)
            .child(text("Workflows").text_size(22.))
            .child(
                row()
                    .gap(6.)
                    .child(
                        control("New workflow")
                            .id("workflow-new")
                            .on_click(move || {
                                if !editor.busy.get() {
                                    editor.reset("Untitled workflow".into(), blank());
                                    editor.browsing.set(false);
                                }
                            }),
                    )
                    .child(switch_or_none(
                        move || starter.get(),
                        move |template, _| {
                            template.map(|template| {
                                let editor = from_template.clone();
                                control("Start from review and fix")
                                    .id("workflow-new-template")
                                    .on_click(move || {
                                        if !editor.busy.get() {
                                            editor.reset("Review and fix".into(), template.clone());
                                            editor.browsing.set(false);
                                        }
                                    })
                            })
                        },
                    )),
            )
            .child(
                row()
                    .gap(6.)
                    .child(
                        control("Start from Default phases")
                            .id("workflow-new-default")
                            .on_click(move || {
                                if !from_default.busy.get() {
                                    from_default.reset(
                                        "Default phases (operator-driven)".into(),
                                        tod_core::lifecycle::workflow::builtin::default_template(),
                                    );
                                    from_default.browsing.set(false);
                                }
                            }),
                    )
                    .child(
                        control("Try automated Default")
                            .id("workflow-new-automated-default")
                            .disabled_when(move || automated_busy.get())
                            .on_click(move || {
                                if !from_automated.busy.get() {
                                    from_automated.reset(
                                        "Automated Default".into(),
                                        tod_core::lifecycle::workflow::builtin::automated_default(),
                                    );
                                    from_automated.browsing.set(false);
                                }
                            }),
                    ),
            )
            .child(
                row()
                    .gap(6.)
                    .child(control("Duplicate current").on_click(move || {
                        if duplicate.busy.get() {
                            return;
                        }
                        let mut definition = duplicate.definition.get();
                        definition.revision = Revision {
                            id: String::new(),
                            number: 1,
                        };
                        duplicate.reset(format!("{} copy", duplicate.title.get()), definition);
                        duplicate.browsing.set(false);
                    }))
                    .child(
                        text_signal(move || {
                            if loading.get() {
                                "Loading workflows…".into()
                            } else {
                                library_message.get()
                            }
                        })
                        .text_size(12.)
                        .text_color(MUTED)
                        .text_wrap(true)
                        .live(Live::Polite),
                    )
                    .child(control("Import or export").on_click(move || {
                        if transfer.busy.get() {
                            return;
                        }
                        let exported = Export {
                            title: transfer.title.get(),
                            definition: transfer.definition.get(),
                        };
                        if let Ok(json) = serde_json::to_string_pretty(&exported) {
                            transfer.transfer.set(json);
                            transfer.browsing.set(false);
                            transfer.transferring.set(true);
                        }
                    })),
            )
            .child(switch_or_none(
                move || no_entries.with(|entries| entries.is_empty()),
                |empty, _| empty.then(|| hint("No saved workflows")),
            ))
            .child(
                crate::list::rows(
                    &self.drafts.runtime,
                    move || {
                        entries.with(|entries| {
                            entries
                                .iter()
                                .map(|entry| (entry.id.clone(), entry.clone()))
                                .collect()
                        })
                    },
                    move |id: String, entry: LibraryEntry| {
                        let detail = entry.revision.map_or("Draft".into(), |version| {
                            format!("Published revision {version}")
                        });
                        let select = select.clone();
                        let busy = busy.clone();
                        let disabled = busy.clone();
                        control(format!("{} · {detail}", entry.title))
                            .w_full()
                            .id(format!("workflow-load-{id}"))
                            .disabled_when(move || disabled.get())
                            .on_click(move || {
                                if !busy.get() {
                                    select(Event::Load(id.clone()));
                                }
                            })
                    },
                )
                .flex_col()
                .w_full()
                .gap(6.),
            )
    }

    fn transfer_view(&self) -> View {
        let editor = self.clone();
        let close = self.transferring.clone();
        modal("Workflow JSON", self.transferring.clone())
            .w(620.)
            .p(15.)
            .gap(9.)
            .rounded(10.)
            .bg(BACKGROUND)
            .child(heading("Workflow JSON"))
            .child(hint(
                "Copy the current workflow or paste a workflow to open a new draft.",
            ))
            .child(
                text_area("Workflow JSON", self.transfer.clone())
                    .w_full()
                    .h(260.)
                    .bg(PANEL)
                    .p(8.),
            )
            .child(
                row()
                    .gap(8.)
                    .child(control("Import as new draft").on_click(move || {
                        if editor.busy.get() {
                            return;
                        }
                        match serde_json::from_str::<Export>(&editor.transfer.get()) {
                            Ok(mut document) => {
                                document.definition.revision = Revision {
                                    id: String::new(),
                                    number: 1,
                                };
                                editor.reset(document.title, document.definition);
                                editor.transferring.set(false);
                            }
                            Err(error) => editor.status(format!("Invalid workflow JSON. {error}")),
                        }
                    }))
                    .child(control("Close").on_click(move || {
                        close.set(false);
                    })),
            )
            .child(
                text_signal({
                    let message = self.message.clone();
                    move || message.get()
                })
                .text_color(WARNING)
                .text_wrap(true)
                .live(Live::Polite),
            )
    }

    fn inspector(
        &self,
        draft: &Definition,
        selection: Selection,
        cx: &mut Context,
    ) -> View {
        let base = column().w_full().p(12.).gap(10.);
        match selection {
            Selection::Node(id) => base.child(self.node_form(draft, &id, cx)),
            Selection::Route { from, route } => {
                base.child(self.route_form(draft, &from, &route, cx))
            }
            Selection::Fields => base.child(self.fields_form(draft, cx)),
            Selection::Preview => base.child(self.preview_form(draft)),
        }
    }

    fn node_form(
        &self,
        draft: &Definition,
        id: &str,
        cx: &mut Context,
    ) -> View {
        let Some(node) = draft.nodes.get(id) else {
            return hint("Select a node to configure it.");
        };
        let editor = self.clone();
        let node_id = id.to_owned();
        let name = self
            .drafts
            .seeded(&format!("node/{id}/name"), node.label.clone());
        let new_name = name.clone();
        let mut view = column()
            .w_full()
            .gap(9.)
            .child(heading("Node"))
            .child(input("Node name", name).id("workflow-node-name"))
            .child(hint(format!("Node ID  {id}")).selectable(true))
            .child(control("Rename node").on_click(move || {
                let name = new_name.get();
                editor.apply(|draft| edit::rename(draft, &node_id, &name));
            }));

        let editor = self.clone();
        let node_id = id.to_owned();
        let phase_editor = self.clone();
        let phase_node = id.to_owned();
        let phase = draft.task_phases.get(id).cloned().unwrap_or_default();
        let phases = std::iter::once(("No task phase".to_owned(), String::new()))
            .chain(
                tod_core::lifecycle::flow::PHASES
                    .iter()
                    .map(|phase| (phase.id.replace('_', " "), phase.id.to_owned())),
            )
            .collect();
        view = view.child(picker(cx, "Task phase", &phase, phases, move |selected| {
            phase_editor.change(|draft| {
                draft
                    .adoption_points
                    .retain(|phase, node| node != &phase_node || phase == &selected);
                if selected.is_empty() {
                    draft.task_phases.remove(&phase_node);
                } else {
                    draft.task_phases.insert(phase_node.clone(), selected);
                }
            });
        }));
        if !phase.is_empty() && phase != "done" {
            let is_adoption_point = draft
                .adoption_points
                .get(&phase)
                .is_some_and(|node| node == id);
            let adoption_editor = self.clone();
            let target = id.to_owned();
            view = view.child(
                control(if is_adoption_point {
                    "Remove adoption point"
                } else {
                    "Make this the adoption point"
                })
                .id("workflow-adoption-point")
                .on_click(move || {
                    adoption_editor.change(|draft| {
                        if is_adoption_point {
                            draft.adoption_points.remove(&phase);
                        } else {
                            draft.adoption_points.insert(phase.clone(), target.clone());
                        }
                    });
                }),
            );
        }
        let actions = self.actions.clone();
        let kind = node.kind.clone();
        // Only this picker follows the list of agent actions.
        view = view.child(heading("Action")).child(switch(
            move || actions.get(),
            move |actions, cx| {
                let editor = editor.clone();
                let node_id = node_id.clone();
                let mut kinds = vec![
                    ("Decision".to_owned(), NodeKind::Decision),
                    ("Finish".to_owned(), NodeKind::Finish),
                ];
                kinds.extend(ACTIONS.iter().chain(native::ACTIONS).map(|&(key, label)| {
                    (
                        label.into(),
                        NodeKind::Action {
                            action: Revision {
                                id: key.into(),
                                number: 1,
                            },
                        },
                    )
                }));
                kinds.extend(actions.iter().map(|(label, revision)| {
                    (
                        format!("{label} · Revision {}", revision.number),
                        NodeKind::Action {
                            action: revision.clone(),
                        },
                    )
                }));
                if !kinds.iter().any(|(_, known)| known == &kind) {
                    kinds.push((kind_label(&kind), kind.clone()));
                }
                picker(cx, "Node action", &kind, kinds, move |kind| {
                    editor.apply(|draft| edit::set_kind(draft, &node_id, kind).map(|_| ()));
                })
            },
        ));
        if id != draft.entry {
            let editor = self.clone();
            let node = id.to_owned();
            view = view.child(
                control("Make entry node")
                    .on_click(move || editor.change(|draft| draft.entry.clone_from(&node))),
            );
        }

        view = view.child(heading("Outputs"));
        for (name, value_type) in &node.outputs {
            let editor = self.clone();
            let node = id.to_owned();
            let key = name.clone();
            view = view.child(
                row()
                    .items_center()
                    .gap(6.)
                    .child(hint(format!("{name} · {}", type_label(*value_type))).grow())
                    .child(control("Remove").on_click(move || {
                        editor.change(|draft| {
                            if let Some(node) = draft.nodes.get_mut(&node) {
                                node.outputs.remove(&key);
                            }
                        });
                    })),
            );
        }
        let output = self.drafts.text(&format!("node/{id}/output"));
        let ty = self
            .drafts
            .seeded(&format!("node/{id}/output-type"), ValueType::Text);
        let output_key = output.clone();
        let new_ty = ty.clone();
        let editor = self.clone();
        let node_id = id.to_owned();
        view = view
            .child(input("Output field name", output))
            .child(type_picker(ty))
            .child(control("Add output").on_click(move || {
                let key = output_key.get().trim().to_owned();
                if !key.is_empty() {
                    output_key.set(String::new());
                    editor.change(|draft| {
                        if let Some(node) = draft.nodes.get_mut(&node_id) {
                            node.outputs.insert(key, new_ty.get());
                        }
                    });
                }
            }));

        view = view.child(heading("Outgoing routes"));
        for route in &node.routes {
            let selected = Selection::Route {
                from: id.to_owned(),
                route: route.id.clone(),
            };
            let editor = self.clone();
            let destination = draft
                .nodes
                .get(&route.to)
                .map_or(route.to.as_str(), |node| &node.label);
            let condition = if route.when.is_some() {
                "Condition"
            } else {
                "Otherwise"
            };
            view = view.child(
                control(format!("{destination} · {condition}"))
                    .on_click(move || editor.select(selected.clone())),
            );
        }
        if node.kind != NodeKind::Finish {
            let editor = self.clone();
            let node_id = id.to_owned();
            let choices = draft
                .nodes
                .iter()
                .map(|(id, node)| (node.label.clone(), id.clone()))
                .collect();
            view = view.child(picker(
                cx,
                "Connect to…",
                &String::new(),
                choices,
                move |to| {
                    if let Some(route) = editor.apply(|draft| edit::connect(draft, &node_id, &to)) {
                        editor.select_graph(Selection::Route {
                            from: node_id.clone(),
                            route,
                        });
                    }
                },
            ));
        }

        let editor = self.clone();
        let target = id.to_owned();
        let attached = draft
            .nodes
            .values()
            .flat_map(|node| &node.routes)
            .filter(|route| route.to == id)
            .count()
            + node.routes.iter().filter(|route| route.to != id).count();
        let bindings = drop_count(&draft.fields, id);
        view.child(heading("Delete node"))
            .child(hint(format!("{attached} connected routes will be removed. {bindings} data bindings will need repair.")))
            .child(control("Delete node").id("workflow-node-delete").on_click(move || editor.delete_node(&target)))
    }

    fn delete_node(&self, id: &str) {
        if self.apply(|draft| edit::delete_node(draft, id)).is_some() {
            let entry = self.definition.with(|draft| draft.entry.clone());
            self.select_graph(Selection::Node(entry));
        }
    }

    fn route_form(&self, draft: &Definition, from: &str, route_id: &str, cx: &mut Context) -> View {
        let Some(node) = draft.nodes.get(from) else {
            return hint("Select an outgoing route.");
        };
        let Some(route) = node.routes.iter().find(|route| route.id == route_id) else {
            return hint("Select an outgoing route.");
        };
        let editor = self.clone();
        let from_id = from.to_owned();
        let edit = route_id.to_owned();
        let back = self.clone();
        let back_id = from_id.clone();
        let options = draft
            .nodes
            .iter()
            .map(|(id, node)| (node.label.clone(), id.clone()))
            .collect();
        let mut view = column()
            .w_full()
            .gap(9.)
            .child(heading("Route"))
            .child(
                control(format!("From {}", node.label))
                    .on_click(move || back.select(Selection::Node(back_id.clone()))),
            )
            .child(picker(cx, "Destination", &route.to, options, move |to| {
                editor.change(|draft| {
                    if let Some(route) = route_mut(draft, &from_id, &edit) {
                        route.to = to;
                    }
                });
            }))
            .child(heading("Condition"));
        let editor = self.clone();
        let from_id = from.to_owned();
        let edit = route_id.to_owned();
        if let Some(condition) = &route.when {
            view = view
                .child(self.condition_view(draft, condition, from, route_id, Vec::new(), cx))
                .child(control("Use otherwise").on_click(move || {
                    editor.apply(|draft| edit::set_otherwise(draft, &from_id, &edit, true));
                }));
        } else {
            view = view
                .child(hint(
                    "Otherwise, when every conditional route from this node is false.",
                ))
                .child(
                    control("Add condition")
                        .id("workflow-add-condition")
                        .on_click(move || {
                            editor.change(|draft| {
                                let condition = first_comparison(draft);
                                if let Some(route) = route_mut(draft, &from_id, &edit) {
                                    route.when = Some(condition);
                                }
                            });
                        }),
                );
        }
        let editor = self.clone();
        let from_id = from.to_owned();
        let edit = route_id.to_owned();
        let insert = self.clone();
        let origin = from_id.clone();
        let route = edit.clone();
        view.child(control("Insert node").on_click(move || insert.insert_node(&origin, &route)))
            .child(
                control("Delete route")
                    .id("workflow-route-delete")
                    .on_click(move || {
                        editor.apply(|draft| edit::delete_route(draft, &from_id, &edit));
                        editor.select(Selection::Node(from_id.clone()));
                    }),
            )
    }

    fn insert_node(&self, from: &str, route_id: &str) {
        if let Some(id) = self.apply(|draft| edit::insert_on(draft, from, route_id)) {
            self.select_graph(Selection::Node(id));
        }
    }

    fn condition_view(
        &self,
        draft: &Definition,
        condition: &Condition,
        from: &str,
        route_id: &str,
        path: Vec<usize>,
        cx: &mut Context,
    ) -> View {
        let edit = GateEdit {
            editor: self.clone(),
            from: from.into(),
            route: route_id.into(),
            path,
        };
        let kind = ExprKind::of(condition);
        let replace = edit.clone();
        let choices = vec![
            ("Compare values".into(), ExprKind::Compare),
            ("All".into(), ExprKind::All),
            ("Any".into(), ExprKind::Any),
            ("Not".into(), ExprKind::Not),
        ];
        let mut view = column()
            .w_full()
            .gap(6.)
            .p(7.)
            .rounded(6.)
            .border(1.)
            .border_color(LINE)
            .child(picker(cx, "Expression", &kind, choices, move |kind| {
                replace.editor.change(|draft| {
                    let starter = first_comparison(draft);
                    if let Some(when) = replace.target(draft) {
                        if ExprKind::of(when) == kind {
                            return;
                        }
                        *when = match kind {
                            ExprKind::Compare => starter,
                            ExprKind::All => Condition::All(vec![when.clone()]),
                            ExprKind::Any => Condition::Any(vec![when.clone()]),
                            ExprKind::Not => Condition::Not(Box::new(when.clone())),
                        };
                    }
                });
            }));
        match condition {
            Condition::Compare { left, op, right } => {
                let operator = edit.clone();
                let choices = operators(draft, left, right, *op);
                view = view
                    .child(operand_view(cx, draft, left, true, edit.clone()))
                    .child(picker(cx, "Comparison", op, choices, move |replacement| {
                        operator.update(|condition| {
                            if let Condition::Compare { op, .. } = condition {
                                *op = replacement;
                            }
                        });
                    }))
                    .child(operand_view(cx, draft, right, false, edit.clone()));
            }
            Condition::All(children) | Condition::Any(children) => {
                for (index, condition) in children.iter().enumerate() {
                    let mut path = edit.path.clone();
                    path.push(index);
                    view =
                        view.child(self.condition_view(draft, condition, from, route_id, path, cx));
                }
                let append = edit.clone();
                view = view.child(control("Add clause").on_click(move || {
                    append.editor.change(|draft| {
                        let clause = first_comparison(draft);
                        if let Some(Condition::All(children) | Condition::Any(children)) =
                            append.target(draft)
                        {
                            children.push(clause);
                        }
                    });
                }));
            }
            Condition::Not(child) => {
                let mut path = edit.path.clone();
                path.push(0);
                view = view.child(self.condition_view(draft, child, from, route_id, path, cx));
            }
        }
        if let Some((&index, parent)) = edit.path.split_last() {
            let mut parent_edit = edit.clone();
            parent_edit.path = parent.to_vec();
            if let Some(when) = draft
                .nodes
                .get(from)
                .and_then(|node| node.routes.iter().find(|route| route.id == route_id))
                .and_then(|route| route.when.as_ref())
                .and_then(|condition| condition_at(condition, parent))
                && matches!(when, Condition::All(_) | Condition::Any(_))
            {
                view = view.child(control("Remove clause").on_click(move || {
                    parent_edit.update(|condition| {
                        if let Condition::All(children) | Condition::Any(children) = condition
                            && index < children.len()
                        {
                            children.remove(index);
                        }
                    });
                }));
            }
        }
        view
    }

    fn fields_form(&self, draft: &Definition, cx: &mut Context) -> View {
        let mut view = column().w_full().gap(8.).child(heading("Data sources"));
        let choices = field_options(draft);
        for (id, field) in &draft.fields {
            let edit = self.clone();
            let edit_id = id.clone();
            let delete = self.clone();
            let delete_id = id.clone();
            let mut options = choices.clone();
            options.extend(manual_options(id));
            if !options.iter().any(|(_, known)| known == field) {
                options.push((source_label(draft, field), field.clone()));
            }
            view = view.child(
                column()
                    .w_full()
                    .gap(5.)
                    .p(7.)
                    .rounded(5.)
                    .bg(BACKGROUND)
                    .child(heading(id))
                    .child(picker(cx, "Binding", field, options, move |replacement| {
                        edit.change(|draft| {
                            draft.fields.insert(edit_id.clone(), replacement);
                        });
                    }))
                    .child(hint(format!(
                        "{} gates refer to this field.",
                        field_usage(draft, id)
                    )))
                    .child(control("Remove field").on_click(move || {
                        delete.change(|draft| {
                            draft.fields.remove(&delete_id);
                        });
                    })),
            );
        }
        let name = self.drafts.text("field/name");
        let binding = self.drafts.seeded("field/binding", None::<Field>);
        let choose = binding.clone();
        let save = self.clone();
        let options = choices
            .into_iter()
            .chain(manual_options(""))
            .map(|(label, field)| (label, Some(field)))
            .collect();
        view.child(heading("Bind a value"))
            .child(input("Field identifier", name.clone()).id("workflow-field-name"))
            .child(picker(
                cx,
                "Choose a source…",
                &None,
                options,
                move |field| {
                    choose.set(field);
                },
            ))
            .child(
                text_signal({
                    let labels = binding.clone();
                    let draft = draft.clone();
                    move || {
                        labels
                            .get()
                            .as_ref()
                            .map_or(String::new(), |field| source_label(&draft, field))
                    }
                })
                .text_color(MUTED)
                .text_wrap(true),
            )
            .child(
                control("Add field")
                    .id("workflow-add-field")
                    .on_click(move || {
                        let id = name.get().trim().to_owned();
                        let Some(mut field) = binding.get() else {
                            save.status("Choose a source before adding a field.".into());
                            return;
                        };
                        if id.is_empty() {
                            save.status("Enter a field identifier.".into());
                        } else if save.definition.with(|draft| draft.fields.contains_key(&id)) {
                            save.status("That field identifier is already in use.".into());
                        } else {
                            if let Source::Provider { binding, field } = &mut field.source
                                && binding == MANUAL
                            {
                                field.clone_from(&id);
                            }
                            name.set(String::new());
                            binding.set(None);
                            save.change(|draft| {
                                draft.fields.insert(id, field);
                            });
                        }
                    }),
            )
    }

    /// Built once for a draft: what an evaluation changes follows it in place,
    /// so the sample fields keep their focus.
    fn preview_form(&self, draft: &Definition) -> View {
        let mut view = column().w_full().gap(8.).child(heading("Preview"));
        if let Err(errors) = validate(draft).validate() {
            for error in errors {
                view = view.child(
                    hint(format!("{} · {}", error.location, error.message))
                        .text_color(WARNING),
                );
            }
            return view;
        }
        // The step and visit previewed now.
        let at: Rc<dyn Fn() -> (String, u64)> = {
            let (preview, entry) = (self.preview.clone(), draft.entry.clone());
            Rc::new(move || {
                preview.with(|trace| {
                    trace.as_ref().map_or_else(|| (entry.clone(), 1), |trace| (trace.node.clone(), trace.visit))
                })
            })
        };
        let labels: Rc<BTreeMap<String, String>> = Rc::new(
            draft.nodes.iter().map(|(id, node)| (id.clone(), node.label.clone())).collect(),
        );
        let options: Vec<(String, String)> = labels.iter().map(|(id, label)| (label.clone(), id.clone())).collect();
        let (choose, chosen, titled, evaluated) = (self.clone(), at.clone(), at.clone(), at.clone());
        let editor = self.clone();
        view = view
            .child(switch(
                move || chosen().0,
                move |step, cx| {
                    let choose = choose.clone();
                    picker(cx, "Preview node", &step, options.clone(), move |id| {
                        choose.evaluate(&id, 1)
                    })
                },
            ))
            .child(
                text_signal(move || {
                    let (node, visit) = titled();
                    let title = labels.get(&node).map_or("Choose a node", String::as_str);
                    format!("{title} · Visit {visit}")
                })
                .text_size(12.)
                .text_wrap(true)
                .text_color(MUTED),
            )
            .child(
                control("Evaluate")
                    .id("workflow-preview-evaluate")
                    .on_click(move || {
                        let (step, visit) = evaluated();
                        editor.evaluate(&step, visit);
                    }),
            );
        let (trace, editor, shown) = (self.preview.clone(), self.clone(), draft.clone());
        view = view.child(switch_or_none(
            move || trace.get(),
            move |trace, _| {
                let trace = trace?;
                let mut result = column().w_full().gap(8.).child(heading(decision_label(&shown, &trace.decision)));
                for route in &trace.routes {
                    if let Some(condition) = &route.condition {
                        result = result.child(hint(format!("{} · {:?}", route.route, condition.state)));
                    }
                }
                if let Decision::Take { to, .. } = &trace.decision {
                    let (to, editor, visit) = (to.clone(), editor.clone(), trace.visit);
                    result = result.child(
                        control("Follow route")
                            .id("workflow-preview-follow")
                            .on_click(move || {
                                editor.evaluate(&to, visit.saturating_add(1));
                            }),
                    );
                }
                Some(result)
            },
        ));
        let examples = self.examples.with_untracked(Clone::clone);
        view = view.child(heading("Sample values"));
        for (id, field) in &draft.fields {
            let editor = self.clone();
            let clear = self.clone();
            let field_id = id.clone();
            let clear_id = id.clone();
            let (step, clear_step) = (at.clone(), at.clone());
            let current = examples
                .get(id)
                .and_then(|observation| match observation {
                    Observation::Ready { value, .. } => Some(value_text(value)),
                    _ => None,
                })
                .unwrap_or_default();
            let value = self.drafts.seeded(&format!("sample/{id}"), current);
            let (typed, cleared) = (value.clone(), value.clone());
            let value_type = field.value_type;
            view = view.child(
                column()
                    .w_full()
                    .gap(5.)
                    .p(7.)
                    .rounded(5.)
                    .bg(BACKGROUND)
                    .child(input(&format!("{id} · {}", type_label(value_type)), value))
                    .child(
                        row()
                            .gap(6.)
                            .child(control("Set sample").on_click(move || {
                                let Some(value) = parse_value(value_type, &typed.get()) else {
                                    editor.status(format!(
                                        "Enter a {} for {field_id}.",
                                        type_label(value_type)
                                    ));
                                    return;
                                };
                                editor.examples.update(|observations| {
                                    observations.insert(
                                        field_id.clone(),
                                        Observation::Ready {
                                            value,
                                            evidence: "Sample value entered in ZGX".into(),
                                        },
                                    );
                                });
                                let (step, visit) = step();
                                editor.evaluate(&step, visit);
                            }))
                            .child(control("Clear").on_click(move || {
                                clear.examples.update(|observations| {
                                    observations.remove(&clear_id);
                                });
                                cleared.set(String::new());
                                let (step, visit) = clear_step();
                                clear.evaluate(&step, visit);
                            })),
                    ),
            );
        }
        view
    }

    fn evaluate(&self, node: &str, visit: u64) {
        let definition = validate(&self.definition.get());
        match definition.validate() {
            Ok(workflow) => {
                self.preview
                    .set(workflow.decide(node, visit, &self.examples.get()));
                self.message.set(String::new());
            }
            Err(errors) => self.status(format!("{} · {}", errors[0].location, errors[0].message)),
        }
    }
}

#[derive(Clone)]
struct GateEdit {
    editor: Editor,
    from: String,
    route: String,
    path: Vec<usize>,
}

impl GateEdit {
    fn target<'a>(&self, draft: &'a mut Definition) -> Option<&'a mut Condition> {
        let mut condition = route_mut(draft, &self.from, &self.route)?.when.as_mut()?;
        for &index in &self.path {
            condition = match condition {
                Condition::All(children) | Condition::Any(children) => children.get_mut(index)?,
                Condition::Not(child) if index == 0 => child,
                _ => return None,
            };
        }
        Some(condition)
    }

    fn update(&self, operation: impl FnOnce(&mut Condition)) {
        self.editor.change(|draft| {
            if let Some(condition) = self.target(draft) {
                operation(condition);
            }
        });
    }

    fn operand(&self, left: bool, value: Operand) {
        self.update(|condition| {
            if let Condition::Compare {
                left: lhs,
                right: rhs,
                ..
            } = condition
            {
                *(if left { lhs } else { rhs }) = value;
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExprKind {
    Compare,
    All,
    Any,
    Not,
}

impl ExprKind {
    fn of(condition: &Condition) -> Self {
        match condition {
            Condition::Compare { .. } => Self::Compare,
            Condition::All(_) => Self::All,
            Condition::Any(_) => Self::Any,
            Condition::Not(_) => Self::Not,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum InputKind {
    Field(String),
    Literal(ValueType),
}

fn operand_view(
    cx: &mut Context,
    draft: &Definition,
    operand: &Operand,
    left: bool,
    edit: GateEdit,
) -> View {
    let current = match operand {
        Operand::Field(id) => InputKind::Field(id.clone()),
        Operand::Literal(value) => InputKind::Literal(value_type(value)),
    };
    let options = draft
        .fields
        .iter()
        .map(|(id, field)| {
            (
                format!("{id} · {}", type_label(field.value_type)),
                InputKind::Field(id.clone()),
            )
        })
        .chain(
            types()
                .into_iter()
                .map(|(name, ty)| (format!("{name} literal"), InputKind::Literal(ty))),
        )
        .collect();
    let select = edit.clone();
    let mut view = column().w_full().gap(5.).child(picker(
        cx,
        if left { "Left value" } else { "Right value" },
        &current,
        options,
        move |kind| {
            let value = match kind {
                InputKind::Field(id) => Operand::Field(id),
                InputKind::Literal(ty) => Operand::Literal(default_value(ty)),
            };
            select.operand(left, value);
        },
    ));
    if let Operand::Literal(value) = operand {
        let ty = value_type(value);
        let input_value = edit.editor.drafts.seeded(
            &format!("literal/{}/{}/{:?}/{left}", edit.from, edit.route, edit.path),
            value_text(value),
        );
        let read = input_value.clone();
        view =
            view.child(input("Literal value", input_value))
                .child(control("Set literal").on_click(move || {
                    if let Some(value) = parse_value(ty, &read.get()) {
                        edit.operand(left, Operand::Literal(value));
                    } else {
                        edit.editor
                            .status(format!("Enter a {} literal.", type_label(ty)));
                    }
                }));
    }
    view
}

fn operators(
    draft: &Definition,
    left: &Operand,
    right: &Operand,
    current: Comparison,
) -> Vec<(String, Comparison)> {
    let ty = |operand: &Operand| match operand {
        Operand::Field(id) => draft.fields.get(id).map(|field| field.value_type),
        Operand::Literal(value) => Some(value_type(value)),
    };
    [
        ("Equals", Comparison::Equal),
        ("Does not equal", Comparison::NotEqual),
        ("Less than", Comparison::Less),
        ("At most", Comparison::LessOrEqual),
        ("Greater than", Comparison::Greater),
        ("At least", Comparison::GreaterOrEqual),
    ]
    .into_iter()
    .filter(|&(_, op)| {
        op == current
            || matches!(op, Comparison::Equal | Comparison::NotEqual)
            || (ty(left) == Some(ValueType::Integer) && ty(right) == Some(ValueType::Integer))
    })
    .map(|(label, op)| (label.into(), op))
    .collect()
}

fn field_options(draft: &Definition) -> Vec<(String, Field)> {
    let outputs = draft.nodes.iter().flat_map(|(id, node)| {
        node.outputs.iter().map(move |(field, ty)| Field {
            value_type: *ty,
            source: Source::NodeOutput {
                node: id.clone(),
                field: field.clone(),
            },
        })
    });
    let providers = PROVIDERS.iter().flat_map(|&(id, _, fields)| {
        fields.iter().map(move |&(field, ty)| Field {
            value_type: ty,
            source: Source::Provider {
                binding: id.into(),
                field: field.into(),
            },
        })
    });
    outputs
        .chain(providers)
        .map(|field| (source_label(draft, &field), field))
        .collect()
}

fn manual_options(field: &str) -> Vec<(String, Field)> {
    types()
        .into_iter()
        .map(|(label, value_type)| {
            (
                format!("Operator-supplied {label}"),
                Field {
                    value_type,
                    source: Source::Provider {
                        binding: MANUAL.into(),
                        field: field.into(),
                    },
                },
            )
        })
        .collect()
}

fn source_label(draft: &Definition, field: &Field) -> String {
    let (source, key) = match &field.source {
        Source::NodeOutput { node, field } => (
            draft
                .nodes
                .get(node)
                .map_or(node.as_str(), |node| &node.label),
            field,
        ),
        Source::Provider { binding, field } => (
            PROVIDERS
                .iter()
                .find(|(id, _, _)| *id == binding)
                .map_or(binding.as_str(), |(_, title, _)| *title),
            field,
        ),
    };
    let ty = type_label(field.value_type);
    if key.is_empty() {
        format!("{source} · {ty}")
    } else {
        format!("{source} · {key} · {ty}")
    }
}

fn route_mut<'a>(draft: &'a mut Definition, from: &str, id: &str) -> Option<&'a mut Route> {
    draft
        .nodes
        .get_mut(from)?
        .routes
        .iter_mut()
        .find(|route| route.id == id)
}

fn condition_at<'a>(mut condition: &'a Condition, path: &[usize]) -> Option<&'a Condition> {
    for &index in path {
        condition = match condition {
            Condition::All(children) | Condition::Any(children) => children.get(index)?,
            Condition::Not(child) if index == 0 => child,
            _ => return None,
        };
    }
    Some(condition)
}

fn decision_label(draft: &Definition, decision: &Decision) -> String {
    match decision {
        Decision::Take { to, .. } => format!(
            "Take route to {}",
            draft.nodes.get(to).map_or(to.as_str(), |node| &node.label)
        ),
        Decision::Complete => "Workflow complete".into(),
        Decision::OperatorMove { to, .. } => format!("Operator moved the task to {to}"),
        Decision::Blocked => "No route matches".into(),
        Decision::Waiting => "Waiting for values".into(),
        Decision::Error => "A condition could not be evaluated".into(),
        Decision::Conflict { routes } => format!("Several routes match · {}", routes.join(", ")),
    }
}

fn field_usage(draft: &Definition, field: &str) -> usize {
    fn uses(condition: &Condition, field: &str) -> bool {
        let matches = |operand: &Operand| matches!(operand, Operand::Field(id) if id == field);
        match condition {
            Condition::Compare { left, right, .. } => matches(left) || matches(right),
            Condition::All(children) | Condition::Any(children) => {
                children.iter().any(|child| uses(child, field))
            }
            Condition::Not(child) => uses(child, field),
        }
    }
    draft
        .nodes
        .values()
        .flat_map(|node| &node.routes)
        .filter(|route| {
            route
                .when
                .as_ref()
                .is_some_and(|condition| uses(condition, field))
        })
        .count()
}

fn drop_count(fields: &BTreeMap<String, Field>, node: &str) -> usize {
    fields.values().filter(|field| matches!(&field.source, Source::NodeOutput { node: owner, .. } if owner == node)).count()
}

fn first_comparison(draft: &Definition) -> Condition {
    let (left, value) = draft.fields.iter().next().map_or(
        (Operand::Field(String::new()), Value::Boolean(false)),
        |(id, field)| (Operand::Field(id.clone()), default_value(field.value_type)),
    );
    Condition::Compare {
        left,
        op: Comparison::Equal,
        right: Operand::Literal(value),
    }
}

fn blank() -> Definition {
    Definition {
        task_phases: BTreeMap::new(),
        adoption_points: BTreeMap::new(),
        format: FORMAT_VERSION,
        revision: Revision {
            id: String::new(),
            number: 1,
        },
        entry: "start".into(),
        nodes: BTreeMap::from([(
            "start".into(),
            Node {
                label: "Start".into(),
                kind: NodeKind::Decision,
                outputs: BTreeMap::new(),
                routes: Vec::new(),
            },
        )]),
        fields: BTreeMap::new(),
    }
}

fn validate(definition: &Definition) -> Definition {
    let mut draft = definition.clone();
    if draft.revision.id.is_empty() {
        draft.revision.id = "draft".into();
    }
    draft
}

/// A run's graph, its current step marked. Built once for a definition: the
/// run moving on repaints the steps it left and reached, and the view stays
/// where the user put it.
#[cfg(feature = "live")]
pub fn run_diagram(
    runtime: &Runtime,
    definition: &Definition,
    current: impl Fn() -> String + 'static,
) -> View {
    let owned = definition.clone();
    let boxed = definition.clone();
    let view = crate::graph_view::GraphView::new(runtime, move || graph::content_size(&owned))
        .with_boxes(move || graph::step_boxes(&boxed));
    // It opens with the run's current step in view.
    let selection = Selection::Node(runtime.untracked(&current));
    graph::reveal_in(&view, definition, &selection);
    let drawn = definition.clone();
    let framed = graph::draw(
        &view,
        runtime,
        None,
        move || {
            let at = Selection::Node(current());
            graph::scene(&drawn, &graph::Paint::none())
                .marked(move |part| part.selection == at)
        },
        |mut part, active| {
            if active {
                part.label.push_str(", current step");
            }
            graph::graph_item(div(), part, "workflow-execution")
                .bg(if active { ACCENT } else { BACKGROUND })
                .border_color(if active { BLUE } else { LINE })
        },
    );
    column().w_full().h(320.).child(view.frame("workflow-execution-diagram", framed))
}

fn kind_label(kind: &NodeKind) -> String {
    match kind {
        NodeKind::Decision => "Decision".into(),
        NodeKind::Finish => "Finish".into(),
        NodeKind::Action { action } => ACTIONS
            .iter()
            .chain(native::ACTIONS)
            .find(|(key, _)| *key == action.id)
            .map_or_else(
                || format!("{} · Rev {}", action.id, action.number),
                |(_, label)| (*label).into(),
            ),
    }
}

fn types() -> Vec<(String, ValueType)> {
    [ValueType::Boolean, ValueType::Integer, ValueType::Text]
        .into_iter()
        .map(|ty| (type_label(ty).into(), ty))
        .collect()
}

fn type_picker(value: Signal<ValueType>) -> View {
    let current = value.clone();
    switch(
        move || current.get(),
        move |selected, cx| {
            let value = value.clone();
            picker(cx, "Output type", &selected, types(), move |ty| {
                value.set(ty);
            })
        },
    )
}

fn value_type(value: &Value) -> ValueType {
    match value {
        Value::Boolean(_) => ValueType::Boolean,
        Value::Integer(_) => ValueType::Integer,
        Value::Text(_) => ValueType::Text,
    }
}

fn type_label(ty: ValueType) -> &'static str {
    match ty {
        ValueType::Boolean => "Boolean",
        ValueType::Integer => "Integer",
        ValueType::Text => "Text",
    }
}

fn default_value(ty: ValueType) -> Value {
    match ty {
        ValueType::Boolean => Value::Boolean(false),
        ValueType::Integer => Value::Integer(0),
        ValueType::Text => Value::Text(String::new()),
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::Boolean(value) => value.to_string(),
        Value::Integer(value) => value.to_string(),
        Value::Text(value) => value.clone(),
    }
}

fn parse_value(ty: ValueType, raw: &str) -> Option<Value> {
    match ty {
        ValueType::Boolean => raw
            .trim()
            .to_ascii_lowercase()
            .parse()
            .ok()
            .map(Value::Boolean),
        ValueType::Integer => raw.trim().parse().ok().map(Value::Integer),
        ValueType::Text => Some(Value::Text(raw.into())),
    }
}

fn input(label: &str, signal: Signal<String>) -> View {
    column().w_full().gap(4.).child(hint(label)).child(
        text_input(label, signal)
            .w_full()
            .h(30.)
            .px(7.)
            .rounded(5.)
            .bg(BACKGROUND),
    )
}

fn hint(title: impl Into<String>) -> View {
    text(title.into())
        .text_size(12.)
        .text_wrap(true)
        .text_color(MUTED)
}

fn heading(title: impl Into<String>) -> View {
    text(title.into())
        .text_size(17.)
        .text_wrap(true)
        .text_color(INK)
}

fn picker<T: Clone + PartialEq + 'static>(
    cx: &mut Context,
    label: &str,
    selected: &T,
    options: Vec<(String, T)>,
    choose: impl Fn(T) + 'static,
) -> View {
    let open = cx.state(false);
    let choose = Rc::new(choose);
    let title = options
        .iter()
        .find(|(_, value)| value == selected)
        .map_or_else(|| label.into(), |(name, _)| format!("{label} · {name}"));
    if options.len() > 10 {
        let open_picker = open.clone();
        let close = open.clone();
        let offset = cx.state(0.);
        return column()
            .child(control(title).on_click(move || {
                open_picker.set(true);
            }))
            .child(
                modal(label, open.clone())
                    .lazy()
                    .w(460.)
                    .p(14.)
                    .gap(9.)
                    .rounded(9.)
                    .bg(BACKGROUND)
                    .child(heading(label))
                    .child(
                        crate::list::scrolled(offset)
                            .h(235.)
                            .child(row().gap(6.).flex_wrap().children(options.into_iter().map(
                                |(label, value)| {
                                    let choose = choose.clone();
                                    let open = open.clone();
                                    control(label).on_click(move || {
                                        open.set(false);
                                        choose(value.clone());
                                    })
                                },
                            ))),
                    )
                    .child(control("Cancel").on_click(move || {
                        close.set(false);
                    })),
            );
    }
    let anchor = control(title);
    menu(label, open.clone(), anchor).children_vec(
        options
            .into_iter()
            .map(|(label, value)| {
                let choose = choose.clone();
                let close = open.clone();
                menu_item(label).on_click(move || {
                    close.set(false);
                    choose(value.clone());
                })
            })
            .collect(),
    )
}

/// The window's smoke check of the graph's keyboard path, on the real view:
/// add a step and name it, draw an arrow, delete, undo.
pub fn smoke_check(ui: &mut zgx::widgets::Ui, view: &zgx::compose::ViewHandle, shell: &crate::shell::view::Shell, editor: &Editor) {
    use zgx::input::{InputEvent, Key, Modifiers};
    let press = |ui: &mut zgx::widgets::Ui, key: Key, modifiers: Modifiers| {
        ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers, repeat: false });
        ui.dispatch(InputEvent::KeyUp { key, modifiers });
        ui.prepare_frame();
    };
    let ordinary = Modifiers::default();
    let primary = Modifiers { meta: cfg!(target_os = "macos"), control: !cfg!(target_os = "macos"), ..ordinary };
    let counts = |editor: &Editor| editor.definition.with(|d| (d.nodes.len(), d.nodes.values().map(|n| n.routes.len()).sum::<usize>()));
    shell.show_settings_page("Workflows");
    ui.prepare_frame();
    let graph = view.find("workflow-graph").expect("the Workflows page shows the graph");
    assert!(view.find("workflow-node-start").is_some(), "the start step is drawn");
    assert!(ui.input.focus(&ui.scene, Some(graph)), "the graph takes the keyboard");
    let centre = |ui: &zgx::widgets::Ui, id: &str| {
        let node = view.find(id).unwrap_or_else(|| panic!("{id} is drawn"));
        let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} shows"));
        (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.)
    };
    let primary_button = zgx::input::PointerButton::Primary;
    assert_eq!(counts(editor), (1, 0));
    assert!(!editor.view.minimap_shown(), "one step fits the pane: the overview is hidden");
    let seen = editor.view.camera().visible(editor.view.size());
    let size = editor.view.size();
    assert!((seen.2 / seen.3 - size.0 / size.1).abs() < 1e-3, "the visible rectangle has the pane's own shape");

    // The toolbar's Add step by pointer: the name is typed straight in, and adding and naming are two undo steps.
    let (ax, ay) = centre(ui, "workflow-tool-add");
    ui.dispatch(InputEvent::PointerMove { x: ax, y: ay });
    ui.dispatch(InputEvent::PointerDown { x: ax, y: ay, button: primary_button });
    ui.dispatch(InputEvent::PointerUp { x: ax, y: ay, button: primary_button });
    ui.prepare_frame();
    assert!(view.find("workflow-node-step-1-input").is_some(), "Add step opens the name");
    ui.dispatch(InputEvent::Text("Review".into()));
    press(ui, Key::Enter, ordinary);
    assert_eq!(editor.definition.with(|d| d.nodes["step-1"].label.clone()), "Review", "typing after Add step names the step");
    assert_eq!(editor.undo.get().len(), 2, "adding and naming are separate undo steps");
    press(ui, Key::Character("z".into()), primary);
    press(ui, Key::Character("z".into()), primary);
    assert_eq!(counts(editor), (1, 0));

    // A adds a step after the selected one and opens its name in the box.
    press(ui, Key::Character("a".into()), ordinary);
    assert_eq!(counts(editor), (2, 1), "A added a step and an arrow to it");
    assert!(view.find("workflow-node-step-1-input").is_some(), "its name is typed in its box");
    ui.dispatch(InputEvent::Text("Review".into()));
    press(ui, Key::Enter, ordinary);
    assert!(view.find("workflow-node-step-1-input").is_none(), "Enter keeps the name");
    assert_eq!(editor.definition.with(|d| d.nodes["step-1"].label.clone()), "Review");
    assert!(view.find("workflow-graph-problems").is_some());

    // C draws an arrow from the new step back to the start: arrows pick, Enter connects.
    press(ui, Key::Character("c".into()), ordinary);
    press(ui, Key::ArrowUp, ordinary);
    press(ui, Key::Enter, ordinary);
    assert_eq!(counts(editor), (2, 2), "C, an arrow key and Enter drew an arrow");
    assert!(view.find("workflow-tool-condition").is_some(), "the new arrow is selected, with its toolbar");

    // Delete removes the selected arrow, and undo brings it back.
    press(ui, Key::Delete, ordinary);
    assert_eq!(counts(editor), (2, 1), "Delete removed the arrow");
    press(ui, Key::Character("z".into()), primary);
    assert_eq!(counts(editor), (2, 2), "undo brought it back");
    let redo = Modifiers { shift: true, ..primary };
    press(ui, Key::Character("z".into()), redo);
    assert_eq!(counts(editor), (2, 1), "Shift+undo redoes the delete");
    assert!(view.find("workflow-redo").is_some(), "the Redo button is beside Undo");
    press(ui, Key::Character("z".into()), primary);
    assert_eq!(counts(editor), (2, 2), "and undo brings it back again");
    press(ui, Key::Character("z".into()), primary);
    press(ui, Key::Character("z".into()), primary);
    press(ui, Key::Character("z".into()), primary);
    assert_eq!(counts(editor), (1, 0), "undo goes back through every edit");

    // Dragging from a step's handle to another step connects them.
    press(ui, Key::Character("a".into()), ordinary);
    press(ui, Key::Enter, ordinary);
    editor.select_graph(Selection::Node("start".into()));
    press(ui, Key::Character("a".into()), ordinary);
    press(ui, Key::Enter, ordinary);
    assert_eq!(counts(editor), (3, 2), "two steps after the start");
    let before = counts(editor);
    let (hx, hy) = centre(ui, "workflow-handle");
    let (tx, ty) = centre(ui, "workflow-node-step-1");
    ui.dispatch(InputEvent::PointerMove { x: hx, y: hy });
    ui.dispatch(InputEvent::PointerDown { x: hx, y: hy, button: primary_button });
    ui.dispatch(InputEvent::PointerMove { x: hx + 20., y: hy + 20. });
    ui.dispatch(InputEvent::PointerMove { x: tx, y: ty });
    assert!(editor.drag.with_untracked(|d| d.as_ref().is_some_and(|d| d.moved && d.over.as_deref() == Some("step-1"))), "the line follows the pointer and finds the step under it");
    assert_eq!(counts(editor), before, "nothing is connected until the pointer lets go");
    ui.dispatch(InputEvent::PointerUp { x: tx, y: ty, button: primary_button });
    ui.prepare_frame();
    assert_eq!(counts(editor), (before.0, before.1 + 1), "dropping on a step connected them");
    assert!(editor.drag.with_untracked(Option::is_none));
    assert!(view.find("workflow-tool-condition").is_some(), "the new arrow is selected");
    // Dropping on nothing connects nothing and says so.
    editor.select_graph(Selection::Node("step-2".into()));
    ui.prepare_frame();
    let (hx, hy) = centre(ui, "workflow-handle");
    ui.dispatch(InputEvent::PointerMove { x: hx, y: hy });
    ui.dispatch(InputEvent::PointerDown { x: hx, y: hy, button: primary_button });
    ui.dispatch(InputEvent::PointerMove { x: hx + 400., y: hy + 300. });
    ui.dispatch(InputEvent::PointerUp { x: hx + 400., y: hy + 300., button: primary_button });
    ui.prepare_frame();
    assert_eq!(counts(editor), (before.0, before.1 + 1), "dropping on empty space connects nothing");
    assert!(editor.message.get().contains("Nothing was connected"), "and says so: {:?}", editor.message.get());
    // A press on the handle that never moves is a click: it starts connecting.
    ui.dispatch(InputEvent::PointerDown { x: hx, y: hy, button: primary_button });
    ui.dispatch(InputEvent::PointerUp { x: hx, y: hy, button: primary_button });
    ui.prepare_frame();
    assert!(matches!(editor.mode.get(), Mode::Connect { .. }), "a click on the handle starts connecting by key");
    press(ui, Key::Escape, ordinary);
    assert_eq!(editor.mode.get(), Mode::Idle, "Esc stops connecting");

    // A graph wider than the window is never clipped: it pans, zooms and fits.
    editor.view.reset();
    for _ in 0..12 {
        editor.apply(|draft| edit::add_after(draft, "step-2"));
    }
    ui.prepare_frame();
    let viewport = editor.view.size();
    assert!(viewport.0 > 0., "the viewport has a size");
    let content = editor.definition.with(graph::content_size);
    assert!(content.0 > viewport.0, "the graph ({content:?}) is wider than the window ({viewport:?})");
    // The last step is off to the side; selecting it brings it into view.
    let last = editor.definition.with(|d| d.nodes.keys().filter(|k| k.starts_with("step-")).max_by_key(|k| k[5..].parse::<u32>().unwrap_or(0)).cloned().unwrap());
    let rect = editor.definition.with(|d| graph::geometry(d).pos[&last]);
    editor.select_graph(Selection::Node(last.clone()));
    ui.prepare_frame();
    assert!(editor.view.camera().shows((rect.0, rect.1, graph::BOX_WIDTH, graph::BOX_HEIGHT), viewport), "the selection is kept in view");
    // The overview shows while part of the graph is out of view; pressing in it moves the view.
    assert!(editor.view.minimap_shown(), "the overview shows for a graph wider than the window");
    let before = editor.view.camera().pan;
    let mini = view.find("graph-view-minimap").expect("the overview is drawn");
    let mb = ui.scene.borrow().visible_bounds(mini).expect("the overview shows");
    let (mx, my) = (mb.x + 6., mb.y + mb.height / 2.);
    ui.dispatch(InputEvent::PointerMove { x: mx, y: my });
    ui.dispatch(InputEvent::PointerDown { x: mx, y: my, button: primary_button });
    ui.dispatch(InputEvent::PointerUp { x: mx, y: my, button: primary_button });
    ui.prepare_frame();
    assert!(editor.view.camera().pan.0 > before.0, "pressing the left of the overview moves the view left: {before:?} -> {:?}", editor.view.camera().pan);
    // F fits the whole graph.
    press(ui, Key::Character("f".into()), ordinary);
    let camera = editor.view.camera();
    assert!(camera.zoom < 1., "fit zooms out to show a graph wider than the window: {camera:?} {viewport:?} {content:?} {:?}", editor.mode.get());
    assert!(camera.shows((0., 0., content.0, content.1), viewport), "fit shows all of it: {camera:?}");
    assert!(!editor.view.minimap_shown(), "all of it in view: the overview is hidden");
    press(ui, Key::Character("0".into()), ordinary);
    assert!((editor.view.camera().zoom - 1.).abs() < 1e-3, "0 returns to 100%");
    // Dragging the background pans, and the wheel pans.
    editor.view.reset();
    ui.prepare_frame();
    let frame = view.find("workflow-diagram").expect("the graph frame");
    let bounds = ui.scene.borrow().visible_bounds(frame).expect("the frame shows");
    let (gx, gy) = (bounds.x + bounds.width - 12., bounds.y + bounds.height - 60.);
    ui.dispatch(InputEvent::PointerMove { x: gx, y: gy });
    ui.dispatch(InputEvent::PointerDown { x: gx, y: gy, button: primary_button });
    ui.dispatch(InputEvent::PointerMove { x: gx - 90., y: gy - 30. });
    ui.dispatch(InputEvent::PointerUp { x: gx - 90., y: gy - 30., button: primary_button });
    ui.prepare_frame();
    assert_eq!(editor.view.camera().pan, (-90., -30.), "dragging the background pans the graph");
    ui.dispatch(InputEvent::Scroll { x: gx, y: gy, delta_x: 40., delta_y: 0. });
    ui.prepare_frame();
    assert_eq!(editor.view.camera().pan.0, -130., "the wheel pans too");
    editor.view.reset();
    for _ in 0..40 {
        if counts(editor).0 == 1 {
            break;
        }
        press(ui, Key::Character("z".into()), primary);
    }
    assert_eq!(counts(editor).0, 1, "undo still unwinds the whole session");
    // A new action list or evaluation changes its own part of the inspector.
    editor.select(Selection::Node(editor.definition.with(|draft| draft.entry.clone())));
    ui.prepare_frame();
    let name = view.find("workflow-node-name").expect("the step's name field");
    editor.set_actions(vec![("Smoke action".into(), Revision { id: "smoke".into(), number: 1 })]);
    ui.prepare_frame();
    assert_eq!(view.find("workflow-node-name"), Some(name), "new actions keep the name field");
    editor.select(Selection::Preview);
    ui.prepare_frame();
    if let Some(evaluate) = view.find("workflow-preview-evaluate") {
        let entry = editor.definition.with(|draft| draft.entry.clone());
        editor.evaluate(&entry, 1);
        ui.prepare_frame();
        assert_eq!(view.find("workflow-preview-evaluate"), Some(evaluate), "an evaluation keeps the form");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zgx::input::{Key, Modifiers};

    #[test]
    fn a_draft_starts_over_only_when_what_it_started_from_changes() {
        let runtime = Runtime::new();
        let drafts = Drafts::new(&runtime);
        let name = drafts.seeded("name", "Step".to_owned());
        name.set("Half typed".into());
        assert_eq!(drafts.seeded("name", "Step".to_owned()).get(), "Half typed");
        assert_eq!(drafts.seeded("name", "Renamed".to_owned()).get(), "Renamed");
        drafts.clear();
        assert_eq!(drafts.text("name").get(), "");
    }

    #[test]
    fn save_reply_adopts_persisted_identity_without_reverting_intervening_edits() {
        let runtime = Runtime::new();
        let editor = Editor::in_runtime(&runtime);
        let submitted = editor.definition.get();
        editor.add_node();
        editor.title.set("Edited during save".into());

        let mut saved = submitted.clone();
        saved.revision = Revision {
            id: "catalog-id".into(),
            number: 2,
        };
        editor.accept_saved("Untitled workflow".into(), saved, submitted);

        let current = editor.definition.get();
        assert_eq!(current.nodes.len(), 2);
        assert_eq!(current.revision.id, "catalog-id");
        assert_eq!(current.revision.number, 2);
        assert_eq!(editor.title.get(), "Edited during save");

        editor.undo();
        let current = editor.definition.get();
        assert_eq!(current.nodes.len(), 1);
        assert_eq!(current.revision.id, "catalog-id");
        assert_eq!(current.revision.number, 2);
    }

    #[test]
    fn inserting_a_node_preserves_its_parent_route_condition_and_destination() {
        let runtime = Runtime::new();
        let editor = Editor::in_runtime(&runtime);
        let starter = tod_core::lifecycle::workflow::builtin::review_workflow();
        let old = starter.nodes["decision"]
            .routes
            .iter()
            .find(|route| route.id == "accept")
            .unwrap()
            .clone();
        editor.reset("Review and fix".into(), starter);

        editor.insert_node("decision", &old.id);
        let definition = editor.definition.get();
        let updated = definition.nodes["decision"]
            .routes
            .iter()
            .find(|route| route.id == old.id)
            .unwrap();
        assert_eq!(updated.when, old.when);
        assert_ne!(updated.to, old.to);
        let inserted = &definition.nodes[&updated.to];
        assert_eq!(inserted.routes[0].to, old.to);
        assert!(inserted.routes[0].when.is_none());
        assert!(validate(&definition).validate().is_ok());
    }

    fn press(editor: &Editor, key: Key) -> bool {
        editor.key(&key, Modifiers::default(), false)
    }

    fn letter(editor: &Editor, letter: &str) -> bool {
        press(editor, Key::Character(letter.into()))
    }

    fn selected_node(editor: &Editor) -> String {
        match editor.selection.get() {
            Selection::Node(id) => id,
            other => panic!("expected a node, got {other:?}"),
        }
    }

    #[test]
    fn the_keyboard_adds_names_connects_deletes_and_undoes() {
        let runtime = Runtime::new();
        let editor = Editor::in_runtime(&runtime);
        assert_eq!(selected_node(&editor), "start");

        // A adds a step after the selected one and opens its name.
        assert!(letter(&editor, "a"));
        let first = selected_node(&editor);
        assert_eq!(editor.mode.get(), Mode::Rename(first.clone()));
        editor.typed.set("Review".into());
        assert!(press(&editor, Key::Enter));
        assert_eq!(editor.mode.get(), Mode::Idle);
        let draft = editor.definition.get();
        assert_eq!(draft.nodes[&first].label, "Review");
        assert_eq!(draft.nodes["start"].routes[0].to, first);
        assert_eq!(editor.undo.get().len(), 2, "adding and naming are one step each");

        // A second step, then C draws an arrow back to the start with arrows
        // and Enter.
        assert!(letter(&editor, "a"));
        let second = selected_node(&editor);
        assert_ne!(second, first);
        editor.typed.set("Fix".into());
        press(&editor, Key::Enter);
        assert!(letter(&editor, "c"));
        assert!(matches!(editor.mode.get(), Mode::Connect { .. }));
        assert!(press(&editor, Key::ArrowUp), "the arrow moves the target");
        assert!(press(&editor, Key::ArrowUp));
        let Mode::Connect { from, target } = editor.mode.get() else {
            panic!("still connecting")
        };
        assert_eq!((from.as_str(), target.as_str()), (second.as_str(), "start"));
        assert!(press(&editor, Key::Enter));
        assert_eq!(editor.mode.get(), Mode::Idle);
        let draft = editor.definition.get();
        assert_eq!(draft.nodes[&second].routes[0].to, "start");
        assert!(matches!(editor.selection.get(), Selection::Route { .. }), "the new arrow is selected");

        // Escape steps from the arrow to its step; Delete removes the step and
        // its arrows.
        assert!(press(&editor, Key::Escape));
        assert_eq!(selected_node(&editor), second);
        assert!(press(&editor, Key::Delete));
        let draft = editor.definition.get();
        assert!(!draft.nodes.contains_key(&second));
        assert!(draft.nodes.values().all(|node| node.routes.iter().all(|r| r.to != second)));

        // Undo, by key, brings the step and its arrow back, one edit at a time.
        let undo = Modifiers {
            meta: cfg!(target_os = "macos"),
            control: !cfg!(target_os = "macos"),
            ..Modifiers::default()
        };
        assert!(editor.key(&Key::Character("z".into()), undo, false));
        let draft = editor.definition.get();
        assert!(draft.nodes.contains_key(&second));
        assert_eq!(draft.nodes[&second].routes[0].to, "start");
        assert!(editor.key(&Key::Character("z".into()), undo, false));
        assert_eq!(editor.definition.with(|d| d.nodes[&second].routes.len()), 0);

        // Redo (Shift+undo) replays them in order; a new edit ends the chain.
        let redo = Modifiers { shift: true, ..undo };
        assert!(editor.key(&Key::Character("z".into()), redo, false));
        assert_eq!(editor.definition.with(|d| d.nodes[&second].routes.len()), 1);
        assert!(editor.key(&Key::Character("z".into()), redo, false));
        assert!(!editor.definition.with(|d| d.nodes.contains_key(&second)));
        assert!(editor.redo.get().is_empty(), "nothing is left to redo");
        assert!(editor.key(&Key::Character("z".into()), undo, false));
        assert_eq!(editor.redo.get().len(), 1);
        editor.change(|draft| draft.nodes.get_mut("start").unwrap().label = "Begin".into());
        assert!(editor.redo.get().is_empty(), "a new edit clears redo");
        assert!(editor.key(&Key::Character("y".into()), Modifiers { control: true, ..Modifiers::default() }, false) || cfg!(target_os = "macos"));
    }

    #[test]
    fn escape_leaves_a_name_as_it_was_and_an_empty_name_is_refused() {
        let runtime = Runtime::new();
        let editor = Editor::in_runtime(&runtime);
        press(&editor, Key::Enter);
        assert_eq!(editor.mode.get(), Mode::Rename("start".into()));
        assert_eq!(editor.typed.get(), "Start");
        editor.typed.set("Other".into());
        press(&editor, Key::Escape);
        assert_eq!(editor.definition.with(|d| d.nodes["start"].label.clone()), "Start");
        assert!(editor.undo.get().is_empty());
        press(&editor, Key::Enter);
        editor.typed.set("  ".into());
        press(&editor, Key::Enter);
        assert_eq!(editor.mode.get(), Mode::Rename("start".into()), "stays to be fixed");
        assert_eq!(editor.message.get(), "A step needs a name.");
    }

    #[test]
    fn a_condition_is_typed_on_its_arrow() {
        let runtime = Runtime::new();
        let editor = Editor::in_runtime(&runtime);
        let starter = tod_core::lifecycle::workflow::builtin::review_workflow();
        let (from, route) = starter
            .nodes
            .iter()
            .flat_map(|(id, node)| node.routes.iter().map(move |r| (id.clone(), r.clone())))
            .find(|(_, r)| r.when.as_ref().is_some_and(|c| edit::editable_inline(&starter, c)))
            .map(|(id, r)| (id, r.id))
            .expect("the review workflow has a condition that reads as one line");
        editor.reset("Review and fix".into(), starter.clone());
        editor.select(Selection::Route { from: from.clone(), route: route.clone() });

        press(&editor, Key::Enter);
        assert!(matches!(editor.mode.get(), Mode::Condition { .. }));
        let shown = editor.typed.get();
        // Keeping what the graph shows changes nothing.
        press(&editor, Key::Enter);
        assert_eq!(editor.definition.get(), starter);
        assert!(editor.undo.get().is_empty());

        // A condition the workflow cannot read stays open, with the reason.
        press(&editor, Key::Enter);
        editor.typed.set("nonsense".into());
        press(&editor, Key::Enter);
        assert!(matches!(editor.mode.get(), Mode::Condition { .. }));
        assert!(!editor.message.get().is_empty());
        editor.typed.set(shown);
        press(&editor, Key::Enter);
        assert_eq!(editor.mode.get(), Mode::Idle);

        // O makes it the otherwise route, and back to a condition: one step each.
        let others = starter.nodes[&from].routes.iter().any(|r| r.id != route && r.when.is_none());
        letter(&editor, "o");
        if others {
            assert!(!editor.message.get().is_empty(), "one otherwise route per step");
        } else {
            assert!(editor.definition.with(|d| d.nodes[&from].routes.iter().find(|r| r.id == route).unwrap().when.is_none()));
            assert_eq!(editor.undo.get().len(), 1);
        }
    }

    #[test]
    fn publishing_is_refused_with_the_reason_and_the_selection_goes_to_it() {
        let runtime = Runtime::new();
        let editor = Editor::in_runtime(&runtime);
        editor.title.set("Draft".into());
        letter(&editor, "a");
        press(&editor, Key::Enter);
        editor.select(Selection::Node("start".into()));
        let sent = Rc::new(std::cell::Cell::new(0));
        let counter = sent.clone();
        let dispatch: Dispatch = Rc::new(move |_| counter.set(counter.get() + 1));
        editor.submit(true, &dispatch);
        assert_eq!(sent.get(), 0, "nothing was sent");
        assert!(editor.message.get().starts_with("Not published: "), "{}", editor.message.get());
        assert!(matches!(editor.selection.get(), Selection::Node(id) if id != "start"), "the selection is on the step that needs a way out");
        // A draft may be saved while it has problems.
        editor.submit(false, &dispatch);
        assert_eq!(sent.get(), 1);
    }

    #[test]
    fn every_builtin_workflow_has_no_problems_to_publish() {
        for definition in [
            tod_core::lifecycle::workflow::builtin::review_workflow(),
            tod_core::lifecycle::workflow::builtin::default_template(),
            tod_core::lifecycle::workflow::builtin::automated_default(),
        ] {
            assert_eq!(edit::problems(&definition), Vec::new());
        }
    }
}
