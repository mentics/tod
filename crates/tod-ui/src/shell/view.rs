//! The shell's views: title bar, slots with their title bars and focus edge, the
//! Layout and view menus, and the keys that drive them. Panel bodies are mounted
//! once and positioned by their slot's rectangle, so a panel keeps its state when
//! the arrangement changes.

use crate::list::InView;
use super::{
    panel_export::{MarkdownSources, MountedPanel, PanelSlot},
    layout::{Anchor, Axis, Dir, Follow, History, Layout, PUSH_STEP, Panel, SlotId},
    views::Views,
};
use crate::{
    appearance::Appearance,
    icons::icon,
    theme::{self, Tokens},
};
use std::{path::PathBuf, rc::Rc, time::Duration};
use zgx::{
    compose::{NodeHandle, Tooltip, View, button, column, div, keyed, overlay, prelude::*, row, switch, switch_or_none, text},
    input::{EventContext, EventPhase, InputEvent, Key, Modifiers},
    cursor::Cursor,
    layout::Length,
    reactive::Signal,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Layout,
    Views,
    SetPanel,
    /// Actions for a panel that cannot be replaced in place.
    PanelActions(SlotId),
    /// What the focused slot follows (REQ-FOLLOW-01).
    Follow,
    /// Naming a view: a new copy of this one (`true`), or this one renamed.
    NameView(bool),
    /// Grow or shrink an edge of the focused slot.
    Resize,
    /// Which saved collection a Resolve blockers or Shepherd slot takes its
    /// tasks from.
    Source(SlotId),
    /// Which saved collection the focused slot shows (Open collection).
    OpenCollection,
    /// An `<unsaved>` collection is about to be closed or replaced: Save,
    /// Discard or Cancel (REQ-COLLECTION-02).
    Unsaved,
    /// What tod told the user about (REQ-NOTIFY-01), from the status bar.
    Notices,
    /// The views whose collections list an item (`State::navigate`), to go to
    /// one and select it there.
    NavigateTo,
    /// A task's runner actions (`RunnerHook`): the collection side draws it
    /// and takes its keys.
    Runner,
    /// An undo or redo met a change made since: Keep theirs, Take mine, or
    /// both (REQ-UNDO-01, "ask per conflict").
    UndoConflict,
}

/// One notice in the Notices list: who it is about, what is wanted, and
/// whether it is waiting for a look or its matter is settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeLine {
    pub key: String,
    pub subject: String,
    pub wanted: String,
    /// The task it opens, when it is about one.
    pub node: Option<String>,
    pub unread: bool,
    pub settled: bool,
    pub when: String,
}

/// The notices the status bar counts and the list shows. `lines` also says
/// why the list cannot be read, when it cannot; `read` marks one notice read
/// (`None`: all).
#[derive(Clone)]
pub struct NoticesHook {
    pub unread: Rc<dyn Fn() -> usize>,
    pub lines: Rc<dyn Fn() -> (Vec<NoticeLine>, String)>,
    pub read: Rc<dyn Fn(Option<&str>)>,
}

/// A viewport as tall as `content`, until what holds it is full: then it
/// scrolls. (A scroll view takes no height from its content by itself.)
pub(crate) fn fitted(height: Signal<f32>, offset: Signal<f32>, content: View) -> View {
    let read = height.clone();
    let content = content.on_mount(move |node| {
        let measured = node.clone();
        node.on_layout(move || {
            if let Some(scene) = measured.scene() {
                let tall = scene.borrow().bounds(measured.node()).height;
                height.set(tall);
            }
        });
    });
    crate::list::scrolled(offset)
        .focusable(false)
        .min_h(0.)
        .flex_shrink(1.)
        .reactive_style(move || Styles::new().h(read.get()))
        .child(content)
}

/// One row of the Notifications popup.
#[derive(Clone, PartialEq)]
enum NoticeRow {
    Problem(String),
    Empty,
    /// The notice and its place in the list, which names its element.
    Notice(usize, NoticeLine),
}

/// The popup's rows, each notice keyed by its own key.
fn notice_rows((lines, problem): (Vec<NoticeLine>, String)) -> Vec<(String, NoticeRow)> {
    let mut out = Vec::new();
    if !problem.is_empty() {
        out.push(("problem".to_string(), NoticeRow::Problem(problem)));
    }
    if lines.is_empty() {
        out.push(("empty".to_string(), NoticeRow::Empty));
    }
    let mut seen = std::collections::HashSet::new();
    for (i, line) in lines.into_iter().enumerate() {
        if seen.insert(line.key.clone()) {
            out.push((format!("notice:{}", line.key), NoticeRow::Notice(i, line)));
        }
    }
    out
}

pub use super::layout::DataStep;
use super::layout::Next;
pub use tod_store::fleet::command_log::{Conflict, ConflictKind, Resolution};

/// What an undo or redo of a data change came to.
#[derive(Clone, Debug)]
pub enum StepResult {
    /// Done: the label of what was undone or redone.
    Done(String),
    /// A change made since stands in the way; nothing was changed.
    Conflict(Conflict),
}

/// The question an undo or redo asked, while the prompt is open.
#[derive(Clone)]
struct ConflictPrompt {
    step: DataStep,
    back: bool,
    conflict: Conflict,
}

/// How long ago `at` (ms since the epoch) was, in a few words.
fn ago(at: i64) -> String {
    let seconds = ((super::layout::now_ms() - at) / 1000).max(0);
    match seconds {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

/// The wording of a choice in the conflict prompt.
fn resolution_label(resolution: Resolution, back: bool, kind: ConflictKind) -> String {
    let (verb, both) = if back { ("Undo", "Undo both") } else { ("Redo", "Redo both") };
    if kind == ConflictKind::External {
        // A workflow run that already acted outside tod: nothing there can be reversed.
        return match resolution {
            Resolution::KeepTheirs => "Leave the run as it is".to_string(),
            Resolution::TakeMine => "Restore the database rows anyway".to_string(),
            Resolution::Both => both.to_string(),
        };
    }
    match resolution {
        Resolution::KeepTheirs => format!("Keep theirs — skip this {}", verb.to_lowercase()),
        Resolution::TakeMine => format!("Take mine — {} anyway, overwriting", verb.to_lowercase()),
        Resolution::Both => both.to_string(),
    }
}

/// The store's undo and redo stacks, which ⌘Z and ⌘⇧Z interleave with the
/// window's own steps by time (REQ-UNDO-01).
#[derive(Clone)]
pub struct DataHistory {
    /// The stacks as this window last heard of them: the undo stack oldest
    /// first, then the redo stack oldest undo first. In memory: no storage.
    pub steps: Rc<dyn Fn() -> Vec<DataStep>>,
    /// Undo (`true`) or redo the step with this id, off the UI thread, settling
    /// a conflict with the given resolution when there is one.
    pub run: Rc<dyn Fn(String, bool, Option<Resolution>) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<StepResult, String>>>>>,
}

/// A command the shell offers the palette: its id (`run_palette_command`),
/// label, shortcut and the words it is also found by.
#[derive(Clone, Debug)]
pub struct ShellCommand {
    pub id: String,
    pub label: String,
    pub shortcut: String,
    pub aliases: String,
}

/// What the palette offers from the shell besides items.
pub struct PaletteOffer {
    pub commands: Vec<ShellCommand>,
    /// The views, by name; the index is the one `switch_view` takes.
    pub views: Vec<String>,
    /// The Settings pages: name and group.
    pub pages: Vec<(&'static str, &'static str)>,
    /// Every Settings section: its page and its title.
    pub sections: Vec<(&'static str, &'static str)>,
}

/// What a status-bar count opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CountTarget {
    Panel(Panel),
    /// A collection that is not saved on this data root: shown `<unsaved>`.
    Chips(Vec<tod_core::collection::model::Chip>),
}

/// How strongly the status bar draws the way into the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Nothing new: grey.
    Quiet,
    Warning,
    Danger,
}

/// What the shell asks the collection panels, for the collection commands and
/// for the question before an `<unsaved>` collection is closed.
#[derive(Clone)]
pub struct CollectionOps {
    /// Whether `slot` shows an `<unsaved>` collection that closing the given
    /// slots would lose.
    pub unsaved: Rc<dyn Fn(SlotId, &[SlotId]) -> bool>,
    /// Save the `<unsaved>` collection `slot` shows under a name; the answer
    /// says whether it reached the data root.
    pub save: Rc<dyn Fn(SlotId, &str) -> Result<tokio::sync::oneshot::Receiver<Result<(), String>>, String>>,
    pub discard: Rc<dyn Fn(SlotId)>,
    pub new_collection: Rc<dyn Fn(SlotId)>,
    pub open_collection: Rc<dyn Fn(SlotId, &str)>,
    pub from_selection: Rc<dyn Fn(SlotId)>,
    /// Show a new `<unsaved>` collection with these chips in `slot`.
    pub open_unsaved: Rc<dyn Fn(SlotId, Vec<tod_core::collection::model::Chip>)>,
    /// The collection panel commands act on when the focus is elsewhere.
    pub active: Rc<dyn Fn() -> Option<SlotId>>,
}

/// An action waiting on the answer to Save, Discard or Cancel: the slots with
/// an `<unsaved>` collection still to ask about, and what to do after.
struct Guard {
    queue: Vec<SlotId>,
    then: Rc<dyn Fn(&Shell)>,
}

/// How far one Grow or Shrink moves an edge, as a share of its split.
const RESIZE_STEP: f32 = 0.08;

/// One entry of a menu driven by the keyboard or the mouse.
struct Entry {
    label: String,
    id: String,
    checked: bool,
    /// A divider goes above it.
    divided: bool,
    run: Rc<dyn Fn(&Shell)>,
}

/// The part of a window's state the driver saves and restores.
#[cfg(feature = "agent-socket")]
#[derive(Clone, PartialEq, Debug)]
pub struct ViewState {
    pub view: usize,
    pub layout: Layout,
    pub settings: bool,
}

#[derive(Clone, PartialEq)]
pub struct State {
    pub views: Views,
    pub history: History,
    /// A save or command failure, shown until dismissed (never dropped).
    pub error: String,
    pub menu: Option<Menu>,
    /// The window has the keyboard (slot focus edge is neutral otherwise).
    pub active: bool,
    pub appearance: Appearance,
    pub appearance_path: Option<PathBuf>,
    /// Settings cover the slots until closed.
    pub settings: bool,
    /// The highlighted entry of a menu driven by the keyboard.
    pub menu_index: usize,
    /// The item the Navigate to menu is about.
    pub navigate: String,
    /// A brief notice that takes no focus; empty when none.
    pub toast: String,
    /// Settings is waiting for the keys of a new shortcut; what was refused.
    pub recording: Option<String>,
    /// The divider the pointer is over or dragging, by key, and whether it is
    /// being dragged.
    pub divider: Option<(String, bool)>,
    /// The layout a divider drag started from, which one undo step returns to.
    pub(crate) drag_from: Option<Layout>,
    /// The slot whose panel name the pointer is over in a title bar: outlined.
    pub hover_slot: Option<SlotId>,
}

/// How Navigate to reaches the collection panels: whether a collection (by
/// id) lists an item, and selecting an item in the collection panel in a slot.
#[derive(Clone)]
pub struct NavigateHook {
    pub lists: Rc<dyn Fn(&str, &str) -> bool>,
    pub select: Rc<dyn Fn(SlotId, &str)>,
}

/// A task's runner actions, drawn over the slots (`area`, in the window) while
/// `Menu::Runner` is open; `key` gets every key meanwhile.
#[derive(Clone)]
pub struct RunnerHook {
    pub view: Rc<dyn Fn(Option<zgx::scene::Rect>, MenuSurface) -> View>,
    pub key: Rc<dyn Fn(&Key)>,
}

/// The open menu's own box, set when it is drawn: a press anywhere else
/// closes the menu (`Shell::dismiss_menu`).
pub type MenuSurface = Rc<std::cell::Cell<Option<zgx::scene::NodeId>>>;

/// What a slot holds that the shell can show: its panel and the body view.
pub struct Hosted {
    pub panel: Panel,
    pub title: String,
    pub body: Body,
}

/// A panel shown once (in the first slot that holds it), or once per slot.
pub enum Body {
    Once(View),
    PerSlot(Rc<dyn Fn(SlotId) -> View>),
}

/// The item a slot's panel shows now, if it shows one.
pub type ShownOf = Rc<dyn Fn(&Layout, SlotId) -> Option<String>>;

#[derive(Clone)]
pub struct Shell {
    pub state: Signal<State>,
    pub available: Rc<Vec<(Panel, String)>>,
    themes: Rc<zgx::theme::Themes>,
    shown_of: Option<ShownOf>,
    mounted_panels: Rc<std::cell::RefCell<Vec<std::rc::Weak<MountedPanel>>>>,
    tasks: zgx_desktop::TaskSpawner,
    /// Title bars panels draw themselves, by panel kind (`Window`: a slot's
    /// title is what it shows).
    titles: Rc<std::cell::RefCell<std::collections::HashMap<&'static str, Rc<dyn Fn(SlotId) -> View>>>>,
    /// Settings' pages, its own and those other parts of the app own.
    pub(super) pages: Rc<std::cell::RefCell<Vec<super::settings::Page>>>,
    /// Every setting a search can show as its own control (`SearchEntry`).
    pub(super) search_entries: Rc<std::cell::RefCell<Vec<super::settings::SearchEntry>>>,
    /// The Settings page shown, the page list's search, and where its keys go.
    pub(super) settings_page: Signal<&'static str>,
    pub(super) settings_query: Signal<String>,
    /// The name being written for a new or renamed view, and why it was refused.
    name_text: Signal<String>,
    name_error: Signal<String>,
    pub(super) settings_finding: Signal<bool>,
    pub(super) settings_in_page: Signal<bool>,
    /// Gets each key first while set: Settings' shortcut recorder (true when it took the key).
    key_hook: Rc<std::cell::RefCell<Option<Rc<dyn Fn(&Key, Modifiers) -> bool>>>>,
    /// Told the palette id of every menu command run, from a menu, a key or
    /// the palette, so the palette can rank commands by how often they are used.
    command_used: Rc<std::cell::RefCell<Option<Rc<dyn Fn(&str)>>>>,
    /// The window's own palette commands ([`Self::add_command`]).
    app_commands: Rc<std::cell::RefCell<Vec<(ShellCommand, Rc<dyn Fn()>)>>>,
    pub(super) settings_list_node: Rc<std::cell::RefCell<Option<zgx::compose::NodeHandle>>>,
    /// The status bar's counts, each with the panel it opens. Read reactively.
    status: Rc<std::cell::RefCell<Option<Rc<dyn Fn() -> Vec<(String, CountTarget)>>>>>,
    /// The way into the log: new errors and warnings, or a plain "Log". Read reactively.
    log: Rc<std::cell::RefCell<Option<Rc<dyn Fn() -> (String, Tone)>>>>,
    /// Shows the log's own window, opening it if it is closed.
    log_window: Rc<std::cell::RefCell<Option<Rc<dyn Fn()>>>>,
    /// Scrolls the inspector that opens on an item to its links (undo of a link change).
    reveal_links: Rc<std::cell::RefCell<Option<Rc<dyn Fn(&str)>>>>,
    /// The notices the status bar counts and lists.
    notices: Rc<std::cell::RefCell<Option<NoticesHook>>>,
    /// The saved collections a source can be, as (id, name).
    navigate: Rc<std::cell::RefCell<Option<NavigateHook>>>,
    runner: Rc<std::cell::RefCell<Option<RunnerHook>>>,
    menu_surface: MenuSurface,
    collections: Rc<std::cell::RefCell<Option<Rc<dyn Fn() -> Vec<(String, String)>>>>>,
    /// The Shepherd's one source, kept with its state rather than the view:
    /// read it, and change it.
    shepherd_source: Rc<std::cell::RefCell<Option<(Rc<dyn Fn() -> Option<String>>, Rc<dyn Fn(Option<String>)>)>>>,
    /// The slot area's bounds in the window, for turning a pointer into a ratio.
    area: Rc<std::cell::RefCell<Option<Signal<zgx::scene::Rect>>>>,
    /// The window's size, for deciding whether a title bar has room for a name.
    viewport: Signal<(f32, f32)>,
    /// How each panel kind that can float makes its body for a slot, kept for
    /// the peek (`visual-language.md`: peek, then dock).
    float_body: Rc<std::cell::RefCell<std::collections::HashMap<&'static str, Rc<dyn Fn(SlotId) -> View>>>>,
    /// Opens another window with this layout (New Window, Pop Out Panel).
    windows: Rc<std::cell::RefCell<Option<Rc<dyn Fn(Views)>>>>,
    /// The collection commands and the unsaved-collection question.
    collection_ops: Rc<std::cell::RefCell<Option<CollectionOps>>>,
    guard: Rc<std::cell::RefCell<Option<Guard>>>,
    /// The data changes ⌘Z also undoes, and the one being undone or redone now.
    data: Rc<std::cell::RefCell<Option<DataHistory>>>,
    data_busy: Rc<std::cell::RefCell<Option<String>>>,
    /// The undos (`true`) and redos asked for meanwhile, done in turn after it.
    data_waiting: Rc<std::cell::RefCell<std::collections::VecDeque<bool>>>,
    /// The conflict the prompt is asking about.
    undo_conflict: Rc<std::cell::RefCell<Option<ConflictPrompt>>>,
    /// An agent is driving this window through the inspection socket
    /// (`driver.rs`): the title bar says so.
    driving: Signal<bool>,
    /// Told every input event first, at the window's root: the driver's
    /// check for the user's own input. Returns whether to consume it.
    input_watch: Rc<std::cell::RefCell<Option<Rc<dyn Fn(&mut EventContext) -> bool>>>>,
}

/// The width a slot needs before its title bar shows the panel it follows.
const NAME_ROOM: f32 = 340.;

impl Shell {
    pub fn new(
        cx: &mut zgx_desktop::WindowContext,
        views: Views,
        mut available: Vec<(Panel, String)>,
        appearance: Appearance,
        appearance_path: Option<PathBuf>,
        shown_of: Option<ShownOf>,
    ) -> Self {
        theme::set_theme(appearance.theme);
        let themes = cx.ui.theme();
        theme::register(&themes, appearance.theme);
        if !available.iter().any(|(panel, _)| *panel == Panel::Keys) {
            available.push((Panel::Keys, "Keys".into()));
        }
        let shell = Shell {
            area: Default::default(),
            viewport: cx.viewport.clone(),
            float_body: Default::default(),
            windows: Default::default(),
            collection_ops: Default::default(),
            guard: Default::default(),
            pages: Default::default(),
            search_entries: Default::default(),
            titles: Default::default(),
            mounted_panels: Default::default(),
            settings_page: cx.ui.signal("Appearance"),
            settings_query: cx.ui.signal(String::new()),
            name_text: cx.ui.signal(String::new()),
            name_error: cx.ui.signal(String::new()),
            settings_finding: cx.ui.signal(false),
            settings_in_page: cx.ui.signal(false),
            key_hook: Default::default(),
            command_used: Default::default(),
            app_commands: Default::default(),
            driving: cx.ui.signal(false),
            input_watch: Default::default(),
            data: Default::default(),
            undo_conflict: Default::default(),
            data_busy: Default::default(),
            data_waiting: Default::default(),
            settings_list_node: Default::default(),
            status: Default::default(),
            log: Default::default(),
            log_window: Default::default(),
            reveal_links: Default::default(),
            notices: Default::default(),
            navigate: Default::default(),
            runner: Default::default(),
            menu_surface: Default::default(),
            collections: Default::default(),
            shepherd_source: Default::default(),
            themes: themes.clone(),
            state: cx.ui.signal(State {
                views,
                history: History::new(),
                error: String::new(),
                menu: None,
                active: true,
                appearance,
                appearance_path,
                settings: false,
                menu_index: 0,
                navigate: String::new(),
                toast: String::new(),
                recording: None,
                divider: None,
                drag_from: None,
                hover_slot: None,
            }),
            available: Rc::new(available),
            shown_of,
            tasks: cx.tasks.clone(),
        };
        shell.own_settings_pages();
        shell
    }

    /// The active theme's tokens. Reading it in a style or a switch selector makes
    /// that style follow Settings › Appearance.
    pub fn tk(&self) -> &'static Tokens {
        self.state.with(|state| state.appearance.theme).tokens()
    }

    /// Settings › Appearance's hover delay, for a tooltip being built. Read
    /// untracked: a view built with it must not rebuild on every change to
    /// the shell's state (a divider drag rebuilt every slot); `tip` rebuilds
    /// its tooltip when the delay itself changes.
    pub(super) fn hover_delay(&self) -> Duration {
        let ms = self.state.with_untracked(|state| state.appearance.hover_ms);
        crate::list::set_hover_delay(ms);
        Duration::from_millis(ms as u64)
    }

    pub fn set_appearance(&self, change: impl FnOnce(&mut Appearance)) {
        self.state.update(|state| {
            change(&mut state.appearance);
            theme::set_theme(state.appearance.theme);
            if let Err(error) = self.themes.set(theme::zgx_name(state.appearance.theme)) {
                state.error = format!("Could not apply the theme: {error}");
            }
            if let Err(error) = theme::tell_followers(state.appearance.theme) {
                state.error = format!("Could not apply the theme to every window: {error}");
            }
            if let Some(path) = &state.appearance_path
                && let Err(error) = state.appearance.save(path)
            {
                state.error = format!("Could not save appearance settings: {error}");
            }
        });
    }

    pub fn set_settings(&self, open: bool) {
        self.state.update(|state| {
            state.settings = open;
            state.menu = None;
        });
        // Opening Settings puts the keys on its page list (↑↓ choose, / finds).
        if open {
            self.settings_in_page.set(false);
            if let Some(node) = self.settings_list_node.borrow().as_ref() {
                node.focus();
            }
        }
    }

    pub fn layout(&self) -> Layout {
        self.state.with_untracked(|state| state.views.layout().clone())
    }

    /// Show (or stop showing) that an agent is driving this window.
    #[cfg(feature = "agent-socket")]
    pub fn set_driving(&self, on: bool) {
        if self.driving.with_untracked(|shown| *shown) != on {
            self.driving.set(on);
        }
    }

    /// Install the driver's check of input (see `input_watch`).
    #[cfg(feature = "agent-socket")]
    pub fn set_input_watch(&self, watch: Option<Rc<dyn Fn(&mut EventContext) -> bool>>) {
        *self.input_watch.borrow_mut() = watch;
    }

    /// Let the driver see `event` before anything acts on it; `true` means it
    /// was the user's first input while an agent drove and is consumed.
    pub fn watch_input(&self, event: &mut EventContext) -> bool {
        let watch = self.input_watch.borrow().clone();
        watch.is_some_and(|watch| watch(event))
    }

    /// What the window shows, for the driver to put back (`driver.rs`): the
    /// current view and its layout, and whether Settings covers it.
    #[cfg(feature = "agent-socket")]
    pub fn view_state(&self) -> ViewState {
        self.state.with_untracked(|state| ViewState {
            view: state.views.current_index(),
            layout: state.views.layout().clone().without_float(),
            settings: state.settings,
        })
    }

    /// Put the window back as `saved` says. Menus close, as on every switch.
    /// The layout is saved with the view, as any change of it is, but is not
    /// an undo step: it is not the user's edit.
    #[cfg(feature = "agent-socket")]
    pub fn restore_view_state(&self, saved: &ViewState) -> Result<(), String> {
        let mut failed = None;
        self.state.update(|state| {
            state.menu = None;
            state.settings = saved.settings;
            if let Err(error) = state.views.switch(saved.view) {
                failed = Some(format!("could not switch view: {error}"));
            }
            if state.views.current_index() != saved.view {
                failed = Some(format!("view {} no longer exists", saved.view + 1));
                return;
            }
            if let Err(error) = state.views.update(saved.layout.clone()) {
                failed = Some(format!("could not save the view: {error}"));
            }
        });
        failed.map_or(Ok(()), Err)
    }

    /// Apply `change` to the layout as one undoable, auto-saved step. A link the
    /// change broke goes back to any panel, and a toast says so.
    pub fn change(&self, change: impl FnOnce(&mut Layout) -> bool) {
        self.changed(change);
    }

    /// [`Shell::change`], saying whether anything changed.
    pub fn changed(&self, change: impl FnOnce(&mut Layout) -> bool) -> bool {
        let mut lost = Vec::new();
        let mut moved = false;
        self.state.update(|state| {
            let before = state.views.layout().clone();
            let mut layout = before.clone();
            // A command meant for the focused slot, while the floating inspector
            // has focus, closes it and acts on the slot it came from.
            if layout.float_focused() {
                layout.close_float();
            }
            if !change(&mut layout) {
                return;
            }
            moved = true;
            lost = layout
                .slots()
                .filter(|slot| {
                    matches!(before.follow(*slot), Follow::Slot(_))
                        && layout.follow(*slot) == Follow::Any
                        && layout.panel(*slot) == before.panel(*slot)
                })
                .filter_map(|slot| layout.panel_name(slot))
                .collect();
            state.history.record(before.without_float());
            if let Err(error) = state.views.update(layout) {
                state.error = format!("Could not save the view: {error}");
            }
        });
        if !lost.is_empty() {
            self.toast(format!("{} now follows any panel.", lost.join(" and ")));
        }
        moved
    }

    /// Link `slot` to `follow`, as one undoable step.
    pub fn set_follow(&self, slot: SlotId, follow: Follow) {
        self.state.update(|state| {
            let before = state.views.layout().clone();
            let mut layout = before.clone();
            if layout.set_follow(slot, follow) {
                state.history.record(before.without_float());
                if let Err(error) = state.views.update(layout) {
                    state.error = format!("Could not save the view: {error}");
                }
            }
            state.menu = None;
        });
    }

    /// Show `message` briefly, without taking focus.
    pub fn toast(&self, message: String) {
        self.state.update(|state| state.toast = message.clone());
        let state = self.state.clone();
        self.tasks.spawn(async move {
            zgx::timer::sleep(Duration::from_secs(5)).await;
            state.update(|state| {
                if state.toast == message {
                    state.toast.clear();
                }
            });
        });
    }

    /// The Follow menu's entries for `slot`: any panel, each panel it can follow,
    /// and the item it shows now.
    pub fn follow_entries(&self, layout: &Layout, slot: SlotId) -> Vec<(String, Follow)> {
        let mut entries = vec![("Any panel".to_string(), Follow::Any)];
        for target in layout.follow_choices(slot) {
            if let Some(name) = layout.panel_name(target) {
                entries.push((name, Follow::Slot(target)));
            }
        }
        if let Some(id) = self.shown_of.as_ref().and_then(|shown| shown(layout, slot)) {
            entries.push(("Only this item".to_string(), Follow::Item(id)));
        }
        entries
    }

    /// Open the Follow menu for the focused slot (Command-Option-P).
    pub fn open_follow(&self) {
        // Asking again while it is open closes it.
        if self.state.with_untracked(|state| state.menu == Some(Menu::Follow)) {
            self.state.update(|state| state.menu = None);
            return;
        }
        let layout = self.layout();
        let slot = layout.focus();
        match layout.panel(slot) {
            Some(Panel::Inspector | Panel::Conversation) if self.shown_of.is_some() => {
                let current = layout.follow(slot);
                let index =
                    self.follow_entries(&layout, slot).iter().position(|(_, follow)| *follow == current).unwrap_or(0);
                self.state.update(|state| {
                    state.menu = Some(Menu::Follow);
                    state.menu_index = index;
                });
            }
            _ => self.toast("Only an inspector or a conversation follows a panel.".into()),
        }
    }

    /// Keys of the open Follow menu: arrows move, Enter or a number picks.
    fn follow_key(&self, key: &Key) -> bool {
        let layout = self.layout();
        let slot = layout.focus();
        let entries = self.follow_entries(&layout, slot);
        let index = self.state.with_untracked(|state| state.menu_index).min(entries.len().saturating_sub(1));
        let pick = match key {
            Key::ArrowDown => {
                self.state.update(|state| state.menu_index = (index + 1) % entries.len());
                return true;
            }
            Key::ArrowUp => {
                self.state.update(|state| state.menu_index = (index + entries.len() - 1) % entries.len());
                return true;
            }
            Key::Enter => index,
            Key::Character(c) => match c.parse::<usize>() {
                Ok(n) if (1..=entries.len()).contains(&n) => n - 1,
                _ => return false,
            },
            _ => return false,
        };
        self.set_follow(slot, entries[pick].1.clone());
        true
    }

    /// Split the focused slot and open Set Panel on the new, empty one.
    pub fn split(&self, axis: Axis) {
        if self.changed(|layout| {
            layout.split(axis);
            true
        }) {
            self.open_menu(Menu::SetPanel);
        }
    }

    pub fn focus(&self, slot: SlotId) {
        // Focus is part of the saved layout but not an undoable step.
        self.state.update(|state| {
            let mut layout = state.views.layout().clone();
            if layout.set_focus(slot)
                && let Err(error) = state.views.update(layout)
            {
                state.error = format!("Could not save the view: {error}");
            }
        });
    }

    /// Bring `panel` into view: focus its slot, or set it in the focused slot when
    /// no slot shows it.
    pub fn reveal(&self, panel: &Panel) {
        let layout = self.layout();
        match slot_of(&layout, panel) {
            Some(slot) => self.focus(slot),
            None => {
                let panel = panel.clone();
                self.change(move |layout| {
                    let focus = layout.focus();
                    layout.set_panel(focus, Some(panel))
                });
            }
        }
    }

    /// What a status-bar count opens (REQ-STATUS-01): a peek of its panel,
    /// rising from the status bar; the count again closes it, and its dock
    /// button keeps it in a slot. A panel the view already shows is focused
    /// instead. A collection that is not saved on this data root opens
    /// `<unsaved>` in a slot beside the focused one, as Create from selection
    /// does.
    pub fn open_count(&self, target: &CountTarget) {
        match target {
            CountTarget::Panel(panel) => {
                self.peek_from(panel, Anchor::Status, Some(format!("count:{panel:?}")));
            }
            CountTarget::Chips(chips) => {
                let ops = self.collection_ops.borrow().clone();
                let Some(ops) = ops else {
                    self.state.update(|s| s.error = "This window has no collections to open.".into());
                    return;
                };
                // The peek starts on no collection and binds itself to the new `<unsaved>` one.
                let trigger = format!("count:{chips:?}");
                if let Some(slot) = self.peek_from(&Panel::Collection(String::new()), Anchor::Status, Some(trigger)) {
                    (ops.open_unsaved)(slot, chips.clone());
                }
            }
        }
    }

    /// The panel a peek in `slot` shows changed (a collection panel bound to
    /// another collection). False when `slot` is not the peek.
    pub fn set_float_panel(&self, slot: SlotId, panel: Panel) -> bool {
        let mut done = false;
        self.state.update(|state| {
            let mut layout = state.views.layout().clone();
            if layout.set_float_panel(slot, panel) {
                done = true;
                state.views.update_unsaved(layout);
            }
        });
        done
    }

    /// Peek at `panel` from a link-like control (`visual-language.md`: peek,
    /// then dock). A slot that shows it is focused instead; a peek of it
    /// already open is closed (the trigger toggles it). A panel that cannot
    /// float opens beside the focused slot.
    pub fn peek(&self, panel: &Panel, anchor: Anchor) {
        self.peek_from(panel, anchor, None);
    }

    /// [`Shell::peek`] from `trigger` (a count), which then also closes it.
    /// Returns the peek's slot when one opened.
    fn peek_from(&self, panel: &Panel, anchor: Anchor, trigger: Option<String>) -> Option<SlotId> {
        let layout = self.layout();
        if let Some(slot) = slot_of(&layout, panel) {
            self.focus(slot);
            return None;
        }
        if layout.float().is_some_and(|float| {
            float.item.is_none() && (float.panel == *panel || (trigger.is_some() && float.trigger == trigger))
        }) {
            self.close_float();
            return None;
        }
        if !self.float_body.borrow().contains_key(panel.kind_name()) {
            self.open_panel_beside(panel);
            return None;
        }
        // Keys lists the keys of the focused slot, so it never takes focus.
        let focus = *panel != Panel::Keys;
        let panel = panel.clone();
        let mut opened = None;
        self.state.update(|state| {
            state.menu = None;
            let mut layout = state.views.layout().clone();
            opened = Some(layout.open_peek(panel, anchor, focus, trigger));
            state.views.update_unsaved(layout);
        });
        opened
    }

    /// Dock the peek in a slot (its dock button, ⇧F1 for Keys): one undo step.
    pub fn dock_float(&self) {
        let mut docked = None;
        self.state.update(|state| {
            let before = state.views.layout().clone();
            let mut layout = before.clone();
            let Some(slot) = layout.dock_float() else { return };
            docked = Some((slot, layout.panel(slot).cloned(), layout.panel_name(slot)));
            state.history.record(before.without_float());
            if let Err(error) = state.views.update(layout) {
                state.error = format!("Could not save the view: {error}");
            }
        });
        if let Some((_, panel, name)) = docked {
            // A collection is named by its own name, not "Collection 2".
            let list = self.collections.borrow().clone();
            let name = match (&panel, list) {
                (Some(Panel::Collection(id)), Some(list)) => list().into_iter().find(|(c, _)| c == id).map(|(_, name)| name).or(name),
                _ => name,
            };
            self.toast(format!("Docked {} in a slot", name.unwrap_or_else(|| "it".into())));
        }
    }

    /// F1 and the title bar's Keys button: peek at the keys of the focused
    /// slot, or close that peek. With Keys docked, the slot already shows them.
    pub fn toggle_keys_peek(&self) {
        if self.layout().keys_slot().is_some() {
            self.toast("The Keys slot shows them.".into());
            return;
        }
        self.peek(&Panel::Keys, Anchor::Keys);
    }

    /// Focus `panel` where it is shown, else open it beside the focused slot.
    pub fn open_panel_beside(&self, panel: &Panel) {
        let layout = self.layout();
        if let Some(slot) = slot_of(&layout, panel) {
            self.focus(slot);
            return;
        }
        let panel = panel.clone();
        self.change(move |layout| {
            let source = layout.focus();
            let order: Vec<SlotId> = layout.slots().collect();
            let start = order.iter().position(|slot| *slot == source).unwrap_or(0);
            let empty = (1..=order.len())
                .map(|step| order[(start + step) % order.len()])
                .find(|slot| *slot != source && layout.panel(*slot).is_none());
            let slot = match empty {
                Some(slot) => slot,
                None => layout.split(Axis::Horizontal),
            };
            layout.set_focus(slot);
            layout.set_panel(slot, Some(panel))
        });
    }

    /// Enter on the item selected in `slot`: focus the inspector that shows it,
    /// else the one that follows `slot`, else open a floating inspector on it.
    pub fn focus_follower(&self, slot: SlotId) {
        let layout = self.layout();
        let Some(item) = self.shown_of.as_ref().and_then(|shown| shown(&layout, slot)) else {
            self.toast("Nothing is selected to show.".into());
            return;
        };
        self.show_item_from(slot, item);
    }

    /// Show `item` (a link, or Enter): an inspector that already shows it gets
    /// focus; if none does, the floating inspector opens on it.
    pub fn show_item(&self, item: String) {
        let from = self.layout().focus();
        self.show_item_from(from, item);
    }

    fn show_item_from(&self, from: SlotId, item: String) {
        let layout = self.layout();
        let showing = layout.slots().filter(|s| layout.panel(*s) == Some(&Panel::Inspector)).find(|inspector| {
            self.shown_of.as_ref().and_then(|shown| shown(&layout, *inspector)).as_deref() == Some(item.as_str())
        });
        if let Some(inspector) = showing.or_else(|| layout.detail_target(from)) {
            self.focus(inspector);
            return;
        }
        self.show_in_float(item);
    }

    /// Show a task a notice is about: the inspector that already shows it gets
    /// focus, else the floating one opens on it. Never an inspector that only
    /// follows another panel's selection, which would not show it.
    pub fn show_task(&self, item: String) {
        let layout = self.layout();
        let showing = layout.slots().filter(|s| layout.panel(*s) == Some(&Panel::Inspector)).find(|inspector| {
            self.shown_of.as_ref().and_then(|shown| shown(&layout, *inspector)).as_deref() == Some(item.as_str())
        });
        match showing {
            Some(inspector) => self.focus(inspector),
            None => self.show_in_float(item),
        }
    }

    fn show_in_float(&self, item: String) {
        if !self.float_body.borrow().contains_key(Panel::Inspector.kind_name()) {
            self.toast("This window has no inspector to show it in.".into());
            return;
        }
        // The floating inspector is neither saved nor undone: Escape closes it.
        self.state.update(|state| {
            let mut layout = state.views.layout().clone();
            layout.open_float(item);
            state.views.update_unsaved(layout);
        });
    }

    /// A link clicked in the inspector in `slot`. In the floating inspector it
    /// opens there; in one pinned to an item it focuses the inspector already
    /// showing the target, else opens the floating one. Returns false for any
    /// other inspector, whose own selection shows it.
    pub fn link_item(&self, slot: SlotId, item: &str) -> bool {
        let layout = self.layout();
        let floating = layout.float().is_some_and(|float| float.slot == slot);
        if !floating && !matches!(layout.follow(slot), Follow::Item(_)) {
            return false;
        }
        let showing = layout.slots().filter(|s| *s != slot && layout.panel(*s) == Some(&Panel::Inspector)).find(|s| {
            self.shown_of.as_ref().and_then(|shown| shown(&layout, *s)).as_deref() == Some(item)
        });
        match showing.filter(|_| !floating) {
            Some(inspector) => self.focus(inspector),
            None => self.show_in_float(item.to_string()),
        }
        true
    }

    /// Close the floating inspector; focus returns to where it was.
    pub fn close_float(&self) {
        self.state.update(|state| {
            let mut layout = state.views.layout().clone();
            if layout.close_float() {
                state.views.update_unsaved(layout);
            }
        });
    }

    /// Span the focused slot across its neighbour on `dir`'s side.
    pub fn span(&self, dir: Dir) {
        let name = {
            let layout = self.layout();
            layout.panel_name(layout.focus()).unwrap_or_else(|| "Empty slot".into())
        };
        if self.changed(|layout| layout.span(dir)) {
            let side = match dir {
                Dir::Left => "left",
                Dir::Right => "right",
                Dir::Up => "up",
                Dir::Down => "down",
            };
            self.toast(format!("Spanned {name} {side}"));
        } else {
            self.toast(format!("{name} cannot span that way."));
        }
    }

    /// Keep the F1 keys dialog in a slot that follows the focused panel, or
    /// close that slot (Shift+F1).
    pub fn keep_keys(&self) {
        if self.layout().float().is_some_and(|float| float.panel == Panel::Keys) {
            return self.dock_float();
        }
        let closing = self.layout().keys_slot().is_some();
        self.state.update(|state| state.menu = None);
        self.change(|layout| layout.toggle_keys());
        self.toast(if closing { "Closed the Keys slot".into() } else { "Kept Keys in a slot".into() });
    }

    /// What New Window and Pop Out Panel do: open a window that shows the
    /// views it is given, the new one current.
    pub fn set_window_opener(&self, open: Rc<dyn Fn(Views)>) {
        *self.windows.borrow_mut() = Some(open);
    }

    /// What opens a window, to put back after a test replaced it.
    pub fn window_opener(&self) -> Option<Rc<dyn Fn(Views)>> {
        self.windows.borrow().clone()
    }

    /// Make a view named for the window with `layout` (saved like any other
    /// view, through this window's sink) and open a window on it.
    fn open_window(&self, layout: Layout, said: String) {
        let Some(open) = self.windows.borrow().clone() else {
            self.toast("This build cannot open another window.".into());
            return;
        };
        let mut views = self.state.with_untracked(|state| state.views.clone());
        let name = views.unique_name();
        match views.create_with(&name, layout) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                self.state.update(|state| state.error = format!("Could not save the view {name}: {error}"));
                return;
            }
            Err(error) => {
                self.toast(error.to_string());
                return;
            }
        }
        open(views);
        self.toast(said);
    }

    /// A new window on a new view, which starts with one empty slot.
    pub fn new_window(&self) {
        self.open_window(Layout::empty(), "Opened a new window on a new view".into());
    }

    /// A new window on a new view holding the focused slot's panel; the source
    /// keeps its own.
    pub fn pop_out(&self) {
        // An `<unsaved>` collection exists only in this window: it is saved
        // (so the new window can read it) or discarded first.
        let focus = self.layout().focus();
        self.guarded(vec![focus], Rc::new(|s: &Shell| s.pop_out_now()));
    }

    fn pop_out_now(&self) {
        let layout = self.layout();
        // A collection the user just discarded is no longer anywhere to pop out.
        if let Some(Panel::Collection(id)) = layout.panel(layout.focus())
            && !self.collections.borrow().clone().is_some_and(|list| list().iter().any(|(saved, _)| saved == id))
        {
            self.toast("That collection was discarded, so there is nothing to pop out.".into());
            return;
        }
        match layout.popped_out(layout.focus()) {
            Some(out) => {
                let name = layout.panel_name(layout.focus()).unwrap_or_default();
                self.open_window(out, format!("Popped {name} out into a window"));
            }
            None => self.toast("An empty slot has no panel to pop out.".into()),
        }
    }

    /// The pointer is over, or has left, a divider.
    fn hover_divider(&self, key: &str, over: bool) {
        self.state.update(|state| match (&state.divider, over) {
            (Some((_, true)), _) => {}
            (_, true) => state.divider = Some((key.to_string(), false)),
            (Some((held, false)), false) if held == key => state.divider = None,
            _ => {}
        });
    }

    fn begin_drag(&self, key: &str) {
        self.state.update(|state| {
            state.drag_from = Some(state.views.layout().clone());
            state.divider = Some((key.to_string(), true));
        });
    }

    /// Move the divider `key` to the pointer at window point `(x, y)`. The
    /// arrangement updates as you drag; nothing is saved until the drag ends.
    fn drag_to(&self, key: &str, x: f32, y: f32) {
        let Some(bounds) = self.area.borrow().clone() else { return };
        let area = bounds.with_untracked(|rect| *rect);
        if area.width <= 0. || area.height <= 0. {
            return;
        }
        let (ux, uy) = ((x - area.x) / area.width, (y - area.y) / area.height);
        self.state.update(|state| {
            let mut layout = state.views.layout().clone();
            let Some(divider) = layout.dividers().into_iter().find(|d| d.key() == key) else { return };
            if layout.set_ratio(&divider.path, divider.ratio_at(ux, uy)) {
                state.views.update_unsaved(layout);
            }
        });
    }

    /// The drag ended: one undo step if the arrangement changed, and saved.
    fn end_drag(&self) {
        self.state.update(|state| {
            state.divider = None;
            let Some(before) = state.drag_from.take() else { return };
            if *state.views.layout() != before {
                state.history.record(before.without_float());
            }
            if let Err(error) = state.views.flush() {
                state.error = format!("Could not save the view: {error}");
            }
        });
    }

    /// Record an action of the user's outside the layout, so ⌘Z undoes it.
    pub fn record_action(&self, action: super::layout::Action) {
        self.state.update(|state| state.history.record_action(action));
    }

    pub fn undo(&self) {
        self.step_in_turn(true);
    }

    pub fn redo(&self) {
        self.step_in_turn(false);
    }

    /// Undo or redo now, or after the data change being undone or redone: what
    /// comes next is only known then.
    fn step_in_turn(&self, back: bool) {
        if self.data_busy.borrow().is_some() {
            self.data_waiting.borrow_mut().push_back(back);
        } else {
            self.guarded_step(back);
        }
    }

    /// Do the steps that waited, up to the next one off the UI thread. A
    /// question to the user drops the rest: they were asked for without it.
    fn run_waiting(&self) {
        while self.data_busy.borrow().is_none() {
            if self.state.with_untracked(|state| matches!(state.menu, Some(Menu::Unsaved | Menu::UndoConflict))) {
                self.data_waiting.borrow_mut().clear();
            }
            let Some(back) = self.data_waiting.borrow_mut().pop_front() else { return };
            self.guarded_step(back);
        }
    }

    /// The data changes ⌘Z also reaches (`None`: only the window's own steps).
    /// The one set before.
    pub fn set_data_history(&self, data: Option<DataHistory>) -> Option<DataHistory> {
        std::mem::replace(&mut *self.data.borrow_mut(), data)
    }

    /// Which comes next for an undo (`back`) or redo ([`super::layout::next_step`]).
    fn next_step(&self, back: bool) -> Option<Next> {
        let data = self.data.borrow().clone();
        let steps = data.map(|data| (data.steps)()).unwrap_or_default();
        let (next, stale) = self.state.with_untracked(|state| super::layout::next_step(back, &state.history, &steps));
        if stale {
            self.state.update(|state| state.history.end_redo_chain());
        }
        next
    }

    /// What ⌘Z (`back`) or ⌘⇧Z would do now, for the menu and the keys list.
    pub fn next_label(&self, back: bool) -> Option<String> {
        match self.next_step(back)? {
            Next::Window => self.state.with_untracked(|state| state.history.next_label(back)),
            Next::Data(step) => Some(step.label),
        }
    }

    /// Undo or redo a data change off the UI thread, one at a time; the
    /// result is a toast and the window going to where it happened, a conflict
    /// the prompt, a failure the window's error.
    fn data_step(&self, step: DataStep, back: bool) {
        self.run_data_step(step, back, None);
    }

    fn run_data_step(&self, step: DataStep, back: bool, resolution: Option<Resolution>) {
        if let Some(running) = self.data_busy.borrow().clone() {
            self.toast(format!("Still working on: {running}"));
            return;
        }
        let Some(data) = self.data.borrow().clone() else { return };
        *self.data_busy.borrow_mut() = Some(step.label.clone());
        let job = (data.run)(step.id.clone(), back, resolution);
        let shell = self.clone();
        self.tasks.spawn(async move {
            let result = job.await;
            shell.data_step_ended(step, back, result);
        });
    }

    /// The data change was undone or redone, or was not. The steps that waited
    /// go on only when it was.
    pub fn data_step_ended(&self, step: DataStep, back: bool, result: Result<StepResult, String>) {
        *self.data_busy.borrow_mut() = None;
        match result {
            Ok(StepResult::Done(label)) => {
                self.close_conflict();
                self.toast(format!("{}: {label}", if back { "Undid" } else { "Redid" }));
                self.go_to(step.target.as_ref());
                self.run_waiting();
            }
            Ok(StepResult::Conflict(conflict)) => {
                self.data_waiting.borrow_mut().clear();
                self.show_conflict(step, back, conflict);
            }
            Err(error) => {
                self.data_waiting.borrow_mut().clear();
                self.close_conflict();
                self.state.update(|state| {
                    state.error = format!("Could not {} \"{}\". {error}", if back { "undo" } else { "redo" }, step.label);
                });
            }
        }
    }

    /// Ask what to do about a change made since: the in-window prompt, in
    /// front of everything, keyboard operable.
    pub fn show_conflict(&self, step: DataStep, back: bool, conflict: Conflict) {
        *self.undo_conflict.borrow_mut() = Some(ConflictPrompt { step, back, conflict });
        self.state.update(|state| {
            state.menu = Some(Menu::UndoConflict);
            state.menu_index = 0;
        });
    }

    /// Go to where a data change happened (REQ-UNDO-01): the item's inspector,
    /// the settings page, the notices.
    fn go_to(&self, target: Option<&(String, String)>) {
        let Some((kind, id)) = target else { return };
        match kind.as_str() {
            "node" | "link" if !id.is_empty() => self.show_item(id.clone()),
            // A link change: the item it was from, scrolled to its links.
            "links" if !id.is_empty() => {
                if let Some(reveal) = self.reveal_links.borrow().clone() {
                    reveal(id);
                }
                self.show_item(id.clone());
            }
            // `Page#Section`: the page, scrolled to the section with its field focused.
            "setting" => match id.split_once('#') {
                Some((page, section)) => {
                    self.open_settings_section(page, section);
                }
                None => {
                    self.open_settings_page(id);
                }
            },
            "location" => {
                self.open_settings_page("Locations");
            }
            "notices" => self.open_menu(Menu::Notices),
            _ => {}
        }
    }

    /// For the smoke test, which has no executor to finish the step.
    pub fn close_conflict_for_smoke(&self) {
        *self.data_busy.borrow_mut() = None;
        self.close_conflict();
    }

    fn close_conflict(&self) {
        let open = self.undo_conflict.borrow_mut().take().is_some();
        if open && self.state.with_untracked(|state| state.menu == Some(Menu::UndoConflict)) {
            self.close_menu();
        }
    }

    /// Choice `index` of the conflict prompt: one of its resolutions, or (the
    /// last) Cancel, which leaves everything as it is.
    fn conflict_choice(&self, index: usize) {
        let Some(prompt) = self.undo_conflict.borrow().clone() else { return };
        match prompt.conflict.choices.get(index).copied() {
            Some(resolution) => self.run_data_step(prompt.step, prompt.back, Some(resolution)),
            None => self.close_conflict(),
        }
    }

    /// The question an undo or redo asks when something changed since: who,
    /// when, what it was and what it is, and the choices.
    fn conflict_dialog(&self) -> View {
        let t = theme::theme();
        let Some(prompt) = self.undo_conflict.borrow().clone() else { return div() };
        let verb = if prompt.back { "undo" } else { "redo" };
        let c = &prompt.conflict;
        let mut list = column()
            .id("undo-conflict")
            .w(460.)
            .p(12.)
            .gap(6.)
            .child(text(if c.kind == ConflictKind::External { "Part of this happened outside tod" } else { "Something changed since" }).id("undo-conflict-title").text_size(theme::TEXT_MD).font_weight(600))
            .child(
                text(format!("To {verb} \"{}\": {}", c.label, c.reason))
                    .id("undo-conflict-detail")
                    .text_size(theme::TEXT_SM)
                    .text_wrap(true)
                    .text_color(rgba(t.text_secondary)),
            );
        for (i, change) in c.since.iter().enumerate() {
            list = list.child(
                text(format!("{} · {} · {}", change.who, ago(change.at), change.label))
                    .id(format!("undo-conflict-since-{i}"))
                    .text_size(theme::TEXT_SM)
                    .text_wrap(true),
            );
        }
        list = list
            .child(
                text(format!("Before: {}", c.before)).id("undo-conflict-before").text_size(theme::TEXT_XS).text_wrap(true).text_color(rgba(t.text_tertiary)),
            )
            .child(
                text(format!("Now: {}", c.after)).id("undo-conflict-after").text_size(theme::TEXT_XS).text_wrap(true).text_color(rgba(t.text_tertiary)),
            )
            .child(text("↑ ↓ or 1–3 choose · Enter · Esc keeps everything as it is").px(2.).text_size(theme::TEXT_XS).text_color(rgba(t.text_tertiary)));
        let labels: Vec<String> = c.choices.iter().map(|r| resolution_label(*r, prompt.back, c.kind)).chain(std::iter::once("Cancel".to_string())).collect();
        for (i, label) in labels.into_iter().enumerate() {
            let shell = self.clone();
            let item = menu_item(format!("{}  {}", label, i + 1))
                .id(format!("undo-conflict-choice-{i}"))
                .accessible_label(label)
                .on_click(move || shell.conflict_choice(i));
            list = list.child(self.highlighted(item, i, t.hover));
        }
        column()
            .absolute()
            .top(0.)
            .left(0.)
            .right(0.)
            .bottom(0.)
            .items_center()
            .justify_center()
            .bg(rgba(t.backdrop))
            .child(column().relative().rounded(theme::RADIUS_LG).border(1.).border_color(rgba(t.border_strong)).bg(rgba(t.menu)).child(list))
    }

    /// An undo or redo that removes or replaces a panel holding an `<unsaved>`
    /// collection asks first, as closing it does.
    fn guarded_step(&self, back: bool) {
        match self.next_step(back) {
            None => return self.toast(format!("Nothing to {}", if back { "undo" } else { "redo" })),
            Some(Next::Data(step)) => return self.data_step(step, back),
            Some(Next::Window) => {}
        }
        let changing: Vec<SlotId> = self.state.with_untracked(|state| {
            let current = state.views.layout();
            match state.history.next_layout(back) {
                Some(target) => current.slots().filter(|slot| target.panel(*slot) != current.panel(*slot)).collect(),
                None => Vec::new(),
            }
        });
        self.guarded(changing, Rc::new(move |s: &Shell| s.step(back)));
    }

    fn step(&self, back: bool) {
        use super::layout::Undone;
        let mut run = None;
        self.state.update(|state| {
            let current = state.views.layout().clone();
            let done = if back { state.history.undo(&current) } else { state.history.redo(&current) };
            match done {
                Some(Undone::Layout(layout)) => {
                    if let Err(error) = state.views.update(layout) {
                        state.error = format!("Could not save the view: {error}");
                    }
                }
                Some(Undone::Action(action)) => run = Some(action),
                None => {}
            }
        });
        // An action runs after the state is updated: it may change it again.
        if let Some(action) = run {
            if back {
                (action.undo)();
                self.toast(format!("Undid: {}", action.label));
            } else {
                (action.redo)();
                self.toast(format!("Redid: {}", action.label));
            }
        }
    }

    pub fn open_menu(&self, menu: Menu) {
        // The question about an unsaved collection is answered first.
        if self.state.with_untracked(|state| matches!(state.menu, Some(Menu::Unsaved | Menu::UndoConflict))) {
            return;
        }
        if menu == Menu::Follow {
            return self.open_follow();
        }
        if let Menu::Source(_) | Menu::OpenCollection = menu {
            // Clicking what opened it again closes it.
            if self.state.with_untracked(|state| state.menu == Some(menu)) {
                self.state.update(|state| state.menu = None);
                return;
            }
            let start = self.entries(menu).iter().position(|entry| entry.checked).unwrap_or(0);
            self.state.update(|state| {
                state.menu = Some(menu);
                state.menu_index = start;
            });
            return;
        }
        if let Menu::NameView(rename) = menu {
            let current = if rename { self.state.with_untracked(|s| s.views.current_name().to_string()) } else { String::new() };
            self.name_text.set(current);
            self.name_error.set(String::new());
        }
        self.state.update(|state| {
            state.menu = if state.menu == Some(menu) { None } else { Some(menu) };
            // The Views menu starts on the current view; the source menu on the
            // current source.
            state.menu_index = match menu {
                Menu::Views => state.views.current_index(),
                _ => 0,
            };
        });
    }

    /// What the palette offers from the shell besides items (REQ-PALETTE-01):
    /// the layout commands, Set Panel for each panel type and the view
    /// commands, the views to switch to, and the Settings pages.
    pub fn palette_offer(&self) -> PaletteOffer {
        let mut commands = Vec::new();
        let mut push = |menu: &str, entry: &Entry, label: String, shortcut: String, aliases: &str| {
            commands.push(ShellCommand { id: format!("shell:{menu}:{}", entry.id), label, shortcut, aliases: aliases.into() });
        };
        for entry in self.entries(Menu::Layout) {
            // The menu's label carries its shortcut after two spaces.
            let (label, shortcut) = match entry.label.split_once("  ") {
                Some((label, shortcut)) => (label.trim().to_string(), shortcut.trim().to_string()),
                None => (entry.label.clone(), String::new()),
            };
            push("layout", &entry, label, shortcut, "layout slot panel split resize span remove follow window");
        }
        for entry in self.entries(Menu::SetPanel) {
            // The palette's Set Panel commands replace the focused panel.
            if matches!(
                entry.id.as_str(),
                "copy-panel-markdown" | "set-panel-new-collection" | "set-panel-open-collection" | "set-panel-create-from-selection"
            ) {
                continue;
            }
            let label = format!("Set Panel: {}", entry.label);
            push("panel", &entry, label, String::new(), "panel slot show put focused");
        }
        for entry in self.entries(Menu::Views) {
            if entry.id.starts_with("view-") {
                continue;
            }
            let label = entry.label.clone();
            push("views", &entry, label, String::new(), "view layout save");
        }
        let views = self.state.with_untracked(|s| s.views.names().map(str::to_string).collect::<Vec<_>>());
        let pages = self
            .pages
            .borrow()
            .iter()
            .map(|page| (page.name, page.group))
            .collect();
        let sections = self
            .pages
            .borrow()
            .iter()
            .flat_map(|page| page.sections.iter().map(|section| (page.name, *section)))
            .collect();
        commands.extend(self.app_commands.borrow().iter().map(|(command, _)| command.clone()));
        PaletteOffer { commands, views, pages, sections }
    }

    /// Offer a command of the window's own in the palette. Its id starts with `shell:`.
    pub fn add_command(&self, command: ShellCommand, run: Rc<dyn Fn()>) {
        self.app_commands.borrow_mut().push((command, run));
    }

    /// Run a palette command the shell offered (`ShellCommand::id`).
    pub fn run_palette_command(&self, id: &str) -> bool {
        let own = self.app_commands.borrow().iter().find(|(command, _)| command.id == id).map(|(_, run)| run.clone());
        if let Some(run) = own {
            if let Some(used) = self.command_used.borrow().clone() {
                used(id);
            }
            run();
            return true;
        }
        let Some(rest) = id.strip_prefix("shell:") else { return false };
        let Some((menu, entry)) = rest.split_once(':') else { return false };
        let menu = match menu {
            "layout" => Menu::Layout,
            "panel" => Menu::SetPanel,
            "views" => Menu::Views,
            _ => return false,
        };
        let Some(found) = self.entries(menu).into_iter().find(|candidate| candidate.id == entry) else {
            self.state.update(|s| s.error = format!("That command is not available here now ({entry})."));
            return true;
        };
        (found.run)(self);
        true
    }

    /// Open Settings on the page called `name`.
    pub fn open_settings_page(&self, name: &str) -> bool {
        let page = self.pages.borrow().iter().map(|page| page.name).find(|page| *page == name);
        match page {
            Some(page) => {
                self.set_settings(true);
                self.settings_query.set(String::new());
                self.show_settings_page(page);
                true
            }
            None => false,
        }
    }

    /// Be told each menu command that runs (its palette id).
    pub fn set_command_used(&self, hook: Rc<dyn Fn(&str)>) {
        *self.command_used.borrow_mut() = Some(hook);
    }

    /// Whether Settings is waiting for a key to record, so no command should run on one.
    pub fn is_recording_keys(&self) -> bool {
        self.key_hook.borrow().is_some() || self.state.with_untracked(|state| state.recording.is_some())
    }

    /// The entries of the Views, Layout and Set Panel menus, in order. Running
    /// one counts as a use of that palette command, however it was reached.
    fn entries(&self, menu: Menu) -> Vec<Entry> {
        let name = match menu {
            Menu::Layout => "layout",
            Menu::SetPanel => "panel",
            Menu::Views => "views",
            _ => return self.menu_entries(menu),
        };
        self.menu_entries(menu)
            .into_iter()
            .map(|mut entry| {
                let (inner, id, used) = (entry.run.clone(), format!("shell:{name}:{}", entry.id), self.command_used.clone());
                entry.run = Rc::new(move |shell: &Shell| {
                    let hook = used.borrow().clone();
                    if let Some(hook) = hook {
                        hook(&id);
                    }
                    inner(shell);
                });
                entry
            })
            .collect()
    }

    fn menu_entries(&self, menu: Menu) -> Vec<Entry> {
        let entry = |label: String, id: String, run: Rc<dyn Fn(&Shell)>| Entry { label, id, checked: false, divided: false, run };
        match menu {
            Menu::NavigateTo => {
                let item = self.state.with_untracked(|s| s.navigate.clone());
                self.places_listing(&item)
                    .into_iter()
                    .enumerate()
                    .map(|(i, (index, slot, label))| {
                        let item = item.clone();
                        entry(label, format!("navigate-{i}"), Rc::new(move |s: &Shell| s.navigate_to(index, slot, item.clone())))
                    })
                    .collect()
            }
            Menu::Views => {
                let (names, current) = self.state.with_untracked(|s| {
                    (s.views.names().map(str::to_string).collect::<Vec<_>>(), s.views.current_index())
                });
                let mut out: Vec<Entry> = names
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| Entry {
                        checked: i == current,
                        ..entry(name, format!("view-{i}"), Rc::new(move |s: &Shell| s.switch_view(i)))
                    })
                    .collect();
                out.push(Entry {
                    divided: true,
                    ..entry("New View…".into(), "new-view".into(), Rc::new(|s: &Shell| s.open_menu(Menu::NameView(false))))
                });
                out.push(entry("Rename View…".into(), "rename-view".into(), Rc::new(|s: &Shell| s.open_menu(Menu::NameView(true)))));
                out.push(entry("Delete View".into(), "delete-view".into(), Rc::new(|s: &Shell| s.delete_view())));
                out
            }
            Menu::Layout => layout_commands()
                .into_iter()
                // Resizing needs another slot to give or take room; a span only
                // where it can be done; the window commands where there is a way
                // to open one (and, for Pop Out, a panel to pop).
                .filter(|(_, id, _)| {
                    let layout = self.state.with_untracked(|s| s.views.layout().clone());
                    match *id {
                        "layout-resize" => layout.len() > 1,
                        "layout-span-right" => layout.can_span(Dir::Right),
                        "layout-span-left" => layout.can_span(Dir::Left),
                        "layout-span-down" => layout.can_span(Dir::Down),
                        "layout-span-up" => layout.can_span(Dir::Up),
                        "layout-new-window" => self.windows.borrow().is_some(),
                        "layout-pop-out" => self.windows.borrow().is_some() && layout.panel(layout.focus()).is_some(),
                        _ => true,
                    }
                })
                .map(|(label, id, action)| Entry {
                    divided: id == "layout-follow" || id == "layout-undo" || id == "layout-keys",
                    ..entry(
                        // Undo and Redo name what they would do.
                        match (id, self.next_label(id == "layout-undo")) {
                            ("layout-undo" | "layout-redo", Some(next)) => {
                                let (verb, keys) = label.split_once("  ").unwrap_or((label, ""));
                                format!("{verb}: {next}  {keys}")
                            }
                            _ => label.to_string(),
                        },
                        id.to_string(),
                        Rc::new(move |s: &Shell| {
                            s.close_menu();
                            action(s);
                        }),
                    )
                })
                .collect(),
            Menu::SetPanel => {
                let mut out: Vec<Entry> = self
                    .available
                    .iter()
                    .cloned()
                    .map(|(panel, label)| {
                        entry(
                            label.clone(),
                            format!("set-panel-{label}"),
                            Rc::new(move |s: &Shell| {
                                s.close_menu();
                                let panel = panel.clone();
                                let focus = s.layout().focus();
                                // Replacing a panel that holds an `<unsaved>` collection asks first.
                                s.guarded(
                                    vec![focus],
                                    Rc::new(move |s: &Shell| {
                                        let panel = panel.clone();
                                        s.change(move |layout| layout.set_panel(focus, Some(panel)));
                                    }),
                                );
                            }),
                        )
                    })
                    .collect();
                if self.collection_ops.borrow().is_some() {
                    out.push(Entry {
                        divided: true,
                        ..entry(
                            "New collection".into(),
                            "set-panel-new-collection".into(),
                            Rc::new(|s: &Shell| {
                                s.close_menu();
                                s.new_collection();
                            }),
                        )
                    });
                    out.push(entry(
                        "Open collection…".into(),
                        "set-panel-open-collection".into(),
                        Rc::new(|s: &Shell| s.open_menu(Menu::OpenCollection)),
                    ));
                    out.push(entry(
                        "Create collection from selection".into(),
                        "set-panel-create-from-selection".into(),
                        Rc::new(|s: &Shell| {
                            s.close_menu();
                            s.create_from_selection();
                        }),
                    ));
                }
                let layout = self.layout();
                let slot = layout.focus();
                if layout.panel(slot).is_some() {
                    out.push(Entry { divided: true, ..Self::copy_panel_entry(slot) });
                }
                out
            }
            Menu::PanelActions(slot) => vec![Self::copy_panel_entry(slot)],
            Menu::OpenCollection => {
                let focus = self.layout().focus();
                let shown = self.shown_collection(focus);
                let list = self.collections.borrow().clone().map(|list| list()).unwrap_or_default();
                list.into_iter()
                    .enumerate()
                    .map(|(i, (id, name))| Entry {
                        checked: shown.as_deref() == Some(id.as_str()),
                        ..entry(
                            name,
                            format!("open-collection-{i}"),
                            Rc::new(move |s: &Shell| {
                                s.close_menu();
                                s.open_collection(&id);
                            }),
                        )
                    })
                    .collect()
            }
            Menu::Resize => {
                let layout = self.state.with_untracked(|s| s.views.layout().clone());
                let name = layout.panel_name(layout.focus()).unwrap_or_else(|| "Empty slot".into());
                let mut out = Vec::new();
                for (grow, verb) in [(true, "Grow"), (false, "Shrink")] {
                    let first = out.len();
                    for (dir, side) in [(Dir::Left, "left"), (Dir::Right, "right"), (Dir::Up, "top"), (Dir::Down, "bottom")] {
                        if !layout.has_edge(dir) {
                            continue;
                        }
                        let name = name.clone();
                        out.push(Entry {
                            divided: !grow && out.len() == first && first > 0,
                            ..entry(
                                format!("{verb} at the {side} edge"),
                                format!("resize-{}-{side}", verb.to_lowercase()),
                                Rc::new(move |s: &Shell| {
                                    s.close_menu();
                                    let step = if grow { RESIZE_STEP } else { -RESIZE_STEP };
                                    if s.changed(|layout| layout.push_edge(dir, step)) {
                                        s.toast(format!("Resized {name}"));
                                    } else {
                                        s.toast(format!("{name} cannot {} further at the {side} edge.", verb.to_lowercase()));
                                    }
                                }),
                            )
                        });
                    }
                }
                out
            }
            Menu::Source(slot)
                if self.state.with_untracked(|s| s.views.layout().panel(slot) == Some(&Panel::Shepherd)) =>
            {
                let Some((read, write)) = self.shepherd_source.borrow().clone() else { return Vec::new() };
                let current = read();
                let mut choices = vec![(None, "Every stalled task".to_string())];
                let list = self.collections.borrow().clone().map(|list| list()).unwrap_or_default();
                choices.extend(list.into_iter().map(|(id, name)| (Some(id), name)));
                choices
                    .into_iter()
                    .enumerate()
                    .map(|(i, (id, name))| Entry {
                        checked: current == id,
                        ..entry(
                            name.clone(),
                            format!("source-{i}"),
                            {
                                let write = write.clone();
                                Rc::new(move |s: &Shell| {
                                    s.close_menu();
                                    write(id.clone());
                                    s.toast(match &id {
                                        None => "The Shepherd now takes every stalled task".to_string(),
                                        Some(_) => format!("The Shepherd now takes tasks from {name}"),
                                    });
                                })
                            },
                        )
                    })
                    .collect()
            }
            Menu::Source(slot) => {
                let layout = self.state.with_untracked(|s| s.views.layout().clone());
                let current = layout.source(slot).map(str::to_string);
                let kind = layout.panel(slot).map(Panel::kind_name).unwrap_or("Panel");
                let list = self.collections.borrow().clone().map(|list| list()).unwrap_or_default();
                list.into_iter()
                    .enumerate()
                    .map(|(i, (id, name))| Entry {
                        checked: current.as_deref() == Some(id.as_str()),
                        ..entry(
                            name.clone(),
                            format!("source-{i}"),
                            Rc::new(move |s: &Shell| {
                                s.close_menu();
                                let id = id.clone();
                                if s.changed(move |layout| layout.set_source(slot, &id)) {
                                    s.toast(format!("{kind} now takes tasks from {name}"));
                                }
                            }),
                        )
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn copy_panel_entry(slot: SlotId) -> Entry {
        Entry {
            id: "copy-panel-markdown".into(),
            label: "Copy panel as Markdown".into(),
            checked: false,
            divided: false,
            run: Rc::new(move |shell| shell.copy_panel(slot)),
        }
    }

    fn copy_panel(&self, slot: SlotId) {
        self.close_menu();
        let layout = self.layout();
        let panel = self.mounted_panels.borrow().iter().filter_map(std::rc::Weak::upgrade)
            .find(|panel| (panel.slot)(&layout) == Some(slot));
        let result = panel.ok_or("The panel is no longer open.").and_then(|panel| {
            let title = layout.panel_name(slot).ok_or("The panel is no longer open.")?;
            panel.copy(&title)
        });
        match result {
            Ok(()) => self.toast("Panel copied as Markdown".into()),
            Err(error) => {
                self.state.update(|state| state.error = format!("Could not copy the panel. {error}"));
            }
        }
    }

    fn exportable_panel(&self, slot: PanelSlot, view: View) -> View {
        let mounted = self.mounted_panels.clone();
        component(move |cx| {
            let platform = cx.try_service::<zgx::platform::PlatformService>();
            let sources = MarkdownSources::default();
            let panel_sources = sources.clone();
            let view = view.on_mount(move |node| {
                let panel = Rc::new(MountedPanel { slot, node: node.clone(), platform, sources: panel_sources });
                let mut mounted = mounted.borrow_mut();
                mounted.retain(|panel| panel.strong_count() > 0);
                mounted.push(Rc::downgrade(&panel));
                node.retain(panel);
            });
            zgx::compose::provide(sources, view)
        })
    }

    /// Keys of an open Views, Layout or Set Panel menu: arrows move, Enter picks.
    fn menu_key(&self, key: &Key) -> bool {
        let Some(menu) = self.state.with_untracked(|s| s.menu) else { return false };
        let entries = self.entries(menu);
        if entries.is_empty() {
            if menu == Menu::NavigateTo && *key == Key::Escape {
                self.close_menu();
                return true;
            }
            return false;
        }
        let index = self.state.with_untracked(|s| s.menu_index).min(entries.len() - 1);
        match key {
            Key::ArrowDown => {
                self.state.update(|s| s.menu_index = (index + 1) % entries.len());
            }
            Key::ArrowUp => {
                self.state.update(|s| s.menu_index = (index + entries.len() - 1) % entries.len());
            }
            Key::Enter => (entries[index].run)(self),
            Key::Escape => self.close_menu(),
            _ => return false,
        }
        true
    }

    /// Enter in the view-name field: make the copy or rename the view.
    fn commit_name(&self, rename: bool) {
        let name = self.name_text.with_untracked(|n| n.clone());
        let mut refused = None;
        self.state.update(|state| {
            let done = if rename { state.views.rename(&name) } else { state.views.create(&name, Some(state.views.current_index())) };
            match done {
                Err(why) => refused = Some(why.to_string()),
                Ok(saved) => {
                    state.menu = None;
                    if !rename {
                        state.history = History::new();
                    }
                    if let Err(error) = saved {
                        state.error = format!("Could not save the view: {error}");
                    }
                }
            }
        });
        if let Some(why) = refused {
            self.name_error.set(why);
        }
    }

    pub fn close_menu(&self) {
        self.state.update(|state| state.menu = None);
    }

    /// A press at `target`: outside the open menu, it closes the menu and goes
    /// no further, so what opened the menu does not reopen it. True when it
    /// did. The questions (an unsaved collection, an undo conflict) are dialogs,
    /// not menus, and wait for their answer.
    fn dismiss_menu(&self, root: &NodeHandle, target: zgx::scene::NodeId) -> bool {
        let menu = self.state.with_untracked(|state| state.menu);
        if matches!(menu, None | Some(Menu::Unsaved | Menu::UndoConflict)) {
            return false;
        }
        let (Some(surface), Some(scene)) = (self.menu_surface.get(), root.scene()) else { return false };
        {
            let scene = scene.borrow();
            let mut node = Some(target);
            while let Some(id) = node {
                if id == surface {
                    return false;
                }
                node = scene.parent(id);
            }
        }
        self.close_menu();
        true
    }

    pub fn switch_view(&self, index: usize) {
        // Leaving a view closes its panels: an `<unsaved>` collection asks first.
        let slots: Vec<SlotId> = self.layout().slots().collect();
        self.guarded(slots, Rc::new(move |s: &Shell| s.switch_view_now(index)));
    }

    fn switch_view_now(&self, index: usize) {
        self.state.update(|state| {
            state.menu = None;
            state.history = History::new();
            if let Err(error) = state.views.switch(index) {
                state.error = format!("Could not save the view: {error}");
            }
        });
    }

    /// Add a section to Settings, after Appearance.
    /// What the status bar counts (`doc/redesign/visual-language.md`: counts
    /// are links).
    /// Let `panel`'s kind draw its own title bar in each slot that holds it.
    pub fn set_title(&self, panel: &Panel, title: Rc<dyn Fn(SlotId) -> View>) {
        self.titles.borrow_mut().insert(panel.kind_name(), title);
    }

    pub fn set_shepherd_source(&self, read: Rc<dyn Fn() -> Option<String>>, write: Rc<dyn Fn(Option<String>)>) {
        *self.shepherd_source.borrow_mut() = Some((read, write));
    }

    pub fn set_runner(&self, hook: RunnerHook) {
        *self.runner.borrow_mut() = Some(hook);
    }

    /// Show the runner actions, in place of any other menu. A question about
    /// an unsaved collection or an undo is answered first.
    pub fn show_runner(&self) {
        self.state.update(|state| {
            if !matches!(state.menu, Some(Menu::Unsaved | Menu::UndoConflict)) {
                state.menu = Some(Menu::Runner);
            }
        });
    }

    pub fn hide_runner(&self) {
        if self.runner_shown() {
            self.close_menu();
        }
    }

    pub fn runner_shown(&self) -> bool {
        self.state.with_untracked(|state| state.menu == Some(Menu::Runner))
    }

    pub fn set_navigate(&self, hook: NavigateHook) {
        *self.navigate.borrow_mut() = Some(hook);
    }

    /// Open the Navigate to menu for `item`: every view with a collection
    /// panel that lists it. Anything that shows an item's title can call this.
    pub fn open_navigate(&self, item: String) {
        self.state.update(|state| state.navigate = item);
        self.open_menu(Menu::NavigateTo);
    }

    /// The (view, slot, label) places that list `item`, this view's first.
    fn places_listing(&self, item: &str) -> Vec<(usize, SlotId, String)> {
        let Some(hook) = self.navigate.borrow().clone() else { return Vec::new() };
        let names = self.collections.borrow().clone().map(|list| list()).unwrap_or_default();
        let views = self.state.with_untracked(|s| s.views.clone());
        let current = views.current_index();
        let mut order: Vec<usize> = (0..views.len()).collect();
        order.sort_by_key(|i| *i != current);
        let mut out = Vec::new();
        for (index, name) in order.into_iter().filter_map(|i| Some((i, views.names().nth(i)?))) {
            let Some(layout) = views.layout_at(index) else { continue };
            let mut seen = Vec::new();
            for slot in layout.slots() {
                let Some(Panel::Collection(id)) = layout.panel(slot) else { continue };
                if seen.contains(id) || !(hook.lists)(id, item) {
                    continue;
                }
                seen.push(id.clone());
                let collection = names.iter().find(|(own, _)| own == id).map_or(id.as_str(), |(_, name)| name.as_str());
                let here = if index == current { " (this view)" } else { "" };
                out.push((index, slot, format!("{name}{here} · {collection}")));
            }
        }
        out
    }

    /// Show view `index` with `item` selected in the collection panel in
    /// `slot`. The floating panel closes: you asked to go to the view.
    fn navigate_to(&self, index: usize, slot: SlotId, item: String) {
        let go: Rc<dyn Fn(&Shell)> = Rc::new(move |s: &Shell| {
            s.close_menu();
            s.close_float();
            if s.state.with_untracked(|state| state.views.current_index()) != index {
                s.switch_view_now(index);
                // The view being entered may still hold a floating panel of its own.
                s.close_float();
            }
            s.focus(slot);
            let hook = s.navigate.borrow().clone();
            if let Some(hook) = hook {
                (hook.select)(slot, &item);
            }
        });
        // Leaving a view closes its panels: an `<unsaved>` collection asks first.
        let leaving = index != self.state.with_untracked(|state| state.views.current_index());
        let slots: Vec<SlotId> = if leaving { self.layout().slots().collect() } else { Vec::new() };
        self.guarded(slots, go);
    }

    pub fn set_collections(&self, list: Rc<dyn Fn() -> Vec<(String, String)>>) {
        *self.collections.borrow_mut() = Some(list);
    }

    pub fn set_collection_ops(&self, ops: CollectionOps) {
        *self.collection_ops.borrow_mut() = Some(ops);
    }

    /// The saved collection `slot` shows, by id.
    fn shown_collection(&self, slot: SlotId) -> Option<String> {
        match self.layout().panel(slot) {
            Some(Panel::Collection(id)) => Some(id.clone()),
            _ => None,
        }
    }

    /// New collection in the focused slot (Set Panel menu, palette).
    pub fn new_collection(&self) {
        let ops = self.collection_ops.borrow().clone();
        match ops {
            Some(ops) => (ops.new_collection)(self.layout().focus()),
            None => { self.state.update(|s| s.error = "This window has no collections to start.".into()); }
        }
    }

    /// Open the saved collection `id` in the focused slot.
    pub fn open_collection(&self, id: &str) {
        let ops = self.collection_ops.borrow().clone();
        match ops {
            Some(ops) => (ops.open_collection)(self.layout().focus(), id),
            None => { self.state.update(|s| s.error = "This window has no collections to open.".into()); }
        }
    }

    /// The slot a new panel opened from `source` goes in, leaving `source` as
    /// it is: the next slot after it with no panel, else a new one split to
    /// its right. One undo step. Never replaces a panel.
    pub fn slot_beside(&self, source: SlotId) -> Option<SlotId> {
        let found = std::cell::Cell::new(None);
        self.changed(|layout| {
            let order: Vec<SlotId> = layout.slots().collect();
            let start = order.iter().position(|slot| *slot == source).unwrap_or(0);
            let empty = (1..=order.len())
                .map(|step| order[(start + step) % order.len()])
                .find(|slot| *slot != source && layout.panel(*slot).is_none());
            match empty {
                Some(slot) => {
                    found.set(Some(slot));
                    layout.set_focus(slot);
                }
                None => {
                    layout.set_focus(source);
                    found.set(Some(layout.split(Axis::Horizontal)));
                }
            }
            true
        });
        found.get()
    }

    /// Create from selection: the marked items of the focused collection
    /// panel (else the one last used) as a manual list in another slot (the
    /// next empty one, else a new one); the source panel stays as it was.
    pub fn create_from_selection(&self) {
        let ops = self.collection_ops.borrow().clone();
        let focus = self.layout().focus();
        match ops {
            Some(ops) => {
                let slot = if matches!(self.layout().panel(focus), Some(Panel::Collection(_))) { Some(focus) } else { (ops.active)() };
                match slot {
                    Some(slot) => (ops.from_selection)(slot),
                    None => { self.state.update(|s| s.error = "Focus a collection panel with marked items first.".into()); }
                }
            }
            None => { self.state.update(|s| s.error = "This window has no collections.".into()); }
        }
    }

    /// Run `then` once every `<unsaved>` collection in `closing` is saved or
    /// discarded: at once when there is none, never when the user cancels.
    pub fn guarded(&self, closing: Vec<SlotId>, then: Rc<dyn Fn(&Shell)>) {
        let ops = self.collection_ops.borrow().clone();
        let queue: Vec<SlotId> = match &ops {
            Some(ops) => closing.iter().copied().filter(|slot| (ops.unsaved)(*slot, &closing)).collect(),
            None => Vec::new(),
        };
        if queue.is_empty() {
            then(self);
            return;
        }
        *self.guard.borrow_mut() = Some(Guard { queue, then });
        self.name_text.set(String::new());
        self.name_error.set(String::new());
        self.state.update(|state| {
            state.menu = Some(Menu::Unsaved);
            state.menu_index = 0;
        });
    }

    /// The answer to Save (0), Discard (1) or Cancel (2).
    fn unsaved_choice(&self, choice: usize) {
        let Some(ops) = self.collection_ops.borrow().clone() else { return };
        let Some(slot) = self.guard.borrow().as_ref().and_then(|guard| guard.queue.first().copied()) else {
            self.close_menu();
            return;
        };
        match choice {
            0 => {
                let name = self.name_text.with_untracked(|name| name.trim().to_string());
                match (ops.save)(slot, &name) {
                    Err(why) => {
                        self.name_error.set(why);
                    }
                    Ok(mut answer) => match answer.try_recv() {
                        Ok(result) => self.saved_unsaved(result),
                        Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                            self.saved_unsaved(Err("The save worker stopped.".into()));
                        }
                        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                            let shell = self.clone();
                            self.tasks.spawn(async move {
                                let result = answer.await.unwrap_or_else(|_| Err("The save worker stopped.".into()));
                                shell.saved_unsaved(result);
                            });
                        }
                    },
                }
            }
            1 => {
                (ops.discard)(slot);
                self.next_unsaved();
            }
            _ => {
                *self.guard.borrow_mut() = None;
                self.close_menu();
            }
        }
    }

    /// The write of the collection just named came back.
    fn saved_unsaved(&self, result: Result<(), String>) {
        match result {
            Ok(()) => self.next_unsaved(),
            Err(why) => {
                // Not saved, so nothing is closed; the panel shows it with Retry.
                *self.guard.borrow_mut() = None;
                self.state.update(|s| {
                    s.menu = None;
                    s.error = format!("Could not save the collection. {why}");
                });
            }
        }
    }

    /// The next `<unsaved>` collection to ask about, else go on.
    fn next_unsaved(&self) {
        let more = {
            let mut guard = self.guard.borrow_mut();
            match guard.as_mut() {
                Some(guard) => {
                    guard.queue.remove(0);
                    !guard.queue.is_empty()
                }
                None => return,
            }
        };
        self.name_text.set(String::new());
        self.name_error.set(String::new());
        if more {
            self.state.update(|s| s.menu_index = 0);
            return;
        }
        let guard = self.guard.borrow_mut().take();
        self.close_menu();
        if let Some(guard) = guard {
            (guard.then)(self);
        }
    }

    /// The Save, Discard, Cancel question.
    fn unsaved_dialog(&self) -> View {
        let t = theme::theme();
        let shell = self.clone();
        let slot = self.guard.borrow().as_ref().and_then(|guard| guard.queue.first().copied());
        let layout = self.layout();
        let panel = slot.and_then(|slot| layout.panel_name(slot)).unwrap_or_else(|| "this panel".into());
        let error = self.name_error.clone();
        let mut list = column()
            .id("unsaved-dialog")
            .w(340.)
            .p(12.)
            .gap(6.)
            .child(text("Unsaved collection").text_size(theme::TEXT_MD).font_weight(600))
            .child(
                text(format!("The collection in {panel} has no name yet. Save it to keep it, or discard it."))
                    .id("unsaved-detail")
                    .text_size(theme::TEXT_SM)
                    .text_wrap(true)
                    .text_color(rgba(t.text_secondary)),
            )
            .child(
                text_input("Collection name", self.name_text.clone())
                    .id("unsaved-name")
                    .accessible_label("Collection name")
                    .w_full()
                    .h(30.)
                    .px(8.)
                    .border(1.)
                    .border_color(rgba(t.accent))
                    .rounded(theme::RADIUS_SM)
                    .on_mount(|node| {
                        node.focus();
                    }),
            )
            .child(switch(move || error.get(), move |why, _| {
                if why.is_empty() {
                    text("↑ ↓ choose · Enter · Esc cancels").px(2.).text_size(theme::TEXT_XS).text_color(rgba(t.text_tertiary))
                } else {
                    text(why).id("unsaved-error").px(2.).text_size(theme::TEXT_XS).text_color(rgba(t.danger))
                }
            }));
        for (i, (label, id)) in [("Save", "unsaved-save"), ("Discard", "unsaved-discard"), ("Cancel", "unsaved-cancel")].into_iter().enumerate() {
            let shell = shell.clone();
            let item = menu_item(label).id(id).accessible_label(label).on_click(move || shell.unsaved_choice(i));
            list = list.child(self.highlighted(item, i, t.hover));
        }
        column()
            .absolute()
            .top(0.)
            .left(0.)
            .right(0.)
            .bottom(0.)
            .items_center()
            .justify_center()
            .bg(rgba(t.backdrop))
            .child(
                column()
                    .relative()
                    .rounded(theme::RADIUS_LG)
                    .border(1.)
                    .border_color(rgba(t.border_strong))
                    .bg(rgba(t.menu))
                    .child(list),
            )
    }

    pub fn set_notices(&self, hook: NoticesHook) {
        *self.notices.borrow_mut() = Some(hook);
    }

    pub fn set_reveal_links(&self, reveal: Rc<dyn Fn(&str)>) {
        *self.reveal_links.borrow_mut() = Some(reveal);
    }

    pub fn set_status(&self, counts: Rc<dyn Fn() -> Vec<(String, CountTarget)>>) {
        *self.status.borrow_mut() = Some(counts);
    }

    pub fn set_log(&self, log: Rc<dyn Fn() -> (String, Tone)>) {
        *self.log.borrow_mut() = Some(log);
    }

    /// What the status bar's way into the log does while no slot shows it.
    pub fn set_log_window(&self, open: Rc<dyn Fn()>) {
        *self.log_window.borrow_mut() = Some(open);
    }

    /// Go to the log: the slot that shows it, else its own window (REQ-LOG-01).
    pub fn open_log(&self) {
        if let Some(slot) = slot_of(&self.layout(), &Panel::Log) {
            self.focus(slot);
            return;
        }
        let open = self.log_window.borrow().clone();
        match open {
            Some(open) => open(),
            None => self.toast("This build cannot open another window.".into()),
        }
    }

    pub fn delete_view(&self) {
        let slots: Vec<SlotId> = self.layout().slots().collect();
        self.guarded(slots, Rc::new(|s: &Shell| s.delete_view_now()));
    }

    fn delete_view_now(&self) {
        self.state.update(|state| {
            state.menu = None;
            match state.views.delete() {
                Ok(true) => state.history = History::new(),
                Ok(false) => state.error = "The last view cannot be deleted.".into(),
                Err(error) => state.error = format!("Could not save the view: {error}"),
            }
        });
    }

    /// Settings › Keyboard shortcuts: wait for the next combination.
    pub fn start_recording(&self) {
        self.state.update(|state| state.recording = Some(String::new()));
    }

    /// The keys pressed while recording: Esc cancels, a modifier alone waits,
    /// anything else is set or refused with the reason.
    fn record_key(&self, key: &Key, modifiers: Modifiers) -> bool {
        match key {
            Key::Escape => {
                self.state.update(|state| state.recording = None);
            }
            Key::Character(c) => {
                match crate::appearance::Shortcut::record(c, modifiers.primary_shortcut(), modifiers.alt, modifiers.shift) {
                    Ok(shortcut) => {
                        self.state.update(|state| state.recording = None);
                        self.set_appearance(|a| a.follow_key = shortcut);
                    }
                    Err(refused) => {
                        self.state.update(|state| state.recording = Some(refused));
                    }
                }
            }
            _ => {}
        }
        true
    }

    /// Give every key to `hook` first until it is cleared (a shortcut being recorded).
    pub fn set_key_hook(&self, hook: Option<Rc<dyn Fn(&Key, Modifiers) -> bool>>) {
        *self.key_hook.borrow_mut() = hook;
    }

    /// Keys of the shell. True when handled.
    pub fn key(&self, key: &Key, modifiers: Modifiers) -> bool {
        let hook = self.key_hook.borrow().clone();
        if let Some(hook) = hook
            && hook(key, modifiers)
        {
            return true;
        }
        let primary = modifiers.primary_shortcut();
        if self.state.with_untracked(|state| state.recording.is_some()) {
            return self.record_key(key, modifiers);
        }
        if let Key::Character(c) = key
            && self.state.with_untracked(|s| s.appearance.follow_key).matches(c, primary, modifiers.alt, modifiers.shift)
        {
            self.open_follow();
            return true;
        }
        if matches!(key, Key::Function(1)) && modifiers.shift && !primary && !modifiers.alt {
            self.keep_keys();
            return true;
        }
        if matches!(key, Key::Function(1)) && !primary && !modifiers.alt {
            self.toggle_keys_peek();
            return true;
        }
        if !primary
            && !modifiers.alt
            && self.state.with_untracked(|state| state.menu == Some(Menu::Follow))
            && self.follow_key(key)
        {
            return true;
        }
        if self.state.with_untracked(|state| state.menu == Some(Menu::UndoConflict)) {
            let count = self.undo_conflict.borrow().as_ref().map_or(1, |p| p.conflict.choices.len() + 1);
            match key {
                Key::ArrowDown | Key::ArrowUp => {
                    let down = *key == Key::ArrowDown;
                    self.state.update(|s| s.menu_index = if down { (s.menu_index + 1) % count } else { (s.menu_index + count - 1) % count });
                }
                Key::Enter => self.conflict_choice(self.state.with_untracked(|s| s.menu_index)),
                Key::Escape => self.conflict_choice(count - 1),
                Key::Character(c) if !primary && !modifiers.alt => {
                    if let Some(n) = c.parse::<usize>().ok().filter(|n| (1..count).contains(n)) {
                        self.conflict_choice(n - 1);
                    }
                }
                _ => {}
            }
            // The prompt owns the keyboard: nothing else (⌘Z again) reaches the window.
            return true;
        }
        if self.runner_shown() && !primary && !modifiers.alt {
            let hook = self.runner.borrow().clone();
            if let Some(hook) = hook {
                (hook.key)(key);
                return true;
            }
        }
        if self.state.with_untracked(|state| state.menu == Some(Menu::Unsaved)) {
            match key {
                Key::ArrowDown | Key::ArrowUp => {
                    let down = *key == Key::ArrowDown;
                    self.state.update(|s| s.menu_index = if down { (s.menu_index + 1) % 3 } else { (s.menu_index + 2) % 3 });
                }
                Key::Enter => self.unsaved_choice(self.state.with_untracked(|s| s.menu_index)),
                Key::Escape => self.unsaved_choice(2),
                _ => {}
            }
            // Typing goes to the name field; everything else is the dialog's.
            return matches!(key, Key::ArrowDown | Key::ArrowUp | Key::Enter | Key::Escape);
        }
        if let Some(Menu::NameView(rename)) = self.state.with_untracked(|state| state.menu) {
            match key {
                Key::Enter => {
                    self.commit_name(rename);
                    return true;
                }
                Key::Escape => {
                    self.close_menu();
                    return true;
                }
                _ => {}
            }
        }
        if !primary
            && !modifiers.alt
            && self.state.with_untracked(|state| {
                matches!(state.menu, Some(Menu::Views | Menu::Layout | Menu::SetPanel | Menu::PanelActions(_) | Menu::Resize | Menu::Source(_) | Menu::OpenCollection | Menu::NavigateTo))
            })
            && self.menu_key(key)
        {
            return true;
        }
        if matches!(key, Key::Enter)
            && !primary
            && !modifiers.alt
            && !modifiers.shift
            && self.state.with_untracked(|state| {
                let layout = state.views.layout();
                state.menu.is_none() && !state.settings && layout.float().is_none() && layout.panel(layout.focus()).is_none()
            })
        {
            self.open_menu(Menu::SetPanel);
            return true;
        }
        let arrow = match key {
            Key::ArrowLeft => Some(Dir::Left),
            Key::ArrowRight => Some(Dir::Right),
            Key::ArrowUp => Some(Dir::Up),
            Key::ArrowDown => Some(Dir::Down),
            _ => None,
        };
        if primary && modifiers.alt {
            if let Some(dir) = arrow {
                if modifiers.shift {
                    self.change(|layout| layout.push_edge(dir, PUSH_STEP));
                } else {
                    self.state.update(|state| {
                        let mut layout = state.views.layout().clone();
                        if layout.focus_dir(dir)
                            && let Err(error) = state.views.update(layout)
                        {
                            state.error = format!("Could not save the view: {error}");
                        }
                    });
                }
                return true;
            }
            if let Key::Character(c) = key {
                match c.to_ascii_lowercase().as_str() {
                    "l" => self.open_menu(Menu::Layout),
                    "v" => self.open_menu(Menu::Views),
                    _ => return false,
                }
                return true;
            }
        }
        if primary && let Key::Character(c) = key {
            if c == "," {
                let open = self.state.with_untracked(|state| state.settings);
                self.set_settings(!open);
                return true;
            }
            match c.to_ascii_lowercase().as_str() {
                "z" if modifiers.shift => self.redo(),
                "z" => self.undo(),
                "p" => self.open_menu(Menu::SetPanel),
                _ => return false,
            }
            return true;
        }
        if matches!(key, Key::Escape) && self.state.with_untracked(|state| state.menu.is_some()) {
            self.close_menu();
            return true;
        }
        if matches!(key, Key::Escape)
            && !self.state.with_untracked(|state| state.settings)
            && self.state.with_untracked(|state| state.views.layout().float().is_some())
        {
            self.close_float();
            return true;
        }
        if matches!(key, Key::Escape) && self.state.with_untracked(|state| state.settings) {
            self.set_settings(false);
            return true;
        }
        false
    }

    /// The window chrome around the slot area: title bar, the slots, menus, error.
    pub fn view(&self, hosted: Vec<Hosted>, search: impl Fn() + 'static) -> View {
        let held: Rc<std::cell::RefCell<Vec<Key>>> = Default::default();
        let shell = self.clone();
        let bounds = self.area.clone();
        // The window's root, for asking what kind of node a key is typed in.
        let root: Rc<std::cell::RefCell<Option<NodeHandle>>> = Default::default();
        let mounted = root.clone();
        let mut area = overlay().grow().min_w(0.).min_h(0.).relative().on_mount(move |node| {
            *bounds.borrow_mut() = node.observe_bounds();
        });
        let mut hosted = hosted;
        // The Keys slot is the shell's own panel; each slot lists the keys of
        // the panel that had focus.
        if !hosted.iter().any(|host| host.panel == Panel::Keys) {
            let keys = self.clone();
            hosted.push(Hosted {
                panel: Panel::Keys,
                title: "Keys".into(),
                body: Body::PerSlot(Rc::new(move |slot| keys.keys_slot_body(slot))),
            });
        }
        for host in hosted {
            if let Body::PerSlot(make) = &host.body {
                self.float_body.borrow_mut().insert(host.panel.kind_name(), make.clone());
            }
            area = area.child(self.slot_host(host));
        }
        area = area
            .child(self.empty_slots())
            .child(self.dividers())
            .child(self.float_layer())
            .child(self.menus())
            .child(self.toast_view());
        column()
            .takes_unfocused_keys()
            .on_mount(move |node| *mounted.borrow_mut() = Some(node))
            .w_full()
            .h_full()
            .reactive_style({
                let shell = self.clone();
                move || {
                    let t = shell.tk();
                    Styles::new().bg(rgba(t.window)).text_color(rgba(t.text_primary))
                }
            })
            .text_size(theme::TEXT_MD)
            .on_event(move |event: &mut EventContext| {
                if event.phase == EventPhase::Bubble {
                    return;
                }
                // A key the shell handled is the shell's until released: its
                // release never reaches a panel (which may act on a release).
                match &event.event {
                    InputEvent::PointerDown { .. } if root.borrow().as_ref().is_some_and(|root| shell.dismiss_menu(root, event.target)) => {}
                    // A text box, and a surface with its own undo (the workflow graph), keep ⌘Z.
                    InputEvent::KeyDown { key: Key::Character(c), modifiers, .. }
                        if modifiers.primary_shortcut()
                            && (c.eq_ignore_ascii_case("z") || c.eq_ignore_ascii_case("y"))
                            && (crate::undo_scope::owns(event.target)
                                || root.borrow().as_ref().is_some_and(|root| crate::text_box::is_text(root, event.target))) =>
                    {
                        return;
                    }
                    InputEvent::KeyDown { key: Key::Escape, .. } if crate::undo_scope::owns_escape(event.target) => {
                        return;
                    }
                    // Held down, ⌘Z does not queue steps to run after it is let go.
                    InputEvent::KeyDown { key: Key::Character(c), modifiers, repeat: true }
                        if modifiers.primary_shortcut() && c.eq_ignore_ascii_case("z") && shell.data_busy.borrow().is_some() => {}
                    InputEvent::KeyDown { key, modifiers, repeat: _ } if shell.key(key, *modifiers) => {
                        held.borrow_mut().push(key.clone());
                    }
                    InputEvent::KeyUp { key, .. } if held.borrow().contains(key) => {
                        held.borrow_mut().retain(|k| k != key);
                    }
                    _ => return,
                }
                event.prevent_default();
                event.stop_propagation();
            })
            .child(self.title_bar(search))
            .child(overlay().grow().min_h(0.).child(area.p(8.)).child(self.settings_page()))
            .child(self.error_bar())
            .child(self.status_bar())
    }

    fn status_bar(&self) -> View {
        let Some(counts) = self.status.borrow().clone() else { return column() };
        let shell = self.clone();
        let notices = self.notices.borrow().clone();
        let unread = notices.as_ref().map(|hook| hook.unread.clone());
        let state = self.state.clone();
        let log = self.log_link();
        let counts = switch(
            move || {
                let counts = counts();
                // A count whose panel a slot shows is drawn bold, and clicking it goes there.
                let docked: Vec<bool> = state.with(|s| {
                    let layout = s.views.layout();
                    counts.iter().map(|(_, target)| matches!(target, CountTarget::Panel(panel) if slot_of(layout, panel).is_some())).collect()
                });
                (counts, docked, unread.as_ref().map(|unread| unread()))
            },
            move |(counts, docked, unread), _| {
            // Counts are plain links (`visual-language.md`): no fill, underlined on hover.
            let mut bar = row().id("status-bar").grow().h(24.).pl(10.).gap(14.).items_center();
            for (index, (label, target)) in counts.into_iter().enumerate() {
                let open = shell.clone();
                let weight = if docked.get(index).copied().unwrap_or(false) { 600 } else { 400 };
                bar = bar.child(
                    button()
                        .id(format!("status-count-{index}"))
                        .accessible_label(label.clone())
                        .focusable(false)
                        .h(20.)
                        .px(0.)
                        .bg(rgba(0))
                        .hover(|style| style.bg(rgba(0)).text_underline(true))
                        .reactive_style(|| Styles::new().text_color(rgba(theme::theme().accent)))
                        .child(text(label).text_size(theme::TEXT_SM).font_weight(weight))
                        .on_click(move || open.open_count(&target)),
                );
            }
            bar = bar.child(div().grow());
            if let Some(unread) = unread {
                let open = shell.clone();
                let label = match unread {
                    0 => "Notifications".to_string(),
                    1 => "1 unread notification".to_string(),
                    n => format!("{n} unread notifications"),
                };
                bar = bar.child(
                    button()
                        .id("status-notices")
                        .accessible_label(label.clone())
                        .focusable(false)
                        .h(20.)
                        .px(0.)
                        .bg(rgba(0))
                        .hover(|style| style.bg(rgba(0)).text_underline(true))
                        .reactive_style(move || {
                            let t = theme::theme();
                            Styles::new().text_color(rgba(if unread > 0 { t.accent } else { t.text_tertiary }))
                        })
                        .child(text(label).text_size(theme::TEXT_SM))
                        .on_click(move || open.open_menu(Menu::Notices)),
                );
            }
            bar
            },
        );
        row().w_full().h(24.).pr(10.).gap(14.).items_center().child(counts).child(log)
    }

    /// The way into the log, at the right end: what is new there (REQ-LOG-01).
    fn log_link(&self) -> View {
        let Some(log) = self.log.borrow().clone() else { return div() };
        let (shell, state) = (self.clone(), self.state.clone());
        switch(
            move || (log(), state.with(|s| slot_of(s.views.layout(), &Panel::Log).is_some())),
            move |((label, tone), docked), _| {
                let open = shell.clone();
                button()
                    .id("status-log")
                    .accessible_label(match tone {
                        Tone::Quiet => label.clone(),
                        _ => format!("New in the log: {label}"),
                    })
                    .focusable(false)
                    .h(20.)
                    .px(0.)
                    .bg(rgba(0))
                    .hover(|style| style.bg(rgba(0)).text_underline(true))
                    .reactive_style(move || {
                        let t = theme::theme();
                        Styles::new().text_color(rgba(match tone {
                            Tone::Quiet => t.text_tertiary,
                            Tone::Warning => t.warning,
                            Tone::Danger => t.danger,
                        }))
                    })
                    .child(text(label).text_size(theme::TEXT_SM).font_weight(if docked { 600 } else { 400 }))
                    .on_click(move || open.open_log())
            },
        )
    }

    /// The title bar (`Window`): the view picker and the Layout menu on the left;
    /// Search tod, Settings (a gear) and the keys on the right. Shortcuts show
    /// on hover, so the bar stays quiet.
    fn title_bar(&self, search: impl Fn() + 'static) -> View {
        let settings = self.clone();
        let picker = self.clone();
        let layout_menu = self.clone();
        let keys = self.clone();
        let state = self.state.clone();
        let search: Rc<dyn Fn()> = Rc::new(search);
        let driving = self.driving.clone();
        let tint = self.clone();
        row()
            .id("title-bar")
            .h(theme::TITLEBAR_HEIGHT)
            .w_full()
            .px(12.)
            .gap(6.)
            .items_center()
            // While an agent drives, the whole bar is tinted (the user's cue
            // not to touch the window; the first input they make takes it back).
            .reactive_style(move || {
                if driving.get() {
                    Styles::new().bg(rgba(tint.tk().accent_wash))
                } else {
                    Styles::new().bg(rgba(0))
                }
            })
            .child(tip(self, "Views  ⌘⌥V", {
                let shell = self.clone();
                move || {
                    let picker = picker.clone();
                    let state = state.clone();
                    ghost_button(&shell)
                        .id("view-picker")
                        .accessible_label("View picker")
                        .gap(4.)
                        .child(switch(move || state.with(|s| s.views.current_name().to_string()), |name, _| {
                            text(name).text_size(theme::TEXT_MD).font_weight(500)
                        }))
                        .child(icon("alt-arrow-down", 14.))
                        .on_click(move || picker.open_menu(Menu::Views))
                }
            }))
            .child(tip(self, "Layout  ⌘⌥L", {
                let shell = self.clone();
                move || {
                    let layout_menu = layout_menu.clone();
                    icon_button(&shell, "split-columns", "Layout")
                        .id("layout-menu")
                        .on_click(move || layout_menu.open_menu(Menu::Layout))
                }
            }))
            .child(div().grow())
            .child(driving_badge(self))
            .children(read_only_badge(self))
            .child(tip(self, if cfg!(target_os = "macos") { "Search tod  ⌘K" } else { "Search tod  Ctrl+K" }, {
                let shell = self.clone();
                move || {
                    let search = search.clone();
                    icon_button(&shell, "magnifer", "Search tod")
                        .id("open-palette")
                        .on_click(move || search())
                }
            }))
            .child(tip(self, if cfg!(target_os = "macos") { "Settings  ⌘," } else { "Settings  Ctrl+," }, {
                let shell = self.clone();
                move || {
                    let settings = settings.clone();
                    icon_button(&shell, "settings", "Settings")
                        .id("open-settings")
                        .on_click(move || settings.set_settings(true))
                }
            }))
            .child(tip(self, "Keys  F1", {
                let shell = self.clone();
                move || {
                    let keys = keys.clone();
                    icon_button(&shell, "keyboard", "Keys")
                        .id("open-keys")
                        .on_click(move || keys.toggle_keys_peek())
                }
            }))
    }

    /// One hosted panel: mounted once, or once for each slot that holds it.
    fn slot_host(&self, host: Hosted) -> View {
        let Hosted { panel, title, body } = host;
        match body {
            Body::Once(body) => {
                let held = panel.clone();
                let id = format!("slot-{}", panel.kind_name().to_lowercase());
                self.frame(Rc::new(move |layout: &Layout| slot_of(layout, &held)), panel, id, Some(title), body)
            }
            Body::PerSlot(make) => {
                let state = self.state.clone();
                let held = panel.clone();
                let shell = self.clone();
                let slots = keyed(
                    move || {
                        state.with(|s| {
                            let layout = s.views.layout();
                            layout.slots().filter(|slot| layout.panel(*slot).map(Panel::kind_name) == Some(held.kind_name())).collect::<Vec<_>>()
                        })
                    },
                    move |slot, _| {
                        let held = panel.clone();
                        let id = format!("slot-{}-{slot}", panel.kind_name().to_lowercase());
                        shell.frame(
                            Rc::new(move |layout: &Layout| (layout.panel(slot).map(Panel::kind_name) == Some(held.kind_name())).then_some(slot)),
                            panel.clone(),
                            id,
                            None,
                            make(slot),
                        )
                    },
                );
                slots.absolute().top(0.).left(0.).right(0.).bottom(0.).pointer_events(false)
            }
        }
    }

    /// A panel in its slot: title bar (with the pin where the panel has one), the
    /// body, and the focus edge. `locate` says which slot it is in now.
    fn frame(
        &self,
        locate: PanelSlot,
        panel: Panel,
        id: String,
        title: Option<String>,
        body: View,
    ) -> View {
        let rect_shell = self.clone();
        let click_shell = self.clone();
        let rect_locate = locate.clone();
        let click_locate = locate.clone();
        let kind = panel.kind_name();
        let tab = self.panel_tab(&panel, format!("{id}-set-panel"), locate.clone(), panel != Panel::Keys);
        let own = self.titles.borrow().get(kind).cloned();
        let title_view = match (own, title) {
            (Some(own), _) => {
                let state = self.state.clone();
                let locate = locate.clone();
                switch_or_none(
                    move || state.with(|s| locate(s.views.layout())),
                    move |slot, _| slot.map(|slot| own(slot).px(4.).min_w(0.).grow()),
                )
            }
            (None, title) => match title {
            Some(title) => text(title).px(10.).text_size(theme::TEXT_MD),
            None => {
                let state = self.state.clone();
                let locate = locate.clone();
                switch(
                    move || {
                        state.with(|s| {
                            let layout = s.views.layout();
                            locate(layout).and_then(|slot| layout.panel_name(slot)).unwrap_or_default()
                        })
                    },
                    |name, _| text(name).px(10.).text_size(theme::TEXT_MD),
                )
            }
            },
        };
        let pin = (matches!(panel, Panel::Inspector | Panel::Conversation) && self.shown_of.is_some())
            .then(|| self.pin(locate.clone()));
        let frame = column()
            .id(id)
            // The layer slots lie on lets the pointer through, and so would a
            // menu opened in one: a press on its item would only close it.
            .pointer_events(true)
            .absolute()
            .overflow_hidden()
            .rounded(theme::RADIUS_XL)
            .border(1.)
            .reactive_style(move || {
                let state = rect_shell.state.get();
                let layout = state.views.layout();
                let Some(slot) = rect_locate(layout) else {
                    return Styles::new().hidden();
                };
                let t = state.appearance.theme.tokens();
                let focused = slot == layout.focus();
                // The slot the Follow menu highlights is outlined.
                // So is the slot whose name the pointer is over in a title bar.
                let highlighted = (state.menu == Some(Menu::Follow)
                    && rect_shell
                        .follow_entries(layout, layout.focus())
                        .get(state.menu_index)
                        .is_some_and(|(_, follow)| *follow == Follow::Slot(slot)))
                    || state.hover_slot == Some(slot);
                place(layout.rects()[&slot]).bg(rgba(t.surface_base)).border_color(rgba(if highlighted {
                    t.accent
                } else if focused && state.active {
                    t.focus_edge
                } else if focused {
                    t.border_strong
                } else {
                    t.border
                }))
            })
            .on_event(move |event: &mut EventContext| {
                if event.phase != EventPhase::Bubble && matches!(event.event, InputEvent::PointerDown { .. }) {
                    let layout = click_shell.layout();
                    if let Some(slot) = click_locate(&layout) {
                        click_shell.focus(slot);
                    }
                }
            })
            .child(
                row()
                    .h(theme::SLOT_TITLE_HEIGHT)
                    .w_full()
                    .items_center()
                    .child(tab)
                    .child(title_view)
                    .child(div().grow())
                    .children(pin),
            )
            .child(div().grow().min_h(0.).child(body));
        self.exportable_panel(locate, frame)
    }

    fn panel_tab(&self, panel: &Panel, id: String, locate: PanelSlot, replaceable: bool) -> View {
        let shell = self.clone();
        let kind = panel.kind_name();
        let glyph = panel.icon_name();
        let label = if replaceable {
            format!("{kind}\nChange panel  {SET_PANEL_KEYS}")
        } else {
            kind.to_string()
        };
        tip(self, label, move || {
            let (style, open, locate) = (shell.clone(), shell.clone(), locate.clone());
            button()
                .id(id.clone())
                .accessible_label(if replaceable { format!("{kind}, change panel") } else { format!("{kind}, panel actions") })
                .focusable(false)
                .w(32.)
                .h_full()
                .px(0.)
                .items_center()
                .justify_center()
                .bg(rgba(0))
                .hover(|style| style.bg(rgba(theme::theme().hover)))
                .reactive_style(move || Styles::new().text_color(rgba(style.tk().text_secondary)))
                .child(icon(glyph, 16.))
                .on_click(move || {
                    if let Some(slot) = locate(&open.layout()) {
                        if replaceable {
                            open.focus(slot);
                            open.open_menu(Menu::SetPanel);
                        } else {
                            open.open_menu(Menu::PanelActions(slot));
                        }
                    }
                })
        })
    }

    /// The pin: what the slot follows. Outline for a panel, filled for one item.
    fn pin(&self, locate: Rc<dyn Fn(&Layout) -> Option<SlotId>>) -> View {
        let state = self.state.clone();
        let label_locate = locate.clone();
        let click = self.clone();
        let id_locate = locate.clone();
        let id = self.state.with_untracked(|s| id_locate(s.views.layout())).map(|slot| format!("pin-{slot}"));
        // The mockup's pin: grey while it follows any panel, accent once it is
        // tied to a panel or held on one item. What it follows is its label.
        let follows = move || {
            state.with(|s| {
                let layout = s.views.layout();
                let Some(slot) = label_locate(layout) else { return (String::new(), false) };
                match layout.follow(slot) {
                    Follow::Any => ("Follows any panel".to_string(), false),
                    Follow::Slot(target) => (format!("Follows {}", layout.panel_name(target).unwrap_or_default()), true),
                    Follow::Item(_) => ("Holds this item".to_string(), true),
                }
            })
        };
        let follows = Rc::new(follows);
        let pin_delay = self.hover_delay();
        let (colour, label) = (follows.clone(), follows.clone());
        let (enter, hover_locate) = (click.clone(), locate.clone());
        let named = {
            let state = self.state.clone();
            let viewport = self.viewport.clone();
            let locate = locate.clone();
            move || {
                state.with(|s| {
                    let layout = s.views.layout();
                    let slot = locate(layout)?;
                    let Follow::Slot(target) = layout.follow(slot) else { return None };
                    let width = layout.rect(slot)?.w * (viewport.with(|v| v.0) - 16.);
                    (width >= NAME_ROOM).then(|| layout.panel_name(target)).flatten()
                })
            }
        };
        let mut pin = button()
            .min_w(theme::CONTROL_HEIGHT_SM + 2.)
            .overflow_hidden()
            .h(theme::CONTROL_HEIGHT_SM + 2.)
            .px(5.)
            .gap(4.)
            .rounded(theme::RADIUS_MD)
            .items_center()
            .justify_center()
            .bg(rgba(0))
            .hover(|style| style.bg(rgba(theme::theme().hover)))
            .accessible_label("What this panel follows")
            .reactive_style(move || {
                let tied = colour().1;
                Styles::new().text_color(if tied { zgx::theme::tok::ACCENT } else { zgx::theme::tok::TEXT_SECONDARY })
            })
            .child(icon("pin", 14.))
            // Pin outline and the panel's name; in a narrow slot the name is
            // left out, and pointing at the pin outlines the panel instead.
            .child(switch(move || named(), |name, _| match name {
                // A name that does not fit ends in an ellipsis; the slot's edge never clips it.
                Some(name) => text(name)
                    .id("pin-name")
                    .min_w(0.)
                    .text_size(theme::TEXT_SM)
                    .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                None => text(String::new()).hidden(),
            }))
            .child(switch(move || label().0, |label, _| text(label).id("pin-follows").hidden()))
            .mr(6.)
            .on_event(move |event: &mut EventContext| {
                if event.phase == EventPhase::Capture {
                    return;
                }
                // Pointing at the panel's name outlines the slot it follows.
                let over = match event.event {
                    InputEvent::PointerEnter => true,
                    InputEvent::PointerLeave => false,
                    _ => return,
                };
                let layout = enter.layout();
                let target = hover_locate(&layout).and_then(|slot| match layout.follow(slot) {
                    Follow::Slot(target) => Some(target),
                    _ => None,
                });
                enter.state.update(|s| {
                    s.hover_slot = if over { target } else { None };
                });
            })
            .on_click(move || {
                if let Some(slot) = locate(&click.layout()) {
                    click.focus(slot);
                    click.open_follow();
                }
            });
        if let Some(id) = id {
            pin = pin.id(id);
        }
        // Last: `tooltip` wraps the button, so what follows it would style the wrapper.
        pin.tooltip(Tooltip::from("What this panel follows").delay(pin_delay))
    }

    /// The dividers between slots, each a strip to drag over the gutter.
    fn dividers(&self) -> View {
        let state = self.state.clone();
        let shell = self.clone();
        keyed(
            move || state.with(|s| s.views.layout().dividers().iter().map(|d| d.key()).collect::<Vec<_>>()),
            move |key: String, _| shell.divider(key),
        )
        .absolute()
        .top(0.)
        .left(0.)
        .right(0.)
        .bottom(0.)
        .pointer_events(false)
    }

    fn divider(&self, key: String) -> View {
        let place = self.clone();
        let line = self.clone();
        let events = self.clone();
        let (place_key, line_key, event_key) = (key.clone(), key.clone(), key.clone());
        let horizontal = move |layout: &Layout, key: &str| {
            layout.dividers().into_iter().find(|d| d.key() == key)
        };
        let vertical_axis = self.layout().dividers().into_iter().find(|d| d.key() == key).map(|d| d.axis == Axis::Vertical);
        let vertical = vertical_axis.unwrap_or(false);
        div()
            .id(format!("divider-{}", if key.is_empty() { "root" } else { &key }))
            .absolute()
            .pointer_events(true)
            .cursor(if vertical { Cursor::RowResize } else { Cursor::ColResize })
            .reactive_style(move || {
                let state = place.state.get();
                let Some(d) = horizontal(state.views.layout(), &place_key) else { return Styles::new().hidden() };
                let f = |v: f32| Length::Percent(v);
                match d.axis {
                    Axis::Horizontal => Styles::new()
                        .left(f(d.split.x + d.split.w * d.ratio))
                        .ml(-4.)
                        .w(8.)
                        .top(f(d.split.y))
                        .bottom(f(1. - d.split.y - d.split.h))
                        .my(4.),
                    Axis::Vertical => Styles::new()
                        .top(f(d.split.y + d.split.h * d.ratio))
                        .mt(-4.)
                        .h(8.)
                        .left(f(d.split.x))
                        .right(f(1. - d.split.x - d.split.w))
                        .mx(4.),
                }
            })
            .on_event(move |event: &mut EventContext| {
                if event.phase == EventPhase::Capture {
                    return;
                }
                match event.event.clone() {
                    InputEvent::PointerEnter => events.hover_divider(&event_key, true),
                    InputEvent::PointerLeave => events.hover_divider(&event_key, false),
                    InputEvent::PointerDown { button: zgx::input::PointerButton::Primary, .. } => {
                        events.begin_drag(&event_key);
                        event.capture_pointer();
                    }
                    InputEvent::PointerMove { x, y }
                        if events.state.with_untracked(|s| s.divider == Some((event_key.clone(), true))) =>
                    {
                        events.drag_to(&event_key, x, y);
                    }
                    InputEvent::PointerUp { button: zgx::input::PointerButton::Primary, .. } | InputEvent::PointerCancel
                        if events.state.with_untracked(|s| s.divider == Some((event_key.clone(), true))) =>
                    {
                        events.end_drag();
                        event.release_pointer();
                    }
                    _ => return,
                }
                event.prevent_default();
                event.stop_propagation();
            })
            .child(
                div()
                    .absolute()
                    .pointer_events(false)
                    .rounded(2.)
                    .apply(move |v| if vertical { v.top(3.).h(2.).left(8.).right(8.) } else { v.left(3.).w(2.).top(8.).bottom(8.) })
                    .reactive_style(move || {
                        let state = line.state.get();
                        let t = state.appearance.theme.tokens();
                        let colour = match &state.divider {
                            Some((held, true)) if *held == line_key => t.focus_edge,
                            Some((held, false)) if *held == line_key => t.border_strong,
                            _ => 0,
                        };
                        Styles::new().bg(rgba(colour))
                    }),
            )
    }

    /// The floating inspector over the slots, when one is open.
    /// The peek (`visual-language.md`: peek, then dock): its panel's own body
    /// over the slots, with dock and close at the right of its title bar.
    fn float_layer(&self) -> View {
        let state = self.state.clone();
        let shell = self.clone();
        switch_or_none(
            // The item is in the key: a new one is a fresh body, which takes focus again.
            move || state.with(|s| s.views.layout().float().map(|f| (f.slot, f.panel.clone(), f.item.clone()))),
            move |float, _| {
                let (slot, panel, _) = float?;
                let make = shell.float_body.borrow().get(panel.kind_name()).cloned()?;
                let close = shell.clone();
                let dock = shell.clone();
                let click = shell.clone();
                let style = shell.clone();
                let kind = panel.kind_name();
                let own = shell.titles.borrow().get(kind).cloned();
                let title = match own {
                    Some(own) => own(slot).px(4.).min_w(0.).grow(),
                    None => text(kind).px(10.).text_size(theme::TEXT_MD).grow(),
                };
                let id = if panel == Panel::Inspector { "float-inspector".to_string() } else { format!("peek-{}", kind.to_lowercase().replace(' ', "-")) };
                let locate: PanelSlot = Rc::new(move |layout| layout.float().filter(|f| f.slot == slot).map(|f| f.slot));
                let tab = shell.panel_tab(&panel, format!("{id}-panel-actions"), locate.clone(), false);
                let frame = column()
                    .id(id)
                    .absolute()
                    .overflow_hidden()
                    .rounded(theme::RADIUS_XL)
                    .border(1.)
                    .reactive_style(move || {
                        let state = style.state.get();
                        let layout = state.views.layout();
                        let Some(rect) = layout.rect(slot) else { return Styles::new().hidden() };
                        let t = state.appearance.theme.tokens();
                        let focused = layout.focus() == slot;
                        // Opaque: the slots under a peek must not show through it.
                        place(rect).bg(rgba(t.menu)).border_color(rgba(if focused && state.active {
                            t.focus_edge
                        } else {
                            t.border_strong
                        }))
                    })
                    .on_event(move |event: &mut EventContext| {
                        // Keys lists the focused slot's keys: a click in it leaves focus where it is.
                        if event.phase != EventPhase::Bubble
                            && matches!(event.event, InputEvent::PointerDown { .. })
                            && click.layout().panel(slot) != Some(&Panel::Keys)
                        {
                            click.focus(slot);
                        }
                    })
                    .child(
                        row()
                            .h(theme::SLOT_TITLE_HEIGHT)
                            .w_full()
                            .items_center()
                            .child(tab)
                            .child(title)
                            .child(
                                icon_button(&shell, "split-columns", "Dock in a slot")
                                    .id("float-dock")
                                    .on_click(move || dock.dock_float())
                                    .tooltip(Tooltip::from("Dock in a slot").delay(shell.hover_delay())),
                            )
                            .child(
                                icon_button(&shell, "close", "Close")
                                    .id("float-close")
                                    .mr(6.)
                                    .on_click(move || close.close_float())
                                    .tooltip(Tooltip::from("Close").delay(shell.hover_delay())),
                            ),
                    )
                    .child(div().grow().min_h(0.).child(make(slot)));
                Some(shell.exportable_panel(locate, frame))
            },
        )
    }

    /// The Keys slot's body: the keys of the panel that had focus last. In the
    /// peek, its title bar has the close.
    fn keys_slot_body(&self, slot: SlotId) -> View {
        let state = self.state.clone();
        let shell = self.clone();
        switch(
            move || state.with(|s| (s.views.layout().clone(), s.appearance.theme)),
            move |(layout, _), _| {
                let t = theme::theme();
                let source = layout.content_focus();
                let panel = layout.panel(source).cloned();
                let name = layout.panel_name(source).unwrap_or_else(|| "Empty slot".into());
                let close = shell.clone();
                let peeked = layout.float().is_some_and(|float| float.slot == slot);
                column()
                    .id(if peeked { "keys-reference" } else { "keys-slot" })
                    .w_full()
                    .h_full()
                    .p(12.)
                    .gap(4.)
                    .overflow_hidden()
                    .child(
                        row()
                            .items_center()
                            .gap(8.)
                            .child(text("Keys for").text_size(theme::TEXT_SM).text_color(rgba(t.text_tertiary)))
                            .child(text(name).text_size(theme::TEXT_MD).font_weight(600))
                            .child(div().grow())
                            .children((!peeked).then(|| {
                                icon_button(&shell, "close", "Close the Keys slot")
                                    .id("keys-slot-close")
                                    .on_click(move || close.keep_keys())
                                    .tooltip(Tooltip::from("Close the Keys slot").delay(shell.hover_delay()))
                            })),
                    )
                    .child(key_groups(panel.as_ref()))
            },
        )
    }

    fn toast_view(&self) -> View {
        let state = self.state.clone();
        switch_or_none(move || state.with(|s| (s.toast.clone(), s.appearance.theme)), |(toast, _), _| {
            if toast.is_empty() {
                return None;
            }
            let t = theme::theme();
            Some(
                div()
                    .id("toast")
                    .absolute()
                    .bottom(16.)
                    .right(16.)
                    .px(12.)
                    .py(8.)
                    .rounded(theme::RADIUS_LG)
                    .border(1.)
                    .border_color(rgba(t.border_strong))
                    .bg(rgba(t.popover))
                    .child(text(toast).text_size(theme::TEXT_SM)),
            )
        })
    }

    /// Empty slots show a way to the Set Panel menu (Enter, when focused).
    fn empty_slots(&self) -> View {
        let shell = self.clone();
        let available = self.available.clone();
        switch(
            {
                let state = self.state.clone();
                move || {
                    state.with(|s| {
                        let layout = s.views.layout();
                        let slots = layout
                            .slots()
                            .filter(|slot| {
                                layout.panel(*slot).is_none_or(|panel| !available.iter().any(|(held, _)| held.kind_name() == panel.kind_name()))
                            })
                            .map(|slot| (slot, layout.rects()[&slot].into_key()))
                            .collect::<Vec<_>>();
                        (slots, s.appearance.theme)
                    })
                }
            },
            move |(slots, _), _| {
                let t = theme::theme();
                let mut out = div().absolute().top(0.).left(0.).right(0.).bottom(0.).pointer_events(false);
                for (slot, key) in slots {
                    let open = shell.clone();
                    let list = column()
                        .gap(4.)
                        .p(12.)
                        .items_start()
                        .child(text("Empty slot").text_size(theme::TEXT_SM).text_color(rgba(t.text_tertiary)))
                        .child(bar_button(&shell, format!("Set panel…  {SET_PANEL_KEYS}")).id(format!("empty-slot-{slot}-set-panel")).on_click(move || {
                            open.focus(slot);
                            open.open_menu(Menu::SetPanel);
                        }));
                    let (click, focus) = (shell.clone(), shell.state.clone());
                    out = out.child(
                        column()
                            .id(format!("empty-slot-{slot}"))
                            .absolute()
                            .rounded(theme::RADIUS_XL)
                            .border(1.)
                            // Followed, not built again: a press focuses the slot, and
                            // the button under it has to be there for the release.
                            .reactive_style(move || {
                                let focused = focus.with(|s| s.views.layout().focus() == slot);
                                Styles::new().border_color(rgba(if focused { t.focus_edge } else { t.border }))
                            })
                            .bg(rgba(t.surface_base))
                            .style(place_key(key))
                            .pointer_events(true)
                            .on_event(move |event: &mut EventContext| {
                                if event.phase != EventPhase::Bubble && matches!(event.event, InputEvent::PointerDown { .. }) {
                                    click.focus(slot);
                                }
                            })
                            .child(list),
                    );
                }
                out
            },
        )
    }

    fn menus(&self) -> View {
        let shell = self.clone();
        let state = self.state.clone();
        // Built again for another menu (or another panel's unsaved question),
        // not as the highlight moves: its rows follow that in place.
        let asked = self.clone();
        let select = move || {
            let unsaved = asked.guard.borrow().as_ref().and_then(|guard| guard.queue.first().copied());
            state.with(|s| {
                let about = matches!(s.menu, Some(Menu::SetPanel | Menu::OpenCollection)).then(|| s.views.layout().focus());
                (s.menu, s.appearance.theme, unsaved, about)
            })
        };
        let state = self.state.clone();
        switch_or_none(select, move |(menu, ..), cx| {
            let menu = menu?;
            let t = theme::theme();
            let runtime = cx.runtime();
            let in_view = InView::default();
            let mut list = column().gap(2.).p(6.).w(240.);
            match menu {
                Menu::Views | Menu::Layout | Menu::SetPanel | Menu::PanelActions(_) | Menu::Resize | Menu::Source(_) | Menu::OpenCollection | Menu::NavigateTo => {
                    let heading = match menu {
                        Menu::Views => "Views".to_string(),
                        Menu::OpenCollection => "Open collection".to_string(),
                        Menu::PanelActions(slot) => shell.layout().panel_name(slot).unwrap_or_else(|| "Panel".into()),
                        Menu::NavigateTo => "Navigate to".to_string(),
                        Menu::Resize => {
                            let layout = shell.state.with_untracked(|s| s.views.layout().clone());
                            format!("Resize {}", layout.panel_name(layout.focus()).unwrap_or_else(|| "Empty slot".into()))
                        }
                        Menu::Source(slot) => {
                            let layout = shell.state.with_untracked(|s| s.views.layout().clone());
                            format!("{} takes tasks from", layout.panel(slot).map(Panel::kind_name).unwrap_or("Panel"))
                        }
                        Menu::Layout => {
                            let layout = shell.state.with_untracked(|s| s.views.layout().clone());
                            layout.panel_name(layout.focus()).unwrap_or_else(|| "Empty slot".into())
                        }
                        _ => "Set panel".to_string(),
                    };
                    list = list.child(menu_heading(&heading));
                    if menu == Menu::NavigateTo && shell.entries(menu).is_empty() {
                        list = list.child(
                            text("Not in any view's collections")
                                .id("navigate-none")
                                .px(8.)
                                .py(4.)
                                .text_size(theme::TEXT_SM)
                                .text_color(rgba(t.text_tertiary)),
                        );
                    }
                    let (read, seen) = (shell.clone(), state.clone());
                    let (draw, shown) = (shell.clone(), in_view.clone());
                    list = list.child(
                        crate::list::rows(
                            &runtime,
                            move || {
                                seen.with(|_| ());
                                read.entries(menu)
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, e)| (e.id, (i, e.label, e.checked, e.divided)))
                                    .collect()
                            },
                            move |id: String, (i, label, checked, divided)| {
                                let (shell, shown, run) = (draw.clone(), shown.clone(), id.clone());
                                let mounted = id.clone();
                                let mut item = menu_item(label)
                                    .id(id)
                                    .on_mount(move |node| shown.mounted(&mounted, node))
                                    .on_click(move || {
                                        if let Some(entry) = shell.entries(menu).into_iter().find(|e| e.id == run) {
                                            (entry.run)(&shell);
                                        }
                                    });
                                if matches!(menu, Menu::Views | Menu::Source(_) | Menu::OpenCollection) {
                                    item = item.pl(24.);
                                    if checked {
                                        item = item.child(icon("check", 14.).absolute().left(6.));
                                    }
                                }
                                let item = draw.highlighted(item, i, theme::theme().hover);
                                if !divided {
                                    return item;
                                }
                                column()
                                    .w_full()
                                    .child(div().w_full().h(1.).my(4.).bg(rgba(theme::theme().border)))
                                    .child(item)
                            },
                        )
                        .flex_col()
                        .w_full()
                        .gap(2.),
                    );
                }
                Menu::NameView(rename) => {
                    let name = shell.name_text.clone();
                    let error = shell.name_error.clone();
                    list = list
                        .w(280.)
                        .gap(6.)
                        .child(menu_heading(if rename { "Rename view" } else { "New view (a copy of this one)" }))
                        .child(
                            text_input("Name", name)
                                .id("view-name")
                                .w_full()
                                .h(30.)
                                .px(8.)
                                .border(1.)
                                .border_color(rgba(t.accent))
                                .rounded(theme::RADIUS_SM)
                                .on_mount(|node| {
                                    node.focus();
                                }),
                        )
                        .child(switch(move || error.get(), move |why, _| {
                            if why.is_empty() {
                                text("Enter saves · Esc cancels").px(2.).text_size(theme::TEXT_XS).text_color(rgba(t.text_tertiary))
                            } else {
                                text(why).id("view-name-error").px(2.).text_size(theme::TEXT_XS).text_color(rgba(t.danger))
                            }
                        }));
                }
                Menu::Runner => {
                    let hook = shell.runner.borrow().clone()?;
                    let area = shell.area.borrow().as_ref().map(|area| area.with_untracked(|area| *area));
                    return Some((hook.view)(area, shell.menu_surface.clone()));
                }
                Menu::Unsaved => return Some(shell.unsaved_dialog()),
                Menu::UndoConflict => return Some(shell.conflict_dialog()),
                Menu::Notices => {
                    let Some(hook) = shell.notices.borrow().clone() else { return None };
                    let (close, all, hook_all) = (shell.clone(), hook.clone(), hook.clone());
                    list = list.w(560.).p(16.).gap(4.).id("notices-list").child(
                        row()
                            .items_center()
                            .gap(8.)
                            .mb(6.)
                            .child(text("Notifications").text_size(theme::TEXT_MD).font_weight(600))
                            .child(div().grow())
                            .child(
                                bar_button(&shell, "Mark all read")
                                    .id("notices-read-all")
                                    .mr(4.)
                                    .on_click(move || (all.read)(None)),
                            )
                            .child(
                                icon_button(&shell, "close", "Close")
                                    .id("notices-close")
                                    .on_click(move || close.close_menu())
                                    .tooltip(Tooltip::from("Close").delay(shell.hover_delay())),
                            ),
                    );
                    let (read, draw) = (hook_all.clone(), shell.clone());
                    let rows = crate::list::rows(
                        &runtime,
                        move || notice_rows((read.lines)()),
                        move |_, row| draw.notice_row(row, &hook),
                    )
                    .flex_col()
                    .w_full()
                    .gap(2.);
                    list = list.child(fitted(cx.state(0.), cx.state(0.), rows).id("notices-rows").w_full());
                }
                Menu::Follow => {
                    let layout = shell.state.with_untracked(|s| s.views.layout().clone());
                    let slot = layout.focus();
                    list = list.child(
                        text(format!("{} follows", layout.panel_name(slot).unwrap_or_default()))
                            .text_size(theme::TEXT_XS)
                            .text_color(rgba(t.text_tertiary))
                            .px(8.),
                    );
                    let (read, seen) = (shell.clone(), state.clone());
                    let (draw, shown) = (shell.clone(), in_view.clone());
                    list = list.child(
                        crate::list::rows(
                            &runtime,
                            move || {
                                let layout = seen.with(|s| s.views.layout().clone());
                                let current = layout.follow(slot);
                                read.follow_entries(&layout, slot)
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, (label, follow))| {
                                        let chosen = follow == current;
                                        (format!("follow-{i}"), (i, label, follow, chosen))
                                    })
                                    .collect()
                            },
                            move |id: String, (i, label, follow, chosen): (usize, String, Follow, bool)| {
                                let (shell, shown, mounted) = (draw.clone(), shown.clone(), id.clone());
                                let mark = if chosen { "✓" } else { " " };
                                let item = menu_item(format!("{mark} {}  {label}", i + 1))
                                    .id(id)
                                    .on_mount(move |node| shown.mounted(&mounted, node))
                                    .on_click(move || shell.set_follow(slot, follow.clone()));
                                draw.highlighted(item, i, theme::theme().selected)
                            },
                        )
                        .flex_col()
                        .w_full()
                        .gap(2.),
                    );
                }
            }
            // The highlighted row stays in view as the keys move it.
            let (follower, seen, mut last) = (shell.clone(), state.clone(), None);
            let follow = runtime.effect(move || {
                let index = seen.with(|s| s.menu_index);
                if last.replace(index) == Some(index) {
                    return;
                }
                let id = match menu {
                    Menu::Follow => Some(format!("follow-{index}")),
                    Menu::Notices => None,
                    _ => follower.entries(menu).into_iter().nth(index).map(|e| e.id),
                };
                if let Some(id) = id {
                    in_view.show(&id);
                }
            });
            // A menu taller than the window scrolls. Notices scroll their own
            // rows, under their heading.
            let body = if menu == Menu::Notices {
                list.min_h(0.).flex_shrink(1.)
            } else {
                let width = if matches!(menu, Menu::NameView(_)) { 280. } else { 240. };
                fitted(cx.state(0.), cx.state(0.), list).w(width)
            };
            let panel = column()
                .absolute()
                .rounded(theme::RADIUS_LG)
                .border(1.)
                .border_color(rgba(t.border_strong))
                .bg(rgba(t.menu))
                .max_h_percent(90.)
                .on_mount({
                    let surface = shell.menu_surface.clone();
                    move |node| {
                        surface.set(Some(node.node()));
                        node.retain(follow);
                    }
                })
                .child(body);
            // The source menu opens under its slot's title, at the left.
            if let Menu::Source(slot) = menu
                && let Some(rect) = shell.state.with_untracked(|s| s.views.layout().rects().get(&slot).copied())
            {
                return Some(
                    div()
                        .absolute()
                        .style(place(rect))
                        .pointer_events(false)
                        .child(panel.top(theme::SLOT_TITLE_HEIGHT - 2.).left(4.).pointer_events(true)),
                );
            }
            // Navigate to opens under the focused slot's title, where the item is
            // named; Set Panel (and Open collection, from it) under its type icon.
            if matches!(menu, Menu::NavigateTo | Menu::SetPanel | Menu::PanelActions(_) | Menu::OpenCollection) {
                let left = if menu == Menu::NavigateTo { 36. } else { 4. };
                let rect = shell.state.with_untracked(|s| {
                    let layout = s.views.layout();
                    let slot = match menu {
                        Menu::PanelActions(slot) => slot,
                        _ => layout.focus(),
                    };
                    layout.rect(slot)
                });
                if let Some(rect) = rect {
                    return Some(
                        div()
                            .absolute()
                            .style(place(rect))
                            .pointer_events(false)
                            .child(panel.top(theme::SLOT_TITLE_HEIGHT - 2.).left(left).pointer_events(true)),
                    );
                }
            }
            // The Follow menu opens under the focused slot's pin; the others under
            // their title-bar buttons.
            if menu == Menu::Follow {
                let rect = shell.state.with_untracked(|s| {
                    let layout = s.views.layout();
                    layout.rects()[&layout.focus()]
                });
                return Some(
                    div()
                        .absolute()
                        .style(place(rect))
                        .pointer_events(false)
                        .child(panel.top(theme::SLOT_TITLE_HEIGHT - 2.).right(4.).pointer_events(true)),
                );
            }
            if menu == Menu::Notices {
                return Some(
                    column()
                        // A pressed row that took focus and went would hand it to
                        // the last control of the inspector it opened, scrolling there.
                        .focus_on_press(false)
                        .absolute()
                        .top(0.)
                        .left(0.)
                        .right(0.)
                        .bottom(0.)
                        .items_center()
                        .justify_center()
                        .bg(rgba(t.backdrop))
                        .child(panel.relative()),
                );
            }
            Some(panel.top(8.).left(if menu == Menu::Layout { 98. } else { 8. }))
        })
    }

    /// `item`, filled while the open menu's highlight is on row `index`.
    fn highlighted(&self, item: View, index: usize, color: u32) -> View {
        let state = self.state.clone();
        item.reactive_style(move || {
            if state.with(|s| s.menu_index) == index { Styles::new().bg(rgba(color)) } else { Styles::new() }
        })
    }

    fn notice_row(&self, row_of: NoticeRow, hook: &NoticesHook) -> View {
        let t = theme::theme();
        let (i, line) = match row_of {
            NoticeRow::Problem(problem) => {
                return text(problem).id("notices-problem").selectable(true).text_size(theme::TEXT_SM).text_color(rgba(t.danger)).px(8.);
            }
            NoticeRow::Empty => {
                return text("Nothing has been told yet.").id("notices-empty").text_size(theme::TEXT_SM).text_color(rgba(t.text_tertiary)).px(8.);
            }
            NoticeRow::Notice(i, line) => (i, line),
        };
        let (open, hook) = (self.clone(), hook.clone());
        let (key, node) = (line.key.clone(), line.node.clone());
        let color = if line.settled { t.text_tertiary } else { t.text_primary };
        button()
            .id(format!("notice-{i}"))
            .accessible_label(format!("{}. {}{}", line.subject, line.wanted, if line.unread { " (unread)" } else { "" }))
            .w_full()
            .min_h(theme::CONTROL_HEIGHT_SM + 8.)
            .shrink_0()
            .px(8.)
            .py(4.)
            .gap(10.)
            .rounded(theme::RADIUS_SM)
            .items_center()
            .bg(rgba(0))
            .hover(|style| style.bg(rgba(theme::theme().hover)))
            .child(div().w(8.).h(8.).rounded(4.).shrink_0().bg(rgba(if line.unread { t.accent } else { 0 })))
            .child(
                column()
                    .grow()
                    .min_w(0.)
                    .child(text(line.subject.clone()).text_size(theme::TEXT_MD).font_weight(if line.unread { 600 } else { 400 }).text_color(rgba(color)))
                    .child(
                        text(if line.settled { format!("{}  (settled)", line.wanted) } else { line.wanted.clone() })
                            .text_size(theme::TEXT_SM)
                            .text_color(rgba(t.text_secondary)),
                    ),
            )
            .child(text(line.when.clone()).text_size(theme::TEXT_XS).text_color(rgba(t.text_tertiary)))
            .on_click(move || {
                (hook.read)(Some(&key));
                if let Some(node) = node.clone() {
                    open.close_menu();
                    open.show_task(node);
                }
            })
    }

    fn error_bar(&self) -> View {
        let state = self.state.clone();
        let dismiss = self.clone();
        switch_or_none(move || state.with(|s| (s.error.clone(), s.appearance.theme)), move |(error, _), _| {
            if error.is_empty() {
                return None;
            }
            let dismiss = dismiss.clone();
            let t = theme::theme();
            Some(
                row()
                    .w_full()
                    .p(8.)
                    .gap(8.)
                    .items_center()
                    .bg(rgba(t.surface_raised))
                    .child(text("⊗").text_color(rgba(t.danger)))
                    .child(text(error).grow().text_wrap(true))
                    .child(bar_button(&dismiss, "Dismiss").on_click(move || { dismiss.state.update(|s| s.error.clear()); })),
            )
        })
    }
}

/// Which slot shows `panel`: the first, in slot order.
fn slot_of(layout: &Layout, panel: &Panel) -> Option<SlotId> {
    layout.slots().find(|slot| layout.panel(*slot) == Some(panel))
}

type RectKey = (i32, i32, i32, i32);

trait IntoKey {
    fn into_key(self) -> RectKey;
}

impl IntoKey for super::layout::Rect {
    fn into_key(self) -> RectKey {
        let q = |v: f32| (v * 100_000.).round() as i32;
        (q(self.x), q(self.y), q(self.w), q(self.h))
    }
}

fn place(rect: super::layout::Rect) -> Styles {
    place_key(rect.into_key())
}

/// Insets as fractions of the slot area, minus a 4px gutter on each side.
fn place_key((x, y, w, h): RectKey) -> Styles {
    let f = |v: i32| v as f32 / 100_000.;
    Styles::new()
        .left(Length::Percent(f(x)))
        .top(Length::Percent(f(y)))
        .right(Length::Percent(1. - f(x) - f(w)))
        .bottom(Length::Percent(1. - f(y) - f(h)))
        .m(4.)
}

const SET_PANEL_KEYS: &str = if cfg!(target_os = "macos") { "⌘P" } else { "Ctrl+P" };

fn layout_commands() -> Vec<(&'static str, &'static str, fn(&Shell))> {
    vec![
        ("Split Right", "layout-split-right", |s| s.split(Axis::Horizontal)),
        ("Split Below", "layout-split-below", |s| s.split(Axis::Vertical)),
        ("Resize Slot…  ⌘⌥⇧ arrows", "layout-resize", |s| s.open_menu(Menu::Resize)),
        ("Span Right", "layout-span-right", |s| s.span(Dir::Right)),
        ("Span Left", "layout-span-left", |s| s.span(Dir::Left)),
        ("Span Down", "layout-span-down", |s| s.span(Dir::Down)),
        ("Span Up", "layout-span-up", |s| s.span(Dir::Up)),
        ("Remove Slot", "layout-remove", |s| {
            let focus = s.layout().focus();
            s.guarded(vec![focus], Rc::new(|s: &Shell| s.change(|l| l.remove_focused())));
        }),
        ("Set Panel…  ⌘P", "layout-set-panel", |s| s.open_menu(Menu::SetPanel)),
        ("Follow…  ⌘⌥P", "layout-follow", |s| s.open_follow()),
        ("Keep Keys in a Slot  ⇧F1", "layout-keys", |s| s.keep_keys()),
        ("New Window", "layout-new-window", |s| s.new_window()),
        ("Pop Out Panel", "layout-pop-out", |s| s.pop_out()),
        ("Undo  ⌘Z", "layout-undo", |s| s.undo()),
        ("Redo  ⌘⇧Z", "layout-redo", |s| s.redo()),
    ]
}

fn bar_button(shell: &Shell, label: impl Into<String>) -> View {
    let shell = shell.clone();
    button()
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .reactive_style(move || Styles::new().bg(rgba(shell.tk().secondary)))
        .hover(|style| style.bg(rgba(theme::theme().secondary_hover)))
        .child(text(label.into()).text_size(theme::TEXT_SM))
}

/// "Read-only" in the title bar of a window started `--read-only` (nothing in it can change the data root).
/// "Shepherd driving", shown only while an agent drives the window.
fn driving_badge(shell: &Shell) -> View {
    let driving = shell.driving.clone();
    let shell = shell.clone();
    switch(move || driving.get(), move |on, _| {
        if !on {
            return column().h(0.).w(0.);
        }
        let shell = shell.clone();
        text("Shepherd driving")
            .id("driving-badge")
            .accessible_label("An agent is driving this window: your first key or click takes it back")
            .text_size(theme::TEXT_XS)
            .font_weight(600)
            .px(6.)
            .rounded(theme::RADIUS_SM)
            .reactive_style(move || {
                let t = shell.tk();
                Styles::new().bg(rgba(t.accent)).text_color(rgba(t.accent_text))
            })
            .into()
    })
}

fn read_only_badge(shell: &Shell) -> Option<View> {
    #[cfg(feature = "live")]
    if crate::live::read_only() {
        let shell = shell.clone();
        return Some(
            text("Read-only")
                .id("read-only-badge")
                .accessible_label("Read-only: nothing here changes the data")
                .text_size(theme::TEXT_XS)
                .px(6.)
                .rounded(theme::RADIUS_SM)
                .reactive_style(move || {
                    let t = shell.tk();
                    Styles::new().bg(rgba(t.secondary)).text_color(rgba(t.text_secondary))
                })
                .into(),
        );
    }
    let _ = shell;
    None
}

/// A toolbar button with no fill until hovered (Zeron's ghost button).
fn ghost_button(shell: &Shell) -> View {
    let shell = shell.clone();
    button()
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(8.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .reactive_style(move || Styles::new().text_color(rgba(shell.tk().text_primary)))
        .hover(|style| style.bg(rgba(theme::theme().hover)))
}

/// A square ghost button holding one icon; `label` is what it says to a screen reader.
/// Every icon says what it is on hover: the caller adds its tooltip last
/// (`tip`, or `.tooltip` after `.id` and `.on_click`), since `tooltip` wraps
/// the button and what follows it would land on the wrapper.
fn icon_button(shell: &Shell, name: &'static str, label: &str) -> View {
    let shell = shell.clone();
    button()
        .w(theme::CONTROL_HEIGHT_SM + 4.)
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .justify_center()
        .accessible_label(label)
        .reactive_style(move || Styles::new().text_color(rgba(shell.tk().text_secondary)))
        .hover(|style| style.bg(rgba(theme::theme().hover)))
        .child(icon(name, 16.))
}

/// `build()` with a tooltip that appears after Settings › Appearance's hover delay,
/// rebuilt when the delay changes.
pub(super) fn tip(shell: &Shell, text_: impl Into<String>, build: impl Fn() -> View + 'static) -> View {
    let selector = shell.clone();
    let delay = shell.clone();
    let text_ = text_.into();
    switch(
        move || selector.state.with(|s| s.appearance.hover_ms),
        move |_, _| build().tooltip(Tooltip::from(text_.clone()).delay(delay.hover_delay())),
    )
}

/// A menu's heading: small capitals in the tertiary colour.
fn menu_heading(name: &str) -> View {
    text(name.to_uppercase())
        .px(8.)
        .pt(4.)
        .pb(2.)
        .text_size(10.)
        .font_weight(500)
        .text_color(rgba(theme::theme().text_tertiary))
}

/// A key or chord drawn as keycaps (`kbd`).
fn keycaps(keys: &str) -> View {
    let t = theme::theme();
    let mut out = row().gap(3.);
    for part in keys.split("  ") {
        out = out.child(
            text(part.to_string())
                .px(5.)
                .h(18.)
                .rounded(4.)
                .border(1.)
                .border_color(rgba(t.border))
                .bg(rgba(t.secondary))
                .text_size(11.)
                .text_color(rgba(t.text_secondary)),
        );
    }
    out
}

/// A menu entry; a shortcut after two spaces ("Set Panel…  ⌘P") sits at the right.
pub(crate) fn menu_item(label: impl Into<String>) -> View {
    let label = label.into();
    let (name, keys) = match label.rsplit_once("  ") {
        Some((name, keys)) if !keys.is_empty() && !keys.chars().next().is_some_and(char::is_alphanumeric) || keys.starts_with('F') && keys.len() <= 3 => {
            (name.to_string(), Some(keys.to_string()))
        }
        _ => (label, None),
    };
    let mut item = button()
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .w_full()
        .px(8.)
        .gap(16.)
        .rounded(theme::RADIUS_SM)
        .items_center()
        .bg(rgba(0))
        .hover(|style| style.bg(rgba(theme::theme().hover)))
        .child(text(name).text_size(theme::TEXT_MD).grow());
    if let Some(keys) = keys {
        item = item.child(text(keys).text_size(theme::TEXT_SM).text_color(rgba(theme::theme().text_tertiary)));
    }
    item
}

/// The key groups of the Keys dialog and the Keys slot: the focused panel's,
/// the slots', and those that work anywhere.
fn key_groups(panel: Option<&Panel>) -> View {
    let mut list = column().w_full().gap(4.);
    let mut group = |title: &str, keys: &[(&str, &str)]| {
        list = std::mem::replace(&mut list, column()).child(menu_heading(title).px(0.).mt(8.));
        for (key, does) in keys {
            list = std::mem::replace(&mut list, column()).child(
                row()
                    .w_full()
                    .py(3.)
                    .gap(12.)
                    .items_center()
                    .child(div().w(140.).shrink_0().child(keycaps(key)))
                    .child(text(*does).grow().text_wrap(true).text_size(theme::TEXT_SM)),
            );
        }
    };
    match panel {
        Some(panel) if !panel.keys().is_empty() => group(panel.kind_name(), panel.keys()),
        Some(_) => {}
        None => group("Empty slot", &[("↵", "Choose a panel")]),
    }
    group("Slots", SLOT_KEYS);
    group("Anywhere", ANYWHERE_KEYS);
    list.into()
}

/// Keys of the slots (`Keys` dialog: SLOTS).
const SLOT_KEYS: &[(&str, &str)] = &[
    ("⌘⌥ arrows", "Focus the slot that way"),
    ("⌘⌥⇧ arrows", "Push this slot's edge that way"),
    ("⌘P", "Choose this slot's panel"),
    ("⌘⌥P", "What this panel follows"),
    ("⌘⌥L", "Layout menu: split, span, remove, follow"),
];

/// Keys that work wherever focus is.
const ANYWHERE_KEYS: &[(&str, &str)] = &[
    ("⌘K", "Search tod"),
    ("⌘⌥V", "Switch, create, rename views"),
    ("⌘Z  ⌘⇧Z", "Undo, redo"),
    ("⌘,", "Settings"),
    ("F1", "Show keys here"),
    ("⇧F1", "Keep keys open in a slot, or close it"),
];

#[cfg(test)]
mod menu_tests {
    use super::*;
    use zgx::widgets::Ui;

    #[test]
    fn a_menu_is_as_tall_as_its_rows_until_the_window_is_full_then_scrolls() {
        let mut ui = Ui::new(400., 200.);
        let count = ui.signal(2);
        let (height, offset) = (ui.signal(0.), ui.signal(0.));
        let read = count.clone();
        let runtime = ui.runtime.clone();
        let rows = crate::list::rows(
            &runtime,
            move || (0..read.get()).map(|n| (n, ())).collect(),
            |n: i32, ()| text("row").id(format!("row-{n}")).h(20.).shrink_0(),
        )
        .flex_col()
        .w_full();
        let view = ui.mount(div().w_full().h(200.).child(
            column().absolute().top(0.).max_h_percent(90.).child(fitted(height, offset, rows).id("viewport").w(240.)),
        ));
        let tall = |ui: &mut Ui| {
            ui.prepare_frame();
            ui.prepare_frame();
            ui.scene.borrow().bounds(view.find("viewport").unwrap()).height
        };
        assert_eq!(tall(&mut ui), 40.);
        count.set(30);
        assert_eq!(tall(&mut ui), 180.);
        count.set(3);
        assert_eq!(tall(&mut ui), 60.);
    }
}
