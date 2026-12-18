use super::model::{Chip, Column, Config, Item, Row, RowKey, visible_outline};
use super::{Collection, Panel, SavedCollection, Slot, panel_view};
use std::{cell::{Cell, RefCell}, collections::BTreeSet, rc::Rc, sync::Arc};
use tod_palette::{Context, Kind};
use tod_store::outline::types::FlatNodeRow;
use zgx::{compose::prelude::*, reactive::Signal, semantics::Live};
use zgx_desktop::WindowContext;

pub(crate) struct OutlineData {
    name: String,
    rows: Vec<Row>,
    collapsed: BTreeSet<RowKey>,
}

impl OutlineData {
    pub fn new(name: String) -> Self {
        Self {
            name,
            rows: Vec::new(),
            collapsed: BTreeSet::new(),
        }
    }

    pub fn push(&mut self, row: FlatNodeRow, kind: Kind) {
        let item = item_of(&row, kind, None);
        let id = item.id.clone();
        let key = RowKey::item(id);
        if row.collapsed && row.has_children {
            self.collapsed.insert(key.clone());
        }
        self.rows.push(Row {
            key,
            name: row.node.title.clone(),
            count: None,
            item: Some(item),
            depth: row.depth,
            expandable: row.has_children,
        });
    }
}

/// The collection item for one outline node. A node with no parent of its own
/// sits under `root`, the saved outline it was placed in.
pub(crate) fn item_of(row: &FlatNodeRow, kind: Kind, root: Option<&Arc<str>>) -> Item {
    let detail = match &row.ticket_id {
        Some(ticket) => format!("{} · {ticket}", row.node.slug),
        None => row.node.slug.clone(),
    };
    Item {
        id: row.node.id.to_string().into(),
        name: row.node.title.clone().into(),
        kind: kind.label(),
        status: "",
        phase: row.lifecycle.clone().unwrap_or_default().into(),
        tags: row.tags.clone().into(),
        cost: None,
        parent: row.parent_id.map(|id| id.to_string().into()).or_else(|| root.cloned()),
        detail: Some(detail.into()),
    }
}

/// The collection item for a saved outline itself.
pub(crate) fn outline_item(id: &str, title: &str, slug: &str) -> Item {
    Item {
        id: id.into(),
        name: title.into(),
        kind: "Outline",
        status: "",
        phase: "".into(),
        tags: Arc::from([]),
        cost: None,
        parent: None,
        detail: Some(slug.into()),
    }
}

#[derive(Clone, PartialEq)]
enum State {
    Empty,
    Loading(String),
    Ready,
    Error(String),
}

#[derive(Clone)]
pub(crate) struct OutlinePanel {
    collection: Collection,
    request: Rc<Cell<u64>>,
    state: Signal<State>,
    rows: Signal<Arc<[Row]>>,
}

impl OutlinePanel {
    pub fn new(cx: &WindowContext) -> Self {
        let panel = cx.ui.signal(Panel::new(None));
        let rows = cx.ui.signal(Arc::from([]));
        let saved = Rc::new(SavedCollection {
            selections: cx.ui.signal(Default::default()),
            decisions: cx.ui.signal(Vec::new()),
            items: cx.ui.signal(Rc::from([])),
            answerer: None,
            decision_error: cx.ui.signal(String::new()),
            correcting: cx.ui.signal(None),
            correction_text: cx.ui.signal(String::new()),
            tasks: cx.tasks.clone(),
            configs: cx.ui.signal(super::model::Configs { collections: vec![Config {
                id: String::new(),
                name: String::new(),
                chips: vec![Chip::Show(vec![Column::Kind, Column::Phase, Column::Tags])],
            }] }),
            layout: Default::default(),
            pick_source: Default::default(),
            path: None,
            panels: RefCell::new([(Slot(0), panel.clone())].into()),
            discuss: Default::default(),
            runtime: cx.ui.runtime.clone(),
        });
        Self {
            collection: Collection {
                slot: Slot(0),
                saved,
                panel,
                draft: cx.ui.signal(String::new()),
                completion: cx.ui.signal(None),
                choice: cx.ui.signal(None),
                offset: cx.ui.signal(0.),
                list_focused: cx.ui.signal(false),
                focus: Default::default(),
                outline: Some(rows.clone()),
            },
            request: Default::default(),
            state: cx.ui.signal(State::Empty),
            rows,
        }
    }

    pub fn begin(&self, title: String) -> u64 {
        let request = self.request.get().wrapping_add(1);
        self.request.set(request);
        self.state.set(State::Loading(title));
        request
    }

    pub fn finish(&self, request: u64, result: Result<OutlineData, String>) -> bool {
        if self.request.get() != request {
            return false;
        }
        let outline = match result {
            Ok(outline) => outline,
            Err(error) => {
                self.state.set(State::Error(error));
                return false;
            }
        };
        let mut panel = Panel::new(
            visible_outline(&outline.rows, &outline.collapsed)
                .first()
                .map(|row| row.key.clone()),
        );
        panel.collapsed = outline.collapsed;
        self.collection.saved.runtime.batch(|| {
            self.collection.saved.configs.update(|configs| {
                if let Some(config) = configs.collections.first_mut() {
                    config.name = outline.name;
                }
            });
            self.rows.set(outline.rows.into());
            self.collection.panel.set(panel);
            self.collection.offset.set(0.);
            self.state.set(State::Ready);
        });
        true
    }

    pub fn ready(&self) -> bool {
        self.state.with(|state| *state == State::Ready)
    }

    pub fn focus(&self) {
        self.collection.focus(|focus| focus.list.as_ref());
    }

    pub fn focused_item(&self) -> Option<String> {
        self.palette_context()?.focused
    }

    pub fn palette_context(&self) -> Option<Context> {
        if !self.ready() {
            return None;
        }
        let item_id = |key: &RowKey| match key {
            RowKey::Item(id) => Some(id.to_string()),
            RowKey::Group(_) => None,
        };
        Some(self.collection.panel.with(|panel| {
            Context {
                focused: panel.cursor.as_ref().and_then(item_id),
                selected: panel.marked.iter().filter_map(item_id).collect(),
                scope: Some(self.collection.config().name),
            }
        }))
    }

    pub fn view(&self, _cx: &mut WindowContext) -> View {
        let message = self.state.clone();
        let body = self.state.clone();
        column()
            .id("saved-outline")
            .w_full()
            .h_full()
            .gap(8.)
            .child(switch_or_none(
                move || message.get(),
                |state, _| {
                    let message = match state {
                        State::Empty => "Open a saved outline from the command palette.".into(),
                        State::Loading(title) => format!("Opening {title}…"),
                        State::Error(error) => error,
                        State::Ready => return None,
                    };
                    Some(text(message).p(12.).text_wrap(true).live(Live::Polite))
                },
            ))
            .child(
                panel_view(self.collection.clone(), Default::default()).reactive_style(
                    move || {
                        if body.with(|state| *state == State::Ready) {
                            Styles::new()
                        } else {
                            Styles::new().hidden()
                        }
                    },
                ),
            )
    }
}
