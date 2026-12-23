mod blockers;
pub(crate) mod designer;
pub(crate) mod improve;
pub(crate) mod incidents;
pub(crate) mod notices;
pub(crate) mod confusing;
pub(crate) mod generated;
pub(crate) mod guidance;
pub(crate) mod open_work;
pub(crate) mod runner;
pub(crate) mod shepherd;
mod completion;
pub(crate) mod draft;
pub(crate) mod outline_edit;
pub(crate) mod pull_requests;
pub(super) mod decision;
mod inspect_more;
pub(crate) mod stuck;
pub(crate) mod suggestions;
mod work;
pub(crate) use work::WorkStore;
pub(crate) use inspect_more::{InspectorStore, Job, LinkRequest, Taxonomy};
mod inspector;
#[cfg(feature = "live")]
mod model;
#[cfg(feature = "live")]
mod outline;

use completion::{Choice, Completion, Draft, Edit, Stage};
use model::{Chip, Column, Config, Row, RowKey};
pub(super) use model::Item;
pub(crate) use model::palette_kind;
#[cfg(feature = "live")]
pub(super) use outline::{OutlineData, OutlinePanel};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    io,
    rc::Rc,
    sync::Arc,
};
use zgx::{
    compose::{NodeHandle, ViewHandle, prelude::*},
    input::{EventContext, EventPhase, InputEvent, Key, Modifiers, PointerButton},
    reactive::{Runtime, Signal},
    semantics::Live,
};
use crate::shell::{layout::Layout, selection::Selections};
use zgx_desktop::WindowContext;

const ROW_HEIGHT: f32 = 30.;
/// What a pane's list is until it has been laid out: nine rows.
const INITIAL_LIST_HEIGHT: f32 = 9. * ROW_HEIGHT;
/// The chip strip's height cap, in rows of chips, before it scrolls.
const STRIP_ROWS: f32 = 4.;
const CHIP_ROW_HEIGHT: f32 = 27.;
/// What an unsaved collection is called in its header.
pub(crate) const UNSAVED: &str = "<unsaved>";

/// The shipped collection the status bar's agents count opens.
pub const RUNNING_SESSIONS: &str = "running-sessions";
const SAVE_FAILED: &str = "Could not save config. ";
const MUTED: zgx::theme::ColorToken = zgx::theme::tok::TEXT_SECONDARY;
const CONTROL: zgx::theme::ColorToken = zgx::theme::tok::BUTTON_BG;
const CURSOR: zgx::theme::ColorToken = zgx::theme::tok::SELECTION_ITEM;
pub(crate) const ID: &str = "design-work";

#[derive(Clone, PartialEq)]
struct Panel {
    open: bool,
    chip: usize,
    edit: Option<ChipEdit>,
    cursor: Option<RowKey>,
    range: Option<(usize, BTreeSet<RowKey>)>,
    marked: BTreeSet<RowKey>,
    collapsed: BTreeSet<RowKey>,
    error: String,
    /// A name being asked for, or a deletion being confirmed, in the widget.
    dialog: Option<Dialog>,
}

/// What the config widget is asking (REQ-COLLECTION-02).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialog {
    /// Name an unsaved collection to save it.
    Save,
    /// Save the definition under a new name and bind this panel to it.
    Copy,
    Rename,
    Delete,
}

impl Panel {
    fn new(cursor: Option<RowKey>) -> Self {
        Self {
            cursor,
            open: false,
            chip: 0,
            edit: None,
            range: None,
            marked: BTreeSet::new(),
            collapsed: BTreeSet::new(),
            error: String::new(),
            dialog: None,
        }
    }
}

#[derive(Clone, PartialEq)]
struct ChipEdit {
    index: Option<usize>, // None adds a chip.
    base: Config,
}

/// The shell slot a pane or inspector is in: names its elements.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct Slot(pub crate::shell::layout::SlotId);

impl Slot {
    fn id(self, name: &str) -> String {
        format!("s{}-{name}", self.0)
    }
}

const CONFIG_CHANGED: &str =
    "The saved config changed in the other panel. Press Escape to review it.";

/// Records a decision's answer in the data root, off the UI thread.
pub(super) type Answerer =
    Rc<dyn Fn(String, decision::Given) -> tokio::task::JoinHandle<Result<(), String>>>;

/// The state of an item's conversations, by the item's id.
type ChatMark = Rc<dyn Fn(&str) -> Option<tod_core::chat::Mark>>;

pub(crate) struct SavedCollection {
    /// What each slot selected; inspectors show items from it by their links.
    selections: Signal<Selections>,
    /// Every decision, shared by each place that shows one.
    decisions: Signal<Vec<decision::Decision>>,
    /// Every item, shared by both collection slots. Replaced when the data changes.
    items: Signal<Rc<[Item]>>,
    /// Records an answer in the data root (decision id, 1-based option). None when writes are only recorded (the smoke test).
    answerer: Option<Answerer>,
    /// Why the last answer was not recorded.
    decision_error: Signal<String>,
    /// An item whose inspector should scroll to its links when it opens
    /// (undoing a link change goes there). Taken by the section that shows them.
    reveal_links: RefCell<Option<String>>,
    /// Credentials asked for and plan steps handed back (`stuck`).
    stuck: stuck::Stuck,
    /// The answered decision whose correction is being written, and the words.
    correcting: Signal<Option<String>>,
    correction_text: Signal<String>,
    tasks: zgx_desktop::TaskSpawner,
    /// The wall clock in milliseconds, advanced once a second while a listed
    /// item has a running time (an agent session): the Running cells read it,
    /// so they advance with no read of the data root.
    clock: Signal<i64>,
    /// Every saved collection; each pane shows the one its slot names.
    configs: Signal<model::Configs>,
    /// Collections nobody has saved (`<unsaved>`), by their working id: a
    /// panel's new collection, or one whose saved definition was deleted. They
    /// live as long as the window.
    unsaved: Signal<BTreeMap<String, Config>>,
    next_unsaved: Cell<u32>,
    /// Saves a collection the user changed (the data root's `saved_views`);
    /// none when nothing can be saved.
    writer: Option<Writer>,
    /// Where the user's own actions go so ⌘Z undoes them.
    recorder: shepherd::Recorder,
    /// Binds a slot's panel to a collection by id (the window's layout).
    bind: RefCell<Option<Rc<dyn Fn(crate::shell::layout::SlotId, String)>>>,
    /// Opens a new `<unsaved>` collection with these chips in another slot
    /// than the given one (Create from selection); false when it could not.
    open_beside: RefCell<Option<Rc<dyn Fn(crate::shell::layout::SlotId, Vec<Chip>) -> bool>>>,
    /// Asks what to do with an `<unsaved>` collection before its panel is
    /// replaced (the window's Save, Discard, Cancel): runs the step at once
    /// when there is nothing to ask.
    guard: RefCell<Option<Guard>>,
    /// The window's layout, once attached: which collection each slot shows,
    /// and each Resolve blockers or Shepherd slot's source.
    layout: Rc<RefCell<Option<LayoutOf>>>,
    /// Saves a column's width in a slot's collection panel, as one undoable
    /// step of the window's layout: column widths are the slot's.
    set_width: RefCell<Option<Rc<dyn Fn(crate::shell::layout::SlotId, Column, f32)>>>,
    /// Opens the window's source menu for a slot.
    pick_source: RefCell<Option<Rc<dyn Fn(crate::shell::layout::SlotId)>>>,
    /// Opens the window's Open collection menu for a slot.
    pick_collection: RefCell<Option<Rc<dyn Fn(crate::shell::layout::SlotId)>>>,
    /// Each pane's state, by slot; panes are made when a slot first shows one.
    panels: RefCell<BTreeMap<Slot, Signal<Panel>>>,
    /// Opens a conversation about an item (`Discuss`), once the shell gives it.
    discuss: RefCell<Option<Rc<dyn Fn(&str)>>>,
    /// An item's conversation bubble, once the shell gives it. Reading it follows the item.
    chat_mark: RefCell<Option<ChatMark>>,
    /// What the inspector adds: typed relationships, tag editing, history.
    extras: Rc<inspect_more::Extras>,
    /// What the data root does for self-improvement, and how a line that names
    /// a conversation opens it (`improve`).
    improve: RefCell<Option<Rc<improve::Ops>>>,
    follow_chat: RefCell<Option<Rc<dyn Fn(improve::ChatLink)>>>,
    /// The notices the status bar lists and the inspector's mute row (`notices`).
    notices: RefCell<Option<notices::Shared>>,
    /// The open incidents: the status bar's count, their panel, a parked task's line (`incidents`).
    incidents: RefCell<Option<incidents::Shared>>,
    /// A task's runner actions: the inspector's section, a row's menu and the
    /// palette's commands (`runner`).
    runner: RefCell<Option<runner::Shared>>,
    /// The visual designer, under a task's own obligations (`designer`).
    designer: RefCell<Option<designer::Shared>>,
    /// The Shepherd's problems, for the inspector of a lesson that is one.
    problem: RefCell<Option<shepherd::Shared>>,
    /// A task's Setup section (`crate::task_setup`), once a data root is behind it.
    setup: RefCell<Option<SetupSection>>,
    /// Focus is in Setup, whose controls take their own keys.
    in_setup: std::cell::Cell<bool>,
    /// Where a link inside an inspector opens (the shell's: the floating inspector
    /// and a pinned one need it); false when it left the link to `select`.
    open_link: RefCell<Option<Rc<dyn Fn(crate::shell::layout::SlotId, &str) -> bool>>>,
    /// A task's suggestions, and what opens its shell, editor and code.
    suggestions: RefCell<Option<Rc<suggestions::Shared>>>,
    open_work: open_work::Hook,
    /// A task's pull requests.
    pull_requests: RefCell<Option<Rc<pull_requests::Shared>>>,
    /// Flags the words of a request that are confusing.
    confusing: confusing::Hook,
    /// A generated list: how it stands, and refreshing it.
    generated: generated::Hook,
    /// A task's guidance.
    guidance: guidance::Hook,
    /// Creates, renames, moves and deletes items (`outline_edit`).
    editor: RefCell<Option<Rc<outline_edit::Editor>>>,
    runtime: Runtime,
}

/// Makes a task's Setup section: given what makes an element id of the slot's,
/// the task, and a signal that moves whenever the data does.
pub(crate) type SetupSection = Rc<dyn Fn(Rc<dyn Fn(&str) -> String>, uuid::Uuid, Signal<u64>) -> View>;

/// Runs `then` once the unsaved collections in `slots` are dealt with.
pub(crate) type Guard = Rc<dyn Fn(Vec<crate::shell::layout::SlotId>, Rc<dyn Fn()>)>;

/// What the data root said, once it changed: every item and the decisions
/// waiting on the user.
pub(super) type Loaded = (Vec<Item>, Vec<decision::Decision>);

/// Follows the data root: a message on `events` for each change, then `load`
/// reads everything again off the UI thread.
pub(super) struct Refresh {
    pub events: tokio::sync::mpsc::UnboundedReceiver<Result<(), String>>,
    pub load: Rc<dyn Fn() -> tokio::task::JoinHandle<Result<Loaded, String>>>,
}

const REFRESH_FAILED: &str = "Could not refresh from the data. ";

/// The wall clock in milliseconds.
fn wall_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

impl SavedCollection {
    /// Advances [`Self::clock`] once a second while any listed item has a
    /// running time. It reads no storage and holds nothing but two signals,
    /// so it never blocks the UI thread and ends with the window.
    fn run_clock(&self) {
        let (clock, items) = (self.clock.clone(), self.items.clone());
        clock.set(wall_ms());
        self.tasks.spawn(async move {
            loop {
                zgx::timer::sleep(std::time::Duration::from_secs(1)).await;
                if items.with(|items| items.iter().any(|item| item.session.is_some())) {
                    clock.set(wall_ms());
                }
            }
        });
    }

    /// Show `item`'s activity: the Activity collection narrowed to it, as an
    /// `<unsaved>` collection in another slot. Why it could not is shown in
    /// the inspector.
    fn open_activity(&self, slot: Slot, item: &str) {
        let chips = match self.configs.with(|configs| inspect_more::activity_chips(configs, item)) {
            Ok(chips) => chips,
            Err(error) => {
                self.extras.error.set(error);
                return;
            }
        };
        let open = self.open_beside.borrow().clone();
        match open {
            Some(open) if open(slot.0, chips) => {
                self.extras.error.set(String::new());
            }
            Some(_) => {
                self.extras.error.set("Could not open the item's activity in another slot.".into());
            }
            None => {
                self.extras.error.set("This window cannot open another slot for the item's activity.".into());
            }
        }
    }

    /// The id of the collection `slot` shows: its panel's, else (no layout
    /// yet) the first saved one.
    fn config_id_of(&self, slot: Slot) -> String {
        let named = self.layout.borrow().as_ref().and_then(|layout| match layout().panel(slot.0) {
            Some(crate::shell::layout::Panel::Collection(id)) => Some(id.clone()),
            _ => None,
        });
        named.unwrap_or_else(|| self.configs.with(|c| c.collections.first().map(|c| c.id.clone()).unwrap_or_default()))
    }

    /// The collection `id`: a saved one, else an unsaved one.
    fn config_of(&self, id: &str) -> Option<Config> {
        self.configs
            .with(|configs| configs.get(id).cloned())
            .or_else(|| self.unsaved.with(|unsaved| unsaved.get(id).cloned()))
    }

    fn is_unsaved(&self, id: &str) -> bool {
        self.unsaved.with(|unsaved| unsaved.contains_key(id))
    }

    /// Every slot with a collection pane that shows collection `id`.
    fn slots_showing(&self, id: &str) -> Vec<Slot> {
        self.panels.borrow().keys().copied().filter(|slot| self.config_id_of(*slot) == id).collect()
    }

    /// Show collection `id` in `slot`.
    fn bind_slot(&self, slot: Slot, id: &str) -> Result<(), String> {
        let bind = self.bind.borrow().clone();
        match bind {
            Some(bind) => {
                bind(slot.0, id.to_string());
                Ok(())
            }
            None => Err("This window cannot change which collection a panel shows.".into()),
        }
    }

    /// A working id no collection has.
    fn fresh_unsaved_id(&self) -> String {
        loop {
            let n = self.next_unsaved.get() + 1;
            self.next_unsaved.set(n);
            let id = format!("unsaved-{n}");
            if self.config_of(&id).is_none() {
                return id;
            }
        }
    }

    /// The id a saved collection named `name` gets: its name as a slug, made unique.
    fn id_for(&self, name: &str) -> String {
        let slug: String = name
            .trim()
            .to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let base = if slug.is_empty() { "collection".to_string() } else { slug };
        let mut id = base.clone();
        let mut n = 1;
        while self.config_of(&id).is_some() {
            n += 1;
            id = format!("{base}-{n}");
        }
        id
    }

    /// Whether a saved collection already has `name` (not counting `except`).
    fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        self.configs.with(|configs| {
            configs
                .collections
                .iter()
                .any(|c| c.name.trim().eq_ignore_ascii_case(name.trim()) && Some(c.id.as_str()) != except)
        })
    }

    fn record(&self, action: crate::shell::layout::Action) {
        if let Some(record) = self.recorder.borrow().clone() {
            record(action);
        }
    }

    /// The source a Resolve blockers or Shepherd slot takes its tasks from.
    fn source_of(&self, slot: Slot) -> Option<Config> {
        let id = self.layout.borrow().as_ref().and_then(|layout| layout().source(slot.0).map(str::to_string))?;
        self.config_of(&id)
    }

    /// The rows `config` makes of every item, the typed links between them
    /// known to a Relationship criterion.
    fn rows(&self, config: &Config, collapsed: &BTreeSet<RowKey>) -> Vec<Row> {
        let taxonomy = self.extras.taxonomy.get();
        model::rows_in(&self.items.get(), &taxonomy.links, config, collapsed)
    }

    /// The items whose name, type, tags or detail contain every word of
    /// `query`, by name; at most `limit`. Nothing for an empty query.
    fn search(&self, query: &str, limit: usize) -> Vec<Item> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<Item> = self
            .items
            .with(|items| {
                items
                    .iter()
                    .filter(|item| !model::ACTIVITY_KINDS.contains(&item.kind))
                    .filter(|item| {
                        let haystack = format!(
                            "{} {} {} {}",
                            item.name,
                            item.kind,
                            item.tags.join(" "),
                            item.detail.as_deref().unwrap_or("")
                        )
                        .to_lowercase();
                        words.iter().all(|word| haystack.contains(word))
                    })
                    .cloned()
                    .collect()
            });
        found.sort_by(|a, b| a.name.cmp(&b.name));
        found.truncate(limit);
        found
    }

    fn discuss_hook(&self) -> Option<Rc<dyn Fn(&str)>> {
        self.discuss.borrow().clone()
    }

    /// Show what the data root holds now. Open items, cursors and folds stay
    /// where they are; an open item is replaced by its new state, or closed
    /// if it is gone. A decision answered here stays shown as answered.
    fn reload(&self, items: Vec<Item>, mut decisions: Vec<decision::Decision>) {
        let items: Rc<[Item]> = items.into();
        let find = |id: &str| items.iter().find(|item| item.id.as_ref() == id).cloned();
        for panel in self.panes() {
            panel.update(|panel| {
                if let Some(id) = panel.cursor.as_ref().and_then(RowKey::item_id)
                    && find(id).is_none()
                {
                    panel.cursor = None;
                }
            });
        }
        self.decisions.update(|current| {
            for kept in current.drain(..) {
                if (kept.answer.is_some() || kept.text.is_some()) && !decisions.iter().any(|d| d.id == kept.id) {
                    decisions.push(kept);
                }
            }
            *current = decisions;
        });
        self.items.update(|current| *current = items.clone());
        // Links, tag effects and histories may have changed with the data.
        self.extras.refresh();
    }

    fn panes(&self) -> Vec<Signal<Panel>> {
        self.panels.borrow().values().cloned().collect()
    }

    /// A link inside the inspector in `slot` (REQ-FOLLOW-01).
    fn open_link(&self, slot: Slot, id: &str) {
        let hook = self.open_link.borrow().clone();
        if !hook.is_some_and(|hook| hook(slot.0, id)) {
            self.select(slot, id);
        }
    }

    fn select(&self, slot: Slot, id: &str) {
        let layout = self.layout.borrow().as_ref().map(|layout| layout());
        self.selections.update(|selections| match &layout {
            Some(layout) => selections.select_in(layout, slot.0, id),
            None => selections.select(slot.0, id),
        });
    }

    fn refresh_error(&self, message: Option<String>) {
        for panel in self.panes() {
            panel.update(|panel| match &message {
                Some(message) => panel.error = format!("{REFRESH_FAILED}{message}"),
                None if panel.error.starts_with(REFRESH_FAILED) => panel.error.clear(),
                None => {}
            });
        }
    }

    /// Reload on every change announced until the events stop.
    fn follow(self: &Rc<Self>, mut refresh: Refresh) {
        let saved = self.clone();
        self.tasks.spawn(async move {
            while let Some(event) = refresh.events.recv().await {
                if let Err(error) = event {
                    saved.refresh_error(Some(error));
                    continue;
                }
                match (refresh.load)().await {
                    Ok(Ok((items, decisions))) => {
                        saved.reload(items, decisions);
                        saved.refresh_error(None);
                    }
                    Ok(Err(error)) => saved.refresh_error(Some(error)),
                    Err(error) => saved.refresh_error(Some(format!("The reload worker failed. {error}"))),
                }
            }
        });
    }

    /// Answer a decision with option `index` (0-based). Against a data root the answer
    /// is recorded first and shown only once recorded; a refusal is shown, not hidden.
    /// A credential's value is typed in `slot`.
    fn answer(self: &Rc<Self>, slot: Slot, id: &str, index: usize) {
        if stuck::answer(self, slot, id, index) {
            return;
        }
        self.give(id, decision::Given::Option(index));
    }

    /// Answer a decision with an option or the user's own words. Against a data
    /// root the answer is recorded first and shown only once recorded.
    fn give(self: &Rc<Self>, id: &str, given: decision::Given) {
        let apply = |all: &mut Vec<decision::Decision>, id: &str, given: &decision::Given| match given {
            decision::Given::Option(index) => decision::set_answer(all, id, Some(*index)),
            decision::Given::Text(text) => decision::set_text(all, id, Some(text)),
            decision::Given::Correction(text) => decision::add_correction(all, id, text),
        };
        match &given {
            decision::Given::Text(text) if text.trim().is_empty() => {
                self.decision_error.set("Write an answer first.".into());
                return;
            }
            decision::Given::Correction(text) if text.trim().is_empty() => {
                self.decision_error.set("Write what the agent should know first.".into());
                return;
            }
            _ => {}
        }
        let Some(answerer) = &self.answerer else {
            self.decisions.update(|all| {
                apply(all, id, &given).expect("answer decision");
            });
            return;
        };
        self.decision_error.set(String::new());
        let handle = answerer(id.to_string(), given.clone());
        let saved = self.clone();
        let id = id.to_string();
        self.tasks.spawn(async move {
            let result = handle
                .await
                .unwrap_or_else(|error| Err(format!("The answer worker failed. {error}")));
            match result {
                Ok(()) => {
                    saved.decisions.update(|all| {
                        let _ = apply(all, &id, &given);
                    });
                }
                Err(error) => {
                    saved.decision_error.set(error);
                }
            }
        });
    }
}

#[derive(Default)]
struct Focus {
    header: Option<NodeHandle>,
    strip: Option<NodeHandle>,
    /// The strip's chips, by position, for moving between visual rows.
    chips: BTreeMap<usize, NodeHandle>,
    list: Option<NodeHandle>,
    name: Option<NodeHandle>,
    /// The manual list's Add items field.
    add: Option<NodeHandle>,
}

#[derive(Clone)]
struct Collection {
    slot: Slot,
    saved: Rc<SavedCollection>,
    panel: Signal<Panel>,
    draft: Signal<String>,
    completion: Signal<Option<Completion>>,
    choice: Signal<Option<usize>>,
    offset: Signal<f32>,
    list_focused: Signal<bool>,
    /// The list's height as laid out: it fills the slot.
    viewport: Signal<f32>,
    /// How far the chip strip has scrolled, once its chips outgrow four rows.
    strip_offset: Signal<f32>,
    /// Widths of columns being dragged, until the drag ends and saves them.
    live_widths: Signal<BTreeMap<Column, f32>>,
    /// The name being typed for Save, Save a copy or Rename.
    name_draft: Signal<String>,
    /// What is being searched for to add to a manual list, and the result highlighted.
    add_draft: Signal<String>,
    add_index: Signal<usize>,
    focus: Rc<RefCell<Focus>>,
    outline: Option<Signal<Arc<[Row]>>>,
}

impl Collection {
    fn config_id(&self) -> String {
        self.saved.config_id_of(self.slot)
    }

    /// Read this pane's collection (tracked, so views follow edits).
    fn with<R>(&self, read: impl FnOnce(&Config) -> R) -> R {
        read(&self.config())
    }

    /// The collection this pane shows. One its slot names that is not saved
    /// reads as empty, and the pane says so (`missing_config`).
    fn config(&self) -> Config {
        let id = self.config_id();
        self.saved.config_of(&id).unwrap_or_else(|| Config { id: id.clone(), name: id, chips: Vec::new() })
    }

    /// The id this pane names when no saved collection has it.
    fn missing_config(&self) -> Option<String> {
        let id = self.config_id();
        self.saved.config_of(&id).is_none().then_some(id)
    }

    /// What `Nest by` can name: every relationship type's label from either end.
    fn relationship_labels(&self) -> Vec<String> {
        let taxonomy = self.saved.extras.taxonomy.get();
        let mut out: Vec<String> = Vec::new();
        for kind in &taxonomy.links.types {
            for label in [&kind.name, &kind.reverse_name] {
                if !out.iter().any(|own| own.eq_ignore_ascii_case(label)) {
                    out.push(label.to_string());
                }
            }
        }
        out
    }

    fn items(&self) -> Rc<[Item]> {
        self.saved.items.get()
    }

    fn rows(&self) -> Vec<Row> {
        if let Some(outline) = &self.outline {
            return outline.with(|rows| {
                self.panel
                    .with(|panel| model::visible_outline(rows, &panel.collapsed))
            });
        }
        // A collection nobody has is no items, not every item.
        if self.missing_config().is_some() && self.saved.writer.is_some() {
            return Vec::new();
        }
        let config = self.config();
        self.panel.with(|panel| self.saved.rows(&config, &panel.collapsed))
    }

    fn total(&self) -> usize {
        match &self.outline {
            Some(outline) => outline.with(|rows| rows.len()),
            None if self.missing_config().is_some() && self.saved.writer.is_some() => 0,
            None => self.saved.rows(&self.config(), &BTreeSet::new())
                .iter()
                .filter(|row| row.item.is_some())
                .count(),
        }
    }

    fn focus(&self, target: impl FnOnce(&Focus) -> Option<&NodeHandle>) {
        let node = target(&self.focus.borrow()).cloned();
        if let Some(node) = node
            && !node.focus()
        {
            let later = node.clone();
            node.after_layout(move || {
                later.focus();
            });
        }
    }

    /// The name in the title bar opens and closes the config. While a chip is
    /// being edited or a save/rename/delete is being asked, the config stays
    /// open (Escape or its own Cancel ends that): a click never throws away
    /// what the user is in the middle of.
    fn toggle_config(&self) {
        let open = self.panel.with(|panel| panel.open);
        let busy = self.panel.with(|panel| panel.edit.is_some() || panel.dialog.is_some());
        if open && busy {
            self.focus(|focus| if self.panel.with(|panel| panel.edit.is_some()) { focus.strip.as_ref() } else { focus.header.as_ref() });
            return;
        }
        let config = self.config();
        self.clear_completion();
        self.panel.update(|panel| {
            panel.open = !open;
            panel.dialog = None;
            if let Some(edit) = panel.edit.take() {
                panel.chip = remap_chip(panel.chip, &edit.base, &config);
            }
            panel.error.clear();
        });
        if open {
            self.focus(|focus| focus.header.as_ref());
        }
    }

    fn start_edit(&self, index: Option<usize>) {
        let base = self.config();
        self.draft
            .set(index.map(|i| base.chips[i].label()).unwrap_or_default());
        self.panel.update(|panel| {
            panel.edit = Some(ChipEdit { index, base });
            panel.error.clear();
        });
    }

    fn cancel_edit(&self) {
        self.clear_completion();
        let config = self.config();
        self.panel.update(|panel| {
            if let Some(edit) = panel.edit.take() {
                panel.chip = remap_chip(panel.chip, &edit.base, &config);
            }
            panel.error.clear();
        });
        self.focus(|focus| focus.strip.as_ref());
    }

    fn clear_completion(&self) {
        self.completion.set(None);
        self.choice.set(None);
    }

    fn commit_chip(&self, chip: Chip) {
        let Some(edit) = self.panel.with(|panel| panel.edit.clone()) else {
            return;
        };
        let mut config = self.config();
        if edit.base != config {
            return;
        }
        if let Chip::NestBy(label) = &chip
            && !self.relationship_labels().iter().any(|own| own.eq_ignore_ascii_case(label))
        {
            self.fail(format!("No relationship is named {label}. Nest by Part of, or by one of: {}.", self.relationship_labels().join(", ")));
            return;
        }
        if config.members().is_some() && chip.is_criterion() {
            self.fail("A manual list has no criteria: its members are chosen. Choose Source: Query to filter.");
            return;
        }
        let next = config.apply(edit.index, chip);
        let label = if edit.index.is_some() { "Edit collection chip" } else { "Add collection chip" };
        if self.edit(config, next, label) {
            self.clear_completion();
            self.focus(|focus| focus.strip.as_ref());
        }
    }

    /// Change the collection as the user's own step: saved, and ⌘Z undoes it.
    fn edit(&self, config: Config, chip: usize, label: &str) -> bool {
        let before = self.config();
        let before_chip = self.panel.with(|panel| panel.chip);
        if !self.save(config.clone(), chip) {
            return false;
        }
        let after = self.config();
        let (undo, redo) = (self.clone(), self.clone());
        let (back, again) = (before.clone(), after);
        self.saved.record(crate::shell::layout::Action {
            label: label.to_string(),
            undo: Rc::new(move || undo.restore(back.clone(), before_chip)),
            redo: Rc::new(move || redo.restore(again.clone(), chip)),
        });
        true
    }

    /// Put `config` back (⌘Z, ⌘⇧Z), its chip selected, when its collection is still there.
    fn restore(&self, config: Config, chip: usize) {
        if self.saved.config_of(&config.id).is_none() {
            self.panel.update(|panel| panel.error = "That collection was deleted, so the change cannot be undone.".into());
            return;
        }
        let open = self.panel.with(|panel| panel.open);
        self.save(config, chip);
        if open {
            self.focus(|focus| focus.strip.as_ref());
        }
    }

    /// Write `config` and show it in every pane that shows it. A failure to
    /// save is shown in the panel that asked, where it can be retried.
    fn save(&self, config: Config, chip: usize) -> bool {
        let id = config.id.clone();
        let previous = self.saved.config_of(&id).unwrap_or_else(|| self.config());
        if self.saved.is_unsaved(&id) {
            self.saved.unsaved.update(|unsaved| {
                unsaved.insert(id.clone(), config.clone());
            });
        } else {
            let Some(writer) = &self.saved.writer else {
                return false;
            };
            self.write(writer(ConfigWrite::Put(config.clone())));
        }
        let visible: BTreeSet<_> = self.saved.rows(&config, &BTreeSet::new())
            .into_iter()
            .map(|row| row.key.mark_key())
            .collect();
        self.saved.runtime.batch(|| {
            // Only the panes showing this collection change with it.
            let panes: Vec<(Slot, Signal<Panel>)> = self
                .saved
                .panels
                .borrow()
                .iter()
                .filter(|(slot, _)| self.saved.config_id_of(**slot) == id)
                .map(|(slot, panel)| (*slot, panel.clone()))
                .collect();
            for (slot, panel) in panes {
                panel.update(|panel| {
                    if slot == self.slot {
                        panel.chip = chip;
                        panel.edit = None;
                        panel.error.clear();
                    } else if panel.edit.is_none() {
                        panel.chip = remap_chip(panel.chip, &previous, &config);
                    }
                    panel.marked.retain(|key| visible.contains(key));
                    let old_rows = self.saved.rows(&previous, &panel.collapsed);
                    let rows = self.saved.rows(&config, &panel.collapsed);
                    if old_rows != rows {
                        panel.range = None;
                    }
                    if !rows
                        .iter()
                        .any(|row| Some(&row.key) == panel.cursor.as_ref())
                    {
                        let prior_index = old_rows
                            .iter()
                            .position(|row| Some(&row.key) == panel.cursor.as_ref())
                            .unwrap_or(0);
                        panel.cursor = rows
                            .get(prior_index.min(rows.len().saturating_sub(1)))
                            .map(|row| row.key.clone());
                    }
                });
            }
            if !self.saved.is_unsaved(&id) {
                self.saved.configs.update(|configs| configs.put(config));
            }
        });
        true
    }

    /// Watch a write: when it fails, say so in this panel.
    fn write(&self, answer: tokio::sync::oneshot::Receiver<Result<(), String>>) {
        let panel = self.panel.clone();
        self.settle(answer, move |_, result| {
            if let Err(failure) = result {
                panel.update(|panel| panel.error = format!("{SAVE_FAILED}{failure}"));
            }
        });
    }

    /// Run `then` with a write's answer: at once when it is already there,
    /// else when it arrives.
    fn settle(
        &self,
        mut answer: tokio::sync::oneshot::Receiver<Result<(), String>>,
        then: impl FnOnce(&Self, Result<(), String>) + 'static,
    ) {
        match answer.try_recv() {
            Ok(result) => then(self, result),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => then(self, Err("The save worker stopped.".into())),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                let this = self.clone();
                self.saved.tasks.spawn(async move {
                    let result = answer.await.unwrap_or_else(|_| Err("The save worker stopped.".into()));
                    then(&this, result);
                });
            }
        }
    }

    /// Try the last save again, when the panel's collection is a saved one.
    fn retry_save(&self) {
        let config = self.config();
        let Some(writer) = self.saved.writer.clone() else { return };
        if self.saved.is_unsaved(&config.id) {
            return;
        }
        self.panel.update(|panel| panel.error.clear());
        self.write(writer(ConfigWrite::Put(config)));
    }

    fn fail(&self, message: impl Into<String>) {
        let message = message.into();
        self.panel.update(|panel| panel.error = message);
    }

    /// Run `then` once this panel's `<unsaved>` collection, if it has one, is
    /// saved or discarded (REQ-COLLECTION-02); not at all when the user cancels.
    fn guarded(&self, then: impl Fn(&Self) + 'static) {
        let guard = self.saved.guard.borrow().clone();
        match guard {
            Some(guard) => {
                let this = self.clone();
                guard(vec![self.slot.0], Rc::new(move || then(&this)));
            }
            None => then(self),
        }
    }

    /// Start a collection nobody has saved, shown in this panel: `<unsaved>`.
    fn new_collection(&self) {
        self.guarded(|this| this.start_unsaved(Vec::new()));
    }

    /// Show the saved collection `id` in this panel.
    fn open_collection(&self, id: &str, edit: bool) {
        // An empty slot reads as the first collection without showing it, so
        // only a slot whose panel names it already has it open.
        let shows = self.saved.layout.borrow().as_ref().is_some_and(|layout| {
            matches!(layout().panel(self.slot.0), Some(crate::shell::layout::Panel::Collection(own)) if own == id)
        });
        if shows || (self.saved.layout.borrow().is_none() && self.config_id() == id) {
            if edit {
                self.open_widget();
            } else {
                self.focus(|focus| focus.list.as_ref());
            }
            return;
        }
        let id = id.to_string();
        self.guarded(move |this| {
            if this.saved.config_of(&id).is_none() {
                this.fail("That collection is not saved here any more.");
                return;
            }
            if let Err(error) = this.saved.bind_slot(this.slot, &id) {
                this.fail(error);
                return;
            }
            this.clear_completion();
            this.panel.update(|panel| {
                panel.chip = 0;
                panel.edit = None;
                panel.dialog = None;
                panel.error.clear();
            });
            if edit {
                this.open_widget();
            } else {
                this.focus(|focus| focus.list.as_ref());
            }
        });
    }

    /// The marked items, in the order the rows show them.
    fn marked_ids(&self) -> Vec<String> {
        let marked = self.panel.with(|panel| panel.marked.clone());
        self.rows()
            .into_iter()
            .filter(|row| marked.contains(&row.key.mark_key()))
            .filter_map(|row| row.item.map(|item| item.id.to_string()))
            .fold(Vec::new(), |mut ids, id| {
                // An item shown under several parents is one item.
                if !ids.contains(&id) {
                    ids.push(id);
                }
                ids
            })
    }

    /// Create from selection: a manual list of the marked items, `<unsaved>`,
    /// shown in this panel. Its membership is those items and no query.
    fn create_from_selection(&self) {
        let ids = self.marked_ids();
        if ids.is_empty() {
            self.fail("Mark items first (Space on a row), then choose Create from selection.");
            return;
        }
        // The new list opens in another slot; this panel stays as it was
        // (its marks go, as the items are now in the list).
        let open = self.saved.open_beside.borrow().clone();
        let Some(open) = open else {
            self.fail("This window cannot open another slot for the list.");
            return;
        };
        if open(self.slot.0, vec![Chip::Members(ids)]) {
            self.panel.update(|panel| {
                panel.marked.clear();
                panel.range = None;
            });
        } else {
            self.fail("Could not open the list in another slot.");
        }
    }

    fn start_unsaved(&self, chips: Vec<Chip>) {
        let id = self.saved.fresh_unsaved_id();
        let config = Config { id: id.clone(), name: UNSAVED.into(), chips };
        self.saved.unsaved.update(|unsaved| {
            unsaved.insert(id.clone(), config.clone());
        });
        if let Err(error) = self.saved.bind_slot(self.slot, &id) {
            self.saved.unsaved.update(|unsaved| {
                unsaved.remove(&id);
            });
            self.fail(error);
            return;
        }
        let first = self.saved.rows(&config, &BTreeSet::new()).first().map(|row| row.key.clone());
        self.panel.update(|panel| {
            panel.chip = 0;
            panel.edit = None;
            panel.dialog = None;
            panel.error.clear();
            panel.open = true;
            panel.cursor = first;
        });
        self.clear_completion();
        self.focus(|focus| focus.strip.as_ref());
    }

    /// Change a manual list's members as the user's own step (⌘Z undoes it).
    /// A query becomes a list holding what `change` leaves.
    fn edit_members(&self, label: &str, change: impl FnOnce(&mut Vec<String>)) -> bool {
        let config = self.config().with_members(change);
        let chip = self.panel.with(|panel| panel.chip).min(config.shown_len().saturating_sub(1));
        self.edit(config, chip, label)
    }

    /// Source: Query to Manual list. The list starts empty: its members are
    /// chosen, so the query's criteria go (⌘Z brings them back).
    fn use_manual_list(&self) {
        if self.config().members().is_none() {
            self.edit_members("Start a manual list", |_| {});
        }
        self.focus(|focus| focus.add.as_ref());
    }

    /// Source: Manual list to Query, with no criteria: every item.
    fn use_query(&self) {
        let mut config = self.config();
        if config.members().is_none() {
            return;
        }
        config.chips.retain(|chip| !matches!(chip, Chip::Members(_)));
        self.edit(config, 0, "Start a query");
    }

    fn add_member(&self, id: &str) {
        if self.config().members().is_some_and(|ids| ids.iter().any(|own| own == id)) {
            self.fail("That item is already in the collection.");
            return;
        }
        self.panel.update(|panel| panel.error.clear());
        self.edit_members("Add to collection", |ids| ids.push(id.to_string()));
    }

    /// The items a membership command acts on: the marked ones, else the one
    /// under the cursor.
    fn member_targets(&self) -> Vec<String> {
        let marked = self.marked_ids();
        if !marked.is_empty() {
            return marked;
        }
        let cursor = self.panel.with(|panel| panel.cursor.clone());
        match cursor.as_ref().and_then(RowKey::item_id) {
            Some(id) => vec![id.to_string()],
            None => Vec::new(),
        }
    }

    fn remove_from_collection(&self) {
        if self.config().members().is_none() {
            self.fail("Only a manual list changes by removing items. Edit its criteria instead.");
            return;
        }
        let targets = self.member_targets();
        if targets.is_empty() {
            self.fail("Nothing to remove: focus or mark an item first.");
            return;
        }
        self.remove_ids(&targets);
    }

    fn remove_ids(&self, ids: &[String]) {
        self.panel.update(|panel| panel.error.clear());
        self.edit_members("Remove from collection", |members| members.retain(|id| !ids.contains(id)));
    }

    /// Move up or move down: the focused item one place in the list's own order.
    fn move_member(&self, up: bool) {
        let config = self.config();
        let Some(members) = config.members() else {
            self.fail("Only a manual list has an order of its own.");
            return;
        };
        if config.chips.iter().any(|chip| matches!(chip, Chip::Sort { .. })) {
            self.fail("A Sort chip orders this list. Remove it to order the list by hand.");
            return;
        }
        let Some(id) = self.panel.with(|panel| panel.cursor.as_ref().and_then(RowKey::item_id).cloned()) else {
            self.fail("Focus an item first.");
            return;
        };
        let Some(at) = members.iter().position(|own| own.as_str() == id.as_ref()) else { return };
        let to = if up { at.checked_sub(1) } else { (at + 1 < members.len()).then_some(at + 1) };
        let Some(to) = to else { return };
        self.panel.update(|panel| panel.error.clear());
        self.edit_members(if up { "Move up" } else { "Move down" }, |ids| ids.swap(at, to));
    }

    /// Ask for a name (Save, Save a copy, Rename) or confirm a deletion.
    fn ask(&self, dialog: Dialog) {
        let config = self.config();
        self.name_draft.set(match dialog {
            Dialog::Rename => config.name,
            Dialog::Copy => format!("{} copy", config.name),
            Dialog::Save | Dialog::Delete => String::new(),
        });
        self.panel.update(|panel| {
            panel.dialog = Some(dialog);
            panel.error.clear();
        });
        self.focus(|focus| focus.name.as_ref());
    }

    fn cancel_dialog(&self) {
        self.panel.update(|panel| panel.dialog = None);
        self.focus(|focus| focus.strip.as_ref());
    }

    /// Do what the dialog asked: save under the typed name, or delete.
    fn confirm_dialog(&self) {
        let Some(dialog) = self.panel.with(|panel| panel.dialog) else { return };
        let name = self.name_draft.get().trim().to_string();
        let id = self.config_id();
        let result = match dialog {
            Dialog::Delete => {
                self.delete(&id);
                return;
            }
            Dialog::Save | Dialog::Copy => self.save_as(&name, dialog == Dialog::Copy),
            Dialog::Rename => self.rename(&name),
        };
        match result {
            Ok(()) => {
                self.panel.update(|panel| {
                    panel.dialog = None;
                    panel.error.clear();
                });
                self.focus(|focus| focus.strip.as_ref());
            }
            Err(error) => self.fail(error),
        }
    }

    fn check_name(&self, name: &str, except: Option<&str>) -> Result<(), String> {
        if name.is_empty() {
            return Err("Give the collection a name.".into());
        }
        if name == UNSAVED {
            return Err(format!("{UNSAVED} is what a collection is called before it has a name."));
        }
        if self.saved.name_taken(name, except) {
            return Err(format!("A collection named {name} already exists."));
        }
        Ok(())
    }

    /// Save this panel's collection under `name` as a new saved collection
    /// and show that in this panel. From an unsaved collection that is Save;
    /// from a saved one, `copy` leaves the original as it was.
    fn save_as(&self, name: &str, copy: bool) -> Result<(), String> {
        let answer = self.save_as_awaiting(name, copy)?;
        self.write(answer);
        Ok(())
    }

    /// [`Collection::save_as`], handing back the write's answer so a caller
    /// that must not go on until it is saved (closing an `<unsaved>` panel)
    /// can wait for it.
    fn save_as_awaiting(
        &self,
        name: &str,
        copy: bool,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<(), String>>, String> {
        let Some(writer) = self.saved.writer.clone() else {
            return Err("Nothing can be saved here.".into());
        };
        self.check_name(name, None)?;
        let mut config = self.config();
        let from = config.id.clone();
        config.id = self.saved.id_for(name);
        config.name = name.to_string();
        let id = config.id.clone();
        let answer = writer(ConfigWrite::Put(config.clone()));
        self.saved.configs.update(|configs| configs.put(config.clone()));
        self.saved.bind_slot(self.slot, &id)?;
        if !copy {
            self.saved.unsaved.update(|unsaved| {
                unsaved.remove(&from);
            });
        }
        Ok(answer)
    }

    fn rename(&self, name: &str) -> Result<(), String> {
        let mut config = self.config();
        if config.name == name {
            return Ok(());
        }
        self.check_name(name, Some(&config.id))?;
        config.name = name.to_string();
        let chip = self.panel.with(|panel| panel.chip);
        if self.edit(config, chip, "Rename collection") {
            Ok(())
        } else {
            Err("Nothing can be saved here.".into())
        }
    }

    /// Where `id` is in use: the panels showing it, and the Resolve blockers
    /// panels taking their tasks from it.
    fn usage(&self, id: &str) -> (usize, usize) {
        let showing = self.saved.slots_showing(id).len();
        let sources = self
            .saved
            .layout
            .borrow()
            .as_ref()
            .map_or(0, |layout| {
                let layout = layout();
                layout.slots().filter(|slot| layout.source(*slot) == Some(id)).count()
            });
        (showing, sources)
    }

    /// Delete the saved collection `id`. Every panel showing it keeps its
    /// definition as an unsaved collection; the items are untouched.
    fn delete(&self, id: &str) {
        let Some(writer) = self.saved.writer.clone() else {
            self.fail("Nothing can be saved here.");
            return;
        };
        let Some(config) = self.saved.configs.with(|configs| configs.get(id).cloned()) else {
            self.fail("That collection is not saved.");
            return;
        };
        let answer = writer(ConfigWrite::Delete(id.to_string()));
        let id = id.to_string();
        self.panel.update(|panel| panel.error.clear());
        self.settle(answer, move |this, result| match result {
            Ok(()) => this.deleted(&id, config),
            // The store refuses to delete the Shepherd's source: say so, keep everything.
            Err(error) => this.fail(format!("Could not delete collection. {error}")),
        });
    }

    fn deleted(&self, id: &str, config: Config) {
        let slots = self.saved.slots_showing(id);
        let working = self.saved.fresh_unsaved_id();
        self.saved.runtime.batch(|| {
            self.saved.configs.update(|configs| configs.collections.retain(|c| c.id != id));
            self.saved.unsaved.update(|unsaved| {
                unsaved.insert(working.clone(), Config { id: working.clone(), name: UNSAVED.into(), ..config });
            });
            self.panel.update(|panel| panel.dialog = None);
        });
        for slot in slots {
            if let Err(error) = self.saved.bind_slot(slot, &working) {
                self.fail(error);
            }
        }
    }

    /// The width of `column` as it shows: being dragged, else saved.
    fn column_width(&self, column: Column) -> f32 {
        self.live_widths
            .with(|live| live.get(&column).copied())
            .unwrap_or_else(|| self.saved_width(column))
    }

    /// The width of `column` saved with this slot in the view.
    fn saved_width(&self, column: Column) -> f32 {
        match self.saved.layout.borrow().as_ref() {
            Some(layout) => layout().column_width(self.slot.0, column),
            None => column.default_width(),
        }
    }

    /// Save `width` for `column` with this slot, as the user's own step.
    fn set_column_width(&self, column: Column, width: f32) {
        self.live_widths.update(|live| {
            live.remove(&column);
        });
        if self.saved_width(column) == width.clamp(Column::WIDTH_RANGE.0, Column::WIDTH_RANGE.1).round() {
            return;
        }
        let set = self.saved.set_width.borrow().clone();
        match set {
            Some(set) => set(self.slot.0, column, width),
            None => self.fail("This window cannot save a column's width."),
        }
    }

    /// Browse the strip's chips: Left, Right, Up, Down, Home, End; Enter
    /// edits one, Space adds one, Delete removes the selected one.
    fn chip_key(&self, key: &Key) -> bool {
        let (cursor, editing) = self.panel.with(|panel| (panel.chip, panel.edit.is_some()));
        if editing {
            return false;
        }
        let len = self.config().shown_len();
        match key {
            Key::ArrowLeft => {
                self.panel
                    .update(|panel| panel.chip = cursor.saturating_sub(1));
            }
            Key::ArrowRight => {
                self.panel
                    .update(|panel| panel.chip = (cursor + 1).min(len.saturating_sub(1)));
            }
            Key::ArrowUp | Key::ArrowDown => {
                if let Some(next) = self.chip_in_adjacent_row(cursor, *key == Key::ArrowDown) {
                    self.panel.update(|panel| panel.chip = next);
                }
            }
            Key::Home => {
                self.panel.update(|panel| panel.chip = 0);
            }
            Key::End => {
                self.panel
                    .update(|panel| panel.chip = len.saturating_sub(1));
            }
            Key::Space => self.start_edit(None),
            Key::Enter if matches!(self.config().chips.get(cursor), Some(Chip::Members(_))) => {
                self.focus(|focus| focus.add.as_ref());
            }
            Key::Enter => self.start_edit((len > 0).then_some(cursor)),
            Key::Delete | Key::Backspace if len > 0 => {
                let mut config = self.config();
                config.chips.remove(cursor);
                self.edit(config, cursor.min(len.saturating_sub(2)), "Remove collection chip");
            }
            Key::Escape => self.toggle_config(),
            _ => return false,
        }
        self.keep_chip_in_view();
        true
    }

    /// The chip nearest in the row above or below chip `from`, as laid out.
    fn chip_in_adjacent_row(&self, from: usize, down: bool) -> Option<usize> {
        let focus = self.focus.borrow();
        let scene = focus.strip.as_ref()?.scene()?;
        let scene = scene.borrow();
        let bounds = |index: usize| focus.chips.get(&index).map(|node| scene.bounds(node.node()));
        let here = bounds(from)?;
        let (center_x, center_y) = (here.x + here.width / 2., here.y + here.height / 2.);
        focus
            .chips
            .keys()
            .filter_map(|index| {
                let other = bounds(*index)?;
                let dy = other.y + other.height / 2. - center_y;
                // A different row: at least half a chip's height away, in that direction.
                let adjacent = if down { dy > here.height / 2. } else { dy < -here.height / 2. };
                adjacent.then(|| (*index, dy.abs(), (other.x + other.width / 2. - center_x).abs()))
            })
            // The nearest row first, then the nearest across it.
            .min_by(|a, b| a.1.round().total_cmp(&b.1.round()).then(a.2.total_cmp(&b.2)))
            .map(|(index, ..)| index)
    }

    /// Scroll the strip so the selected chip shows.
    fn keep_chip_in_view(&self) {
        let chip = self.panel.with(|panel| panel.chip);
        let node = self.focus.borrow().chips.get(&chip).cloned();
        if let Some(node) = node {
            let later = node.clone();
            node.after_layout(move || {
                later.scroll_into_view(zgx::compose::ScrollIntoView {
                    block: zgx::compose::RowAlign::Nearest,
                    ..Default::default()
                });
            });
        }
    }

    /// Browse the strip and open the widget: `/` from the list, the header.
    fn open_widget(&self) {
        if !self.panel.with(|panel| panel.open) {
            self.toggle_config();
        }
        self.focus(|focus| focus.strip.as_ref());
    }

    /// The rows one page moves the list's cursor: what is shown, less one.
    fn page_rows(&self) -> usize {
        ((self.viewport.get() / ROW_HEIGHT).floor() as usize).saturating_sub(1).max(1)
    }

    /// Mark or unmark by the user's own step: ⌘Z undoes it.
    fn set_marks(&self, before: BTreeSet<RowKey>, after: BTreeSet<RowKey>) {
        if before == after {
            return;
        }
        let (undo, redo) = (self.panel.clone(), self.panel.clone());
        let (back, again) = (before, after);
        let count = again.len();
        self.saved.record(crate::shell::layout::Action {
            label: if count == 0 { "Clear marks".to_string() } else { format!("Mark items ({count} marked)") },
            undo: Rc::new(move || {
                undo.update(|panel| {
                    panel.marked.clone_from(&back);
                    panel.range = None;
                });
            }),
            redo: Rc::new(move || {
                redo.update(|panel| {
                    panel.marked.clone_from(&again);
                    panel.range = None;
                });
            }),
        });
    }

    fn move_row(&self, rows: &[Row], from: usize, to: usize, extend: bool) {
        let before = self.panel.with(|panel| panel.marked.clone());
        self.panel.update(|panel| {
            if extend {
                let (anchor, baseline) = panel
                    .range
                    .get_or_insert_with(|| (from, panel.marked.clone()));
                panel.marked.clone_from(baseline);
                for row in &rows[(*anchor).min(to)..=(*anchor).max(to)] {
                    if row.item.is_some() {
                        panel.marked.insert(row.key.mark_key());
                    }
                }
            } else {
                panel.range = None;
            }
            panel.cursor = Some(rows[to].key.clone());
        });
        let after = self.panel.with(|panel| panel.marked.clone());
        self.set_marks(before, after);
        self.reveal_row(to);
    }

    fn reveal_row(&self, index: usize) {
        // The pinned group heading covers the top row of a grouped list.
        let inset = if self.with(|config| config.chips.iter().any(|chip| matches!(chip, model::Chip::Group(_)))) {
            ROW_HEIGHT
        } else {
            0.
        };
        let offset = revealed_offset_below(index, self.offset.get(), self.viewport.get(), inset);
        self.offset.set(offset);
    }

    fn list_focus_changed(&self, focused: bool) {
        self.list_focused.set(focused);
        if focused {
            let cursor = self.panel.with(|panel| panel.cursor.clone());
            if let Some(index) = self
                .rows()
                .iter()
                .position(|row| Some(&row.key) == cursor.as_ref())
            {
                self.reveal_row(index);
            }
        }
    }

    fn toggle_branch(&self, row: &Row) {
        self.panel.update(|panel| {
            if !panel.collapsed.remove(&row.key) {
                panel.collapsed.insert(row.key.clone());
            }
            panel.range = None;
            panel.cursor = Some(row.key.clone());
        });
    }

    fn activate(&self, row: &Row) {
        if let Some(item) = &row.item {
            self.panel.update(|panel| {
                panel.cursor = Some(row.key.clone());
                panel.range = None;
            });
            self.saved.select(self.slot, &item.id);
        } else {
            self.toggle_branch(row);
        }
    }

    /// The item of the row the cursor is on.
    fn current_row_item(&self) -> Option<Item> {
        let rows = self.rows();
        let row = self.panel.with(|panel| rows.iter().find(|row| Some(&row.key) == panel.cursor.as_ref()).cloned());
        row.or_else(|| rows.first().cloned())?.item
    }

    /// A key that edits the outline. A manual list keeps ⌥↑ and ⌥↓ for its own
    /// order, and grouped rows are not in the outline's.
    fn edit_key(&self, key: &Key, modifiers: Modifiers) -> bool {
        let Some(edit) = outline_edit::Edit::row_key(key, modifiers) else { return false };
        let manual = self.outline.is_none() && self.config().members().is_some();
        let own = manual || self.rows().iter().any(|row| row.item.is_none());
        if own && matches!(key, Key::ArrowUp | Key::ArrowDown) {
            return false;
        }
        self.saved.edit_outline(edit, self.current_row_item())
    }

    fn list_key(&self, key: &Key, shift: bool, alt: bool) -> bool {
        if matches!(key, Key::Character(value) if value == "/") {
            if self.saved.writer.is_none() {
                return false;
            }
            self.open_widget();
            return true;
        }
        let rows = self.rows();
        if rows.is_empty() {
            return false;
        }
        // A manual list: Delete removes, Alt+Up and Alt+Down reorder.
        if self.outline.is_none() && self.config().members().is_some() {
            match key {
                Key::Delete | Key::Backspace => {
                    self.remove_from_collection();
                    return true;
                }
                Key::ArrowUp | Key::ArrowDown if alt => {
                    self.move_member(*key == Key::ArrowUp);
                    return true;
                }
                _ => {}
            }
        }
        let index = self.panel.with(|panel| {
            rows.iter()
                .position(|row| Some(&row.key) == panel.cursor.as_ref())
                .unwrap_or(0)
        });
        let row = &rows[index];
        match key {
            Key::ArrowDown | Key::ArrowUp => {
                let delta = if *key == Key::ArrowDown { 1 } else { -1 };
                let mut next = index as isize + delta;
                while shift
                    && rows
                        .get(next as usize)
                        .is_some_and(|row| row.item.is_none())
                {
                    next += delta;
                }
                if rows.get(next as usize).is_some() {
                    self.move_row(&rows, index, next as usize, shift);
                }
            }
            Key::PageUp => self.move_row(&rows, index, index.saturating_sub(self.page_rows()), false),
            Key::PageDown => {
                self.move_row(&rows, index, (index + self.page_rows()).min(rows.len() - 1), false)
            }
            Key::Home => self.move_row(&rows, index, 0, false),
            Key::End => self.move_row(&rows, index, rows.len() - 1, false),
            Key::Space if row.item.is_some() => {
                let before = self.panel.with(|panel| panel.marked.clone());
                self.panel.update(|panel| {
                    panel.range = None;
                    if !panel.marked.remove(&row.key.mark_key()) {
                        panel.marked.insert(row.key.mark_key());
                    }
                });
                let after = self.panel.with(|panel| panel.marked.clone());
                self.set_marks(before, after);
            }
            Key::ArrowLeft => {
                if row.expandable && !self.panel.with(|panel| panel.collapsed.contains(&row.key)) {
                    self.toggle_branch(row);
                } else if row.item.is_some()
                    && let Some(parent) = rows[..index].iter().rposition(|candidate| {
                        candidate.depth < row.depth || candidate.item.is_none()
                    })
                {
                    // Rows are in display order. A group heading is the parent of its top-level rows.
                    self.move_row(&rows, index, parent, false);
                }
            }
            Key::ArrowRight => {
                if row.expandable && self.panel.with(|panel| panel.collapsed.contains(&row.key)) {
                    self.toggle_branch(row);
                }
            }
            Key::Enter => self.activate(row),
            Key::Character(value) if value.eq_ignore_ascii_case("r") && row.item.is_some() => self.row_menu(row, None),
            _ => return false,
        }
        true
    }

    /// The menu of `row`'s item, at the pointer or (from the keyboard) in the
    /// middle of the window. The row becomes the current one, so the menu's
    /// target shows.
    fn row_menu(&self, row: &Row, at: Option<(f32, f32)>) {
        let Some(item) = &row.item else { return };
        let Some(runner) = self.saved.runner.borrow().clone() else { return };
        self.activate(row);
        runner.open_row(&item.id, at);
    }
}

/// The scroll offset that shows row `index` in a list `height` tall now
/// scrolled to `offset`: unchanged when it already shows.
#[cfg(test)]
fn revealed_offset(index: usize, offset: f32, height: f32) -> f32 {
    revealed_offset_below(index, offset, height, 0.)
}

/// `revealed_offset` with the top `inset` of the list covered (a pinned heading).
fn revealed_offset_below(index: usize, offset: f32, height: f32, inset: f32) -> f32 {
    let position = index as f32 * ROW_HEIGHT;
    if position < offset + inset {
        (position - inset).max(0.)
    } else if position + ROW_HEIGHT > offset + height {
        position + ROW_HEIGHT - height
    } else {
        offset
    }
}

fn remap_chip(index: usize, previous: &Config, config: &Config) -> usize {
    previous
        .chips
        .get(index)
        .and_then(|selected| config.chips.iter().position(|chip| chip == selected))
        .unwrap_or_else(|| index.min(config.shown_len().saturating_sub(1)))
}

fn key_event(event: &mut EventContext, handler: impl FnOnce(&Key, Modifiers) -> bool) {
    if event.phase == EventPhase::Target
        && let InputEvent::KeyDown { key, modifiers, .. } = &event.event
        && handler(key, *modifiers)
    {
        event.prevent_default();
    }
}

pub(crate) fn control(label: impl Into<String>) -> View {
    button()
        .h(30.)
        .px(9.)
        .rounded(5.)
        .bg(CONTROL)
        .hover(|style| style.bg(zgx::theme::tok::BUTTON_HOVER))
        .child(text(label))
}

#[derive(Clone)]
struct InlineEditor {
    collection: Collection,
    node: Rc<RefCell<Option<NodeHandle>>>,
    focused: Rc<Cell<bool>>,
    popup: Signal<bool>,
    existing: bool,
}

impl InlineEditor {
    fn refresh(&self) -> Option<Completion> {
        let selection = self.node.borrow().as_ref()?.selection()?;
        let draft = self.collection.draft.get();
        let options =
            Draft::parse(&draft).complete(selection, self.existing, &self.collection.items(), &self.collection.relationship_labels());
        if self.collection.completion.set(Some(options.clone())) {
            self.collection.choice.set(None);
        }
        self.popup.set(!options.choices.is_empty());
        Some(options)
    }

    fn hide(&self) {
        self.popup.set(false);
        self.collection.clear_completion();
    }

    fn choose(&self, choice: &Choice, stage: Stage) {
        let raw = self.collection.draft.get();
        let Some((_, caret)) = self.node.borrow().as_ref().and_then(NodeHandle::selection) else {
            return;
        };
        match Draft::parse(&raw).choose(choice, stage, caret) {
            Some(edit) => self.apply_edit(edit),
            None => {
                self.collection.panel.update(|panel| {
                    panel.error = "Choose an operator for this field.".into();
                });
            }
        }
    }

    fn apply_edit(&self, edit: Edit) {
        match edit {
            Edit::Commit(chip) => self.collection.commit_chip(chip),
            Edit::Continue { text, caret } => {
                let Some(editor) = self.node.borrow().as_ref().and_then(NodeHandle::editor) else {
                    return;
                };
                editor.replace_text(0..self.collection.draft.with(String::len), &text);
                editor.set_selection(caret, caret);
                self.collection.choice.set(None);
                self.collection.panel.update(|panel| panel.error.clear());
                self.refresh();
            }
        }
    }

    fn column_comma(&self) -> bool {
        let raw = self.collection.draft.get();
        let draft = Draft::parse(&raw);
        if !draft.is_show() {
            return false;
        }
        let Some((_, caret)) = self.node.borrow().as_ref().and_then(NodeHandle::selection) else {
            return false;
        };
        let highlighted = self.refresh().and_then(|options| {
            match options.choices.get(self.collection.choice.get()?)? {
                Choice::Column(column) => Some(*column),
                _ => None,
            }
        });
        let Some(edit) = draft.column_comma(caret, highlighted) else {
            return false;
        };
        self.apply_edit(edit);
        true
    }

    fn key(&self, key: &Key, modifiers: Modifiers, repeat: bool) -> bool {
        if modifiers.control || modifiers.alt || modifiers.meta {
            return false;
        }
        if !matches!(key, Key::ArrowUp | Key::ArrowDown | Key::Space | Key::Enter) {
            return false;
        }
        let Some(options) = self.refresh() else {
            return false;
        };
        let raw = self.collection.draft.get();
        match key {
            Key::ArrowUp | Key::ArrowDown if !options.choices.is_empty() && !modifiers.shift => {
                let last = options.choices.len() - 1;
                let next = match (self.collection.choice.get(), key) {
                    (Some(index), Key::ArrowUp) => index.saturating_sub(1),
                    (Some(index), _) => (index + 1).min(last),
                    (None, Key::ArrowUp) => last,
                    (None, _) => 0,
                };
                self.collection.choice.set(Some(next));
            }
            Key::Space
                if matches!(options.stage, Stage::Field | Stage::Operator)
                    && !options.term.is_empty()
                    && self.node.borrow().as_ref().and_then(NodeHandle::selection)
                        == Some((raw.len(), raw.len())) =>
            {
                let Some(choice) = options.preferred() else {
                    return false;
                };
                if !repeat {
                    self.choose(choice, options.stage);
                }
            }
            Key::Enter => {
                if repeat {
                    return true;
                }
                let draft = Draft::parse(&raw);
                if let Some(choice) = self
                    .collection
                    .choice
                    .get()
                    .and_then(|i| options.choices.get(i))
                {
                    self.choose(choice, options.stage);
                } else if let Some(result) = draft.show_columns() {
                    match result {
                        Ok(chip) => self.collection.commit_chip(chip),
                        Err(issue) => {
                            if let Some(node) = self.node.borrow().as_ref() {
                                node.set_selection(issue.selection.0, issue.selection.1);
                            }
                            self.collection
                                .panel
                                .update(|panel| panel.error = issue.message);
                            self.refresh();
                        }
                    }
                } else if let Some(chip) = draft.chip() {
                    self.collection.commit_chip(chip);
                } else {
                    let options = draft.complete(
                        (raw.len(), raw.len()),
                        self.existing,
                        &self.collection.items(),
                        &self.collection.relationship_labels(),
                    );
                    if let Some(choice) = options.preferred() {
                        self.choose(choice, options.stage);
                    } else {
                        self.collection.panel.update(|panel| {
                            panel.error = "Finish the chip or choose a suggestion.".into();
                        });
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn event(&self, event: &mut EventContext) {
        if event.phase != EventPhase::Target {
            return;
        }
        match &event.event {
            InputEvent::Blur => {
                self.focused.set(false);
                self.hide();
                return;
            }
            InputEvent::Focus => self.focused.set(true),
            InputEvent::KeyDown {
                key,
                modifiers,
                repeat,
            } if self.key(key, *modifiers, *repeat) => {
                event.prevent_default();
                return;
            }
            InputEvent::Text(value) if value == "," && self.column_comma() => {
                event.prevent_default();
                return;
            }
            InputEvent::Text(_) | InputEvent::ImeCommit(_) => {
                self.collection.choice.set(None);
                self.collection.panel.update(|panel| panel.error.clear());
            }
            InputEvent::KeyDown { .. }
            | InputEvent::KeyUp { .. }
            | InputEvent::PointerDown { .. }
            | InputEvent::PointerUp { .. }
            | InputEvent::PointerMove { .. } => {}
            _ => return,
        }
        // ZGX calls view listeners before its editor applies the input or selection.
        if let Some(node) = self.node.borrow().as_ref() {
            let editor = self.clone();
            node.after_layout(move || {
                if editor.focused.get()
                    && editor.collection.panel.with(|panel| panel.edit.is_some())
                {
                    editor.refresh();
                }
            });
        }
    }
}

fn editor_view(collection: &Collection, value_start: usize) -> View {
    let collection = collection.clone();
    component(move |cx| {
        let editor = InlineEditor {
            collection: collection.clone(),
            node: Default::default(),
            focused: Default::default(),
            popup: cx.state(false),
            existing: value_start > 0,
        };
        let mount = editor.clone();
        let events = editor.clone();
        let active = collection.choice.clone();
        let popup_choice = collection.choice.clone();
        let options = collection.completion.clone();
        let selector = collection.choice.clone();
        let slot = collection.slot;
        let input = text_input("Edit collection chip", collection.draft.clone())
            .id(slot.id("chip-editor"))
            .w(280.)
            .h(32.)
            .px(8.)
            .border(1.)
            .border_color(zgx::theme::tok::ACCENT)
            .rounded(5.)
            .bg(zgx::theme::tok::SELECTION_ITEM)
            .active_descendant(move || {
                active
                    .get()
                    .map(|index| slot.id(&format!("suggestion-{index}")))
            })
            .on_mount(move |node| {
                mount.node.replace(Some(node.clone()));
                mount.focused.set(node.focus());
                node.set_selection(value_start, mount.collection.draft.get().len());
                mount.refresh();
            })
            .on_event(move |event| events.event(event));
        provide(
            zgx::compose::PopupsInWindow(cx.state(true)),
            popover("Chip suggestions", editor.popup.clone(), input)
                .at_caret()
                .w(195.)
                .p(4.)
                .gap(2.)
                .bg(zgx::theme::tok::POPOVER_BG)
                .border(1.)
                .border_color(zgx::theme::tok::BORDER_STRONG)
                .rounded(6.)
                .child(switch_or_none(
                    move || {
                        let options = options.get()?;
                        let start = selector.get().unwrap_or(0).saturating_sub(3);
                        Some((options.stage, options.choices, start))
                    },
                    move |state, _| {
                        let (stage, choices, start) = state?;
                        Some(
                            column()
                                .gap(2.)
                                .child(
                                    text(stage.label())
                                        .px(6.)
                                        .text_size(11.)
                                        .text_color(MUTED),
                                )
                                .children(choices.into_iter().enumerate().skip(start).take(4).map(
                                    |(index, choice)| {
                                        let editor = editor.clone();
                                        let selected = popup_choice.clone();
                                        control(choice.label())
                                            .id(slot.id(&format!("suggestion-{index}")))
                                            .w_full()
                                            .h(26.)
                                            .focusable(false)
                                            .focus_on_press(false)
                                            .reactive_style(move || {
                                                Styles::new().bg(if selected.get() == Some(index) {
                                                    CURSOR
                                                } else {
                                                    CONTROL
                                                })
                                            })
                                            .on_click(move || editor.choose(&choice, stage))
                                    },
                                )),
                        )
                    },
                )),
        )
    })
}

fn config_view(collection: Collection) -> View {
    let config = collection.clone();
    let keys = collection.clone();
    let strip_focus = collection.focus.clone();
    let select_strip = collection.panel.clone();
    let strip = collection.clone();
    let control_state = collection.panel.clone();
    let action = collection.clone();
    let notice = collection.panel.clone();
    let error = collection.panel.clone();
    let saved = config.clone();
    let draft = collection.draft.clone();
    let slot = collection.slot;
    let retry_pane = collection.clone();
    let strip_offset = collection.strip_offset.clone();
    // The strip is as tall as its chips, up to four rows, then it scrolls.
    let strip_content = collection.saved.runtime.signal(CHIP_ROW_HEIGHT);
    let strip_height = strip_content.clone();
    let actions = collection.clone();
    let dialog = collection.clone();
    let source = collection.clone();
    column()
        .w_full()
        .px(8.)
        .pb(4.)
        .gap(4.)
        .child(switch_or_none(
            move || {
                error.with(|panel| {
                    if panel
                        .edit
                        .as_ref()
                        .is_some_and(|edit| config.with(|latest| &edit.base != latest))
                    {
                        Some(CONFIG_CHANGED.to_owned())
                    } else {
                        (!panel.error.is_empty()).then(|| panel.error.clone())
                    }
                })
            },
            move |message, _| {
                message.map(|message| {
                    let retry = message.starts_with(SAVE_FAILED).then(|| {
                        let again = retry_pane.clone();
                        control("Retry")
                            .id(slot.id("config-retry"))
                            .accessible_label("Retry saving the collection")
                            .on_click(move || again.retry_save())
                    });
                    row()
                        .w_full()
                        .gap(8.)
                        .items_center()
                        .child(
                            text(message)
                                .selectable(true)
                                .id(slot.id("config-error"))
                                .text_size(12.)
                                .text_color(zgx::theme::tok::DANGER)
                                .text_wrap(true)
                                .grow()
                                .min_w(0.)
                                .live(Live::Polite),
                        )
                        .children(retry)
                })
            },
        ))
        .child(
            row()
                .w_full()
                .gap(6.)
                .child(
                    crate::list::scrolled(strip_offset)
                        .id(slot.id("chip-strip"))
                        .grow()
                        .min_w(0.)
                        .max_h(STRIP_ROWS * CHIP_ROW_HEIGHT)
                        .min_h(CHIP_ROW_HEIGHT)
                        .reactive_style(move || {
                            Styles::new().h(strip_height.get().clamp(CHIP_ROW_HEIGHT, STRIP_ROWS * CHIP_ROW_HEIGHT))
                        })
                        .focusable(true)
                        .accessible_label("Collection criteria")
                        .on_mount(move |node| {
                            node.focus();
                            strip_focus.borrow_mut().strip = Some(node);
                        })
                        .on_event(move |event| key_event(event, |key, _| keys.chip_key(key)))
                        .child(switch(
                            move || {
                                select_strip.with(|panel| match &panel.edit {
                                    Some(edit) => (edit.base.shown().cloned().collect::<Vec<_>>(), Some(edit.index)),
                                    None => (saved.with(|config| config.shown().cloned().collect::<Vec<_>>()), None),
                                })
                            },
                            move |(chips, edit), _| {
                                let content = strip_content.clone();
                                // The scrollbar draws over the right edge: chips stop short of it.
                                let mut line = row().w_full().flex_wrap().gap(5.).pr(14.).on_mount(move |node| {
                                    let measured = node.clone();
                                    let content = content.clone();
                                    node.on_layout(move || {
                                        if let Some(scene) = measured.scene() {
                                            let height = scene.borrow().bounds(measured.node()).height;
                                            if height > 0. {
                                                content.set(height);
                                            }
                                        }
                                    });
                                });
                                for (index, chip) in chips.into_iter().enumerate() {
                                    if edit == Some(Some(index)) {
                                        line = line.child(editor_view(&strip, chip.value_start()));
                                    } else {
                                        let selection = strip.panel.clone();
                                        let select = strip.clone();
                                        let register = strip.focus.clone();
                                        line = line.child(
                                            chip_view(&chip)
                                                .id(slot.id(&format!("chip-{index}")))
                                                .on_mount(move |node| {
                                                    register.borrow_mut().chips.insert(index, node);
                                                })
                                                .focusable(false)
                                                .focus_on_press(false)
                                                .reactive_style(move || {
                                                    let chosen = selection.with(|panel| panel.chip == index);
                                                    Styles::new()
                                                        .bg(if chosen { zgx::theme::tok::HOVER } else { zgx::theme::tok::SURFACE_RAISED })
                                                        .border_color(if chosen { zgx::theme::tok::FOCUS_RING } else { zgx::theme::tok::BORDER })
                                                })
                                                .on_click(move || {
                                                    select.panel.update(|panel| panel.chip = index);
                                                    if select
                                                        .panel
                                                        .with(|panel| panel.edit.is_some())
                                                    {
                                                        select.cancel_edit();
                                                    } else {
                                                        select.focus(|focus| focus.strip.as_ref());
                                                    }
                                                }),
                                        );
                                    }
                                }
                                if edit == Some(None) {
                                    line = line.child(editor_view(&strip, 0));
                                }
                                line
                            },
                        )),
                )
                .child(switch(
                    move || control_state.with(|panel| panel.edit.is_some()),
                    move |active, _| {
                        let action = action.clone();
                        button()
                            .w(22.)
                            .h(22.)
                            .rounded(5.)
                            .items_center()
                            .justify_center()
                            .bg(rgba(0))
                            .hover(|style| style.bg(zgx::theme::tok::HOVER))
                            .text_color(zgx::theme::tok::TEXT_SECONDARY)
                            .child(crate::icons::icon(if active { "close" } else { "plus" }, 14.))
                            .accessible_label(if active { "Cancel config edit" } else { "Add criterion" })
                            .focusable(!active)
                            .focus_on_press(false)
                            .on_click(move || {
                                if active {
                                    action.cancel_edit();
                                } else {
                                    action.start_edit(None);
                                }
                            })
                            .tooltip(zgx::compose::Tooltip::from(if active { "Cancel the edit  Esc" } else { "Add a criterion" }))
                    },
                )),
        )
        .child(switch_or_none(
            move || {
                notice.with(|panel| {
                    if panel.edit.is_some() {
                        if draft.with(|value| Draft::parse(value).is_show()) {
                            "↑ ↓ Suggestions  ·  Comma Next field  ·  Enter Apply  ·  Esc Cancel"
                                .into()
                        } else {
                            "↑ ↓ Suggestions  ·  Enter Apply  ·  Esc Cancel".into()
                        }
                    } else {
                        // Browsing keys are in F1 (`ConfigStrip`).
                        String::new()
                    }
                })
            },
            |hint: String, _| (!hint.is_empty()).then(|| text(hint).text_size(11.).text_color(MUTED)),
        ))
        .child(source_view(source))
        .child(actions_view(actions))
        .child(dialog_view(dialog))
}

/// Source (REQ-COLLECTION-01): a query, or a manual list whose members are
/// chosen. **Create from selection** starts a list from the marked items.
fn source_view(collection: Collection) -> View {
    let slot = collection.slot;
    let state = collection.clone();
    switch(
        move || {
            let manual = state.with(|config| config.members().is_some());
            let busy = state.panel.with(|panel| panel.edit.is_some() || panel.dialog.is_some());
            (manual, busy, state.panel.with(|panel| panel.marked.len()))
        },
        move |(manual, busy, marked), _| {
            let choice = |label: &'static str, id: &'static str, chosen: bool, run: Rc<dyn Fn(&Collection)>| {
                let pane = collection.clone();
                control(label)
                    .id(slot.id(id))
                    .accessible_label(format!("Source {label}{}", if chosen { ", selected" } else { "" }))
                    .h(24.)
                    .text_size(12.)
                    .bg(if chosen { CURSOR } else { CONTROL })
                    .focusable(!busy)
                    .on_click(move || run(&pane))
            };
            let from_selection = collection.clone();
            let mut line = row()
                .w_full()
                .gap(6.)
                .items_center()
                .flex_wrap()
                .child(text("Source").text_size(12.).text_color(MUTED))
                .child(choice("Query", "source-query", !manual, Rc::new(|c| c.use_query())))
                .child(choice("Manual list", "source-manual", manual, Rc::new(|c| c.use_manual_list())))
                .child(
                    control(if marked == 0 { "Create from selection".to_string() } else { format!("Create from selection ({marked} marked)") })
                        .id(slot.id("create-from-selection"))
                        .accessible_label("Create from selection")
                        .h(24.)
                        .text_size(12.)
                        .focusable(!busy)
                        .on_click(move || from_selection.create_from_selection()),
                );
            if !manual {
                line = line.child(
                    text("Mark rows with Space, then Create from selection to start a manual list.")
                        .text_size(11.)
                        .text_color(MUTED),
                );
            }
            column().w_full().gap(6.).child(line).child(members_view(collection.clone(), manual))
        },
    )
}

/// A manual list's editor: search to add items, remove and reorder, and the
/// members that no item has any more.
fn members_view(collection: Collection, manual: bool) -> View {
    if !manual {
        return div();
    }
    let slot = collection.slot;
    let search = collection.clone();
    let results = collection.clone();
    let gone = collection.clone();
    let key_pane = collection.clone();
    let focus = collection.focus.clone();
    let draft = collection.add_draft.clone();
    let action = |label: &'static str, id: &'static str, run: Rc<dyn Fn(&Collection)>| {
        let pane = collection.clone();
        control(label)
            .id(slot.id(id))
            .accessible_label(label)
            .h(24.)
            .text_size(12.)
            .on_click(move || run(&pane))
    };
    column()
        .w_full()
        .gap(6.)
        .p(8.)
        .rounded(6.)
        .border(1.)
        .border_color(zgx::theme::tok::BORDER)
        .child(
            text_signal({
                let count = collection.clone();
                move || {
                    let n = count.with(|config| config.members().map_or(0, <[String]>::len));
                    format!("Manual list · {n} item{}", if n == 1 { "" } else { "s" })
                }
            })
            .id(slot.id("members-count"))
            .text_size(12.)
            .font_weight(600),
        )
        .child(
            text_input("Add items: search by name, type or tag", draft)
                .id(slot.id("member-search"))
                .accessible_label("Add items")
                .w_full()
                .h(28.)
                .px(8.)
                .border(1.)
                .border_color(zgx::theme::tok::BORDER_STRONG)
                .rounded(5.)
                .on_mount(move |node| {
                    focus.borrow_mut().add = Some(node.clone());
                })
                .on_event(move |event| {
                    let pane = key_pane.clone();
                    key_event(event, move |key, _| match key {
                        Key::ArrowDown | Key::ArrowUp => {
                            let n = pane.saved.search(&pane.add_draft.get(), 8).len();
                            pane.add_index.update(|index| {
                                *index = if *key == Key::ArrowDown { (*index + 1).min(n.saturating_sub(1)) } else { index.saturating_sub(1) };
                            });
                            true
                        }
                        Key::Enter => {
                            let found = pane.saved.search(&pane.add_draft.get(), 8);
                            if let Some(item) = found.get(pane.add_index.get().min(found.len().saturating_sub(1))) {
                                pane.add_member(&item.id.clone());
                            }
                            true
                        }
                        Key::Escape => {
                            if pane.add_draft.with(String::is_empty) {
                                pane.focus(|focus| focus.strip.as_ref());
                            } else {
                                pane.add_draft.set(String::new());
                            }
                            true
                        }
                        _ => false,
                    })
                }),
        )
        .child(switch_or_none(
            move || {
                let found = search.saved.search(&search.add_draft.get(), 8);
                let present = search.with(|config| config.members().map(<[String]>::to_vec).unwrap_or_default());
                let at = search.add_index.get().min(found.len().saturating_sub(1));
                (!found.is_empty()).then_some((found, present, at))
            },
            move |state, _| {
                let (found, present, at) = state?;
                Some(column().w_full().gap(2.).children(found.into_iter().enumerate().map(|(index, item)| {
                    let pane = results.clone();
                    let id = item.id.to_string();
                    let added = present.iter().any(|own| own.as_str() == item.id.as_ref());
                    let label = format!("{} · {}{}", item.name, item.kind, if added { " · in the list" } else { "" });
                    control(label.clone())
                        .id(slot.id(&format!("member-result-{index}")))
                        .accessible_label(label)
                        .w_full()
                        .h(26.)
                        .text_size(12.)
                        .bg(if index == at { CURSOR } else { CONTROL })
                        .focusable(false)
                        .focus_on_press(false)
                        .on_click(move || pane.add_member(&id))
                })))
            },
        ))
        .child(
            row()
                .w_full()
                .gap(6.)
                .flex_wrap()
                .child(action("Remove from collection", "member-remove", Rc::new(|c| c.remove_from_collection())))
                .child(action("Move up", "member-up", Rc::new(|c| c.move_member(true))))
                .child(action("Move down", "member-down", Rc::new(|c| c.move_member(false)))),
        )
        .child(switch_or_none(
            move || {
                let items = gone.items();
                gone.with(|config| config.unavailable(&items).into_iter().map(str::to_string).collect::<Vec<_>>())
            },
            {
                let gone = collection.clone();
                move |missing: Vec<String>, _| {
                    (!missing.is_empty()).then(|| {
                        column().w_full().gap(2.).children(missing.into_iter().enumerate().map(|(index, id)| {
                            let pane = gone.clone();
                            let target = id.clone();
                            row()
                                .w_full()
                                .gap(8.)
                                .items_center()
                                .child(
                                    text(format!("Unavailable: {id}"))
                                        .selectable(true)
                                        .id(slot.id(&format!("member-unavailable-{index}")))
                                        .text_size(12.)
                                        .text_color(zgx::theme::tok::DANGER)
                                        .grow()
                                        .min_w(0.),
                                )
                                .child(
                                    control("Remove")
                                        .id(slot.id(&format!("member-unavailable-remove-{index}")))
                                        .accessible_label(format!("Remove unavailable {id} from the collection"))
                                        .h(24.)
                                        .text_size(12.)
                                        .on_click(move || pane.remove_ids(std::slice::from_ref(&target)))
                                )
                        }))
                    })
                }
            },
        ))
}

/// The widget's commands (REQ-COLLECTION-02): save, copy, rename, delete, new.
fn actions_view(collection: Collection) -> View {
    let slot = collection.slot;
    let state = collection.panel.clone();
    let pane = collection.clone();
    switch(
        move || {
            let unsaved = pane.saved.is_unsaved(&pane.config_id());
            let busy = state.with(|panel| panel.edit.is_some() || panel.dialog.is_some());
            (unsaved, busy)
        },
        move |(unsaved, busy), _| {
            let button = |label: &'static str, id: &'static str, run: Rc<dyn Fn(&Collection)>| {
                let pane = collection.clone();
                control(label)
                    .id(slot.id(id))
                    .accessible_label(label)
                    .h(24.)
                    .text_size(12.)
                    .focusable(!busy)
                    .on_click(move || run(&pane))
            };
            let mut line = row().w_full().gap(6.).flex_wrap();
            if unsaved {
                line = line.child(button("Save collection", "config-save", Rc::new(|c| c.ask(Dialog::Save))));
            } else {
                line = line
                    .child(button("Save a copy", "config-copy", Rc::new(|c| c.ask(Dialog::Copy))))
                    .child(button("Rename collection", "config-rename", Rc::new(|c| c.ask(Dialog::Rename))))
                    .child(button("Delete collection", "config-delete", Rc::new(|c| c.ask(Dialog::Delete))));
            }
            line.child(button("New collection", "config-new", Rc::new(|c| c.new_collection())))
        },
    )
}

/// What the widget asks after Save, Save a copy, Rename or Delete: a name, or
/// a confirmation that says what the deletion touches.
fn dialog_view(collection: Collection) -> View {
    let slot = collection.slot;
    let state = collection.panel.clone();
    switch_or_none(
        move || state.with(|panel| panel.dialog),
        move |dialog, _| {
            let dialog = dialog?;
            let pane = collection.clone();
            let confirm = collection.clone();
            let cancel = collection.clone();
            let (title, apply) = match dialog {
                Dialog::Save => ("Save collection as", "Save"),
                Dialog::Copy => ("Save a copy as", "Save a copy"),
                Dialog::Rename => ("Rename collection to", "Rename"),
                Dialog::Delete => ("", "Delete"),
            };
            let body = if dialog == Dialog::Delete {
                let id = pane.config_id();
                let (showing, sources) = pane.usage(&id);
                let name = pane.config().name;
                let mut used = format!("Delete the saved collection {name}? It is open in {showing} panel{}", if showing == 1 { "" } else { "s" });
                if sources > 0 {
                    used.push_str(&format!(" and is the source of {sources} Resolve blockers panel{}", if sources == 1 { "" } else { "s" }));
                }
                used.push_str(". Those panels keep what they show as an unsaved collection; the items are not touched.");
                text(used).id(slot.id("config-delete-detail")).selectable(true).text_size(12.).text_wrap(true).w_full()
            } else {
                text(title).text_size(12.).text_color(MUTED)
            };
            let input = (dialog != Dialog::Delete).then(|| {
                let key = pane.clone();
                let focus = pane.focus.clone();
                text_input("Collection name", pane.name_draft.clone())
                    .id(slot.id("config-name-input"))
                    .w(220.)
                    .h(28.)
                    .px(8.)
                    .border(1.)
                    .border_color(zgx::theme::tok::ACCENT)
                    .rounded(5.)
                    .on_mount(move |node| {
                        node.focus();
                        let end = key.name_draft.with(String::len);
                        node.set_selection(0, end);
                        focus.borrow_mut().name = Some(node);
                    })
                    .on_event({
                        let key = pane.clone();
                        move |event| {
                            key_event(event, |k, _| match k {
                                Key::Enter => {
                                    key.confirm_dialog();
                                    true
                                }
                                Key::Escape => {
                                    key.cancel_dialog();
                                    true
                                }
                                _ => false,
                            })
                        }
                    })
            });
            Some(
                column()
                    .w_full()
                    .gap(6.)
                    .p(8.)
                    .rounded(6.)
                    .border(1.)
                    .border_color(zgx::theme::tok::BORDER)
                    .child(body)
                    .child(
                        row()
                            .gap(6.)
                            .items_center()
                            .children(input)
                            .child(
                                control(apply)
                                    .id(slot.id("config-dialog-apply"))
                                    .accessible_label(apply)
                                    .on_click(move || confirm.confirm_dialog()),
                            )
                            .child(
                                control("Cancel")
                                    .id(slot.id("config-dialog-cancel"))
                                    .accessible_label("Cancel")
                                    .on_click(move || cancel.cancel_dialog()),
                            ),
                    ),
            )
        },
    )
}

/// One chip (`ConfigStrip`): its field and operator, then its value in bold.
fn chip_view(chip: &model::Chip) -> View {
    let label = chip.label();
    let (head, value) = label.split_at(chip.value_start().min(label.len()));
    button()
        .h(22.)
        .px(8.)
        .rounded(5.)
        .border(1.)
        .items_center()
        .accessible_label(label.clone())
        .child(text(head.to_string()).text_size(12.).text_color(zgx::theme::tok::TEXT_SECONDARY))
        .child(text(value.to_string()).text_size(12.).font_weight(600).text_color(zgx::theme::tok::TEXT_PRIMARY))
}

fn row_node_id(slot: Slot, key: &RowKey) -> String {
    let key = match key {
        RowKey::Group(name) => format!("row-group-{name}"),
        RowKey::Item(id) => format!("row-item-{id}"),
        // One placement: the ancestry makes the id its own.
        RowKey::Placed { path, id } => format!("row-item-{id}-under-{path}"),
    };
    slot.id(&key)
}

/// The least width a row's title keeps, however narrow the panel.
const TITLE_MIN_WIDTH: f32 = 90.;

/// A cell of `column` in a row: as wide as the column is, which a drag changes.
fn column_cell(collection: &Collection, column: Column, label: impl Into<String>) -> View {
    let pane = collection.clone();
    // A column gives way before the title does when the panel is narrow.
    text(label)
        .reactive_style(move || Styles::new().w(pane.column_width(column)))
        .min_w(0.)
        .shrink_0()
        .text_size(12.)
        .text_color(MUTED)
        .text_overflow(TextOverflow::Ellipsis)
}

/// A column's header: its label, and at its right edge a handle that drags
/// to resize it (arrows resize it from the keyboard, a double click puts it
/// back). The width is saved with the slot, in its view.
fn header_cell(collection: &Collection, column: Column, small: bool, named: bool) -> View {
    let slot = collection.slot;
    let width = {
        let pane = collection.clone();
        move || Styles::new().w(pane.column_width(column))
    };
    let label = text(column.label())
        .w_full()
        .min_w(0.)
        .text_size(if small { 11. } else { 12. })
        .text_color(if small { zgx::theme::tok::TEXT_TERTIARY } else { MUTED })
        .text_overflow(TextOverflow::Ellipsis)
        .pointer_events(false);
    let cell = row()
        .relative()
        .reactive_style(width)
        .min_w(0.)
        .shrink_0()
        .items_center()
        .child(label)
        .child(resize_handle(collection, column, named));
    if named { cell.id(slot.id(&format!("column-{}", column.id()))) } else { cell }
}

/// The drag handle on a column header's right edge.
fn resize_handle(collection: &Collection, column: Column, named: bool) -> View {
    let pane = collection.clone();
    let slot = collection.slot;
    // Where the drag started: the pointer, and the width then.
    let grab: Rc<Cell<Option<(f32, f32)>>> = Rc::default();
    let handle = div()
        .absolute()
        .right(0.)
        .top(0.)
        .bottom(0.)
        .w(6.)
        .cursor(zgx::cursor::Cursor::ColResize)
        .focusable(true)
        .role(zgx::semantics::Role::Splitter)
        .accessible_label(format!("Resize {} column", column.label()))
        .hover(|style| style.bg(zgx::theme::tok::BORDER_STRONG))
        .focus(|style| style.bg(zgx::theme::tok::ACCENT))
        .on_event(move |cx| {
            if cx.phase == EventPhase::Capture {
                return;
            }
            let now = pane.column_width(column);
            let next = match cx.event.clone() {
                InputEvent::PointerDown { x, button: PointerButton::Primary, .. } => {
                    cx.focus();
                    if cx.click_count() >= 2 {
                        pane.set_column_width(column, column.default_width());
                    } else {
                        grab.set(Some((x, now)));
                        cx.capture_pointer();
                    }
                    cx.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                InputEvent::PointerMove { x, .. } => grab.get().map(|(from, start)| start + x - from),
                InputEvent::PointerUp { button: PointerButton::Primary, .. } | InputEvent::PointerCancel | InputEvent::Blur => {
                    if grab.take().is_some() {
                        cx.release_pointer();
                        pane.set_column_width(column, now);
                    }
                    return;
                }
                InputEvent::KeyDown { key, modifiers, .. } => {
                    let step = if modifiers.shift { 50. } else { 10. };
                    match key {
                        Key::ArrowLeft => {
                            pane.set_column_width(column, now - step);
                        }
                        Key::ArrowRight => {
                            pane.set_column_width(column, now + step);
                        }
                        Key::Home => pane.set_column_width(column, Column::WIDTH_RANGE.0),
                        Key::End => pane.set_column_width(column, Column::WIDTH_RANGE.1),
                        _ => return,
                    }
                    cx.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                _ => return,
            };
            if let Some(width) = next {
                // The drag shows at once; it is saved when the pointer is released.
                let (min, max) = Column::WIDTH_RANGE;
                pane.live_widths.update(|live| {
                    live.insert(column, width.clamp(min, max));
                });
            }
            cx.prevent_default();
            cx.stop_propagation();
        });
    if named { handle.id(slot.id(&format!("column-resize-{}", column.id()))) } else { handle }
}

/// A row's icon area (`CollectionRow`): its type, then its status, each an
/// icon with its name for a screen reader and on hover, then the bubble of its
/// conversations, which opens them.
const ICON_AREA_WIDTH: f32 = 58.;

fn icon_area(saved: &SavedCollection, item: Option<&model::Item>) -> View {
    let Some(item) = item else { return div().w(ICON_AREA_WIDTH).shrink_0() };
    let mut area = row().w(ICON_AREA_WIDTH).shrink_0().gap(4.).items_center();
    area = area.child(
        crate::list::tip(
            crate::icons::icon(model::kind_glyph(item.kind), 14.)
                .accessible_label(item.kind)
                .text_color(zgx::theme::tok::TEXT_TERTIARY),
            item.kind,
        ),
    );
    if let Some((glyph, color)) = model::status_glyph(item.status) {
        area = area.child(
            crate::list::tip(
                crate::icons::icon(glyph, 14.)
                    .accessible_label(item.status)
                    .reactive_style(move || Styles::new().text_color(rgba(color(crate::theme::theme())))),
                item.status,
            ),
        );
    }
    let mark = saved.chat_mark.borrow().clone();
    if let (Some(mark), Some(open)) = (mark, saved.discuss_hook()) {
        let (read, id) = (item.id.to_string(), item.id.to_string());
        area = area.child(switch_or_none(
            move || mark(&read),
            move |mark, _| {
                let (open, id) = (open.clone(), id.clone());
                mark.map(|mark| {
                    crate::list::tip(
                        button()
                            .focus_on_press(false)
                            .bg(rgba(0))
                            .accessible_label(mark.label())
                            .child(crate::chat::bubble(mark, 14.))
                            .on_click(move || open(&id)),
                        mark.label(),
                    )
                })
            },
        ));
    }
    area
}

fn column_headers(collection: &Collection, columns: Vec<Column>) -> View {
    row()
        .w_full()
        .h(22.)
        .pl(8.)
        .gap(5.)
        .items_center()
        .child(div().w(24.).shrink_0())
        .child(div().w(ICON_AREA_WIDTH).shrink_0())
        .child(
            text("Title")
                .w(0.)
                .grow()
                .min_w(TITLE_MIN_WIDTH)
                .px(4.)
                .text_size(12.)
                .text_color(MUTED),
        )
        .children(columns.into_iter().map(|column| header_cell(collection, column, false, true)))
}

fn list_row(collection: &Collection, item: Row, columns: &[Column], first_heading: bool, pinned: bool) -> View {
    let heading = item.count;
    let qualifier = item.qualifier.clone();
    let state = collection.panel.clone();
    let key = item.key.clone();
    // The pinned copy of a heading is not the row: it has no name of its own.
    let id = if pinned { format!("{}-pinned", row_node_id(collection.slot, &key)) } else { row_node_id(collection.slot, &key) };
    let id_text = id.clone();
    let disclosure = if item.expandable {
        let action = collection.clone();
        let branch = item.clone();
        let name = item.name.clone();
        let key = item.key.clone();
        let state = collection.panel.clone();
        button()
            .w(24.)
            .h(ROW_HEIGHT)
            .focusable(false)
            .focus_on_press(false)
            .accessible_label(format!("Toggle {name}"))
            .bg(rgba(0))
            .items_center()
            .justify_center()
            .text_color(MUTED)
            .child(zgx::compose::switch(
                move || state.with(|panel| panel.collapsed.contains(&key)),
                |collapsed, _| crate::icons::icon(if collapsed { "alt-arrow-right" } else { "alt-arrow-down" }, 14.),
            ))
            .on_click(move || {
                action.toggle_branch(&branch);
                action.focus(|focus| focus.list.as_ref());
            })
            .tooltip(zgx::compose::Tooltip::from("Expand or collapse  ← →"))
    } else {
        div().w(24.)
    };
    // Nested by a relationship, a row offers that item's relationship details:
    // the inspector, which lists each link (type, other end, who made it).
    let nested_by_link = collection.config().chips.iter().any(|chip| matches!(chip, Chip::NestBy(_)));
    let details_link = (nested_by_link && item.item.is_some() && (item.depth > 0 || matches!(item.key, RowKey::Placed { .. }))).then(|| {
        let (open, row_item) = (collection.clone(), item.clone());
        button()
            .id(format!("{id_text}-relationships"))
            .shrink_0()
            .h(ROW_HEIGHT)
            .px(6.)
            .focusable(false)
            .focus_on_press(false)
            .accessible_label(format!("Relationship details for {}", item.name))
            .bg(rgba(0))
            .items_center()
            .text_color(MUTED)
            .text_size(11.)
            .child(text("Relationships"))
            .on_click(move || {
                open.activate(&row_item);
                open.focus(|focus| focus.list.as_ref());
            })
    });
    let (menu, menu_row) = (collection.clone(), item.clone());
    let action = collection.clone();
    let activate = item.clone();
    // Hover is painted under the row, so it never replaces the cursor's or a
    // mark's highlight (the mockup's `.z-row.cur`).
    let line = row()
        .w_full()
        .h(ROW_HEIGHT)
        .pl(8. + item.depth.min(5) as f32 * 14.)
        .gap(5.)
        .items_center()
        .reactive_style(move || {
            state.with(|panel| {
                if panel.cursor.as_ref() == Some(&key) {
                    Styles::new().bg(CURSOR)
                } else if panel.marked.contains(&key.mark_key()) {
                    Styles::new().bg(zgx::theme::tok::SELECTION_ITEM)
                } else {
                    Styles::new().bg(rgba(0))
                }
            })
        })
        .child(disclosure.shrink_0())
        .children(heading.is_none().then(|| icon_area(&collection.saved, item.item.as_ref())))
        .child(
            button()
                .id(id)
                .w(0.)
                .grow()
                .min_w(TITLE_MIN_WIDTH)
                .h(ROW_HEIGHT)
                .px(4.)
                .gap(6.)
                .items_center()
                .focusable(false)
                .focus_on_press(false)
                .bg(rgba(0))
                .hover(|style| style.bg(rgba(0)))
                .active(|style| style.bg(rgba(0)))
                .child(match heading {
                    // A group heading: its name and count, quieter than the rows.
                    Some(_) => crate::links::text(item.name.to_string()).text_size(12.).text_color(zgx::theme::tok::TEXT_SECONDARY),
                    None => crate::links::text(item.name.to_string()).min_w(0.).text_overflow(TextOverflow::Ellipsis),
                })
                // What tells it from a row of the same name.
                .children(qualifier.map(|qualifier| {
                    let qualifier_id = format!("{}-qualifier", id_text);
                    text(qualifier)
                        .id(qualifier_id)
                        .shrink_0()
                        .max_w(220.)
                        .text_size(11.)
                        .text_color(zgx::theme::tok::TEXT_TERTIARY)
                        .text_overflow(TextOverflow::Ellipsis)
                }))
                .children(heading.map(|count| text(count.to_string()).text_size(12.).text_color(zgx::theme::tok::TEXT_TERTIARY)))
                .on_click(move || {
                    action.activate(&activate);
                    action.focus(|focus| focus.list.as_ref());
                }),
        )
        .children(details_link)
        .children(columns.iter().copied().map(|column| match heading {
            // A group heading carries the column labels (`CollectionRow`).
            // The first heading's labels are the columns' headers.
            Some(_) => header_cell(collection, column, true, first_heading),
            None => match item.item.as_ref().filter(|item| column == Column::Running && item.session.is_some()) {
                // A running time moves on by itself, from the start time.
                Some(running) => {
                    let (collection, running, clock) = (collection.clone(), running.clone(), collection.saved.clock.clone());
                    zgx::compose::switch(move || clock.get(), move |_, _| column_cell(&collection, column, column.value(&running)))
                }
                None => column_cell(
                    collection,
                    column,
                    item.item
                        .as_ref()
                        .map_or_else(String::new, |item| column.value(item)),
                ),
            },
        }));
    div()
        .w_full()
        .h(ROW_HEIGHT)
        .hover(|style| style.bg(zgx::theme::tok::HOVER))
        .on_event(move |event| {
            if event.phase != EventPhase::Capture
                && let InputEvent::PointerDown { x, y, button: PointerButton::Secondary } = event.event
            {
                menu.row_menu(&menu_row, Some((x, y)));
                event.prevent_default();
            }
        })
        .child(line)
}

fn window_keys(
    collection: &Collection,
    escape_down: &Cell<bool>,
    event: &mut EventContext,
) {
    if event.phase == EventPhase::Bubble {
        return;
    }
    let (pressed, key, modifiers, repeat) = match &event.event {
        InputEvent::KeyDown {
            key,
            modifiers,
            repeat,
        } => (true, key, modifiers, *repeat),
        InputEvent::KeyUp { key, modifiers } => (false, key, modifiers, false),
        _ => return,
    };
    if *key != Key::Escape
        && event.key_code() != Some("Escape")
        && !matches!(key, Key::Character(value) if modifiers.control && value == "[")
    {
        return;
    }

    // The draft belongs to the config even if Tab has already left the editor.
    // Consume the matching release so one press never also closes the strip.
    let handled = if pressed {
        escape_down.get()
    } else {
        escape_down.replace(false)
    };
    let editing = collection.panel.with(|panel| panel.edit.is_some()).then_some(collection);
    if editing.is_some() || handled {
        if pressed {
            escape_down.set(true);
        }
        if let Some(collection) = editing
            && !repeat
            && (pressed || !handled)
        {
            collection.cancel_edit();
        }
        event.prevent_default();
        event.stop_propagation();
    }
}

/// The collection's title bar (`Window`: the slot's title is what it shows):
/// the config's name, which opens its chips, and the count.
fn collection_title(collection: Collection) -> View {
    let slot = collection.slot;
    let config = collection.clone();
    let headers = collection.panel.clone();
    let toggle = collection.clone();
    let header_focus = collection.focus.clone();
    let count = collection.clone();
    let editable = collection.saved.writer.is_some();
    let analyze = collection.clone();
    if editable {
        row()
            .gap(8.)
            .items_center()
            .child(
                button()
                    .id(slot.id("config-name"))
                    .h(24.)
                    .px(6.)
                    .gap(4.)
                    .rounded(6.)
                    .items_center()
                    .bg(rgba(0))
                    .hover(|style| style.bg(zgx::theme::tok::HOVER))
                    .accessible_description("Show or hide the collection's criteria, columns and actions")
                    .expanded_when({
                        let open = collection.panel.clone();
                        move || open.with(|panel| panel.open)
                    })
                    .reactive_style({
                        // Open reads as pressed: it stays open until clicked again.
                        let open = collection.panel.clone();
                        move || {
                            if open.with(|panel| panel.open) {
                                Styles::new().bg(zgx::theme::tok::SELECTION_ITEM)
                            } else {
                                Styles::new().bg(rgba(0))
                            }
                        }
                    })
                    .child(zgx::compose::switch(
                        move || headers.with(|panel| panel.open),
                        |open, _| crate::icons::icon(if open { "alt-arrow-down" } else { "alt-arrow-right" }, 14.).text_color(MUTED),
                    ))
                    .child(text_signal(move || config.with(|config| config.name.clone())).font_weight(600))
                    .on_mount(move |node| {
                        header_focus.borrow_mut().header = Some(node);
                    })
                    .on_click(move || toggle.toggle_config()),
            )
            .child(
                text_signal(move || {
                    count.panel.with(|panel| {
                        let total = count.total();
                        let chips = count.config().shown_len();
                        let chips = match chips {
                            0 => String::new(),
                            1 => "1 chip · ".into(),
                            n => format!("{n} chips · "),
                        };
                        match panel.marked.len() {
                            0 => format!("{chips}{total} items"),
                            marked => format!("{chips}{total} items · {marked} marked"),
                        }
                    })
                })
                .id(slot.id("collection-count"))
                .text_color(MUTED)
                .text_size(12.),
            )
            .child(div().grow())
            .child(improve::analyze_button(&analyze))
    } else {
        row()
            .gap(8.)
            .items_center()
            .child(
                text_signal(move || config.with(|config| config.name.clone()))
                    .id("saved-outline-name")
                    .font_weight(600)
                    .text_size(crate::theme::TEXT_MD),
            )
            .child(text_signal(move || format!("{} items", count.total())).text_color(MUTED).text_size(12.))
    }
}

fn panel_view(
    collection: Collection,
    active: Rc<Cell<Option<Slot>>>,
) -> View {
    let slot = collection.slot;
    let show_config = collection.panel.clone();
    let config_builder = collection.clone();
    let display = collection.clone();
    let headers = collection.clone();
    let editable = collection.saved.writer.is_some();
    column()
        .grow()
        .flex_basis(0.)
        .min_w(0.)
        .h_full()
        .px(6.)
        .py(4.)
        .gap(4.)
        .on_event(move |event| {
            if event.phase != EventPhase::Bubble && matches!(event.event, InputEvent::Focus) {
                active.set(Some(slot));
            }
        })
        .child(switch_or_none(
            move || show_config.with(|panel| panel.open),
            move |open, _| open.then(|| config_view(config_builder.clone())),
        ))

        .child(switch(
            move || display.with(|config| (config.columns().to_vec(), config.chips.iter().any(|chip| matches!(chip, model::Chip::Group(_))))),
            move |(columns, grouped), _| if grouped { div() } else { column_headers(&headers, columns) },
        ))
        .child(rows_pane(collection.clone(), editable))
}

/// What the rows pane shows, worked out once for every row mounted: the
/// rows, a key for each that is unique (a virtual list refuses two alike),
/// where the group headings are, and the columns they carry.
#[derive(Clone, PartialEq)]
struct Shown {
    rows: Vec<Row>,
    keys: Vec<String>,
    headings: Vec<usize>,
    columns: Vec<Column>,
}

impl Shown {
    fn of(slot: Slot, rows: Vec<Row>, columns: Vec<Column>) -> Self {
        let mut seen = BTreeMap::<String, usize>::new();
        let keys = rows
            .iter()
            .map(|row| {
                let key = row_node_id(slot, &row.key);
                match seen.entry(key.clone()) {
                    std::collections::btree_map::Entry::Vacant(free) => {
                        free.insert(1);
                        key
                    }
                    std::collections::btree_map::Entry::Occupied(mut again) => {
                        *again.get_mut() += 1;
                        format!("{key}~{}", again.get())
                    }
                }
            })
            .collect();
        let headings = rows.iter().enumerate().filter(|(_, row)| row.count.is_some()).map(|(index, _)| index).collect();
        Self { rows, keys, headings, columns }
    }

    /// The heading of the group the row at `top` is in, if any.
    fn heading_at(&self, top: usize) -> Option<usize> {
        let before = self.headings.partition_point(|heading| *heading <= top);
        before.checked_sub(1).map(|at| self.headings[at])
    }
}

/// The list of rows: only the rows in view, and a margin, are built
/// (`zgx::compose::virtual_list`), however many items the collection holds.
/// With groups, the heading of the group in view stays pinned at the top,
/// carrying the column labels.
fn rows_pane(collection: Collection, editable: bool) -> View {
    let slot = collection.slot;
    let runtime = collection.saved.runtime.clone();
    let offset = collection.offset.clone();
    let viewport = collection.viewport.clone();
    let listen = collection.clone();
    let list_focus = collection.focus.clone();
    let cursor = collection.panel.clone();
    let compute = collection.clone();
    let missing = collection.clone();
    let empty_check = collection.clone();
    let shown = runtime.signal(Rc::new(Shown::of(slot, Vec::new(), Vec::new())));
    let source = shown.clone();
    let source_effect = runtime.effect_now(move || {
        let rows = compute.rows();
        let columns = compute.with(|config| config.columns().to_vec());
        source.set(Rc::new(Shown::of(slot, rows, columns)));
    });
    let count_of = shown.clone();
    let key_of = shown.clone();
    let build_of = shown.clone();
    let build_pane = collection.clone();
    let pinned = shown.clone();
    let pinned_pane = collection.clone();
    let pinned_offset = offset.clone();
    let empty = shown.clone();
    zgx::compose::component(move |cx| {
        cx.retain(source_effect);
        let list = zgx::compose::virtual_list(
            offset,
            ROW_HEIGHT,
            6,
            move || count_of.with(|shown| shown.rows.len()),
            move |index| key_of.with(|shown| shown.keys.get(index).cloned().unwrap_or_default()),
            move |index, _key, _cx| {
                let shown = build_of.clone();
                let pane = build_pane.clone();
                switch(
                    move || {
                        let at = index.get();
                        shown.with(|shown| {
                            (
                                shown.rows.get(at).cloned(),
                                shown.columns.clone(),
                                shown.headings.first() == Some(&at),
                            )
                        })
                    },
                    move |(row, columns, first), _| match row {
                        Some(row) => list_row(&pane, row, &columns, first, false),
                        None => div(),
                    },
                )
            },
        )
        .id(slot.id("collection-pane"))
        .scrollbar_style(crate::list::scrollbar_style())
        .w_full()
        .h_full()
        .focusable(true)
        .accessible_label("Collection rows")
        .active_descendant(move || {
            cursor.with(|panel| panel.cursor.as_ref().map(|key| row_node_id(slot, key)))
        })
        // The slot's edge shows focus (`Window`); the list draws no ring.
        .on_mount(move |node| {
            // The list fills the slot: what is shown is what the layout gave it.
            let measured = viewport.clone();
            let sized = node.clone();
            node.on_layout(move || {
                if let Some(scene) = sized.scene() {
                    let height = scene.borrow().bounds(sized.node()).height;
                    if height > 0. && (measured.with_untracked(|h| *h) - height).abs() > 0.5 {
                        measured.set(height);
                    }
                }
            });
            list_focus.borrow_mut().list = Some(node);
        })
        .on_event(move |event| {
            if event.phase == EventPhase::Target {
                match event.event {
                    InputEvent::Focus => listen.list_focus_changed(true),
                    InputEvent::Blur => listen.list_focus_changed(false),
                    _ => {}
                }
            }
            key_event(event, |key, modifiers| listen.edit_key(key, modifiers) || listen.list_key(key, modifiers.shift, modifiers.alt));
        });
        // The heading of the group in view, over the rows (sticky): it is the
        // heading of the row at the top, whose own row it covers.
        let sticky = switch_or_none(
            move || {
                let top = (pinned_offset.get() / ROW_HEIGHT).floor().max(0.) as usize;
                pinned.with(|shown| {
                    let heading = shown.heading_at(top)?;
                    Some((shown.rows[heading].clone(), shown.columns.clone()))
                })
            },
            move |pinned, _| {
                pinned.map(|(row, columns)| {
                    div()
                        .id(slot.id("sticky-heading"))
                        .absolute()
                        .top(0.)
                        .left(0.)
                        .right(0.)
                        .h(ROW_HEIGHT)
                        .bg(zgx::theme::tok::BACKGROUND)
                        .child(list_row(&pinned_pane, row, &columns, false, true))
                })
            },
        );
        // Nothing to list: why, and what to do about it.
        let nothing = switch_or_none(
            move || empty.with(|shown| shown.rows.is_empty()),
            move |is_empty, _| {
                if !is_empty {
                    return None;
                }
                if !editable {
                    return Some(text("This outline has no items.").p(12.));
                }
                let edit = missing.clone();
                let lost = empty_check.missing_config().is_some();
                let members = empty_check.with(|config| config.members().is_some());
                Some(
                    column()
                        .absolute()
                        .top(0.)
                        .left(0.)
                        .p(12.)
                        .gap(8.)
                        .child(
                            text(if lost {
                                "This collection was deleted. Open another, or start a new one."
                            } else if members {
                                "No items yet"
                            } else {
                                "No matches"
                            })
                            .id(slot.id("collection-empty")),
                        )
                        .child(
                            row().gap(8.).children(lost.then(|| {
                                let pick = missing.clone();
                                control("Open collection")
                                    .id(slot.id("collection-empty-open"))
                                    .on_click(move || {
                                        if let Some(open) = pick.saved.pick_collection.borrow().clone() {
                                            open(pick.slot.0);
                                        }
                                    })
                            }))
                            .child(
                            control(if lost {
                                "New collection"
                            } else if members {
                                "Add items"
                            } else {
                                "Edit filters"
                            })
                            .id(slot.id("collection-empty-action"))
                            .on_click(move || {
                                if edit.missing_config().is_some() {
                                    edit.new_collection();
                                } else if edit.with(|config| config.members().is_some()) {
                                    edit.open_widget();
                                    edit.focus(|focus| focus.add.as_ref());
                                } else {
                                    edit.open_widget();
                                }
                            }),
                            ),
                        ),
                )
            },
        );
        div()
            .relative()
            .grow()
            .flex_basis(0.)
            .min_h(0.)
            .w_full()
            .child(list)
            .child(nothing)
            .child(sticky)
    })
}

/// The inspector panel's body for `item`, opened from `collection`'s slot.
/// The decision card: the question, numbered options, and the answer once given.
/// Answering here answers it everywhere the decision is shown.
/// A decision on an item. `compact` is the inspector's card (`DecisionCard`):
/// a header, the question, and the options as one row of buttons; otherwise each
/// option is numbered with what it changes (Resolve blockers).
/// The decision cards of the item `item_id`, following its decisions: nothing
/// while it has none. A card keeps its place (and its focus) as its decision
/// changes, and a change to another item's decision leaves these alone.
fn decision_cards(slot: Slot, saved: &Rc<SavedCollection>, item_id: &str, compact: bool) -> View {
    use zgx::theme::tok;
    let (saved, item_id) = (saved.clone(), item_id.to_string());
    let (decisions, key) = (saved.decisions.clone(), item_id.clone());
    switch_or_none(
        move || decisions.with(|all| !decision::for_item(all, &key).is_empty()),
        move |any, _| {
            any.then(|| {
                let (decisions, key) = (saved.decisions.clone(), item_id.clone());
                let (saved_, item) = (saved.clone(), item_id.clone());
                let cards = crate::list::rows(
                    &saved.runtime,
                    move || {
                        decisions.with(|all| decision::for_item(all, &key).into_iter().map(|d| (d.id.to_string(), ())).collect())
                    },
                    move |id: String, ()| one_decision(slot, &saved_, &item, id, compact),
                )
                .flex_col()
                .w_full()
                .gap(6.);
                let failure = saved.decision_error.clone();
                // Resolve blockers shows it below, where it outlasts the card.
                let warning = compact.then(|| stuck::warning(slot, &saved, Some(&item_id)));
                column()
                    .w_full()
                    .gap(6.)
                    .mb(if compact { 4. } else { 0. })
                    .child(cards)
                    .children(warning)
                    .child(switch_or_none(move || failure.get(), move |error, _| {
                        (!error.is_empty()).then(|| {
                            text(error)
                                .id(slot.id("decision-error"))
                                .w_full()
                                .text_wrap(true)
                                .text_size(crate::theme::TEXT_SM)
                                .text_color(tok::DANGER)
                        })
                    }))
            })
        },
    )
}

/// One decision's card: its content follows the decision, and the correction
/// being written is apart from it.
fn one_decision(slot: Slot, saved: &Rc<SavedCollection>, item_id: &str, id: String, compact: bool) -> View {
    use zgx::theme::tok;
    let found_in = {
        let (decisions, id) = (saved.decisions.clone(), id.clone());
        move || decisions.with(|all| all.iter().find(|d| d.id.as_ref() == id).cloned())
    };
    let content = {
        let (saved, item_id) = (saved.clone(), item_id.to_string());
        switch(found_in.clone(), move |found, _| match found {
            Some(found) => {
                let (request, step) = (found.id.to_string(), found.kind == decision::Kind::Step);
                let card = decision_content(slot, &saved, &item_id, found, compact);
                // (A plan step handed back is no request.)
                if step { card } else { confusing::flaggable(&saved, slot.id(&format!("decision-{request}")), &request, card) }
            }
            None => column(),
        })
    };
    let correcting = {
        let (correcting, key) = (saved.correcting.clone(), id.clone());
        let (saved, id) = (saved.clone(), id.clone());
        switch_or_none(
            move || {
                correcting.get().as_deref() == Some(key.as_str()) && found_in().is_some_and(|d| d.answered_option().is_some())
            },
            move |open, _| open.then(|| correction_editor(slot, &saved, id.clone())),
        )
    };
    column()
        .id(slot.id(&format!("decision-{id}-card-1")))
        .focusable(true)
        .w_full()
        .gap(8.)
        .p(12.)
        .rounded(crate::theme::RADIUS_LG)
        .border(1.)
        .border_color(tok::BORDER_STRONG)
        .bg(tok::SURFACE_RAISED)
        .child(content)
        .child(correcting)
}

/// Where the user writes what the agent should know after an answer.
fn correction_editor(slot: Slot, saved: &Rc<SavedCollection>, id: String) -> View {
    use zgx::theme::tok;
    let (send, cancel, send_id) = (saved.clone(), saved.clone(), id.clone());
    column()
        .w_full()
        .gap(8.)
        .child(
            text("An answer can't be taken back. Tell the agent what it should know now; it reads this with the answer.")
                .w_full()
                .text_wrap(true)
                .text_size(crate::theme::TEXT_XS)
                .text_color(tok::TEXT_TERTIARY),
        )
        .child(
            zgx::compose::prelude::text_input("Correction", saved.correction_text.clone())
                .id(slot.id(&format!("decision-{id}-correction-input")))
                .w_full()
                .h(30.)
                .px(8.)
                .border(1.)
                .border_color(tok::BORDER)
                .rounded(5.),
        )
        .child(
            row()
                .gap(6.)
                .child(control("Send to the agent").id(slot.id(&format!("decision-{id}-correction-send"))).on_click(move || {
                    let words = send.correction_text.get();
                    send.give(&send_id, decision::Given::Correction(words.clone()));
                    if !words.trim().is_empty() {
                        send.correcting.set(None);
                    }
                }))
                .child(control("Cancel").on_click(move || {
                    cancel.correcting.set(None);
                })),
        )
}

/// What one decision's card shows.
fn decision_content(
    slot: Slot,
    saved: &Rc<SavedCollection>,
    item_id: &str,
    found: decision::Decision,
    compact: bool,
) -> View {
    use zgx::theme::tok;
    let decisions = saved.decisions.clone();
    let id = found.id.to_string();
    let open = found.answered_option().is_none();
    if open && found.kind == decision::Kind::Credential {
        return stuck::credential_card(slot, saved, &found, compact);
    }
    let mut one = column().w_full().gap(8.);
        if compact {
            one = one.child(
                row()
                    .gap(6.)
                    .items_center()
                    .text_color(if open { tok::ACCENT } else { tok::TEXT_TERTIARY })
                    .child(crate::icons::icon(if open { "status-input" } else { "status-done" }, 14.))
                    .child(text(found.heading(open)).text_size(11.).font_weight(500)),
            );
        }
        // The question in medium weight, as the mockup's card has it; what an
        // agent wrote after its first paragraph is context, in the secondary
        // style, so a long request is not one bold block.
        let (question, context) = match found.question.trim().split_once("\n\n") {
            Some((first, rest)) if !rest.trim().is_empty() => (first.trim().to_string(), Some(rest.trim().to_string())),
            _ => (found.question.trim().to_string(), None),
        };
        one = one.child(crate::markdown::linked(
            &question,
            &slot.id(&format!("decision-{id}-question")),
            if compact { crate::theme::TEXT_MD } else { 15. },
            500,
            saved.opener(item_id),
        ));
        if let Some(context) = context {
            one = one.child(
                crate::markdown::linked(&context, &slot.id(&format!("decision-{id}-context")), crate::theme::TEXT_SM, 400, saved.opener(item_id))
                    .text_color(tok::TEXT_SECONDARY),
            );
        }
        match found.answered_option() {
            Some(chosen) => {
                let reopen = decisions.clone();
                let reopen_id = id.clone();
                one = one.child(
                    row()
                        .gap(8.)
                        .items_center()
                        .child(
                            text(format!("Answered: {chosen}"))
                                .id(slot.id(&format!("decision-{id}-answer")))
                                .grow()
                                .min_w(0.)
                                .text_wrap(true)
                                .text_size(crate::theme::TEXT_SM)
                                .text_color(tok::SUCCESS),
                        )
                        .children((saved.answerer.is_some() && found.kind != decision::Kind::Step).then(|| {
                            let start = saved.clone();
                            let start_id = id.clone();
                            button()
                                .id(slot.id(&format!("decision-{id}-correct")))
                                .accessible_label("Correct the answer: tell the agent what it should know now")
                                .h(crate::theme::CONTROL_HEIGHT_SM)
                                .px(6.)
                                .rounded(crate::theme::RADIUS_SM)
                                .hover(|style| style.bg(tok::HOVER))
                                .child(text("Correct it").text_size(crate::theme::TEXT_SM).text_color(tok::ACCENT))
                                .on_click(move || {
                                    start.correction_text.set(String::new());
                                    start.correcting.set(Some(start_id.clone()));
                                })
                        }))
                        .children(saved.answerer.is_none().then(|| {
                            button()
                                .id(slot.id(&format!("decision-{id}-reopen")))
                                .accessible_label("Change the answer")
                                .h(crate::theme::CONTROL_HEIGHT_SM)
                                .px(6.)
                                .rounded(crate::theme::RADIUS_SM)
                                .hover(|style| style.bg(tok::HOVER))
                                .child(text("Change").text_size(crate::theme::TEXT_SM).text_color(tok::ACCENT))
                                .on_click(move || {
                                    reopen.update(|all| {
                                        decision::set_answer(all, &reopen_id, None).expect("reopen decision");
                                    });
                                })
                        })),
                );
                for correction in &found.corrections {
                    one = one.child(
                        text(format!("You added: {correction}"))
                            .id(slot.id(&format!("decision-{id}-correction")))
                            .w_full()
                            .text_wrap(true)
                            .text_size(crate::theme::TEXT_SM)
                            .text_color(tok::TEXT_SECONDARY),
                    );
                }
            }
            None if compact => {
                // One row of buttons; the recommended option is the primary one.
                let mut options = row().w_full().flex_wrap().gap(6.);
                for (index, option) in found.options.iter().enumerate() {
                    let answer = saved.clone();
                    let answer_id = id.clone();
                    let primary = found.brief.recommended.map_or(index == 0, |r| r == index);
                    options = options.child(
                        button()
                            .id(slot.id(&format!("decision-{id}-option-{}", index + 1)))
                            .accessible_label(format!("{} {}", index + 1, option))
                            .min_h(crate::theme::CONTROL_HEIGHT_SM + 4.)
                            .px(10.)
                            .py(4.)
                            .rounded(crate::theme::RADIUS_MD)
                            .items_center()
                            .bg(if primary { tok::TEXT_PRIMARY } else { tok::BUTTON_BG })
                            .hover(move |style| style.bg(if primary { tok::TEXT_SECONDARY } else { tok::BUTTON_HOVER }))
                            .child(
                                text(option.to_string())
                                    .text_wrap(true)
                                    .min_w(0.)
                                    .text_size(crate::theme::TEXT_SM)
                                    .font_weight(500)
                                    .text_color(if primary { tok::SURFACE_SUNKEN } else { tok::TEXT_PRIMARY }),
                            )
                            .on_click(move || answer.answer(slot, &answer_id, index)),
                    );
                }
                one = one.child(options);
                if let Some(discuss) = saved.discuss_hook() {
                    let item = item_id.to_string();
                    one = one.child(
                        button()
                            .id(slot.id(&format!("decision-{id}-discuss")))
                            .h(crate::theme::CONTROL_HEIGHT_SM)
                            .gap(4.)
                            .items_center()
                            .bg(rgba(0))
                            .text_color(tok::ACCENT)
                            .child(crate::icons::icon("chat-round-line", 13.))
                            .child(text("Discuss with an agent").text_size(crate::theme::TEXT_SM))
                            .on_click(move || discuss(&item)),
                    );
                }
            }
            None => {
                // Each option a card of its own: its number, its name, whether it
                // is recommended, and what it changes (`ResolveBlockers`).
                for (index, option) in found.options.iter().enumerate() {
                    let answer = saved.clone();
                    let answer_id = id.clone();
                    let recommended = found.brief.recommended == Some(index);
                    let effect = found.brief.effects.get(index).cloned().flatten();
                    let mut name = row()
                        .gap(8.)
                        .items_start()
                        .min_w(0.)
                        .child(
                            text(option.to_string())
                                .text_wrap(true)
                                .min_w(0.)
                                .text_size(crate::theme::TEXT_SM)
                                .font_weight(500),
                        );
                    if recommended {
                        name = name.child(
                            text("Recommended")
                                .px(6.)
                                .h(18.)
                                .rounded(4.)
                                .bg(tok::SELECTION_ITEM)
                                .text_size(11.)
                                .text_color(tok::ACCENT),
                        );
                    }
                    one = one.child(
                        button()
                            .id(slot.id(&format!("decision-{id}-option-{}", index + 1)))
                            .accessible_label(format!("{} {}", index + 1, option))
                            .w_full()
                            .p(10.)
                            .gap(10.)
                            .items_start()
                            .justify_start()
                            .rounded(crate::theme::RADIUS_MD)
                            .border(1.)
                            .border_color(tok::BORDER)
                            .bg(tok::SURFACE_OVERLAY)
                            .hover(|style| style.bg(tok::HOVER))
                            .child(
                                text((index + 1).to_string())
                                    .w(18.)
                                    .h(18.)
                                    .shrink_0()
                                    .rounded(4.)
                                    .border(1.)
                                    .border_color(tok::BORDER)
                                    .text_align(zgx::text_layout::TextAlign::Center)
                                    .text_size(11.)
                                    .text_color(tok::TEXT_TERTIARY),
                            )
                            .child(
                                column()
                                    .grow()
                                    .min_w(0.)
                                    .gap(3.)
                                    .child(name)
                                    .children(effect.map(|effect| {
                                        crate::markdown::view(
                                            &effect,
                                            &slot.id(&format!("decision-{id}-effect-{}", index + 1)),
                                            crate::theme::TEXT_SM,
                                            400,
                                        )
                                        .text_color(tok::TEXT_SECONDARY)
                                    })),
                            )
                            .on_click(move || answer.answer(slot, &answer_id, index)),
                    );
                }
            }
        }
        one
}

/// The inspector of the item `id`: its name and reference over everything else,
/// which scrolls. It is built once per item (and again only if the item's kind,
/// which decides the sections, changes): each section follows its own data, so
/// the scroll position, focus and typed text last through a data update.
fn inspect_item(slot: Slot, saved: &Rc<SavedCollection>, id: String) -> View {
    let (head_saved, head_id) = (saved.clone(), id.clone());
    let (body_saved, body_key, body_id) = (saved.clone(), saved.clone(), id.clone());
    column()
        .w_full()
        .min_w(0.)
        .grow()
        .min_h(0.)
        .gap(2.)
        .p(12.)
        .child(switch(
            move || inspect_more::shown_item(&head_saved, &head_id).map(|item| (reference(&item), item.name.to_string())),
            move |found, _| match found {
                Some((reference, name)) => inspect_heading(slot, reference, name),
                None => column(),
            },
        ))
        .child(
            crate::list::scrolled(saved.runtime.signal(0.)).w_full().grow().min_h(0.).child(switch(
                move || inspect_more::shown_item(&body_key, &id).map(|item| item.kind),
                move |_, _| match inspect_more::shown_item(&body_saved, &body_id) {
                    Some(item) => inspect_body(slot, &body_saved, item),
                    None => column(),
                },
            )),
        )
}

/// An outline node's detail is its slug: the reference under its title. An
/// item's detail is its description.
fn reference(item: &Item) -> String {
    if outline_node(item) { item.detail.clone().unwrap_or_else(|| item.id.clone()).to_string() } else { item.id.to_string() }
}

fn inspect_heading(slot: Slot, reference: String, name: String) -> View {
    use zgx::theme::tok;
    column()
        .w_full()
        .gap(2.)
        .child(crate::links::text(name).id(slot.id("inspector-heading")).selectable(true).w_full().text_wrap(true).font_weight(500).text_size(crate::theme::TEXT_MD))
        .child(
            text(reference)
                .id(slot.id("inspector-reference"))
                .selectable(true)
                .font_family("Geist Mono")
                .text_size(crate::theme::TEXT_XS)
                .text_color(tok::TEXT_TERTIARY)
                .mb(6.),
        )
        // A ticket that leads nowhere says why, rather than only being plain.
        .children(tod_core::ref_links::current().problem().map(|why| {
            text(why.to_string()).id(slot.id("inspector-link-problem")).selectable(true).w_full().text_wrap(true).text_size(crate::theme::TEXT_XS).text_color(tok::DANGER)
        }))
}

/// Scroll the inspector in `slot` until `name` shows, then press it.
fn smoke_click(ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: Slot, name: &str) {
    ui.prepare_frame();
    let seen = |ui: &zgx::widgets::Ui, name: &str| view.find(name).and_then(|node| ui.scene.borrow().visible_bounds(node));
    let start = seen(ui, &slot.id("inspector")).expect("the inspector shows");
    let (x, y) = (start.x + start.width / 2., start.y + start.height / 2.);
    for delta_y in [-10_000.].into_iter().chain([80.; 80]) {
        if seen(ui, name).is_some_and(|bounds| bounds.height > 20.) {
            break;
        }
        ui.dispatch(InputEvent::Scroll { x, y, delta_x: 0., delta_y });
        ui.prepare_frame();
    }
    let bounds = seen(ui, name).unwrap_or_else(|| panic!("{name} cannot be scrolled to"));
    let (x, y, button) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2., PointerButton::Primary);
    ui.dispatch(InputEvent::PointerDown { x, y, button });
    ui.dispatch(InputEvent::PointerUp { x, y, button });
    ui.prepare_frame();
}

fn outline_node(item: &Item) -> bool {
    item.id.parse::<uuid::Uuid>().is_ok() || matches!(item.kind, "Node" | "Outline")
}

fn inspect_body(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    use zgx::theme::tok;
    // The scrollbar draws over the viewport's right edge: keep text out from under it.
    let mut body = column().w_full().gap(2.).pr(20.);
    body = body.child(decision_cards(slot, saved, &item.id, true));
    let outline_node = outline_node(&item);
    // The mockup's order: decision, fields, description, relationships,
    // obligations, Activity. Each section is a region of its own that follows
    // its own data, so a form being typed in is not rebuilt when something
    // else changes (`inspect_more`).
    // An Activity entry is a record: its facts and its before and after, with
    // no tags, links, obligations or history of its own to edit.
    let activity = model::ACTIVITY_KINDS.contains(&item.kind);
    body = body.child(inspect_more::fields(slot, saved, item.clone()));
    if runner::is_task(&item)
        && let (Some(runner), Ok(node)) = (saved.runner.borrow().clone(), item.id.parse())
    {
        body = body.child(runner.section(slot, node));
    }
    if runner::is_task(&item) {
        body = body.child(pull_requests::section(slot, saved, &item.id));
    }
    if let (Some(incidents), Ok(node)) = (saved.incidents.borrow().clone(), item.id.parse()) {
        body = body.child(incidents.line(slot, node));
    }
    if !activity {
        body = body
            .child(generated::section(slot, saved, &item))
            .child(inspect_more::tags_section(slot, saved, item.clone()))
            .child(inspect_more::tag_check_section(slot, saved, item.clone()));
    }
    if outline_node && !activity {
        body = body.child(inspect_more::description_section(slot, saved, item.clone()));
    }
    if !outline_node {
        let (described, id) = (saved.clone(), item.id.to_string());
        body = body.child(switch_or_none(
            move || {
                let item = inspect_more::shown_item(&described, &id)?;
                item.detail.as_deref().filter(|detail| *detail != item.name.as_ref()).map(str::to_string)
            },
            move |detail, _| {
                detail.map(|detail| {
                    column()
                        .w_full()
                        .gap(2.)
                        .child(inspect_more::label("Description"))
                        .child(crate::markdown::view(&detail, &slot.id("inspector-description"), crate::theme::TEXT_SM, 400))
                })
            },
        ));
    }
    if !activity {
        body = body
            .child(inspect_more::links_section(slot, saved, item.clone()))
            .child(inspect_more::link_section(slot, saved, item.clone()))
            .child(work::sections(slot, saved, item.clone()))
            .child(inspect_more::obligations_section(slot, saved, item.clone()))
            .child(inspect_more::product_section(slot, saved, item.clone()))
            .child(suggestions::section(slot, saved, &item.id))
            .child(guidance::section(slot, saved, &item.id))
            .child(inspect_more::activity_section(slot, saved, item.clone()));
        // What is set on the task: capabilities, files, branch, state.
        saved.in_setup.set(false);
        if let (Ok(node), Some(setup)) = (item.id.parse::<uuid::Uuid>(), saved.setup.borrow().clone()) {
            let within = saved.clone();
            body = body.child(setup(Rc::new(move |name| slot.id(name)), node, saved.extras.refreshed.clone()).on_event(move |event| {
                match event.event {
                    InputEvent::Focus => within.in_setup.set(true),
                    InputEvent::Blur => within.in_setup.set(false),
                    _ => {}
                }
            }));
        }
        // Notices for a task: mute them, of every kind.
        if item.id.parse::<uuid::Uuid>().is_ok() && let Some(notices) = saved.notices.borrow().clone() {
            body = body.child(notices.mute_row(slot, &item.id));
        }
    }
    // A problem the Shepherd recorded: where it stands and what can be done.
    if let Some(shepherd) = saved.problem.borrow().clone() {
        body = body.child(shepherd.problem_section(slot, item.id.to_string()));
    }
    // Self-improvement: the evidence behind an improvement item, and Improve this.
    body = body.child(improve::inspector(slot, saved, &item));
    if saved.outline_editable(&item) {
        body = body.child(inspect_more::outline_actions(slot, saved, item.clone()));
    }
    if !activity {
        body = body.child(open_work::section(slot, saved, &item.id));
    }
    // Talk to an agent about it: only an outline item has conversations, not a
    // lesson, a problem in tod or an Activity entry.
    if item.id.parse::<uuid::Uuid>().is_ok() && let Some(discuss) = saved.discuss_hook() {
        let target = item.id.to_string();
        body = body.child(
            row().mt(12.).gap(8.).child(
                button()
                    .id(slot.id("inspector-chat"))
                    .h(crate::theme::CONTROL_HEIGHT_SM + 6.)
                    .px(10.)
                    .gap(6.)
                    .rounded(crate::theme::RADIUS_MD)
                    .items_center()
                    .bg(tok::BUTTON_BG)
                    .hover(|style| style.bg(tok::BUTTON_HOVER))
                    .child(crate::icons::icon("magic-stick", 13.))
                    .child(text("Chat with an agent about this").text_size(crate::theme::TEXT_SM))
                    .on_click(move || discuss(&target)),
            ),
        );
    }
    body
}

/// A change to the saved collections.
pub(crate) enum ConfigWrite {
    Put(Config),
    Delete(String),
}

/// Saves a change to the saved collections, in order with the rest; the
/// answer says whether it was saved, and if not, why.
pub(crate) type Writer = Rc<dyn Fn(ConfigWrite) -> tokio::sync::oneshot::Receiver<Result<(), String>>>;

pub(super) struct Data {
    configs: model::Configs,
    writer: Option<Writer>,
    items: Rc<[Item]>,
    decisions: Vec<decision::Decision>,
    answerer: Option<Answerer>,
    refresh: RefCell<Option<Refresh>>,
    /// Where the inspector's relationships, tag effects and history are kept.
    inspector: Option<Rc<dyn inspect_more::InspectorStore>>,
}

impl Data {
    /// The items and waiting decisions of a data root, with the saved collection
    /// config at `path`. Answers go to the data root through `answerer`.
    pub fn from_store(
        items: Vec<Item>,
        decisions: Vec<decision::Decision>,
        answerer: Answerer,
        configs: model::Configs,
        writer: Writer,
    ) -> io::Result<Self> {
        Ok(Self {
            configs,
            writer: Some(writer),
            items: items.into(),
            decisions,
            answerer: Some(answerer),
            refresh: RefCell::new(None),
            inspector: None,
        })
    }

    /// Keep relationships, tag effects and history in `store`.
    pub fn with_inspector(mut self, store: Rc<dyn inspect_more::InspectorStore>) -> Self {
        self.inspector = Some(store);
        self
    }

    /// Keep the collection current as the data root changes.
    pub fn following(self, refresh: Refresh) -> Self {
        *self.refresh.borrow_mut() = Some(refresh);
        self
    }

    /// `items` and `decisions` with every write held in memory, for the smoke
    /// test: `writer` takes the changes to the saved collections, `inspector`
    /// the tags and links, and an answer is only recorded in the panels.
    pub(crate) fn recording(
        items: Vec<Item>,
        decisions: Vec<decision::Decision>,
        writer: Writer,
        inspector: Rc<dyn inspect_more::InspectorStore>,
    ) -> Self {
        Self {
            configs: model::Configs { collections: vec![Config { id: ID.into(), ..Config::default() }] },
            writer: Some(writer),
            items: items.into(),
            decisions,
            answerer: None,
            refresh: RefCell::new(None),
            inspector: Some(inspector),
        }
    }
}

/// What the layout is now; read in a reactive closure, it follows changes.
pub(super) type LayoutOf = Rc<dyn Fn() -> Layout>;

/// The collection panes and inspectors, one of each per slot that shows it
/// (REQ-FOLLOW-01). They share the saved collection; each has its own state.
#[derive(Clone)]
pub(super) struct Panels {
    saved: Rc<SavedCollection>,
    panes: Rc<RefCell<BTreeMap<Slot, Collection>>>,
    first_cursor: Option<RowKey>,
    /// The pane that last had focus.
    active: Rc<Cell<Option<Slot>>>,
    help: Signal<bool>,
    layout: Rc<RefCell<Option<LayoutOf>>>,
    blockers: Rc<RefCell<BTreeMap<Slot, blockers::Blockers>>>,
    /// Opens the conversation on a task (Resolve blockers' Discuss).
    discuss: Rc<RefCell<Option<Rc<dyn Fn(&str)>>>>,
    drafts: Rc<RefCell<Option<draft::Drafts>>>,
    /// The Shepherd's state, shared by its panels and Settings.
    shepherd: shepherd::Shared,
    /// Where the user's own actions go so ⌘Z undoes them.
    recorder: shepherd::Recorder,
    navigate: Rc<RefCell<Option<Rc<dyn Fn(String)>>>>,
    shepherds: Rc<RefCell<BTreeMap<Slot, shepherd::Shepherd>>>,
}

impl Panels {
    pub fn new(cx: &mut WindowContext, data: &Data) -> Self {
        let first_cursor = model::rows(&data.items, data.configs.collections.first().unwrap_or(&Config::default()), &BTreeSet::new())
            .first()
            .map(|row| row.key.clone());
        let recorder: shepherd::Recorder = Default::default();
        let saved = Rc::new(SavedCollection {
            selections: cx.ui.signal(Selections::default()),
            decisions: cx.ui.signal(data.decisions.clone()),
            items: cx.ui.signal(data.items.clone()),
            answerer: data.answerer.clone(),
            decision_error: cx.ui.signal(String::new()),
            reveal_links: RefCell::new(None),
            stuck: stuck::Stuck::new(&cx.ui.runtime),
            correcting: cx.ui.signal(None),
            correction_text: cx.ui.signal(String::new()),
            tasks: cx.tasks.clone(),
            clock: cx.ui.signal(0),
            configs: cx.ui.signal(data.configs.clone()),
            unsaved: cx.ui.signal(BTreeMap::new()),
            next_unsaved: Cell::new(0),
            writer: data.writer.clone(),
            recorder: recorder.clone(),
            bind: Default::default(),
            open_beside: Default::default(),
            guard: Default::default(),
            layout: Default::default(),
            set_width: Default::default(),
            pick_source: Default::default(),
            pick_collection: Default::default(),
            panels: RefCell::new(BTreeMap::new()),
            discuss: Default::default(),
            chat_mark: Default::default(),
            extras: inspect_more::Extras::new(&cx.ui.runtime, cx.tasks.clone(), data.inspector.clone()),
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
        if let Some(refresh) = data.refresh.borrow_mut().take() {
            saved.follow(refresh);
        }
        saved.run_clock();
        Self {
            shepherd: shepherd::Shared::new(saved.clone(), recorder.clone()),
            recorder,
            navigate: Default::default(),
            shepherds: Default::default(),
            saved,
            panes: Default::default(),
            first_cursor,
            active: Default::default(),
            help: cx.ui.signal(false),
            layout: Default::default(),
            blockers: Default::default(),
            discuss: Default::default(),
            drafts: Default::default(),
        }
    }

    /// Give the panels the window's layout, which decides what each inspector
    /// follows. A collection slot that gets the shell's focus gets the keyboard.
    pub fn attach_layout(&self, layout: LayoutOf) -> zgx::reactive::Effect {
        *self.layout.borrow_mut() = Some(layout.clone());
        *self.saved.layout.borrow_mut() = Some(layout.clone());
        let panels = self.clone();
        let last = Cell::new(None);
        self.saved.runtime.effect(move || {
            let current = layout();
            let focus = current.focus();
            if last.replace(Some(focus)) == Some(focus) {
                return;
            }
            if matches!(current.panel(focus), Some(crate::shell::layout::Panel::Collection(_))) {
                let pane = panels.pane(Slot(focus));
                pane.focus(|focus| focus.list.as_ref());
            }
        })
    }

    /// How a column's width is saved: the window's layout keeps it for the slot.
    pub fn set_width(&self, set: Rc<dyn Fn(crate::shell::layout::SlotId, Column, f32)>) {
        *self.saved.set_width.borrow_mut() = Some(set);
    }

    /// How a panel is bound to a collection: the window's layout shows `id` in `slot`.
    pub fn set_bind(&self, bind: Rc<dyn Fn(crate::shell::layout::SlotId, String)>) {
        *self.saved.bind.borrow_mut() = Some(bind);
    }

    /// Where Create from selection puts its list: `beside` gives the slot
    /// next to the given one that takes it (an empty one, else a new one).
    pub fn set_beside(&self, beside: Rc<dyn Fn(crate::shell::layout::SlotId) -> Option<crate::shell::layout::SlotId>>) {
        let panels = self.clone();
        *self.saved.open_beside.borrow_mut() = Some(Rc::new(move |source, chips| match beside(source) {
            Some(target) => {
                panels.pane(Slot(target)).start_unsaved(chips);
                true
            }
            None => false,
        }));
    }

    /// What choosing a Resolve blockers slot's source does: open the window's menu.
    /// What Open collection does in an empty slot's panel: open the window's
    /// menu of saved collections for the slot.
    pub fn set_pick_collection(&self, open: Rc<dyn Fn(crate::shell::layout::SlotId)>) {
        *self.saved.pick_collection.borrow_mut() = Some(open);
    }

    pub fn set_pick_source(&self, open: Rc<dyn Fn(crate::shell::layout::SlotId)>) {
        *self.saved.pick_source.borrow_mut() = Some(open);
    }

    /// What Discuss does: open the conversation on the task with this id.
    pub fn set_discuss(&self, discuss: Rc<dyn Fn(&str)>) {
        *self.saved.discuss.borrow_mut() = Some(discuss.clone());
        *self.discuss.borrow_mut() = Some(discuss);
    }

    /// Where rows read their conversation bubble.
    pub fn set_chat_mark(&self, mark: ChatMark) {
        *self.saved.chat_mark.borrow_mut() = Some(mark);
    }

    /// How self-improvement reaches the data root, and what following a line to
    /// a conversation does.
    pub(crate) fn set_improvement(&self, ops: improve::Ops, follow: Rc<dyn Fn(improve::ChatLink)>) {
        *self.saved.improve.borrow_mut() = Some(Rc::new(ops));
        *self.saved.follow_chat.borrow_mut() = Some(follow);
    }

    /// What shows a task's Setup in the inspector.
    #[cfg(feature = "live")]
    pub(crate) fn set_setup(&self, section: SetupSection) {
        *self.saved.setup.borrow_mut() = Some(section);
    }

    /// How a requested credential and a handed-back plan step are answered.
    pub(crate) fn set_stuck(&self, ops: stuck::Ops) {
        self.saved.stuck.set_ops(ops);
    }

    /// How Resolve blockers marks drafts ready and sends them back.
    pub fn set_drafts(&self, drafts: draft::Drafts) {
        *self.drafts.borrow_mut() = Some(drafts);
    }

    /// The status bar's counts (REQ-STATUS-01), each opening what it counted:
    /// tasks that need the user, tasks being shepherded, and the agents
    /// working, a collection of the running sessions (REQ-STATUS-02).
    pub fn status_counts(&self) -> Vec<(String, crate::shell::view::CountTarget)> {
        use crate::shell::{layout::Panel, view::CountTarget};
        let queue = blockers::queue(&self.saved, None, &BTreeSet::new(), &BTreeSet::new());
        let need = queue.waiting.len() + queue.later.len();
        let mut out = vec![(
            match need {
                1 => "1 task needs you".to_string(),
                n => format!("{n} tasks need you"),
            },
            CountTarget::Panel(Panel::Blockers),
        )];
        if let Some(Ok(board)) = self.shepherd.board.get()
            && board.enabled
        {
            let held = board.tasks.iter().filter(|t| t.group == shepherd::SHEPHERDING).count();
            out.push((format!("{held} being shepherded"), CountTarget::Panel(Panel::Shepherd)));
        }
        let working = self.saved.items.get().iter().filter(|item| item.kind == tod_core::collection::sessions::KIND).count();
        // The saved collection when the data root has it; else the same query,
        // `<unsaved>` (the user deleted it, or an older root has not received it).
        let target = match self.saved.config_of(RUNNING_SESSIONS) {
            Some(_) => CountTarget::Panel(Panel::Collection(RUNNING_SESSIONS.into())),
            None => CountTarget::Chips(
                crate::saved::shipped_collections().get(RUNNING_SESSIONS).map(|config| config.chips.clone()).unwrap_or_default(),
            ),
        };
        out.push((
            match working {
                1 => "1 agent working".to_string(),
                n => format!("{n} agents working"),
            },
            target,
        ));
        if let Some(open) = self.saved.incidents.borrow().as_ref().and_then(incidents::Shared::count) {
            out.push((open, CountTarget::Panel(Panel::Incidents)));
        }
        out
    }

    /// Where a link in an inspector opens: the hook says whether it took it.
    pub fn set_open_link(&self, open: Rc<dyn Fn(crate::shell::layout::SlotId, &str) -> bool>) {
        *self.saved.open_link.borrow_mut() = Some(open);
    }

    /// How Enter in the Shepherd brings the inspector that follows it into focus.
    pub fn set_inspect(&self, inspect: Rc<dyn Fn(crate::shell::layout::SlotId)>) {
        *self.shepherd.inspect.borrow_mut() = Some(inspect);
    }

    /// Where the panels record the user's actions so ⌘Z undoes them.
    pub fn set_recorder(&self, record: Rc<dyn Fn(crate::shell::layout::Action)>) {
        *self.recorder.borrow_mut() = Some(record);
    }

    /// The next inspector to open on `item` scrolls to its links.
    pub fn reveal_links(&self, item: &str) {
        *self.saved.reveal_links.borrow_mut() = Some(item.to_string());
    }

    /// How the inspector reads and decides a task's suggestions.
    pub(crate) fn set_suggestions(&self, ops: suggestions::Ops) {
        *self.saved.suggestions.borrow_mut() = Some(suggestions::Shared::new(&self.saved, ops));
    }

    /// How the inspector reads and changes a task's pull requests.
    pub(crate) fn set_pull_requests(&self, ops: pull_requests::Ops) {
        *self.saved.pull_requests.borrow_mut() = Some(pull_requests::Shared::new(&self.saved, ops));
    }

    /// How a request's words are flagged as confusing, and where the question about them goes.
    pub(crate) fn set_confusing(&self, flags: confusing::Flags, asks: confusing::Asks, ui: zgx::widgets::WeakUi) {
        self.saved.set_confusing(flags, asks, ui);
    }

    /// `card` of request `id`, with **This is confusing** for what is highlighted in it.
    pub(crate) fn flaggable(&self, card_id: String, id: &str, card: View) -> View {
        confusing::flaggable(&self.saved, card_id, id, card)
    }

    /// How a task's shell, editor, code and agent session are opened, and where that is told.
    pub(crate) fn set_open_work(&self, opens: open_work::Opens, toast: Rc<dyn Fn(String)>) {
        *self.saved.open_work.borrow_mut() = Some(open_work::Shared::new(&self.saved, opens, toast));
    }

    /// How the inspector shows and changes a task's guidance.
    pub(crate) fn set_guidance(&self, ops: guidance::Ops) {
        *self.saved.guidance.borrow_mut() = Some(guidance::Shared::new(&self.saved, ops));
    }

    /// How the inspector shows a generated list and has it refreshed.
    pub(crate) fn set_generated(&self, ops: generated::Ops) {
        *self.saved.generated.borrow_mut() = Some(generated::Shared::new(&self.saved, ops));
    }

    /// The item an inspector in this view shows, the focused one's first.
    fn inspected(&self) -> Option<String> {
        let layout = self.current_layout()?;
        let inspectors = std::iter::once(layout.focus()).chain(layout.slots());
        inspectors
            .filter(|slot| matches!(layout.panel(*slot), Some(crate::shell::layout::Panel::Inspector)))
            .find_map(|slot| self.shown(&layout, slot))
    }

    /// Refresh the generated list the item in the inspector is, or is in; with
    /// no inspector, the current row's (a list need not be in the collection
    /// beside it). `told` hears what was started, or why nothing was.
    pub(crate) fn refresh_list(&self, told: impl FnOnce(Result<String, String>) + 'static) {
        let node = self.inspected().or_else(|| self.current_item().map(|item| item.id.to_string()));
        let node = node.and_then(|id| id.parse::<uuid::Uuid>().ok());
        match (node, self.saved.generated.borrow().clone()) {
            (Some(node), Some(shared)) => shared.refresh(&self.saved, node, told),
            _ => told(Err("Select a generated list, or an item in one, to refresh it.".into())),
        }
    }

    /// What opens the code named in the text about `item`.
    pub(crate) fn opener(&self, item: &str) -> Option<crate::markdown::Opener> {
        self.saved.opener(item)
    }

    /// How the visual designer reaches its agent and its window.
    pub fn set_designer(&self, ops: designer::Ops) {
        *self.saved.designer.borrow_mut() = Some(designer::Shared::new(&self.saved, ops));
    }

    /// How the status bar's notices and the inspector's mute reach the data root.
    pub fn set_notices(&self, ops: notices::Ops) {
        let shared = notices::Shared::new(self.saved.clone());
        shared.set_ops(ops);
        *self.saved.notices.borrow_mut() = Some(shared);
    }

    /// How the open incidents reach the data root, what shows a task, and what
    /// opens their panel.
    pub(crate) fn set_incidents(&self, ops: incidents::Ops, show: Rc<dyn Fn(String)>, open: Rc<dyn Fn()>) {
        *self.saved.incidents.borrow_mut() = Some(incidents::Shared::new(self.saved.clone(), ops, show, open));
    }

    /// The Incidents panel in `slot` (REQ-INCIDENT-01).
    pub fn incidents_view(&self, slot: crate::shell::layout::SlotId) -> View {
        let shared = self.saved.incidents.borrow().clone();
        shared.map_or_else(column, |shared| shared.view(Slot(slot)))
    }

    /// How a task's runner actions reach the data root and the window.
    pub fn set_runner(&self, ops: runner::Ops, host: runner::Host) {
        let navigate = self.navigate.clone();
        let go: Rc<dyn Fn(String)> = Rc::new(move |item| {
            let open = navigate.borrow().clone();
            if let Some(open) = open {
                open(item);
            }
        });
        *self.saved.runner.borrow_mut() = Some(runner::Shared::new(self.saved.clone(), ops, host, go));
    }

    /// The runner actions' popup, once the window is wired.
    pub fn runner(&self) -> Option<runner::Shared> {
        self.saved.runner.borrow().clone()
    }

    /// The notices not yet read, for the status bar (reactive).
    pub fn notice_unread(&self) -> usize {
        self.saved.notices.borrow().as_ref().map_or(0, notices::Shared::unread)
    }

    /// The notices the list shows (reactive), and why it cannot when it cannot.
    pub fn notice_lines(&self) -> (Vec<crate::shell::view::NoticeLine>, String) {
        self.saved.notices.borrow().as_ref().map_or((Vec::new(), String::new()), |n| (n.lines(), n.problem()))
    }

    /// Mark one notice read, or every one (`None`).
    pub fn read_notice(&self, key: Option<&str>) {
        if let Some(notices) = self.saved.notices.borrow().clone() {
            notices.act(match key {
                Some(key) => notices::Act::Read(key.to_string()),
                None => notices::Act::ReadAll,
            });
        }
    }

    /// How the Shepherd panel and Settings reach the data root.
    pub fn set_shepherd(&self, ops: shepherd::ShepherdOps) {
        self.shepherd.set_ops(ops);
    }

    /// Settings › Shepherding.
    pub fn shepherd_settings(&self) -> View {
        self.shepherd.settings_view()
    }

    fn shepherd_panel(&self, slot: Slot) -> shepherd::Shepherd {
        if let Some(found) = self.shepherds.borrow().get(&slot) {
            return found.clone();
        }
        let made = shepherd::Shepherd::new(slot, self.shepherd.clone());
        self.shepherds.borrow_mut().insert(slot, made.clone());
        made
    }

    /// The Shepherd panel in `slot` (REQ-SHEPHERD-01).
    pub fn shepherd_view(&self, slot: crate::shell::layout::SlotId) -> View {
        self.shepherd_panel(Slot(slot)).view()
    }

    /// Smoke check for the Shepherd panel in `slot`: off it says so; P turns it
    /// on, then pauses it; F puts the task Up next first; L leaves it to the
    /// user and L again gives it back. Each is asked of the ops, not done here.
    pub fn smoke_shepherd(
        &self,
        ui: &mut zgx::widgets::Ui,
        view: &ViewHandle,
        slot: crate::shell::layout::SlotId,
        inspector: crate::shell::layout::SlotId,
    ) {
        let id = |name: &str| Slot(slot).id(name);
        let press = |ui: &mut zgx::widgets::Ui, key: Key| {
            ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers: Modifiers::default(), repeat: false });
            ui.dispatch(InputEvent::KeyUp { key, modifiers: Modifiers::default() });
            ui.prepare_frame();
        };
        let ch = |c: &str| Key::Character(c.into());
        let task: Arc<str> = self.saved.items.get().first().expect("an item").id.clone();
        *crate::smoke_support::doubles().shepherd_board.borrow_mut() = shepherd::Board {
            tasks: vec![shepherd::Held {
                id: task.clone(),
                group: shepherd::UP_NEXT.into(),
                why: "Failed: the build broke".into(),
                step: "Stalled: up next".into(),
                attempts: 0,
                first: false,
            },
            shepherd::Held {
                id: "handed-task".into(),
                group: "waiting_fix".into(),
                why: "Failed again".into(),
                step: "Stopped by a problem in tod: waiting for a new build".into(),
                attempts: 1,
                first: false,
            }],
            fixes: vec![shepherd::Fix {
                summary: "Resume refused a stop at a round limit".into(),
                stage: "Waiting for a new build".into(),
                trying: false,
                tasks: vec!["handed-task".into()],
                held: vec!["handed-task".into()],
                lessons: vec!["l1".into()],
            }],
            ..shepherd::Board::default()
        };
        self.saved.items.update(|items| {
            let mut all = items.to_vec();
            all.push(Item {
                id: "lesson:l1".into(),
                name: "Resume refused a stop at a round limit".into(),
                kind: "Lesson",
                status: "Grouped",
                phase: "".into(),
                tags: Arc::from(["shepherd".to_string()]),
                cost: None,
                unpriced: 0,
                session: None,
                at: 0,
                parent: None,
                detail: None,
            });
            *items = all.into();
        });
        self.shepherd.reload();
        ui.prepare_frame();
        assert!(view.find(&id("shepherd-status")).is_some(), "the panel shows the Shepherd's state");
        let row = view.find(&id(&format!("shepherd-{task}"))).expect("the held task is listed");
        let bounds = ui.scene.borrow().visible_bounds(row).expect("the held task is on screen");
        let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
        ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
        ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
        ui.prepare_frame();
        assert_eq!(ui.input.focused(), view.find(&id("shepherd")), "a click puts the keyboard in the panel");
        press(ui, Key::ArrowLeft);
        assert!(view.find(&id(&format!("shepherd-{task}"))).is_none(), "← closes the task's group");
        assert!(view.find(&id("shepherd-group-up_next")).is_some(), "the closed group keeps its header");
        press(ui, Key::ArrowRight);
        assert!(view.find(&id(&format!("shepherd-{task}"))).is_some(), "→ opens it again");
        let status = |p: &Self| p.shepherd.board_now().map(|b| b.status());
        press(ui, ch("p"));
        assert_eq!(status(self), Some("Running"), "P turns it on");
        press(ui, ch("p"));
        assert_eq!(status(self), Some("Paused"), "P pauses it");
        press(ui, Key::Home);
        let selected = self.saved.selections.with(|s| s.selected(slot).map(str::to_string));
        assert_eq!(selected.as_deref(), Some(task.as_ref()), "the cursor's task is selected");
        press(ui, ch("f"));
        assert!(self.shepherd.board_now().unwrap().tasks[0].first, "F puts it first");
        press(ui, ch("l"));
        assert_eq!(self.shepherd.board_now().unwrap().tasks[0].group, shepherd::LEFT, "L leaves it to you");
        press(ui, ch("l"));
        assert_eq!(self.shepherd.board_now().unwrap().tasks[0].group, shepherd::UP_NEXT, "L gives it back");
        assert_eq!(crate::smoke_support::doubles().shepherd_log.borrow().len(), 5, "{:?}", crate::smoke_support::doubles().shepherd_log.borrow());
        assert!(view.find(&id("shepherd-totals")).is_some(), "the run's totals are shown");
        assert!(view.find(&id("shepherd-fixes")).is_some(), "the problems in tod are listed");
        press(ui, Key::End);
        let selected = self.saved.selections.with(|s| s.selected(slot).map(str::to_string));
        assert_eq!(selected.as_deref(), Some("lesson:l1"), "the cursor's problem is selected");
        let stage = Slot(inspector).id("shepherd-stage");
        assert!(view.find(&stage).is_some(), "the inspector says where the problem stands");
        assert!(view.find(&Slot(inspector).id("inspector-chat")).is_none(), "and offers no chat");
        assert!(view.find(&Slot(inspector).id("shepherd-fixed")).is_none(), "nothing to press: tod closes it itself");
        // Once a build gets past it, it leaves the list.
        crate::smoke_support::doubles().shepherd_board.borrow_mut().fixes[0].held.clear();
        self.shepherd.reload();
        ui.prepare_frame();
        assert!(view.find(&id("shepherd-fixes")).is_none(), "a problem holding nothing leaves the list");
        press(ui, Key::Home);
        // ⌘Z undoes the give-back, then the leave.
        let primary = Modifiers {
            meta: cfg!(target_os = "macos"),
            control: !cfg!(target_os = "macos"),
            ..Default::default()
        };
        for _ in 0..2 {
            ui.dispatch(InputEvent::KeyDown { key: ch("z"), modifiers: primary, repeat: false });
            ui.dispatch(InputEvent::KeyUp { key: ch("z"), modifiers: primary });
            ui.prepare_frame();
        }
        if self.recorder.borrow().is_some() {
            let log = crate::smoke_support::doubles().shepherd_log.borrow().clone();
            assert_eq!(&log[log.len() - 2..], ["Leave(\"{task}\")".replace("{task}", &task), "GiveBack(\"{task}\")".replace("{task}", &task)], "{log:?}");
            assert_eq!(self.shepherd.board_now().unwrap().tasks[0].group, shepherd::UP_NEXT, "undone twice");
        }
        self.shepherd.act(shepherd::Act::Triage(false));
        assert!(!self.shepherd.board_now().unwrap().triage, "an agent no longer tries first");
        self.shepherd.act(shepherd::Act::Triage(true));
        assert!(self.shepherd.board_now().unwrap().triage);
        *crate::smoke_support::doubles().shepherd_board.borrow_mut() = shepherd::Board::default();
        crate::smoke_support::doubles().shepherd_log.borrow_mut().clear();
        self.shepherd.reload();
        ui.prepare_frame();
    }

    fn blockers(&self, slot: Slot) -> blockers::Blockers {
        if let Some(found) = self.blockers.borrow().get(&slot) {
            return found.clone();
        }
        let made = blockers::Blockers::new(
            slot,
            self.saved.clone(),
            self.discuss.borrow().clone(),
            self.drafts.borrow().clone(),
            self.recorder.clone(),
        );
        self.blockers.borrow_mut().insert(slot, made.clone());
        made
    }

    /// The Shepherd's title bar in `slot`.
    pub fn shepherd_title(&self, slot: crate::shell::layout::SlotId) -> View {
        self.shepherd_panel(Slot(slot)).title_view()
    }

    /// The saved collection the Shepherd takes tasks from (none: every stalled task).
    pub fn shepherd_source(&self) -> Option<String> {
        self.shepherd.board_now().and_then(|board| board.source)
    }

    /// Take the Shepherd's tasks from `source`, as one undoable step.
    pub fn set_shepherd_source(&self, source: Option<String>) -> bool {
        self.shepherd.act(shepherd::Act::Source(source))
    }

    /// Resolve blockers' title bar in `slot`.
    pub fn blockers_title(&self, slot: crate::shell::layout::SlotId) -> View {
        self.blockers(Slot(slot)).title_view()
    }

    /// The Resolve blockers panel in `slot` (REQ-BLOCKERS-01).
    pub fn blockers_view(&self, slot: crate::shell::layout::SlotId) -> View {
        self.blockers(Slot(slot)).view()
    }

    /// Smoke check for Resolve blockers in `slot`, on screen: the seeded task
    /// with an open decision is queued; N skips it; a number key answers it and
    /// it leaves the queue. Reopens the decision after.
    pub fn smoke_blockers(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: crate::shell::layout::SlotId) {
        let panel = self.blockers(Slot(slot));
        let id = |name: &str| Slot(slot).id(name);
        let press = |ui: &mut zgx::widgets::Ui, key: Key| {
            ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers: Modifiers::default(), repeat: false });
            ui.dispatch(InputEvent::KeyUp { key, modifiers: Modifiers::default() });
            ui.prepare_frame();
        };
        ui.prepare_frame();
        let task = crate::smoke_support::id(crate::smoke_support::GRANDCHILD);
        let decision_id = self.saved.decisions.get()[0].id.to_string();
        let queued = view.find(&id(&format!("blocker-{task}"))).expect("the task with a decision is queued");
        let bounds = ui.scene.borrow().visible_bounds(queued).expect("the queued task is on screen");
        let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
        ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
        ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
        ui.prepare_frame();
        assert_eq!(ui.input.focused(), view.find(&id("blockers")), "a click puts the keyboard in the panel");
        assert!(view.find(&id("blocker-title")).is_some(), "the brief shows the task");
        assert!(view.find(&id("blocker-asked")).is_some(), "the brief says who asked");
        assert!(view.find(&id(&format!("decision-{decision_id}-effect-2"))).is_some(), "an option says what it changes");
        self.assert_options_wrap(ui, view, Slot(slot), &decision_id);
        assert!(view.find(&id("blocker-found")).is_some(), "the brief shows what was found");
        assert!(view.find(&id("blocker-requirements")).is_some(), "the brief shows the requirements");
        assert!(view.find(&id("blocker-diagram")).is_some(), "the brief draws what is behind it");
        assert!(view.find(&id("blocker-part-0-detail")).is_some(), "the first part's code shows");
        press(ui, Key::ArrowRight);
        assert!(view.find(&id("blocker-part-1-detail")).is_some(), "→ chooses the next part");
        press(ui, Key::ArrowLeft);
        assert_eq!(panel.current().map(|item| item.id.to_string()).as_deref(), Some(task.as_ref()));
        let _ = queued;
        press(ui, Key::Character("n".into()));
        let queued = blockers::queue(&self.saved, panel.source().as_ref(), &panel.skipped_now(), &panel.resolved_now());
        assert!(queued.waiting.iter().all(|item| item.id.as_ref() != task.as_ref()), "N skips it");
        assert!(queued.later.iter().any(|item| item.id.as_ref() == task.as_ref()), "skipped for now");
        if self.recorder.borrow().is_some() {
            let primary = Modifiers {
                meta: cfg!(target_os = "macos"),
                control: !cfg!(target_os = "macos"),
                ..Default::default()
            };
            let shifted = Modifiers { shift: true, ..primary };
            for modifiers in [primary, shifted] {
                ui.dispatch(InputEvent::KeyDown { key: Key::Character("z".into()), modifiers, repeat: false });
                ui.dispatch(InputEvent::KeyUp { key: Key::Character("z".into()), modifiers });
                ui.prepare_frame();
                let skipped = panel.skipped_now().contains(task.as_ref());
                assert_eq!(skipped, modifiers.shift, "⌘Z undoes the skip and ⌘⇧Z redoes it");
            }
        }
        press(ui, Key::ArrowDown);
        press(ui, Key::Character("2".into()));
        assert_eq!(self.saved.decisions.get()[0].answer, Some(1), "a number answers the decision");
        let queued = blockers::queue(&self.saved, panel.source().as_ref(), &panel.skipped_now(), &panel.resolved_now());
        assert!(queued.waiting.is_empty() && queued.later.is_empty(), "an answered task leaves the queue");
        assert!(view.find(&id("blockers-empty")).is_some());
        self.saved.decisions.update(|all| decision::set_answer(all, &decision_id, None).unwrap());

        // Enter writes an answer in the user's own words; an empty one is refused.
        ui.prepare_frame();
        press(ui, Key::ArrowUp);
        press(ui, Key::Enter);
        assert!(view.find(&id("blocker-own")).is_some(), "Enter opens the answer");
        press(ui, Key::Enter);
        assert!(view.find(&id("blocker-message")).is_some(), "an empty answer is refused");
        panel.set_own("Cancel only the edit");
        press(ui, Key::Enter);
        assert_eq!(
            self.saved.decisions.get()[0].answered_option(),
            Some("Cancel only the edit"),
            "the user's words answer it"
        );
        self.saved.decisions.update(|all| decision::set_answer(all, &decision_id, None).unwrap());

        // While triage handles it, the task is under "An agent is trying first"
        // and number keys don't answer it.
        self.saved.decisions.update(|all| all[0].trying = true);
        ui.prepare_frame();
        let queued = blockers::queue(&self.saved, panel.source().as_ref(), &panel.skipped_now(), &panel.resolved_now());
        assert!(queued.waiting.is_empty() && queued.trying.len() == 1, "an agent is trying first");
        assert!(view.find(&id("blockers-trying")).is_some());
        press(ui, Key::ArrowUp);
        press(ui, Key::Character("1".into()));
        assert_eq!(self.saved.decisions.get()[0].answer, None, "a request triage holds is not answered here");
        self.saved.decisions.update(|all| all[0].trying = false);

        // Drafts: R and P choose, 2 writes a note and Enter sends it back, 1
        // marks the other ready; each leaves the queue.
        let drafts = [crate::smoke_support::id(crate::smoke_support::CHILD_B), crate::smoke_support::id(crate::smoke_support::CHILD_C)];
        let before = self.saved.items.get();
        self.saved.items.set(
            before
                .iter()
                .map(|item| {
                    let mut item = item.clone();
                    if drafts.contains(&item.id) {
                        item.status = blockers::READY_FOR_YOU;
                    }
                    item
                })
                .collect(),
        );
        ui.prepare_frame();
        // The first draft: the other is then next under the cursor.
        for _ in 0..3 {
            press(ui, Key::ArrowUp);
        }
        assert!(view.find(&id("draft-reviewer")).is_some(), "the draft's reviewer is shown");
        assert!(view.find(&id("draft-why")).is_some(), "the brief says why the draft is ready");
        assert!(view.find(&id("draft-changed")).is_some(), "the draft's brief says what changed");
        assert!(view.find(&id("draft-changed-stale")).is_some(), "and that the draft moved past it");
        assert!(view.find(&id("blocker-part-0-detail")).is_some(), "the draft's diagram is drawn");
        press(ui, Key::ArrowRight);
        assert!(view.find(&id("blocker-part-1")).is_some() && view.find(&id("blocker-part-0-detail")).is_none(), "→ chooses its next part");
        press(ui, Key::ArrowLeft);
        assert_eq!(panel.draft_choice().0.as_deref(), Some("reviewer"), "the first reviewer is chosen");
        press(ui, Key::Character("p".into()));
        assert_eq!(panel.draft_choice().1.as_deref(), Some("P1"), "P chooses a priority");
        press(ui, Key::Character("2".into()));
        assert!(view.find(&id("draft-note")).is_some(), "2 opens the note");
        press(ui, Key::Enter);
        assert!(view.find(&id("draft-message")).is_some(), "an empty note is refused");
        assert!(panel.draft_choice().2.contains("Say what to change"));
        press(ui, Key::Character("2".into()));
        panel.set_note("Split the paging test");
        press(ui, Key::Enter);
        press(ui, Key::Character("1".into()));
        let log = crate::smoke_support::doubles().draft_log.borrow().clone();
        assert_eq!(log.len(), 2, "one draft sent back, one marked ready: {log:?}");
        assert!(log[0].starts_with("back ") && log[0].ends_with(" Split the paging test"), "{log:?}");
        assert!(log[1].starts_with("ready ") && log[1].ends_with(" reviewer "), "{log:?}");
        let queued = blockers::queue(&self.saved, panel.source().as_ref(), &panel.skipped_now(), &panel.resolved_now());
        assert!(queued.waiting.is_empty(), "both drafts left the queue");
        self.saved.items.set(before);
        crate::smoke_support::doubles().draft_log.borrow_mut().clear();
    }

    fn current_layout(&self) -> Option<Layout> {
        self.layout.borrow().as_ref().map(|layout| layout())
    }

    /// The pane in `slot`, made the first time it is asked for.
    fn pane(&self, slot: Slot) -> Collection {
        if let Some(pane) = self.panes.borrow().get(&slot) {
            return pane.clone();
        }
        let runtime = &self.saved.runtime;
        let panel = runtime.signal(Panel::new(self.first_cursor.clone()));
        self.saved.panels.borrow_mut().insert(slot, panel.clone());
        let pane = Collection {
            slot,
            panel,
            saved: self.saved.clone(),
            draft: runtime.signal(String::new()),
            completion: runtime.signal(None),
            choice: runtime.signal(None),
            offset: runtime.signal(0.),
            list_focused: runtime.signal(false),
            viewport: runtime.signal(INITIAL_LIST_HEIGHT),
            strip_offset: runtime.signal(0.),
            live_widths: runtime.signal(BTreeMap::new()),
            name_draft: runtime.signal(String::new()),
            add_draft: runtime.signal(String::new()),
            add_index: runtime.signal(0),
            focus: Default::default(),
            outline: None,
        };
        self.panes.borrow_mut().insert(slot, pane.clone());
        pane
    }

    /// The item the panel in `slot` shows, by its link in `layout`.
    pub fn shown(&self, layout: &Layout, slot: crate::shell::layout::SlotId) -> Option<String> {
        self.saved.selections.with(|selections| selections.shown_with(layout, slot, &|slot| self.cursor_item(layout, slot)))
    }

    /// The task under the cursor of the Shepherd or Resolve blockers panel in
    /// `slot`, which a panel that follows it shows before anything is selected
    /// (right after a view switch, the first row is already the cursor's).
    /// [`Panels::cursor_item`], for the smoke test.
    pub fn cursor_of(&self, layout: &Layout, slot: crate::shell::layout::SlotId) -> Option<String> {
        self.cursor_item(layout, slot)
    }

    fn cursor_item(&self, layout: &Layout, slot: crate::shell::layout::SlotId) -> Option<String> {
        match layout.panel(slot)? {
            crate::shell::layout::Panel::Blockers => self.blockers(Slot(slot)).current().map(|item| item.id.to_string()),
            crate::shell::layout::Panel::Shepherd => self.shepherd_panel(Slot(slot)).current().map(|held| held.id.to_string()),
            _ => None,
        }
    }

    /// Take the collections another process saved. A slot whose collection is
    /// gone shows its error (`config_of` finds nothing); nothing is saved.
    pub fn set_configs(&self, configs: model::Configs) {
        self.saved.configs.update(|own| *own = configs);
    }

    /// Every saved collection, as (id, name).
    pub fn collections(&self) -> Vec<(String, String)> {
        self.saved.configs.with(|configs| configs.collections.iter().map(|c| (c.id.clone(), c.name.clone())).collect())
    }

    pub fn search_items(&self) -> impl Iterator<Item = tod_palette::Item> + '_ {
        use tod_palette::{Item, Kind};
        // Every saved collection, so searching a name opens it (Open collection).
        let collections: Vec<Item> = self.saved.configs.with(|configs| {
            configs
                .collections
                .iter()
                .map(|config| Item { id: config.id.clone(), title: config.name.clone(), kind: Kind::Collection, scope: None })
                .collect()
        });
        collections.into_iter().chain(
            self.saved
                .items
                .get()
                .iter()
                .filter(|item| item.kind != "Task")
                .map(|item| Item {
                    id: item.id.to_string(),
                    title: item.name.to_string(),
                    kind: model::palette_kind(item.kind),
                    // Beside its name: the slug it is also found by.
                    scope: item
                        .detail
                        .as_deref()
                        .and_then(|detail| detail.lines().next())
                        .map(|line| line.chars().take(60).collect()),
                })
                .collect::<Vec<_>>(),
        )
    }

    /// What each slot has selected, for the driver to put back (`driver.rs`).
    #[cfg(feature = "agent-socket")]
    pub fn selections(&self) -> Selections {
        self.saved.selections.with_untracked(|selections| selections.clone())
    }

    #[cfg(feature = "agent-socket")]
    pub fn restore_selections(&self, selections: Selections) {
        self.saved.selections.set(selections);
    }

    /// What the driver compares for an item an agent depended on: whether it
    /// is still there, and which requests (decisions) are open on it.
    #[cfg(feature = "agent-socket")]
    pub fn driver_facts(&self, id: &str) -> (bool, std::collections::BTreeSet<String>) {
        let present = self.saved.items.with_untracked(|items| items.iter().any(|item| item.id.as_ref() == id));
        let open = self.saved.decisions.with_untracked(|decisions| {
            decisions
                .iter()
                .filter(|decision| decision.item.as_ref() == id && decision.answer.is_none() && decision.text.is_none())
                .map(|decision| decision.id.to_string())
                .collect()
        });
        (present, open)
    }

    /// Whether `id` names a saved collection.
    pub fn has_collection(&self, id: &str) -> bool {
        self.saved.configs.with(|configs| configs.get(id).is_some())
    }

    pub fn contains(&self, id: &str) -> bool {
        id == ID
            || self.has_collection(id)
            || self
                .saved
                .items
                .get()
                .iter()
                .any(|item| item.id.as_ref() == id && item.kind != "Task")
    }

    /// The pane commands act on: the focused slot's, else the last focused, else
    /// the first collection slot in the layout.
    fn active(&self) -> Option<Collection> {
        let layout = self.current_layout();
        let is_pane = |slot: crate::shell::layout::SlotId| {
            layout.as_ref().is_some_and(|layout| {
                matches!(layout.panel(slot), Some(crate::shell::layout::Panel::Collection(_)))
            })
        };
        let slot = layout
            .as_ref()
            .map(|layout| layout.focus())
            .filter(|slot| is_pane(*slot))
            .or_else(|| self.active.get().map(|slot| slot.0).filter(|slot| is_pane(*slot)))
            .or_else(|| layout.as_ref().and_then(|layout| layout.slots().find(|slot| is_pane(*slot))))?;
        Some(self.pane(Slot(slot)))
    }

    pub fn focus(&self) {
        if let Some(pane) = self.active() {
            pane.focus(|focus| focus.list.as_ref());
        }
    }

    /// Select `id` in the active pane, as Enter on its row would.
    pub fn open_item(&self, id: &str) -> bool {
        let Some(collection) = self.active() else { return false };
        if self.has_collection(id) && !collection.items().iter().any(|item| item.id.as_ref() == id) {
            collection.open_collection(id, false);
            return true;
        }
        if let Some(item) = collection
            .items()
            .iter()
            .find(|item| item.id.as_ref() == id)
            .cloned()
        {
            let rows = collection.rows();
            if let Some(index) = rows
                .iter()
                .position(|row| matches!(&row.key, RowKey::Item(id) if id == &item.id))
                .or_else(|| rows.iter().position(|row| row.key.item_id() == Some(&item.id)))
            {
                collection.move_row(&rows, index, index, false);
            }
            self.saved.select(collection.slot, &item.id);
            self.focus();
            return true;
        }
        self.focus();
        false
    }

    /// Whether the saved (or unsaved) collection `id` lists `item`, whatever
    /// is collapsed in a panel that shows it.
    pub fn lists(&self, id: &str, item: &str) -> bool {
        self.saved.config_of(id).is_some_and(|config| {
            self.saved.rows(&config, &BTreeSet::new()).iter().any(|row| row.key.item_id().is_some_and(|own| own.as_ref() == item))
        })
    }

    /// Select `item` in the collection panel in `slot`, opening what hides it.
    pub fn select_in(&self, slot: crate::shell::layout::SlotId, item: &str) {
        let pane = self.pane(Slot(slot));
        let find = |rows: &[Row]| rows.iter().position(|row| row.key.item_id().is_some_and(|own| own.as_ref() == item));
        let mut rows = pane.rows();
        if find(&rows).is_none() {
            pane.panel.update(|panel| panel.collapsed.clear());
            rows = pane.rows();
        }
        if let Some(index) = find(&rows) {
            pane.move_row(&rows, index, index, false);
            self.saved.select(pane.slot, item);
        }
        self.active.set(Some(pane.slot));
        pane.focus(|focus| focus.list.as_ref());
    }

    /// Clicking an inspector's title asks where to go with its item.
    pub fn set_navigate(&self, open: Rc<dyn Fn(String)>) {
        *self.navigate.borrow_mut() = Some(open);
    }

    /// Open the saved collection `id` in the active collection panel, with its
    /// config widget open (the palette's Edit collection).
    pub fn edit_collection(&self, id: &str) {
        if let Some(collection) = self.active() {
            collection.open_collection(id, true);
        }
    }

    /// How the window asks about an `<unsaved>` collection before its panel is
    /// replaced (Save, Discard, Cancel).
    pub fn set_guard(&self, guard: Guard) {
        *self.saved.guard.borrow_mut() = Some(guard);
    }

    /// Whether `slot` shows an `<unsaved>` collection that closing `closing`
    /// would lose: no slot staying open shows it too.
    pub fn shows_unsaved(&self, slot: crate::shell::layout::SlotId, closing: &[crate::shell::layout::SlotId]) -> bool {
        let Some(layout) = self.current_layout() else { return false };
        let Some(crate::shell::layout::Panel::Collection(id)) = layout.panel(slot) else { return false };
        self.saved.is_unsaved(id)
            && !layout
                .slots()
                .filter(|other| !closing.contains(other))
                .any(|other| matches!(layout.panel(other), Some(crate::shell::layout::Panel::Collection(own)) if own == id))
    }

    /// Save the `<unsaved>` collection `slot` shows under `name`; the answer
    /// says whether it reached the data root.
    pub fn save_unsaved(
        &self,
        slot: crate::shell::layout::SlotId,
        name: &str,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<(), String>>, String> {
        self.pane(Slot(slot)).save_as_awaiting(name.trim(), false)
    }

    /// Let go of the `<unsaved>` collection `slot` shows.
    pub fn discard_unsaved(&self, slot: crate::shell::layout::SlotId) {
        let id = self.saved.config_id_of(Slot(slot));
        self.saved.unsaved.update(|unsaved| {
            unsaved.remove(&id);
        });
    }

    /// New collection in `slot` (whatever it shows).
    pub fn new_collection(&self, slot: crate::shell::layout::SlotId) {
        self.pane(Slot(slot)).new_collection();
    }

    /// Open the saved collection `id` in `slot`.
    pub fn open_collection(&self, slot: crate::shell::layout::SlotId, id: &str) {
        self.pane(Slot(slot)).open_collection(id, false);
    }

    /// Show a new `<unsaved>` collection with `chips` in `slot`.
    pub fn open_unsaved(&self, slot: crate::shell::layout::SlotId, chips: Vec<Chip>) {
        self.pane(Slot(slot)).start_unsaved(chips);
    }

    /// Create from selection: the marked items of `slot`'s panel as a manual list.
    pub fn create_from_selection(&self, slot: crate::shell::layout::SlotId) {
        self.pane(Slot(slot)).create_from_selection();
    }

    /// Smoke test: mark the first `count` item rows of `slot`'s collection;
    /// how many were marked.
    pub fn smoke_mark(&self, slot: crate::shell::layout::SlotId, count: usize) -> usize {
        let pane = self.pane(Slot(slot));
        let keys: Vec<RowKey> = pane.rows().into_iter().filter(|row| row.item.is_some()).take(count).map(|row| row.key.mark_key()).collect();
        let marked = keys.len();
        pane.panel.update(|panel| panel.marked.extend(keys));
        marked
    }

    /// Smoke test: the error a collection panel in `slot` shows.
    pub fn smoke_error(&self, slot: crate::shell::layout::SlotId) -> String {
        self.pane(Slot(slot)).panel.with(|panel| panel.error.clone())
    }

    /// Smoke test: how many items this window has read.
    pub fn smoke_item_count(&self) -> usize {
        self.saved.items.get().len()
    }

    /// The collection panel commands act on, if any.
    pub fn active_slot(&self) -> Option<crate::shell::layout::SlotId> {
        self.active().map(|pane| pane.slot.0)
    }

    /// The inspector in `slot`: the item its link brings it.
    pub fn inspector_view(&self, slot: crate::shell::layout::SlotId) -> View {
        let slot = Slot(slot);
        let saved = self.saved.clone();
        let layout = self.layout.clone();
        let shown_id = {
            let panels = self.clone();
            let layout = layout.clone();
            move || {
                let layout = layout.borrow().clone()?;
                panels.shown(&layout(), slot.0)
            }
        };
        let key_shown = shown_id.clone();
        let key_saved = saved.clone();
        let view_saved = saved.clone();
        let mounted = saved.clone();
        let home: Rc<RefCell<Option<zgx::compose::NodeHandle>>> = Default::default();
        let at_home = home.clone();
        // The floating inspector takes keyboard focus when it opens, so 1-9
        // answer its decision without a click.
        let floating = {
            let layout = layout.clone();
            move || layout.borrow().clone().is_some_and(|layout| layout().float().is_some_and(|float| float.slot == slot.0))
        };
        column()
            .id(slot.id("inspector"))
            .w_full()
            .h_full()
            .focusable(true)
            .on_mount(move |node| {
                mounted.stuck.panel(slot, node.clone());
                mounted.extras.work.home(slot, node.clone());
                at_home.replace(Some(node.clone()));
                if floating() && !node.focus() {
                    let later = node.clone();
                    node.after_layout(move || {
                        later.focus();
                    });
                }
            })
            .on_event(move |event| {
                // Number keys answer the open decision, only while focus is in this slot.
                if event.phase == EventPhase::Bubble {
                    return;
                }
                // In a text field every key is that field's, and in Setup its controls'.
                if key_saved.in_setup.get() || home.borrow().as_ref().is_some_and(|node| node.editing()) {
                    return;
                }
                if let Some(item) = key_shown().and_then(|id| inspect_more::shown_item(&key_saved, &id))
                    && !stuck::typing(&key_saved, slot, &item.id)
                    && key_saved.extras.work_key(slot, &item, event)
                {
                    event.prevent_default();
                    return;
                }
                // F2 renames the item, ⌘⌫ deletes it.
                if let InputEvent::KeyDown { key: key @ (Key::Function(2) | Key::Backspace), modifiers, .. } = &event.event
                    && let Some(edit) = outline_edit::Edit::row_key(key, *modifiers)
                    && let Some(item) = key_shown().and_then(|id| inspect_more::shown_item(&key_saved, &id))
                    && !key_saved.extras.forms_open(item.id.as_ref())
                    && key_saved.outline_editable(&item)
                {
                    key_saved.edit_outline(edit, Some(item));
                    event.prevent_default();
                    return;
                }
                let InputEvent::KeyDown { key: Key::Character(value), modifiers, .. } = &event.event else {
                    return;
                };
                if modifiers.meta || modifiers.control || modifiers.alt {
                    return;
                }
                let Some(item) = key_shown() else { return };
                let found = key_saved.items.with(|items| items.iter().find(|held| held.id.as_ref() == item).cloned());
                if key_saved.extras.forms_open(&item) || stuck::typing(&key_saved, slot, &item) {
                    return;
                }
                if let Some(found) = found {
                    if key_saved.extras.shortcut(value, &found) {
                        event.prevent_default();
                        return;
                    }
                    let edit = match value.to_ascii_lowercase().as_str() {
                        "d" => Some(outline_edit::Edit::Describe),
                        "m" => Some(outline_edit::Edit::Move),
                        _ => None,
                    };
                    if let Some(edit) = edit.filter(|_| key_saved.outline_editable(&found)) {
                        key_saved.edit_outline(edit, Some(found));
                        event.prevent_default();
                        return;
                    }
                }
                // A: this item's activity, in the Activity collection beside.
                if value.eq_ignore_ascii_case("a") && item.parse::<uuid::Uuid>().is_ok() {
                    key_saved.open_activity(slot, &item);
                    event.prevent_default();
                    return;
                }
                let all = key_saved.decisions.get();
                let Some(open) = decision::for_item(&all, &item).into_iter().find(|d| d.answer.is_none()) else {
                    return;
                };
                if let Some(index) = decision::option_for_key(value, open.keys()) {
                    let id = open.id.to_string();
                    key_saved.answer(slot, &id, index);
                    event.prevent_default();
                }
            })
            // Keyed on which item is shown, not on what it holds: the scroll
            // view has to outlive a reload, or its place is lost.
            .child(switch(
                move || {
                    let id = shown_id();
                    let found = id.as_ref().is_some_and(|id| {
                        view_saved.items.with(|items| items.iter().any(|item| item.id.as_ref() == id))
                    });
                    (id, found)
                },
                move |(id, found), _| match id {
                    Some(id) if found => inspect_item(slot, &saved, id),
                    Some(id) => text(format!("{id} is no longer in the data."))
                        .id(slot.id("inspector-gone"))
                        .p(12.)
                        .text_size(12.),
                    None => text("Select an item in a collection to inspect it.")
                        .id(slot.id("inspector-empty"))
                        .p(12.)
                        .text_size(12.),
                },
            ))
    }

    /// Smoke check for following the data: a reload replaces the items, keeps the
    /// open item current (or shows it gone), and keeps a decision answered here
    /// shown as answered. `id` must be open in `inspector`.
    pub fn smoke_reload(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, id: &str, inspector: crate::shell::layout::SlotId) {
        self.smoke_reload_keeps_scroll(ui, view, Slot(inspector));
        let saved = &self.saved;
        let layout = self.current_layout().expect("layout attached");
        let mut items: Vec<Item> = saved.items.get().iter().cloned().collect();
        let before = items.len();
        items.iter_mut().filter(|item| item.id.as_ref() == id).for_each(|item| item.status = "Changed outside");
        saved.decisions.update(|all| {
            let first = all[0].id.to_string();
            decision::set_answer(all, &first, Some(0)).expect("answer");
        });
        saved.reload(items.clone(), Vec::new());
        assert_eq!(saved.items.get().len(), before, "a reload keeps the items");
        assert_eq!(self.shown(&layout, inspector).as_deref(), Some(id), "the open item stays open");
        let status = saved.items.get().iter().find(|item| item.id.as_ref() == id).unwrap().status;
        assert_eq!(status, "Changed outside", "the open item shows its new state");
        assert_eq!(saved.decisions.get().len(), 1, "an answered decision stays shown");
        items.retain(|item| item.id.as_ref() != id);
        saved.reload(items, Vec::new());
        assert!(saved.items.get().iter().all(|item| item.id.as_ref() != id));
    }

    /// The inspector keeps its place when the data is reloaded.
    fn smoke_reload_keeps_scroll(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: Slot) {
        let saved = &self.saved;
        let top = |ui: &mut zgx::widgets::Ui| {
            ui.prepare_frame();
            let node = view.find(&slot.id("links-section")).expect("the links section");
            ui.scene.borrow().bounds(node).y
        };
        let start = top(ui);
        let heading = view.find(&slot.id("inspector-reference")).expect("the reference");
        let at = ui.scene.borrow().visible_bounds(heading).expect("the reference shows");
        ui.dispatch(InputEvent::Scroll { x: at.x + at.width / 2., y: at.y + 40., delta_x: 0., delta_y: 120. });
        let scrolled = top(ui);
        assert!(scrolled < start, "the inspector scrolls ({start} to {scrolled})");
        let mut items: Vec<Item> = saved.items.get().iter().cloned().collect();
        // Something about the open item changed.
        let shown = self.shown(&self.current_layout().expect("layout attached"), slot.0).expect("an open item");
        items.iter_mut().filter(|item| item.id.as_ref() == shown).for_each(|item| item.at += 1);
        saved.reload(items, saved.decisions.get());
        assert_eq!(top(ui), scrolled, "a reload keeps the inspector's place");
        // A form being typed in is left as it is: same field, same words, same focus.
        let item = inspect_more::shown_item(saved, &shown).expect("the open item");
        saved.extras.edit_tags(&item);
        ui.prepare_frame();
        let input = view.find(&slot.id("tags-input")).expect("the tag editor");
        ui.dispatch(InputEvent::Text("Typed".into()));
        ui.prepare_frame();
        let typed = saved.extras.tags_text.get();
        assert!(typed.contains("Typed"), "typing goes into the focused editor: {typed}");
        let mut items: Vec<Item> = saved.items.get().iter().cloned().collect();
        items.iter_mut().filter(|item| item.id.as_ref() == shown).for_each(|item| {
            item.at += 1;
            item.status = "Changed while typing";
        });
        saved.reload(items, saved.decisions.get());
        ui.prepare_frame();
        assert_eq!(view.find(&slot.id("tags-input")), Some(input), "a reload keeps the form");
        assert_eq!(ui.input.focused(), Some(input), "and its focus");
        assert_eq!(saved.extras.tags_text.get(), typed, "and what was typed");
        saved.extras.editing_tags.set(None);
        ui.prepare_frame();
    }

    /// A long option label wraps: its button grows taller than a short one's and
    /// stays inside the decision card, in both the inspector's card and Resolve
    /// blockers' (REQ-BLOCKERS-01). Reads the laid-out bounds.
    fn assert_options_wrap(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: Slot, decision_id: &str) {
        ui.prepare_frame();
        let bounds = |name: &str| {
            let id = slot.id(&format!("decision-{decision_id}-{name}"));
            let node = view.find(&id).unwrap_or_else(|| panic!("missing {id}"));
            // As laid out, scrolled out of view or not.
            ui.scene.borrow().bounds(node)
        };
        let (short, long, card) = (bounds("option-1"), bounds("option-2"), bounds("card-1"));
        assert!(
            long.height >= short.height + 14.,
            "a long option wraps onto more lines ({} against {} high)",
            long.height,
            short.height
        );
        assert!(
            long.x + long.width <= card.x + card.width + 0.5 && long.y + long.height <= card.y + card.height + 0.5,
            "a long option stays inside its card, nothing is clipped"
        );
    }

    /// Smoke check for the decision card in the inspector in `slot`, which must
    /// already show the item with the seeded decision.
    pub fn smoke_decision(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: crate::shell::layout::SlotId) {
        let slot = Slot(slot);
        let all = self.saved.decisions.clone();
        let decision_id = all.get()[0].id.to_string();
        let id = |name: &str| slot.id(&format!("decision-{decision_id}-{name}"));
        let answer = || all.get()[0].answer;
        let click = |ui: &mut zgx::widgets::Ui, name: &str| {
            ui.prepare_frame();
            let node = view.find(&id(name)).unwrap_or_else(|| panic!("missing {name}"));
            let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{name} is hidden"));
            let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
            let button = PointerButton::Primary;
            ui.dispatch(InputEvent::PointerDown { x, y, button });
            ui.dispatch(InputEvent::PointerUp { x, y, button });
            ui.prepare_frame();
        };
        ui.prepare_frame();
        self.assert_options_wrap(ui, view, slot, &decision_id);
        assert!(view.find(&id("question")).is_some(), "the card shows the question");
        assert!(view.find(&id("option-2")).is_some() && view.find(&id("option-3")).is_none());
        assert_eq!(answer(), None);
        click(ui, "option-2");
        assert_eq!(answer(), Some(1), "clicking an option answers it");
        assert!(view.find(&id("answer")).is_some() && view.find(&id("option-1")).is_none());
        click(ui, "reopen");
        assert_eq!(answer(), None, "Change reopens it");
        assert!(view.find(&id("option-1")).is_some());
        // A number key answers while focus is in the inspector.
        click(ui, "question");
        assert_eq!(answer(), None, "focusing the card does not answer it");
        let key = Key::Character("1".into());
        ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers: Modifiers::default(), repeat: false });
        ui.dispatch(InputEvent::KeyUp { key, modifiers: Modifiers::default() });
        ui.prepare_frame();
        assert_eq!(answer(), Some(0), "number key answers the open decision");
        // Writing a correction, a letter is text and not the inspector's shortcut.
        self.saved.correcting.set(Some(decision_id.clone()));
        click(ui, "correction-input");
        assert!(ui.input.focused().is_some_and(|node| ui.is_editor(node)), "the correction has the keyboard");
        for letter in ["l", "e"] {
            let key = Key::Character(letter.into());
            ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers: Modifiers::default(), repeat: false });
            ui.dispatch(InputEvent::KeyUp { key, modifiers: Modifiers::default() });
            ui.prepare_frame();
            let extras = &self.saved.extras;
            assert!(extras.linking.get().is_none() && extras.editing_tags.get().is_none(), "{letter} typed in a correction opens a form");
        }
        self.saved.correcting.set(None);
        ui.prepare_frame();
        // Leave it open for the next run of the demo.
        all.update(|all| decision::set_answer(all, &decision_id, None).unwrap());
    }

    /// Smoke check for the inspector in `slot`, already showing `task`, which
    /// has two suggestions (`smoke_support::suggestions`): a refused Accept
    /// stays open and says why, Dismiss is recorded, and neither makes the
    /// task wait; the open buttons ask for this task's work.
    pub fn smoke_suggestions(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: crate::shell::layout::SlotId, task: &str) {
        use tod_core::open_work::Open;
        let slot = Slot(slot);
        let doubles = crate::smoke_support::doubles();
        let key = doubles.suggestions.borrow()[0].id;
        let id = |part: &str| slot.id(&format!("suggestion-{key}-{part}"));
        let click = |ui: &mut zgx::widgets::Ui, name: &str| smoke_click(ui, view, slot, name);
        let waiting = self.saved.decisions.with_untracked(Vec::len);
        assert!(view.find(&slot.id("suggestions")).is_some(), "the section shows");
        assert!(view.find(&id("body")).is_some() && view.find(&id("duplicate-0")).is_some());
        click(ui, &id("accept"));
        assert!(view.find(&id("error")).is_some() && view.find(&id("accept")).is_some(), "a refused Accept says why and stays open");
        click(ui, &id("dismiss"));
        assert!(view.find(&id("decided")).is_some() && view.find(&id("accept")).is_none(), "Dismiss is recorded");
        assert_eq!(self.saved.decisions.with_untracked(Vec::len), waiting, "a suggestion is never a request");
        let node: uuid::Uuid = task.parse().expect("the task's id");
        click(ui, &slot.id("open-shell"));
        assert!(view.find(&slot.id("open-said")).is_some(), "what opened is said");
        click(ui, &slot.id("open-editor"));
        click(ui, &slot.id("open-install-sshd"));
        self.opener(task).expect("code opens")("src/example.rs:10");
        ui.prepare_frame();
        assert_eq!(
            *doubles.open_log.borrow(),
            [
                Open::Shell(node),
                Open::Editor(node),
                Open::InstallSshd("smoke".into()),
                Open::Code { node: Some(node), target: "src/example.rs:10".into() },
            ]
        );
    }

    /// Smoke check for the inspector in `slot`, already showing the task that
    /// has a draft pull request (`smoke_support::pull_requests`): choices are
    /// kept and sent only after a confirmation that says what they do, and a
    /// refusal is shown and still there once GitHub is read again.
    pub fn smoke_pull_requests(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: crate::shell::layout::SlotId) {
        let slot = Slot(slot);
        let log = crate::smoke_support::doubles().pull_log;
        let id = |part: &str| slot.id(&format!("pulls-smoke-app-7-{part}"));
        let click = |ui: &mut zgx::widgets::Ui, name: &str| smoke_click(ui, view, slot, name);
        ui.prepare_frame();
        assert!(view.find(&id("line-0")).is_some(), "where the pull request stands shows without being asked");
        assert!(view.find(&id("update")).is_none(), "nothing is chosen yet, so nothing can be sent");
        click(ui, &id("labels"));
        click(ui, &id("labels-bug"));
        assert!(view.find(&id("labels-docs")).is_some(), "several labels can be chosen from the open list");
        click(ui, &id("labels"));
        click(ui, &id("state"));
        click(ui, &id("state-ready"));
        click(ui, &id("reviewer"));
        click(ui, &id("reviewer-ann"));
        assert!(!log.borrow().iter().any(|did| did.starts_with("send")), "choosing sends nothing");
        click(ui, &id("update"));
        assert!(view.find(&id("confirm-warning")).is_some(), "what is not clear is said before it is sent");
        click(ui, &id("confirm-cancel"));
        assert!(view.find(&id("confirm")).is_none() && view.find(&id("update")).is_some(), "Cancel sends nothing and keeps the choice");
        click(ui, &id("update"));
        click(ui, &id("confirm-send"));
        assert!(view.find(&id("failed")).is_some(), "a refusal stays through the reading that follows it");
        click(ui, &slot.id("pulls-open"));
        let log = log.borrow();
        assert_eq!(log.first().map(String::as_str), Some("load Linked"), "only the linked ones are read unasked: {log:?}");
        assert_eq!(log.iter().filter(|did| did.starts_with("send")).collect::<Vec<_>>(), ["send labels bug, open true, reviewer ann"]);
        assert_eq!(log.last().map(String::as_str), Some("load AllOpen again"));
    }

    /// Smoke check for a task's guidance (`smoke_support::guidance`): Remove
    /// takes its row away, and Add puts it back from the list.
    pub fn smoke_guidance(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: crate::shell::layout::SlotId) {
        let slot = Slot(slot);
        ui.prepare_frame();
        assert!(view.find(&slot.id("guidance-0")).is_some(), "what is selected is shown");
        smoke_click(ui, view, slot, &slot.id("guidance-0-remove"));
        ui.prepare_frame();
        assert!(view.find(&slot.id("guidance-0")).is_none(), "Remove takes it away");
        smoke_click(ui, view, slot, &slot.id("guidance-add"));
        ui.prepare_frame();
        smoke_click(ui, view, slot, &format!("{}-skill sql", slot.id("guidance-add")));
        ui.prepare_frame();
        assert!(view.find(&slot.id("guidance-0")).is_some(), "Add puts it back");
    }

    /// Smoke check for a generated list (`smoke_support::generated`, on the item
    /// the inspector in `slot` shows): its last failure, Refresh, and that it
    /// cannot be pressed again while the refresh runs.
    pub fn smoke_generated(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: crate::shell::layout::SlotId) {
        let slot = Slot(slot);
        let log = crate::smoke_support::doubles().generated_log;
        ui.prepare_frame();
        assert!(view.find(&slot.id("generated-error")).is_some(), "why its last refresh failed is shown");
        let press = |ui: &mut zgx::widgets::Ui| smoke_click(ui, view, slot, &slot.id("generated-refresh"));
        press(ui);
        assert_eq!(log.borrow().len(), 1, "Refresh starts one");
        // The daemon's change event, once the refresh has started.
        self.saved.extras.refreshed.update(|n| *n += 1);
        ui.prepare_frame();
        assert!(view.find(&slot.id("generated-error")).is_none(), "the failure goes when a refresh starts");
        press(ui);
        assert_eq!(log.borrow().len(), 1, "it cannot be started twice");
        // The palette, with the collection's current row on another item, as when
        // the list is not in that collection at all.
        let list = self.inspected().expect("the inspector shows the list");
        let pane = self.active().expect("a collection");
        let cursor = pane.panel.with(|panel| panel.cursor.clone());
        let other = pane.rows().iter().find(|row| row.item.as_ref().is_some_and(|item| *item.id != *list)).expect("another row").key.clone();
        pane.panel.update(|panel| panel.cursor = Some(other));
        let shown = self.current_layout().expect("a layout");
        let mut on_collection = shown.clone();
        let at = shown.slots().find(|slot| matches!(shown.panel(*slot), Some(crate::shell::layout::Panel::Collection(_)))).expect("a collection's slot");
        on_collection.set_focus(at);
        let real = self.layout.replace(Some(Rc::new(move || on_collection.clone())));
        assert!(self.current_item().is_some_and(|item| *item.id != *list), "the current row is another item");
        let told = Rc::new(RefCell::new(None));
        let heard = told.clone();
        self.refresh_list(move |result| *heard.borrow_mut() = Some(result));
        assert!(matches!(&*told.borrow(), Some(Ok(_))), "the palette refreshes the list the inspector shows");
        self.layout.replace(real);
        pane.panel.update(|panel| panel.cursor = cursor);
    }

    /// Smoke check for the inspector's tags and relationships in `slot`, which
    /// must already show Collection panel: Edit tags previews the obligations a
    /// change removes before it is applied, and Link… asks for the reverse
    /// label of a relationship that does not exist yet. Nothing is saved.
    pub fn smoke_inspector(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: crate::shell::layout::SlotId) {
        let slot = Slot(slot);
        let extras = self.saved.extras.clone();
        let click = |ui: &mut zgx::widgets::Ui, name: &str| {
            ui.prepare_frame();
            let node = view.find(&slot.id(name)).unwrap_or_else(|| panic!("missing {name}"));
            let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{name} is hidden"));
            let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
            let button = PointerButton::Primary;
            ui.dispatch(InputEvent::PointerDown { x, y, button });
            ui.dispatch(InputEvent::PointerUp { x, y, button });
            ui.prepare_frame();
        };
        ui.prepare_frame();
        // Tags: Edit opens the editor; taking Keyboard-first off removes its constraint.
        click(ui, "tags-edit");
        assert!(view.find(&slot.id("tags-input")).is_some(), "Edit opens the tag editor");
        assert_eq!(extras.tags_text.get(), "Design, Keyboard-first");
        assert!(view.find(&slot.id("tags-preview-none")).is_some(), "the unchanged tags change nothing");
        extras.tags_text.set("Design".into());
        ui.prepare_frame();
        assert!(view.find(&slot.id("tags-preview-0")).is_some(), "the preview names what the change removes");
        assert!(view.find(&slot.id("tags-preview-reaches")).is_some(), "and the work that exercises the item");
        click(ui, "tags-cancel");
        assert!(view.find(&slot.id("tags-input")).is_none(), "Cancel closes the editor");
        assert_eq!(extras.editing_tags.get(), None);
        // Link…: an unknown relationship asks for its reverse label.
        // The button may be below the fold of a small window: the L key does the same.
        assert!(view.find(&slot.id("link-start")).is_some(), "the inspector offers Link…");
        let shown = self.saved.items.get().iter().find(|item| item.id == crate::smoke_support::id(crate::smoke_support::PARENT)).cloned().unwrap();
        assert!(extras.shortcut("l", &shown), "L opens the link form");
        ui.prepare_frame();
        assert!(view.find(&slot.id("link-label")).is_some(), "Link… opens the form");
        assert!(view.find(&slot.id("link-types")).is_some(), "it lists the existing relationships");
        extras.link_label.set("Exercised by".into());
        ui.prepare_frame();
        assert!(view.find(&slot.id("link-known")).is_some(), "a known relationship reads both ways");
        assert!(view.find(&slot.id("link-reverse")).is_none());
        extras.link_label.set("Shares interaction with".into());
        ui.prepare_frame();
        assert!(view.find(&slot.id("link-reverse")).is_some(), "a new relationship asks for its reverse label");
        let key = Key::Escape;
        ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers: Modifiers::default(), repeat: false });
        ui.dispatch(InputEvent::KeyUp { key, modifiers: Modifiers::default() });
        ui.prepare_frame();
        // Escape only closes the form when focus is inside it; close it otherwise.
        if extras.linking.get().is_some() {
            extras.linking.set(None);
            ui.prepare_frame();
        }
        assert!(view.find(&slot.id("link-form")).is_none(), "the form closes");
        self.smoke_inspector_activity(slot, &shown);
    }

    /// REQ-PRODUCT-02, the acceptance walk in the inspector in `slot`: a task
    /// linked to a product shows its obligations as not implemented, changed
    /// (with the difference) and current (collapsed); Take the change set
    /// chooses the first two; one is removed; the product then lists it as
    /// chosen by no open task. The rows are buttons and T takes the change set.
    pub fn smoke_product(&self, ui: &mut zgx::widgets::Ui, view: &ViewHandle, slot: crate::shell::layout::SlotId, task: &str, product: &str) {
        let slot = Slot(slot);
        let extras = self.saved.extras.clone();
        let has = |name: &str| view.find(&slot.id(name)).is_some();
        let short = product.replace('-', "")[..8].to_string();
        let show = |ui: &mut zgx::widgets::Ui, item: &str| {
            self.open_item(item);
            extras.smoke_load_scope(item);
            ui.prepare_frame();
        };
        show(ui, task);
        assert!(has("implements-hint"), "an unlinked task says to link a product");
        // Link the task to the product, as the link form does.
        extras.smoke_link(task, "Exercises", product);
        show(ui, task);
        assert!(has(&format!("implements-take-{short}")), "the linked task offers Take the change set");
        // Not implemented (2), Changed (1, with its difference), Current (1, collapsed).
        assert!(has(&format!("implements-group-not-implemented-{short}")), "not implemented obligations are grouped");
        assert!(has(&format!("implements-group-changed-{short}")), "changed obligations are grouped");
        assert!(!has(&format!("implements-group-current-{short}")), "current ones are collapsed");
        assert!(has(&format!("implements-current-{short}")), "and can be shown to choose one for rework");
        let rows = extras.scope_for_smoke(task).unwrap().pickers.remove(0).picker.rows;
        assert_eq!(rows.iter().filter(|r| r.chosen).count(), 0, "nothing is chosen automatically");
        let changed = rows.iter().find(|r| r.obligation.state == tod_core::collection::product::State::Changed).expect("one changed");
        assert!(!changed.difference.is_empty(), "a changed one carries its difference");
        assert!(has(&format!("implements-diff-{}", changed.obligation.id.simple().to_string()[..8].to_string())), "and the picker shows it");
        // T takes the change set.
        let shown = self.saved.items.get().iter().find(|i| i.id.as_ref() == task).cloned().expect("the task is listed");
        assert!(extras.shortcut("t", &shown), "T takes the change set");
        // The take ran as a task; the smoke runs the same op now.
        extras.smoke_implement(tod_core::collection::product::Op::TakeChangeSet {
            task: task.parse().unwrap(),
            product: product.parse().unwrap(),
            at: 0,
        });
        show(ui, task);
        let chosen: Vec<_> = extras.scope_for_smoke(task).unwrap().pickers.remove(0).picker.rows.into_iter().filter(|r| r.chosen).collect();
        assert_eq!(chosen.len(), 3, "the change set is the three not implemented or changed");
        // Remove one.
        let removed = chosen[0].obligation.id;
        extras.smoke_implement(tod_core::collection::product::Op::Unchoose { task: task.parse().unwrap(), obligations: vec![removed] });
        // The product lists it as chosen by no open task.
        show(ui, product);
        let scope = extras.scope_for_smoke(product).expect("the product's scope loaded");
        assert!(has("product-unclaimed"), "the product says what no open task has chosen");
        assert_eq!(scope.product.unwrap().unclaimed, vec![removed], "the removed one is listed as chosen by no open task");
        show(ui, task);
    }

    /// The inspector's Activity section opens the data root's Activity
    /// collection narrowed to the item in another slot; without that
    /// collection it says so and opens nothing.
    fn smoke_inspector_activity(&self, slot: Slot, shown: &Item) {
        // The data root's own Activity collection; a smoke run that holds only
        // the panel's collection is given the shipped one for this check.
        let configs = self.saved.configs.get();
        if configs.get(inspect_more::ACTIVITY_COLLECTION).is_none() {
            let shipped = crate::saved::shipped_collections();
            let activity = shipped.get(inspect_more::ACTIVITY_COLLECTION).expect("an Activity collection ships").clone();
            self.saved.configs.update(|all| all.collections.push(activity));
        }
        let opened: Rc<RefCell<Option<Vec<Chip>>>> = Default::default();
        let window_hook = self.saved.open_beside.borrow().clone();
        let record = opened.clone();
        *self.saved.open_beside.borrow_mut() = Some(Rc::new(move |_source, chips| {
            *record.borrow_mut() = Some(chips);
            true
        }));
        self.saved.open_activity(slot, &shown.id);
        let chips = opened.borrow_mut().take().unwrap_or_else(|| panic!("the item's activity opens beside: {}", self.saved.extras.error.get()));
        let config = Config { id: "smoke-activity".into(), name: UNSAVED.into(), chips };
        let items = self.saved.items.get();
        let listed: Vec<&Item> = tod_core::collection::selected(&items, &config)
            .into_iter()
            .filter_map(|id| items.iter().find(|item| item.id == id))
            .collect();
        assert!(!listed.is_empty(), "the seeded item has activity");
        assert!(
            listed.iter().all(|item| model::ACTIVITY_KINDS.contains(&item.kind) && item.id.contains(shown.id.as_ref())),
            "only this item's activity: {:?}",
            listed.iter().map(|item| item.id.to_string()).collect::<Vec<_>>()
        );
        self.saved.configs.update(|all| all.collections.retain(|c| c.id != inspect_more::ACTIVITY_COLLECTION));
        self.saved.open_activity(slot, &shown.id);
        assert!(opened.borrow().is_none(), "nothing opens without an Activity collection");
        assert!(self.saved.extras.error.get().contains("no Activity collection"), "and the inspector says why");
        self.saved.configs.set(configs);
        self.saved.extras.error.set(String::new());
        *self.saved.open_beside.borrow_mut() = window_hook;
    }

    /// Smoke check for self-improvement: a lesson item shows its evidence from
    /// the ops, a link follows to the record, an action asks the ops, Improve
    /// this opens a lesson editor (and refuses an empty one), and the
    /// collection's Analyze asks for an analysis of what it shows.
    pub fn smoke_improvement(
        &self,
        ui: &mut zgx::widgets::Ui,
        view: &ViewHandle,
        collection: crate::shell::layout::SlotId,
        inspector: crate::shell::layout::SlotId,
    ) {
        let (pane, slot) = (Slot(collection), Slot(inspector));
        let lesson = "lesson:00000000-0000-0000-0000-000000000000";
        self.saved.items.update(|items| {
            let mut all = items.to_vec();
            all.push(Item {
                id: lesson.into(),
                name: "The brief was long".into(),
                kind: "Lesson",
                status: "New",
                phase: "".into(),
                tags: Arc::from(["user".to_string()]),
                cost: None,
                unpriced: 0,
                session: None,
                at: 0,
                parent: None,
                detail: Some("The brief was long".into()),
            });
            *items = all.into();
        });
        let click = |ui: &mut zgx::widgets::Ui, name: String| {
            ui.prepare_frame();
            let node = view.find(&name).unwrap_or_else(|| panic!("missing {name}"));
            // The inspector scrolls: wheel it until the control shows.
            let anchor = view.find(&slot.id("inspector-reference")).and_then(|n| ui.scene.borrow().visible_bounds(n));
            let mut tries = 0;
            while ui.scene.borrow().visible_bounds(node).is_none() && tries < 10 {
                let at = anchor.as_ref().map_or((400., 300.), |b| (b.x + b.width / 2., b.y + b.height / 2.));
                ui.dispatch(InputEvent::Scroll { x: at.0, y: at.1 + 40., delta_x: 0., delta_y: 200. });
                ui.prepare_frame();
                tries += 1;
            }
            let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{name} is hidden"));
            let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
            let button = PointerButton::Primary;
            ui.dispatch(InputEvent::PointerDown { x, y, button });
            ui.dispatch(InputEvent::PointerUp { x, y, button });
            ui.prepare_frame();
        };
        self.open_item(lesson);
        ui.prepare_frame();
        assert!(view.find(&slot.id("improve-link-0")).is_some(), "a lesson shows its evidence as a link");
        assert!(view.find(&slot.id("improve-action-0")).is_some(), "a lesson can be declined");
        assert!(view.find(&slot.id("inspector-chat")).is_none(), "a lesson has no conversations to open");
        click(ui, slot.id("improve-action-0"));
        assert!(crate::smoke_support::doubles().improve_log.borrow().iter().any(|l| l == "act Decline this lesson"), "Decline asks the ops");
        click(ui, slot.id("improve-this"));
        assert!(view.find(&slot.id("improve-text")).is_some(), "Improve this opens the lesson editor");
        let press = |ui: &mut zgx::widgets::Ui, key: Key| {
            ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers: Modifiers::default(), repeat: false });
            ui.dispatch(InputEvent::KeyUp { key, modifiers: Modifiers::default() });
            ui.prepare_frame();
        };
        assert!(view.find(&slot.id("improve-save")).is_some());
        press(ui, Key::Enter);
        assert!(view.find(&slot.id("improve-notice")).is_some(), "an empty lesson is refused with a reason");
        assert!(!crate::smoke_support::doubles().improve_log.borrow().iter().any(|l| l.starts_with("capture")), "nothing was recorded");
        // A data change leaves the lesson being written where it is.
        let editor = view.find(&slot.id("improve-text")).expect("the lesson editor");
        assert_eq!(ui.input.focused(), Some(editor), "the editor has the keyboard");
        let mut items: Vec<Item> = self.saved.items.get().iter().cloned().collect();
        items.iter_mut().filter(|item| item.id.as_ref() == lesson).for_each(|item| item.status = "Seen");
        self.saved.reload(items, self.saved.decisions.get());
        ui.prepare_frame();
        assert_eq!(view.find(&slot.id("improve-text")), Some(editor), "a reload keeps the lesson editor");
        assert_eq!(ui.input.focused(), Some(editor), "and its focus");
        assert!(view.find(&slot.id("improve-link-0")).is_some(), "the evidence still shows");
        press(ui, Key::Escape);
        assert!(view.find(&slot.id("improve-text")).is_none(), "Escape closes the editor");
        click(ui, slot.id("improve-link-0"));
        ui.prepare_frame();
        assert!(view.find(&pane.id("analyze")).is_some(), "the collection's title bar has Analyze");
        let target = self.pane(pane);
        let result = self.saved.runtime.signal(None);
        let ops = self.saved.improve.borrow().clone().expect("ops");
        improve::analyze(&target, &ops, &result);
        assert!(
            crate::smoke_support::doubles().improve_log.borrow().iter().any(|l| l.starts_with("analyze ")),
            "Analyze asks for an analysis of the marked rows, else the view: {:?}",
            crate::smoke_support::doubles().improve_log.borrow()
        );
        assert_eq!(result.get(), Some(Ok("analysis:recorded".to_string())), "the finished analysis can be opened");
        self.saved.items.update(|items| {
            *items = items.iter().filter(|item| item.id.as_ref() != lesson).cloned().collect::<Vec<_>>().into();
        });
    }

    /// The collection pane in `slot`, with the panel's keys and F1 help.
    /// The collection slot's title bar.
    pub fn pane_title(&self, slot: crate::shell::layout::SlotId) -> View {
        collection_title(self.pane(Slot(slot)))
    }

    /// The inspector slot's title bar: the shown item's type, status and name.
    pub fn inspector_title(&self, slot: crate::shell::layout::SlotId) -> View {
        let saved = self.saved.clone();
        let layout = self.layout.clone();
        let panels = self.clone();
        let navigate = self.navigate.clone();
        switch(
            move || {
                let layout = layout.borrow().clone()?;
                let id = panels.shown(&layout(), slot)?;
                saved.items.with(|items| items.iter().find(|item| item.id.as_ref() == id).cloned())
            },
            move |item, _| match item {
                None => text("Inspector").text_size(crate::theme::TEXT_MD).text_color(MUTED),
                Some(item) => row()
                    .min_w(0.)
                    .gap(6.)
                    .items_center()
                    .child(
                        crate::list::tip(
                            crate::icons::icon(model::kind_glyph(item.kind), 14.)
                                .accessible_label(item.kind)
                                .text_color(zgx::theme::tok::TEXT_TERTIARY),
                            item.kind,
                        ),
                    )
                    .children(model::status_glyph(item.status).map(|(glyph, color)| {
                        crate::list::tip(
                            crate::icons::icon(glyph, 14.)
                                .accessible_label(item.status)
                                .reactive_style(move || Styles::new().text_color(rgba(color(crate::theme::theme())))),
                            item.status,
                        )
                    }))
                    .child({
                        let navigate = navigate.clone();
                        let id = item.id.to_string();
                        button()
                            .id(Slot(slot).id("navigate"))
                            .accessible_label(format!("Navigate to {}", item.name))
                            .min_w(0.)
                            .h(22.)
                            .min_h(0.)
                            .px(4.)
                            .gap(4.)
                            .rounded(crate::theme::RADIUS_LG)
                            .bg(rgba(0))
                            .hover(|style| style.bg(zgx::theme::tok::ACCENT))
                            .child(
                                crate::links::text(item.name.to_string())
                                    .id(Slot(slot).id("inspector-title"))
                                    .min_w(0.)
                                    .text_size(crate::theme::TEXT_MD)
                                    .font_weight(500)
                                    .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                            )
                            .child(crate::icons::icon("alt-arrow-down", 12.).text_color(zgx::theme::tok::TEXT_TERTIARY))
                            .on_click(move || {
                                let open = navigate.borrow().clone();
                                if let Some(open) = open {
                                    open(id.clone());
                                }
                            })
                    }),
            },
        )
    }

    pub fn pane_view(&self, slot: crate::shell::layout::SlotId) -> View {
        let pane = self.pane(Slot(slot));
        let active = self.active.clone();
        let shortcuts = pane.clone();
        let escape_down = Cell::new(false);
        let body = panel_view(pane, Rc::new(Cell::new(None)));
        column().w_full().h_full().gap(8.)
        .id(Slot(slot).id("collection-view"))
        .on_event(move |event| {
            if event.phase != EventPhase::Bubble && matches!(event.event, InputEvent::Focus) {
                active.set(Some(Slot(slot)));
            }
            window_keys(&shortcuts, &escape_down, event);
        })
        .child(row().grow().min_h(0.).w_full().child(body))
    }

    /// Smoke checks over the panes in `left` and `right`, both on screen.
    pub fn smoke_test(
        &self,
        ui: &mut zgx::widgets::Ui,
        view: &ViewHandle,
        left: crate::shell::layout::SlotId,
        right: crate::shell::layout::SlotId,
    ) {
        let panes = [self.pane(Slot(left)), self.pane(Slot(right))];
        smoke_test(ui, &panes, &self.help, view);
    }
}

fn smoke_test(
    ui: &mut zgx::widgets::Ui,
    collections: &[Collection; 2],
    _help: &Signal<bool>,
    view: &ViewHandle,
) {
    let [collection, other] = collections;
    let (left, right) = (collection.slot, other.slot);
    let find = |id| view.find(&left.id(id));
    fn press(ui: &mut zgx::widgets::Ui, key: Key, shift: bool) {
        let modifiers = Modifiers {
            shift,
            ..Default::default()
        };
        ui.dispatch(InputEvent::KeyDown {
            key: key.clone(),
            modifiers,
            repeat: false,
        });
        ui.dispatch(InputEvent::KeyUp { key, modifiers });
    }

    fn click(ui: &mut zgx::widgets::Ui, view: &ViewHandle, id: &str) {
        ui.prepare_frame();
        ui.prepare_frame();
        let node = view.find(id).unwrap_or_else(|| panic!("missing {id}"));
        let bounds = ui
            .scene
            .borrow()
            .visible_bounds(node)
            .unwrap_or_else(|| panic!("{id} is hidden"));
        let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
        let button = PointerButton::Primary;
        ui.dispatch(InputEvent::PointerDown { x, y, button });
        ui.dispatch(InputEvent::PointerUp { x, y, button });
    }

    fn labels(collection: &Collection, stage: Stage) -> Vec<String> {
        let completion = collection
            .completion
            .get()
            .expect("editor completion state");
        assert_eq!(completion.stage, stage);
        completion
            .choices
            .iter()
            .map(|choice| choice.label().to_owned())
            .collect()
    }

    fn navigate_to(ui: &mut zgx::widgets::Ui, collection: &Collection, key: &RowKey) {
        press(ui, Key::Home, false);
        let target = collection
            .rows()
            .iter()
            .position(|row| &row.key == key)
            .unwrap_or_else(|| panic!("missing {key:?}"));
        for _ in 0..target {
            press(ui, Key::ArrowDown, false);
        }
    }

    let list = collection.focus.borrow().list.as_ref().unwrap().node();
    press(ui, Key::Tab, true);
    assert_ne!(ui.input.focused(), Some(list));
    press(ui, Key::Tab, false);
    assert_eq!(ui.input.focused(), Some(list));

    let cursor = || collection.panel.with(|panel| panel.cursor.clone());
    let visible = |key: &RowKey| collection.rows().iter().any(|row| &row.key == key);
    let group = RowKey::Group("Node".into());
    let component = RowKey::item(crate::smoke_support::id(crate::smoke_support::PARENT));
    press(ui, Key::ArrowDown, false);
    assert_eq!(cursor().as_ref(), Some(&component));
    press(ui, Key::ArrowLeft, false);
    assert_eq!(cursor().as_ref(), Some(&group));
    assert!(visible(&component));
    press(ui, Key::ArrowLeft, false);
    assert_eq!(cursor().as_ref(), Some(&group));
    assert!(!visible(&component));
    press(ui, Key::ArrowRight, false);
    assert_eq!(cursor().as_ref(), Some(&group));
    assert!(visible(&component));

    press(ui, Key::ArrowDown, false);
    press(ui, Key::ArrowDown, true);
    press(ui, Key::ArrowDown, true);
    assert_eq!(collection.panel.with(|panel| panel.marked.len()), 3);
    press(ui, Key::ArrowUp, true);
    assert_eq!(collection.panel.with(|panel| panel.marked.len()), 2);
    // The list fills its slot: its height is what the layout gave it, not a fixed nine rows.
    ui.prepare_frame();
    let filled = collection.viewport.get();
    assert!(filled > 0., "the list was laid out");
    // A short slot: a page is what shows, and the list scrolls to keep the cursor in view.
    collection.viewport.set(3. * ROW_HEIGHT);
    assert_eq!(collection.page_rows(), 2);
    let before_page = cursor();
    press(ui, Key::PageDown, false);
    assert_ne!(cursor(), before_page, "Page Down moves the cursor by a page");

    press(ui, Key::Character("/".into()), false);
    let strip = collection.focus.borrow().strip.as_ref().unwrap().node();
    assert_eq!(ui.input.focused(), Some(strip));
    press(ui, Key::Enter, false);
    assert_eq!(ui.focused_editor().unwrap().selection(), (7, 13));
    assert_eq!(labels(collection, Stage::Value), crate::smoke_support::TAGS);
    press(ui, Key::ArrowDown, false);
    press(ui, Key::ArrowDown, false);
    press(ui, Key::ArrowDown, false);
    press(ui, Key::Enter, false);
    assert_eq!(ui.input.focused(), Some(strip));
    assert_eq!(
        collection
            .with(|config| config.chips[0].label()),
        "Tag is Specification"
    );

    press(ui, Key::Enter, false);
    assert_eq!(ui.focused_editor().unwrap().selection(), (7, 20));
    assert_eq!(labels(collection, Stage::Value), crate::smoke_support::TAGS);
    press(ui, Key::ArrowRight, false);
    assert_eq!(labels(collection, Stage::Value), ["Specification"]);
    for _ in 0..14 {
        press(ui, Key::ArrowLeft, false);
    }
    assert_eq!(ui.focused_editor().unwrap().selection(), (6, 6));
    assert_eq!(labels(collection, Stage::Operator), ["is", "is not"]);
    click(ui, view, &left.id("suggestion-1"));
    assert!(ui.focused_editor().is_some());
    assert_eq!(collection.draft.get(), "Tag is not Specification");
    assert!(collection.panel.with(|panel| panel.edit.is_some()));
    for _ in 0..10 {
        press(ui, Key::ArrowLeft, false);
    }
    assert_eq!(labels(collection, Stage::Field), ["Tag", "Text"]);
    press(ui, Key::ArrowLeft, false);
    assert!(labels(collection, Stage::Field).is_empty());

    press(ui, Key::Tab, false);
    assert_eq!(ui.input.focused(), Some(list));
    assert!(collection.completion.get().is_none());
    press(ui, Key::Escape, false);
    assert_eq!(ui.input.focused(), Some(strip));
    assert_eq!(
        collection
            .with(|config| config.chips[0].label()),
        "Tag is Specification"
    );

    press(ui, Key::Space, false);
    assert!(ui.focused_editor().is_some());
    ui.dispatch(InputEvent::Text("order".into()));
    ui.prepare_frame();
    assert_eq!(labels(collection, Stage::Field), ["Sort by"]);
    press(ui, Key::ArrowDown, false);
    assert_eq!(collection.choice.get(), Some(0));
    let before = ui.input.focused();
    press(ui, Key::Function(1), false);
    assert!(view.find("keys-reference").is_some(), "F1 shows the keys");
    assert_eq!(ui.input.focused(), before, "the keys take no focus");
    press(ui, Key::Escape, false);
    assert!(view.find("keys-reference").is_none(), "Esc closes them");
    assert_eq!(ui.input.focused(), before, "closing them leaves focus where it was");
    assert_eq!(collection.choice.get(), Some(0), "the choice is still open");
    press(ui, Key::Escape, false);
    assert_eq!(ui.input.focused(), Some(strip));
    assert!(collection.panel.with(|panel| panel.edit.is_none()));
    press(ui, Key::ArrowRight, false);
    assert_eq!(collection.panel.with(|panel| panel.chip), 1);

    press(ui, Key::Space, false);
    ui.dispatch(InputEvent::Text("nest".into()));
    press(ui, Key::Space, false);
    assert_eq!(collection.draft.get(), "Nest by ");
    assert_eq!(
        labels(collection, Stage::Value),
        ["Part of", "Exercised by", "Exercises", "Owned by", "Owns", "Verified by", "Verifies", "Blocked by", "Blocks"],
        "Part of, then every relationship type's label from either end"
    );
    press(ui, Key::ArrowDown, false);
    press(ui, Key::Enter, false);
    assert_eq!(
        collection
            .with(|config| config.chips.last().cloned()),
        Some(Chip::Nest)
    );
    assert!(collection.panel.with(|panel| panel.edit.is_none()));

    collection.focus(|focus| focus.list.as_ref());
    let spec = crate::smoke_support::id(crate::smoke_support::SPEC_1);
    navigate_to(ui, collection, &RowKey::item(spec.clone()));
    press(ui, Key::Enter, false);
    assert_eq!(
        collection
            .saved
            .selections
            .with(|selections| selections.selected(collection.slot.0).map(str::to_string)),
        Some(spec.to_string())
    );

    press(ui, Key::Character("/".into()), false);
    press(ui, Key::Home, false);
    press(ui, Key::Enter, false);
    press(ui, Key::ArrowDown, false);
    press(ui, Key::Enter, false);
    press(ui, Key::Tab, false); // Add chip control
    // Then the widget's commands (Save a copy, Rename, Delete, New), then the list.
    for _ in 0..8 {
        if ui.input.focused() == Some(list) {
            break;
        }
        press(ui, Key::Tab, false);
    }
    assert_eq!(ui.input.focused(), Some(list));
    let nested_child = RowKey::item(crate::smoke_support::id(crate::smoke_support::GRANDCHILD));
    let nested_parent = RowKey::item(crate::smoke_support::id(crate::smoke_support::CHILD_A));
    navigate_to(ui, collection, &nested_child);
    press(ui, Key::Space, false);
    press(ui, Key::ArrowLeft, false);
    assert_eq!(cursor().as_ref(), Some(&nested_parent));
    assert!(visible(&nested_child));
    press(ui, Key::ArrowLeft, false);
    assert_eq!(cursor().as_ref(), Some(&nested_parent));
    assert!(!visible(&nested_child));
    assert!(
        collection
            .panel
            .with(|panel| panel.marked.contains(&nested_child))
    );
    press(ui, Key::ArrowRight, false);
    assert_eq!(cursor().as_ref(), Some(&nested_parent));
    assert!(visible(&nested_child));

    other.focus(|focus| focus.list.as_ref());
    other.viewport.set(3. * ROW_HEIGHT);
    press(ui, Key::Home, false);
    press(ui, Key::ArrowLeft, false);
    press(ui, Key::End, false);
    press(ui, Key::Space, false);
    let other_offset = other.offset.get();
    let other_rows = other.rows();
    let other_cursor = other.panel.with(|panel| panel.cursor.clone());
    let other_collapsed = other.panel.with(|panel| panel.collapsed.clone());
    let other_marks = other.panel.with(|panel| panel.marked.clone());
    assert!(!other_collapsed.is_empty());
    assert!(!other_marks.is_empty());
    collection.focus(|focus| focus.list.as_ref());

    let rows_before_show = collection.rows();
    let marks_before_show = collection.panel.with(|panel| panel.marked.clone());
    press(ui, Key::Character("/".into()), false);
    press(ui, Key::Space, false);
    ui.dispatch(InputEvent::Text("columns".into()));
    press(ui, Key::Space, false);
    assert_eq!(collection.draft.get(), "Show ");
    ui.dispatch(InputEvent::Text("co".into()));
    ui.dispatch(InputEvent::Text(",".into()));
    assert_eq!(collection.draft.get(), "Show Agent cost, ");
    ui.dispatch(InputEvent::Text("t".into()));
    ui.dispatch(InputEvent::Text(",".into()));
    assert_eq!(collection.draft.get(), "Show Agent cost, t, ");
    ui.dispatch(InputEvent::Text("ph".into()));
    press(ui, Key::Enter, false);
    assert!(find("config-error").is_some());
    assert!(
        collection
            .panel
            .with(|panel| panel.error.contains("matches multiple fields"))
    );
    assert_eq!(labels(collection, Stage::Column), ["Item type", "Tags", "Task"]);
    let position = "Show Agent cost, t".len();
    assert_eq!(
        ui.focused_editor().unwrap().selection(),
        (position, position)
    );
    press(ui, Key::ArrowDown, false);
    press(ui, Key::Enter, false);
    assert_eq!(collection.draft.get(), "Show Agent cost, Item type, ph");
    press(ui, Key::Enter, false);
    assert!(find("column-status").is_none());
    assert!(view.find(&right.id("column-status")).is_none());
    assert!(view.find(&right.id("column-agent-cost")).is_some());
    assert_eq!(other.offset.get(), other_offset);
    assert_eq!(other.rows(), other_rows);
    other.panel.with(|panel| {
        assert_eq!(panel.cursor, other_cursor);
        assert_eq!(panel.collapsed, other_collapsed);
        assert_eq!(panel.marked, other_marks);
    });
    assert_eq!(collection.rows(), rows_before_show);
    assert_eq!(cursor().as_ref(), Some(&nested_parent));
    assert_eq!(
        collection.panel.with(|panel| panel.marked.clone()),
        marks_before_show
    );

    let column_x = |column: Column| {
        let id = format!("column-{}", column.id());
        let node = view
            .find(&left.id(&id))
            .expect("visible column header");
        ui.scene.borrow().transformed_bounds(node).x
    };
    assert!(column_x(Column::Cost) < column_x(Column::Kind));
    assert!(column_x(Column::Kind) < column_x(Column::Phase));

    press(ui, Key::Enter, false);
    ui.dispatch(InputEvent::Text(
        "Item type, Lifecycle phase, Agent cost".into(),
    ));
    press(ui, Key::Enter, false);
    ui.prepare_frame();
    let cost = find("column-agent-cost").unwrap();
    let phase = find("column-lifecycle-phase").unwrap();
    let scene = ui.scene.borrow();
    assert!(scene.transformed_bounds(phase).x < scene.transformed_bounds(cost).x);
    drop(scene);
    assert_eq!(
        collection.config().columns(),
        [Column::Kind, Column::Phase, Column::Cost]
    );

    press(ui, Key::Enter, false);
    ui.dispatch(InputEvent::Text("zzz, Tags".into()));
    press(ui, Key::Enter, false);
    assert!(
        collection
            .panel
            .with(|panel| panel.error.contains("matches no available field"))
    );
    assert_eq!(ui.focused_editor().unwrap().selection(), (5, 8));
    assert!(labels(collection, Stage::Column).contains(&"Agent cost".into()));
    press(ui, Key::Escape, false);
    assert!(find("config-error").is_none());
    assert!(find("column-tags").is_none());
    assert!(find("column-agent-cost").is_some());

    other.focus(|focus| focus.list.as_ref());
    press(ui, Key::Character("/".into()), false);
    press(ui, Key::Home, false);
    press(ui, Key::ArrowRight, false);
    press(ui, Key::Enter, false);
    ui.dispatch(InputEvent::Text("Tags".into()));
    collection.focus(|focus| focus.strip.as_ref());
    press(ui, Key::Enter, false);
    ui.dispatch(InputEvent::Text("Agent cost, Status".into()));
    press(ui, Key::Enter, false);
    assert_eq!(other.draft.get(), "Show Tags");
    assert!(view.find(&right.id("config-error")).is_some());
    let right_editor = view.find(&right.id("chip-editor")).unwrap();
    assert!(ui.input.focus(&ui.scene, Some(right_editor)));
    press(ui, Key::Enter, false);
    assert_eq!(other.draft.get(), "Show Tags");
    assert_eq!(
        other.config().columns().to_vec(),
        [Column::Cost, Column::Status]
    );
    press(ui, Key::Escape, false);
    assert!(view.find(&right.id("config-error")).is_none());
    press(ui, Key::Delete, false);
    for slot in [left, right] {
        assert!(view.find(&slot.id("column-lifecycle-phase")).is_some());
        assert!(view.find(&slot.id("column-agent-cost")).is_none());
    }
    smoke_manage(ui, collection, view);
    smoke_placements(ui, collection, view);
}

/// An item with several parents shows one row under each, each with a key and
/// element id of its own; marking acts on the item, so every row of it reads
/// marked, and the keyboard moves through the rows. Leaves the collection as it was.
pub(crate) fn click_id(ui: &mut zgx::widgets::Ui, view: &ViewHandle, id: &str) {
    ui.prepare_frame();
    ui.prepare_frame();
    let node = view.find(id).unwrap_or_else(|| panic!("missing {id}"));
    let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} is hidden"));
    let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
    ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
    ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
}

fn smoke_placements(ui: &mut zgx::widgets::Ui, collection: &Collection, view: &ViewHandle) {
    use tod_core::collection::links::{Effect, Link, Links, RelationshipType};
    let press = |ui: &mut zgx::widgets::Ui, key: Key| {
        let modifiers = Modifiers::default();
        ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers, repeat: false });
        ui.dispatch(InputEvent::KeyUp { key, modifiers });
    };
    let uuid = |name: &str| uuid::Uuid::parse_str(&crate::smoke_support::id(name)).expect("seeded ids are uuids");
    let (a, b, c) = (
        uuid(crate::smoke_support::CHILD_A),
        uuid(crate::smoke_support::CHILD_B),
        uuid(crate::smoke_support::CHILD_C),
    );
    let blocked = RelationshipType {
        id: uuid::Uuid::new_v4(),
        name: "Blocked by".into(),
        reverse_name: "Blocks".into(),
        effect: Effect::Blocks,
        from_kinds: vec![],
        to_kinds: vec![],
    };
    let link = |from, to| Link { id: uuid::Uuid::new_v4(), type_id: blocked.id, from, to, created_by: "user".into(), created_at: 0 };
    let links = Links::build(vec![blocked.clone()], &[link(c, a), link(c, b)]);
    let held = collection.saved.extras.taxonomy.get();
    collection.saved.extras.taxonomy.update(|taxonomy| *taxonomy = Rc::new(Taxonomy { links: links.clone(), ..(**taxonomy).clone() }));
    let before = collection.config();
    let mut nested = before.clone();
    nested.chips = vec![Chip::NestBy("Blocked by".into())];
    assert!(collection.edit(nested, 0, "Nest by Blocked by"));
    ui.prepare_frame();

    let c_id = crate::smoke_support::id(crate::smoke_support::CHILD_C);
    let rows: Vec<Row> = collection.rows().into_iter().filter(|row| row.key.item_id() == Some(&c_id)).collect();
    assert_eq!(rows.len(), 2, "the item with two parents shows once under each");
    assert_ne!(rows[0].key, rows[1].key);
    let ids: Vec<String> = rows.iter().map(|row| row_node_id(collection.slot, &row.key)).collect();
    assert_ne!(ids[0], ids[1], "each placement has an element id of its own");
    for id in &ids {
        assert!(view.find(id).is_some(), "{id} is in the tree");
    }

    // Each placed row offers the item's relationship details: it selects the item.
    for id in &ids {
        assert!(view.find(&format!("{id}-relationships")).is_some(), "{id} offers its relationship details");
    }
    let at = collection.rows().iter().position(|row| row.key == rows[1].key).unwrap();
    collection.reveal_row(at);
    click_id(ui, view, &format!("{}-relationships", ids[1]));
    assert_eq!(
        collection.saved.selections.with(|selections| selections.selected(collection.slot.0).map(str::to_string)),
        Some(c_id.to_string()),
        "the link opens the item in the inspector"
    );

    // Marking the second placement marks the item, which both rows show.
    collection.focus(|focus| focus.list.as_ref());
    collection.panel.update(|panel| panel.cursor = Some(rows[1].key.clone()));
    press(ui, Key::Space);
    assert_eq!(collection.marked_ids(), [c_id.to_string()], "one item is marked, once");
    assert_eq!(collection.panel.with(|panel| panel.marked.len()), 1);
    assert_eq!(collection.panel.with(|panel| panel.cursor.clone()), Some(rows[1].key.clone()), "the cursor stays on its row");
    // The arrows move row by row, through the placements.
    press(ui, Key::ArrowUp);
    let moved = collection.panel.with(|panel| panel.cursor.clone());
    assert_ne!(moved.as_ref(), Some(&rows[1].key));
    // Unmarking from the first placement clears it everywhere.
    collection.panel.update(|panel| panel.cursor = Some(rows[0].key.clone()));
    press(ui, Key::Space);
    assert!(collection.panel.with(|panel| panel.marked.is_empty()));

    collection.panel.update(|panel| panel.marked.clear());
    assert!(collection.edit(before, 0, "Restore"));
    collection.saved.extras.taxonomy.update(|taxonomy| *taxonomy = held.clone());
}

/// Resizing columns, undo, and unsaved / saved / copied / renamed / deleted
/// collections (REQ-COLLECTION-01, -02), in the left pane. Leaves it as it was.
fn smoke_manage(ui: &mut zgx::widgets::Ui, collection: &Collection, view: &ViewHandle) {
    let slot = collection.slot;
    let id0 = collection.config_id();
    let primary = Modifiers {
        meta: cfg!(target_os = "macos"),
        control: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    let press = |ui: &mut zgx::widgets::Ui, key: Key, modifiers: Modifiers| {
        ui.dispatch(InputEvent::KeyDown { key: key.clone(), modifiers, repeat: false });
        ui.dispatch(InputEvent::KeyUp { key, modifiers });
        ui.prepare_frame();
    };
    let plain = Modifiers::default();
    let undo = |ui: &mut zgx::widgets::Ui| press(ui, Key::Character("z".into()), primary);
    let recorded = collection.saved.recorder.borrow().is_some();
    let click = |ui: &mut zgx::widgets::Ui, id: &str| {
        // Twice: the chip strip is as tall as its chips once it has been laid out.
        ui.prepare_frame();
        ui.prepare_frame();
        let node = view.find(id).unwrap_or_else(|| panic!("missing {id}"));
        let bounds = ui.scene.borrow().visible_bounds(node).unwrap_or_else(|| panic!("{id} is hidden"));
        let (x, y) = (bounds.x + bounds.width / 2., bounds.y + bounds.height / 2.);
        ui.dispatch(InputEvent::PointerDown { x, y, button: PointerButton::Primary });
        ui.dispatch(InputEvent::PointerUp { x, y, button: PointerButton::Primary });
        ui.prepare_frame();
    };

    // A column resizes from its header and the width is saved with the slot.
    ui.prepare_frame();
    let handle = view.find(&slot.id("column-resize-lifecycle-phase")).expect("a column header has a resize handle");
    assert!(ui.input.focus(&ui.scene, Some(handle)));
    let shown = collection.config().shown_len();
    let saved_config = collection.config();
    assert_eq!(collection.saved_width(Column::Phase), 100.);
    press(ui, Key::ArrowRight, plain);
    assert_eq!(collection.saved_width(Column::Phase), 110.);
    assert_eq!(collection.config(), saved_config, "a width is not part of the collection");
    assert_eq!(collection.config().shown_len(), shown, "a width is not a criterion");
    let header = view.find(&slot.id("column-lifecycle-phase")).unwrap();
    assert_eq!(ui.scene.borrow().bounds(header).width, 110., "the header takes the saved width");
    if recorded {
        undo(ui);
        assert_eq!(collection.saved_width(Column::Phase), 100., "⌘Z undoes a resize");
    }

    // A removed chip comes back with ⌘Z, selected.
    collection.open_widget();
    ui.prepare_frame();
    collection.panel.update(|panel| panel.chip = 0);
    let before = collection.config();
    press(ui, Key::Delete, plain);
    assert_eq!(collection.config().shown_len(), before.shown_len() - 1);
    if recorded {
        undo(ui);
        assert_eq!(collection.config(), before, "⌘Z restores the removed chip");
        assert_eq!(collection.panel.with(|panel| panel.chip), 0, "and its selection");
    } else {
        collection.save(before.clone(), 0);
    }

    // Marks undo.
    collection.focus(|focus| focus.list.as_ref());
    press(ui, Key::Home, plain);
    let marked = collection.panel.with(|panel| panel.marked.clone());
    press(ui, Key::Home, plain);
    press(ui, Key::ArrowDown, plain);
    press(ui, Key::Space, plain);
    assert_ne!(collection.panel.with(|panel| panel.marked.clone()), marked);
    if recorded {
        undo(ui);
        assert_eq!(collection.panel.with(|panel| panel.marked.clone()), marked, "⌘Z unmarks");
    } else {
        press(ui, Key::Space, plain);
    }

    // A collection nobody saved: <unsaved>, with its own criteria.
    let named_before = collection.saved.configs.with(|configs| configs.collections.len());
    click(ui, &slot.id("config-new"));
    let unsaved = collection.config_id();
    assert!(unsaved.starts_with("unsaved-"), "New collection binds the panel to an unsaved one");
    assert_eq!(collection.config().name, UNSAVED);
    assert_eq!(collection.config().shown_len(), 0);
    ui.prepare_frame();
    collection.focus(|focus| focus.strip.as_ref());
    ui.prepare_frame();
    press(ui, Key::Space, plain);
    assert!(collection.panel.with(|panel| panel.edit.is_some()), "Space starts a criterion");
    ui.dispatch(InputEvent::Text("Tag is Design".into()));
    press(ui, Key::Enter, plain);
    assert_eq!(collection.config().shown_len(), 1, "a criterion is added to the unsaved collection");
    assert_eq!(
        collection.saved.configs.with(|configs| configs.collections.len()),
        named_before,
        "nothing is saved until it is named"
    );
    assert!(view.find(&slot.id("config-save")).is_some() && view.find(&slot.id("config-copy")).is_none());

    // Save collection asks for a name and binds the panel to the saved one.
    // (The smoke window lists this slot as empty, and that list overlaps the
    // button now that the criteria strip is only as tall as its chips.)
    assert!(view.find(&slot.id("config-save")).is_some());
    collection.ask(Dialog::Save);
    ui.prepare_frame();
    assert!(view.find(&slot.id("config-name-input")).is_some());
    collection.confirm_dialog();
    assert!(collection.panel.with(|panel| panel.error.contains("Give the collection a name")), "an empty name is refused");
    collection.name_draft.set("Smoke saved".into());
    collection.confirm_dialog();
    ui.prepare_frame();
    assert_eq!(collection.config_id(), "smoke-saved");
    assert_eq!(collection.config().name, "Smoke saved");
    assert!(!collection.saved.is_unsaved(&unsaved));
    assert_eq!(collection.config().shown_len(), 1);

    // Save a copy leaves the original and binds to the copy; a name already taken is refused.
    collection.ask(Dialog::Copy);
    collection.name_draft.set("smoke SAVED".into());
    collection.confirm_dialog();
    assert!(collection.panel.with(|panel| panel.error.contains("already exists")));
    collection.name_draft.set("Protected source".into());
    collection.confirm_dialog();
    assert_eq!(collection.config_id(), "protected-source");
    assert!(collection.saved.config_of("smoke-saved").is_some(), "the original is kept");

    // Rename changes the name, never the id, and is undone with ⌘Z.
    collection.ask(Dialog::Rename);
    collection.name_draft.set("Smoke renamed".into());
    collection.confirm_dialog();
    assert_eq!(collection.config().name, "Smoke renamed");
    assert_eq!(collection.config_id(), "protected-source");
    if recorded {
        undo(ui);
        assert_eq!(collection.config().name, "Protected source", "⌘Z undoes a rename");
    }

    // Deleting the Shepherd's source is refused with the store's words.
    collection.ask(Dialog::Delete);
    ui.prepare_frame();
    let detail = view.find(&slot.id("config-delete-detail")).expect("the deletion says what it touches");
    assert!(ui.scene.borrow().visible_bounds(detail).is_some());
    collection.confirm_dialog();
    assert!(collection.panel.with(|panel| panel.error.contains("Shepherd takes its tasks")), "{:?}", collection.panel.with(|p| p.error.clone()));
    assert!(collection.saved.config_of("protected-source").is_some());
    collection.cancel_dialog();

    // Delete one that can go: the panel keeps its items as an unsaved collection.
    collection.saved.bind_slot(slot, "smoke-saved").expect("bound");
    ui.prepare_frame();
    let kept = collection.config().chips;
    let rows = collection.rows();
    assert!(!rows.is_empty());
    collection.ask(Dialog::Delete);
    collection.confirm_dialog();
    ui.prepare_frame();
    assert!(collection.saved.configs.with(|configs| configs.get("smoke-saved").is_none()), "the definition is gone");
    assert!(collection.saved.is_unsaved(&collection.config_id()), "the panel holds an unsaved copy");
    assert_eq!(collection.config().chips, kept);
    assert_eq!(collection.config().name, UNSAVED);
    assert_eq!(collection.rows(), rows, "the items stay");

    // A slot naming a collection that is not there offers New collection.
    collection.saved.bind_slot(slot, "no-such-collection").expect("bound");
    ui.prepare_frame();
    assert!(collection.missing_config().is_some());
    click(ui, &slot.id("collection-empty-action"));
    assert!(collection.saved.is_unsaved(&collection.config_id()));

    // Manual lists (REQ-COLLECTION-01): Create from selection, Add items,
    // Remove, Move, unavailable members, Source.
    collection.saved.bind_slot(slot, &id0).expect("bound");
    collection.panel.update(|panel| {
        panel.dialog = None;
        panel.error.clear();
        panel.marked.clear();
        panel.open = true;
    });
    ui.prepare_frame();
    let query_before = collection.config();
    let shown = collection.rows().into_iter().filter_map(|row| row.item).collect::<Vec<_>>();
    assert!(shown.len() >= 2, "the seeded query shows at least two items");
    // Where the list opens is the window's choice (the main smoke test checks
    // it opens beside); here the hook starts it in this pane, to read it.
    let target = collection.clone();
    let window_hook = collection.saved.open_beside.borrow().clone();
    *collection.saved.open_beside.borrow_mut() = Some(Rc::new(move |_source, chips| {
        target.start_unsaved(chips);
        true
    }));
    // Nothing marked: refused, with what to do.
    click(ui, &slot.id("create-from-selection"));
    assert!(collection.panel.with(|panel| panel.error.contains("Mark items first")));
    assert_eq!(collection.config(), query_before, "nothing changed");
    let (first, second) = (shown[0].clone(), shown[1].clone());
    collection.panel.update(|panel| {
        panel.error.clear();
        panel.marked.insert(RowKey::item(first.id.clone()));
        panel.marked.insert(RowKey::item(second.id.clone()));
    });
    ui.prepare_frame();
    click(ui, &slot.id("create-from-selection"));
    let list_id = collection.config_id();
    assert!(collection.saved.is_unsaved(&list_id), "Create from selection starts an <unsaved> list");
    assert_eq!(collection.config().name, UNSAVED);
    let members = collection.config().members().expect("a manual list").to_vec();
    assert_eq!(members.len(), 2);
    assert!(members.contains(&first.id.to_string()) && members.contains(&second.id.to_string()));
    assert_eq!(collection.total(), 2, "the list shows only the marked items");
    assert!(collection.panel.with(|panel| panel.marked.is_empty()), "the marks were used up");
    *collection.saved.open_beside.borrow_mut() = window_hook;
    ui.prepare_frame();
    assert!(view.find(&slot.id("member-search")).is_some() && view.find(&slot.id("members-count")).is_some());
    // The same evaluator the Shepherd's source and the CLI use reads it alike.
    let evaluated = tod_core::collection::selected(&collection.items(), &collection.config());
    assert_eq!(evaluated.len(), 2);

    // Add items: search across types by name, type or tag; one already in is marked so.
    let outsider = collection
        .items()
        .iter()
        .find(|item| !members.contains(&item.id.to_string()) && !item.name.trim().is_empty())
        .cloned()
        .expect("an item outside the list");
    let word = outsider.name.split_whitespace().next().unwrap().to_lowercase();
    assert!(collection.saved.search(&word, 8).iter().any(|item| item.id == outsider.id), "search finds by name");
    assert!(collection.saved.search("", 8).is_empty());
    collection.focus(|focus| focus.add.as_ref());
    ui.prepare_frame();
    collection.add_draft.set(outsider.name.to_string());
    ui.prepare_frame();
    assert!(view.find(&slot.id("member-result-0")).is_some(), "the search lists matches");
    press(ui, Key::Enter, plain);
    assert_eq!(collection.config().members().unwrap().len(), 3, "Enter adds the highlighted result");
    assert!(collection.config().members().unwrap().contains(&outsider.id.to_string()));
    collection.add_member(&outsider.id.clone());
    assert!(collection.panel.with(|panel| panel.error.contains("already in")), "adding twice is said, not done");
    collection.panel.update(|panel| panel.error.clear());
    collection.add_draft.set(String::new());

    // Remove from collection, Move up and Move down act on the focused item.
    let order = |collection: &Collection| collection.config().members().unwrap().to_vec();
    let before = order(&collection);
    collection.panel.update(|panel| panel.cursor = Some(RowKey::item(before[2].as_str())));
    assert!(view.find(&slot.id("member-up")).is_some());
    collection.move_member(true);
    let moved = order(&collection);
    assert_eq!(moved, [before[0].clone(), before[2].clone(), before[1].clone()], "Move up swaps with the item above");
    assert_eq!(
        collection.rows().into_iter().filter_map(|row| row.item.map(|item| item.id.to_string())).collect::<Vec<_>>(),
        moved,
        "the rows follow the list's order"
    );
    collection.move_member(false);
    assert_eq!(order(&collection), before, "Move down puts it back");
    if recorded {
        // Out of the add field, which keeps ⌘Z for its own typing.
        ui.input.focus(&ui.scene, None);
        undo(ui);
        assert_ne!(order(&collection), before, "⌘Z undoes a move");
        undo(ui);
        undo(ui);
    }
    // Rebuild the three members deterministically for what follows.
    let three = collection.config().with_members(|ids| {
        ids.clear();
        ids.extend([first.id.to_string(), second.id.to_string(), outsider.id.to_string()]);
    });
    collection.save(three, 0);
    collection.panel.update(|panel| panel.cursor = Some(RowKey::item(second.id.clone())));
    assert!(view.find(&slot.id("member-remove")).is_some());
    collection.remove_from_collection();
    assert_eq!(order(&collection), [first.id.to_string(), outsider.id.to_string()], "Remove takes the focused item out");
    assert!(collection.items().iter().any(|item| item.id == second.id), "the item itself is untouched");
    collection.panel.update(|panel| {
        panel.marked.insert(RowKey::item(first.id.clone()));
        panel.marked.insert(RowKey::item(outsider.id.clone()));
    });
    collection.remove_from_collection();
    assert_eq!(collection.total(), 0, "Remove acts on the marked items");
    ui.prepare_frame();
    assert!(view.find(&slot.id("collection-empty")).is_some(), "an empty list says No items yet");
    click(ui, &slot.id("collection-empty-action"));
    assert!(ui.input.focused() == view.find(&slot.id("member-search")), "Add items focuses the search");

    // A member no item has any more is shown to be removed.
    collection.add_member("gone-item");
    ui.prepare_frame();
    assert_eq!(collection.config().unavailable(&collection.items()), ["gone-item"]);
    let gone = view.find(&slot.id("member-unavailable-0")).expect("the unavailable entry is listed");
    assert!(ui.scene.borrow().visible_bounds(gone).is_some());
    click(ui, &slot.id("member-unavailable-remove-0"));
    assert!(collection.config().unavailable(&collection.items()).is_empty());

    // A manual list has no criteria: its members are chosen.
    collection.start_edit(None);
    collection.commit_chip(Chip::Tag("Design".into()));
    assert!(collection.panel.with(|panel| panel.error.contains("no criteria")));
    collection.cancel_edit();
    collection.panel.update(|panel| panel.error.clear());

    // Source: Query makes it a query again; Manual list starts one empty.
    collection.add_member(&first.id.clone());
    collection.use_query();
    ui.prepare_frame();
    assert!(collection.config().members().is_none(), "Source: Query drops the list's members");
    collection.use_manual_list();
    ui.prepare_frame();
    assert_eq!(collection.config().members(), Some(&[][..]), "Source: Manual list starts empty");
    collection.add_member(&first.id.clone());

    // Saved with a name, the list is a saved collection like any other.
    collection.ask(Dialog::Save);
    collection.name_draft.set("Smoke packet".into());
    collection.confirm_dialog();
    ui.prepare_frame();
    assert_eq!(collection.config_id(), "smoke-packet");
    let stored = collection.saved.configs.with(|configs| configs.get("smoke-packet").cloned()).expect("saved");
    assert_eq!(stored.members(), Some(&[first.id.to_string()][..]));
    let again: Config = serde_json::from_value(serde_json::to_value(&stored).unwrap()).unwrap();
    assert_eq!(again, stored, "it round-trips through its stored JSON");
    // A new matching item does not enter a manual list.
    let mut more = collection.items().to_vec();
    more.push(Item { id: "fresh".into(), name: "Fresh design task".into(), ..first.clone() });
    assert_eq!(tod_core::collection::selected(&more, &stored).len(), 1);
    assert_eq!(tod_core::collection::selected(&more, &query_before).len(), tod_core::collection::selected(&collection.items(), &query_before).len() + 1);
    collection.saved.configs.update(|configs| configs.collections.retain(|c| c.id != "smoke-packet"));

    // Put the pane back as it was.
    collection.saved.bind_slot(slot, &id0).expect("bound");
    collection.saved.configs.update(|configs| configs.collections.retain(|c| c.id == id0));
    collection.panel.update(|panel| {
        panel.dialog = None;
        panel.error.clear();
    });
    ui.prepare_frame();
    assert_eq!(collection.config_id(), id0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revealing_a_row_scrolls_the_least() {
        // Three rows show; the list is at the top.
        let height = 3. * ROW_HEIGHT;
        assert_eq!(revealed_offset(2, 0., height), 0., "already shown");
        assert_eq!(revealed_offset(3, 0., height), ROW_HEIGHT, "just below: scroll one row");
        assert_eq!(revealed_offset(10, 0., height), 8. * ROW_HEIGHT, "far below: it is the last row shown");
        assert_eq!(revealed_offset(1, 5. * ROW_HEIGHT, height), ROW_HEIGHT, "above: it is the first row shown");
    }

    #[test]
    fn a_pinned_heading_covers_the_top_row_so_the_cursor_is_revealed_below_it() {
        let height = 5. * ROW_HEIGHT;
        // Scrolled to row 10; row 10 is under the pinned heading, so reveal it one row lower.
        assert_eq!(revealed_offset_below(10, 10. * ROW_HEIGHT, height, ROW_HEIGHT), 9. * ROW_HEIGHT);
        assert_eq!(revealed_offset_below(11, 10. * ROW_HEIGHT, height, ROW_HEIGHT), 10. * ROW_HEIGHT, "shows");
        assert_eq!(revealed_offset_below(0, 0., height, ROW_HEIGHT), 0., "never above the top");
    }

    fn named(name: &str, group: bool) -> Row {
        Row {
            key: if group { RowKey::Group(name.into()) } else { RowKey::item(name) },
            name: name.into(),
            count: group.then_some(2),
            item: None,
            depth: 0,
            expandable: group,
            qualifier: None,
        }
    }

    #[test]
    fn shown_rows_have_unique_keys_and_know_their_group_headings() {
        let slot = Slot(0);
        let rows = vec![named("A", true), named("x", false), named("x", false), named("B", true), named("y", false)];
        let shown = Shown::of(slot, rows, Vec::new());
        let unique: BTreeSet<_> = shown.keys.iter().collect();
        assert_eq!(unique.len(), shown.keys.len(), "a virtual list refuses two keys alike: {:?}", shown.keys);
        assert_eq!(shown.headings, [0, 3]);
        assert_eq!(shown.heading_at(0), Some(0));
        assert_eq!(shown.heading_at(2), Some(0), "rows of the first group are under its heading");
        assert_eq!(shown.heading_at(3), Some(3));
        assert_eq!(shown.heading_at(4), Some(3));
        assert_eq!(Shown::of(slot, vec![named("x", false)], Vec::new()).heading_at(0), None, "no groups, nothing pinned");
    }

    #[test]
    fn items_know_their_palette_kind_by_type() {
        use tod_palette::Kind;
        assert_eq!(model::palette_kind("Lesson"), Kind::Lesson);
        assert_eq!(model::palette_kind("Pattern"), Kind::ProcessImprovement);
        assert_eq!(model::palette_kind("Requirement"), Kind::Requirement);
        assert_eq!(model::palette_kind("Component"), Kind::Component);
        assert_eq!(model::palette_kind("Task"), Kind::Task);
        assert_eq!(model::palette_kind("Product definition"), Kind::ProductDefinition);
    }
}
