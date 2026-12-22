use super::model::{Chip, Column, Config, Row, RowKey, visible_outline};
use super::{Collection, Panel, SavedCollection, Slot, panel_view};
use std::{cell::{Cell, RefCell}, collections::BTreeSet, rc::Rc, sync::Arc};
use tod_palette::{Context, Kind};
use tod_store::outline::{DisplayTitle as _, types::FlatNodeRow};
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
        let item = tod_core::collection::item_of(&row, kind.label(), None);
        let id = item.id.clone();
        let key = RowKey::item(id);
        if row.collapsed && row.has_children {
            self.collapsed.insert(key.clone());
        }
        self.rows.push(Row {
            key,
            name: row.display_title(),
            count: None,
            item: Some(item),
            depth: row.depth,
            expandable: row.has_children,
            qualifier: None,
        });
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
            reveal_links: Default::default(),
            stuck: super::stuck::Stuck::new(&cx.ui.runtime),
            correcting: cx.ui.signal(None),
            correction_text: cx.ui.signal(String::new()),
            tasks: cx.tasks.clone(),
            clock: cx.ui.signal(0),
            configs: cx.ui.signal(super::model::Configs { collections: vec![Config {
                id: String::new(),
                name: String::new(),
                chips: vec![Chip::Show(vec![Column::Kind, Column::Phase, Column::Tags])],
            }] }),
            layout: Default::default(),
            set_width: Default::default(),
            pick_source: Default::default(),
            unsaved: cx.ui.signal(Default::default()),
            next_unsaved: Cell::new(0),
            recorder: Default::default(),
            bind: Default::default(),
            open_beside: Default::default(),
            pick_collection: Default::default(),
            guard: Default::default(),
            writer: None,
            panels: RefCell::new([(Slot(0), panel.clone())].into()),
            discuss: Default::default(),
            chat_mark: Default::default(),
            extras: super::inspect_more::Extras::new(&cx.ui.runtime, cx.tasks.clone(), None),
            improve: Default::default(),
            follow_chat: Default::default(),
            notices: Default::default(),
            incidents: Default::default(),
            runner: Default::default(),
            designer: Default::default(),
            problem: Default::default(),
            setup: Default::default(),
            in_setup: Default::default(),
            open_link: Default::default(),
            suggestions: Default::default(),
            open_work: Default::default(),
            pull_requests: Default::default(),
            confusing: Default::default(),
            generated: Default::default(),
            guidance: Default::default(),
            editor: Default::default(),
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
                viewport: cx.ui.signal(super::INITIAL_LIST_HEIGHT),
                strip_offset: cx.ui.signal(0.),
                live_widths: cx.ui.signal(Default::default()),
                name_draft: cx.ui.signal(String::new()),
                add_draft: cx.ui.signal(String::new()),
                add_index: cx.ui.signal(0),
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
        let item_id = |key: &RowKey| key.item_id().map(|id| id.to_string());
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
