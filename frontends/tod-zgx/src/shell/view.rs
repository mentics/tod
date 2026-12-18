//! The shell's views: title bar, slots with their title bars and focus edge, the
//! Layout and view menus, and the keys that drive them. Panel bodies are mounted
//! once and positioned by their slot's rectangle, so a panel keeps its state when
//! the arrangement changes.

use super::{
    layout::{Axis, Dir, Follow, History, Layout, PUSH_STEP, Panel, SlotId},
    views::Views,
};
use crate::{
    appearance::Appearance,
    icons::icon,
    theme::{self, Tokens},
};
use std::{path::PathBuf, rc::Rc, time::Duration};
use zgx::{
    compose::{Tooltip, View, button, column, div, keyed, overlay, prelude::*, row, switch, switch_or_none, text},
    input::{EventContext, EventPhase, InputEvent, Key, Modifiers},
    layout::Length,
    reactive::Signal,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Layout,
    Views,
    SetPanel,
    /// What the focused slot follows (REQ-FOLLOW-01).
    Follow,
    /// F1: the keys that work where focus is.
    Keys,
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
    /// A brief notice that takes no focus; empty when none.
    pub toast: String,
    /// Settings is waiting for the keys of a new shortcut; what was refused.
    pub recording: Option<String>,
}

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
    tasks: zgx_desktop::TaskSpawner,
    /// Title bars panels draw themselves, by panel kind (`Window`: a slot's
    /// title is what it shows).
    titles: Rc<std::cell::RefCell<std::collections::HashMap<&'static str, Rc<dyn Fn(SlotId) -> View>>>>,
    /// Settings' pages, its own and those other parts of the app own.
    pub(super) pages: Rc<std::cell::RefCell<Vec<super::settings::Page>>>,
    /// The Settings page shown, the page list's search, and where its keys go.
    pub(super) settings_page: Signal<&'static str>,
    pub(super) settings_query: Signal<String>,
    pub(super) settings_finding: Signal<bool>,
    pub(super) settings_in_page: Signal<bool>,
    pub(super) settings_list_node: Rc<std::cell::RefCell<Option<zgx::compose::NodeHandle>>>,
    /// The status bar's counts, each with the panel it opens. Read reactively.
    status: Rc<std::cell::RefCell<Option<Rc<dyn Fn() -> Vec<(String, Panel)>>>>>,
}

impl Shell {
    pub fn new(
        cx: &mut zgx_desktop::WindowContext,
        views: Views,
        available: Vec<(Panel, String)>,
        appearance: Appearance,
        appearance_path: Option<PathBuf>,
        shown_of: Option<ShownOf>,
    ) -> Self {
        theme::set_theme(appearance.theme);
        let themes = cx.ui.theme();
        theme::register(&themes, appearance.theme);
        let shell = Shell {
            pages: Default::default(),
            titles: Default::default(),
            settings_page: cx.ui.signal("Appearance"),
            settings_query: cx.ui.signal(String::new()),
            settings_finding: cx.ui.signal(false),
            settings_in_page: cx.ui.signal(false),
            settings_list_node: Default::default(),
            status: Default::default(),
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
                toast: String::new(),
                recording: None,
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

    pub(super) fn hover_delay(&self) -> Duration {
        Duration::from_millis(self.state.with(|state| state.appearance.hover_ms) as u64)
    }

    pub fn set_appearance(&self, change: impl FnOnce(&mut Appearance)) {
        self.state.update(|state| {
            change(&mut state.appearance);
            theme::set_theme(state.appearance.theme);
            if let Err(error) = self.themes.set(theme::zgx_name(state.appearance.theme)) {
                state.error = format!("Could not apply the theme: {error}");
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

    /// Apply `change` to the layout as one undoable, auto-saved step. A link the
    /// change broke goes back to any panel, and a toast says so.
    pub fn change(&self, change: impl FnOnce(&mut Layout) -> bool) {
        let mut lost = Vec::new();
        self.state.update(|state| {
            let before = state.views.layout().clone();
            let mut layout = before.clone();
            if !change(&mut layout) {
                return;
            }
            lost = layout
                .slots()
                .filter(|slot| {
                    matches!(before.follow(*slot), Follow::Slot(_))
                        && layout.follow(*slot) == Follow::Any
                        && layout.panel(*slot) == before.panel(*slot)
                })
                .filter_map(|slot| layout.panel_name(slot))
                .collect();
            state.history.record(before);
            if let Err(error) = state.views.update(layout) {
                state.error = format!("Could not save the view: {error}");
            }
        });
        if !lost.is_empty() {
            self.toast(format!("{} now follows any panel.", lost.join(" and ")));
        }
    }

    /// Link `slot` to `follow`, as one undoable step.
    pub fn set_follow(&self, slot: SlotId, follow: Follow) {
        self.state.update(|state| {
            let before = state.views.layout().clone();
            let mut layout = before.clone();
            if layout.set_follow(slot, follow) {
                state.history.record(before);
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
        let layout = self.layout();
        let slot = layout.focus();
        match layout.panel(slot) {
            Some(Panel::Inspector) if self.shown_of.is_some() => {
                let current = layout.follow(slot);
                let index =
                    self.follow_entries(&layout, slot).iter().position(|(_, follow)| *follow == current).unwrap_or(0);
                self.state.update(|state| {
                    state.menu = Some(Menu::Follow);
                    state.menu_index = index;
                });
            }
            Some(Panel::Conversation) => self.toast("The conversation does not follow panels yet.".into()),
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

    /// Focus the inspector that follows `slot` (else one that follows any
    /// panel), or put one beside `slot` that follows it.
    pub fn focus_follower(&self, slot: SlotId) {
        let layout = self.layout();
        let inspectors: Vec<SlotId> = layout.slots().filter(|s| layout.panel(*s) == Some(&Panel::Inspector)).collect();
        let found = inspectors
            .iter()
            .find(|s| layout.follow(**s) == Follow::Slot(slot))
            .or_else(|| inspectors.iter().find(|s| layout.follow(**s) == Follow::Any));
        match found {
            Some(inspector) => self.focus(*inspector),
            None => self.change(move |layout| {
                layout.set_focus(slot);
                let added = layout.split(Axis::Horizontal);
                layout.set_panel(added, Some(Panel::Inspector));
                layout.set_focus(added);
                layout.set_follow(added, Follow::Slot(slot));
                true
            }),
        }
    }

    /// Record an action of the user's outside the layout, so ⌘Z undoes it.
    pub fn record_action(&self, action: super::layout::Action) {
        self.state.update(|state| state.history.record_action(action));
    }

    pub fn undo(&self) {
        self.step(true);
    }

    pub fn redo(&self) {
        self.step(false);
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
        if menu == Menu::Follow {
            return self.open_follow();
        }
        self.state.update(|state| state.menu = if state.menu == Some(menu) { None } else { Some(menu) });
    }

    pub fn close_menu(&self) {
        self.state.update(|state| state.menu = None);
    }

    pub fn switch_view(&self, index: usize) {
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

    pub fn set_status(&self, counts: Rc<dyn Fn() -> Vec<(String, Panel)>>) {
        *self.status.borrow_mut() = Some(counts);
    }

    pub fn new_view(&self) {
        self.state.update(|state| {
            state.menu = None;
            let mut n = state.views.len() + 1;
            let current = state.views.current_index();
            loop {
                match state.views.create(&format!("View {n}"), Some(current)) {
                    Err(_) => n += 1,
                    Ok(saved) => {
                        if let Err(error) = saved {
                            state.error = format!("Could not save the view: {error}");
                        }
                        state.history = History::new();
                        break;
                    }
                }
            }
        });
    }

    pub fn delete_view(&self) {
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

    /// Keys of the shell. True when handled.
    pub fn key(&self, key: &Key, modifiers: Modifiers) -> bool {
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
        if matches!(key, Key::Function(1)) && !primary && !modifiers.alt {
            if self.state.with_untracked(|state| state.menu == Some(Menu::Keys)) {
                self.close_menu();
            } else {
                self.open_menu(Menu::Keys);
            }
            return true;
        }
        if !primary
            && !modifiers.alt
            && self.state.with_untracked(|state| state.menu == Some(Menu::Follow))
            && self.follow_key(key)
        {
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
        let mut area = overlay().grow().min_w(0.).min_h(0.).relative();
        for host in hosted {
            area = area.child(self.slot_host(host));
        }
        area = area
            .child(self.empty_slots())
            .child(self.menus())
            .child(self.toast_view());
        column()
            .takes_unfocused_keys()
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
        switch(move || counts(), move |counts, _| {
            let mut bar = row().id("status-bar").w_full().px(8.).py(2.).gap(6.).items_center();
            for (index, (label, panel)) in counts.into_iter().enumerate() {
                let open = shell.clone();
                bar = bar.child(
                    bar_button(&shell, label)
                        .id(format!("status-count-{index}"))
                        .on_click(move || open.reveal(&panel)),
                );
            }
            bar
        })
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
        let primary = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
        row()
            .h(theme::TITLEBAR_HEIGHT)
            .w_full()
            .px(12.)
            .gap(6.)
            .items_center()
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
            .child({
                let shell = self.clone();
                button()
                    .id("open-palette")
                    .accessible_label("Search tod")
                    .h(theme::CONTROL_HEIGHT_SM + 4.)
                    .w(200.)
                    .px(8.)
                    .gap(6.)
                    .rounded(theme::RADIUS_MD)
                    .items_center()
                    .border(1.)
                    .reactive_style(move || {
                        let t = shell.tk();
                        Styles::new().bg(rgba(t.field)).border_color(rgba(t.field_edge)).text_color(rgba(t.text_secondary))
                    })
                    .child(icon("magnifer", 14.))
                    .child(text("Search").text_size(theme::TEXT_SM).grow())
                    .child(keycap(self, &format!("{primary}K")))
                    .on_click(search)
            })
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
                        .on_click(move || keys.open_menu(Menu::Keys))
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
                            layout.slots().filter(|slot| layout.panel(*slot) == Some(&held)).collect::<Vec<_>>()
                        })
                    },
                    move |slot, _| {
                        let held = panel.clone();
                        let id = format!("slot-{}-{slot}", panel.kind_name().to_lowercase());
                        shell.frame(
                            Rc::new(move |layout: &Layout| (layout.panel(slot) == Some(&held)).then_some(slot)),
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
        locate: Rc<dyn Fn(&Layout) -> Option<SlotId>>,
        panel: Panel,
        id: String,
        title: Option<String>,
        body: View,
    ) -> View {
        let tab_shell = self.clone();
        let tip_shell = self.clone();
        let rect_shell = self.clone();
        let click_shell = self.clone();
        let rect_locate = locate.clone();
        let click_locate = locate.clone();
        let tab = panel.icon_name();
        let kind = panel.kind_name();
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
        let pin = (panel == Panel::Inspector && self.shown_of.is_some()).then(|| self.pin(locate.clone()));
        column()
            .id(id)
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
                let highlighted = state.menu == Some(Menu::Follow)
                    && rect_shell
                        .follow_entries(layout, layout.focus())
                        .get(state.menu_index)
                        .is_some_and(|(_, follow)| *follow == Follow::Slot(slot));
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
                    .child(tip(&tip_shell, kind, move || {
                        let shell = tab_shell.clone();
                        div()
                            .w(32.)
                            .h_full()
                            .items_center()
                            .justify_center()
                            .accessible_label(kind)
                            .reactive_style(move || Styles::new().text_color(rgba(shell.tk().text_secondary)))
                            .child(icon(tab, 16.))
                    }))
                    .child(title_view)
                    .child(div().grow())
                    .children(pin),
            )
            .child(div().grow().min_h(0.).child(body))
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
        let (colour, label) = (follows.clone(), follows.clone());
        let mut pin = button()
            .w(theme::CONTROL_HEIGHT_SM + 2.)
            .h(theme::CONTROL_HEIGHT_SM + 2.)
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
            .child(switch(move || label().0, |label, _| text(label).id("pin-follows").hidden()))
        .mr(6.)
        .on_click(move || {
            if let Some(slot) = locate(&click.layout()) {
                click.focus(slot);
                click.open_follow();
            }
        });
        if let Some(id) = id {
            pin = pin.id(id);
        }
        pin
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

    /// Empty slots show their title bar and a way to set the panel.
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
                                layout.panel(*slot).is_none_or(|panel| !available.iter().any(|(held, _)| held == panel))
                            })
                            .map(|slot| (slot, slot == layout.focus(), layout.rects()[&slot].into_key()))
                            .collect::<Vec<_>>();
                        (slots, s.appearance.theme)
                    })
                }
            },
            move |(slots, _), _| {
                let t = theme::theme();
                let mut out = div().absolute();
                for (slot, focused, key) in slots {
                    let shell = shell.clone();
                    let pick = shell.available.clone();
                    let mut list = column().gap(4.).p(12.).child(
                        text("Empty slot")
                            .text_size(theme::TEXT_SM)
                            .text_color(rgba(t.text_tertiary)),
                    );
                    for (panel, label) in pick.iter().cloned() {
                        let shell = shell.clone();
                        list = list.child(
                            menu_item(format!("Show {label}")).id(format!("slot-{slot}-set-{label}")).on_click(move || {
                                let panel = panel.clone();
                                shell.change(move |layout| {
                                    layout.set_focus(slot);
                                    layout.set_panel(slot, Some(panel))
                                });
                            }),
                        );
                    }
                    let click = shell.clone();
                    out = out.child(
                        column()
                            .id(format!("empty-slot-{slot}"))
                            .absolute()
                            .rounded(theme::RADIUS_XL)
                            .border(1.)
                            .border_color(rgba(if focused { t.focus_edge } else { t.border }))
                            .bg(rgba(t.surface_base))
                            .style(place_key(key))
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
        switch_or_none(move || state.with(|s| (s.menu, s.appearance.theme, s.menu_index)), move |(menu, _, _), _| {
            let menu = menu?;
            let t = theme::theme();
            let mut list = column().gap(2.).p(6.).w(240.);
            match menu {
                Menu::Views => {
                    let (names, current) = shell.state.with(|s| {
                        (s.views.names().map(str::to_string).collect::<Vec<_>>(), s.views.current_index())
                    });
                    for (i, name) in names.into_iter().enumerate() {
                        let shell = shell.clone();
                        list = list.child(
                            menu_item(format!("{}{name}", if i == current { "✓ " } else { "   " }))
                                .id(format!("view-{i}"))
                                .on_click(move || shell.switch_view(i)),
                        );
                    }
                    let new = shell.clone();
                    let del = shell.clone();
                    list = list
                        .child(menu_item("New View (copy of this one)").id("new-view").on_click(move || new.new_view()))
                        .child(menu_item("Delete View").id("delete-view").on_click(move || del.delete_view()));
                }
                Menu::Layout => {
                    for (label, id, action) in layout_commands() {
                        let shell = shell.clone();
                        list = list.child(menu_item(label).id(id).on_click(move || {
                            shell.close_menu();
                            action(&shell);
                        }));
                    }
                }
                Menu::Keys => {
                    let layout = shell.state.with(|s| s.views.layout().clone());
                    let panel = layout.panel(layout.focus()).cloned();
                    list = list.w(340.).id("keys-reference");
                    let close = shell.clone();
                    list = list.child(
                        row()
                            .items_center()
                            .child(text("Keys").text_size(theme::TEXT_SM).grow())
                            .child(menu_item("Close  Esc").id("keys-close").on_click(move || close.close_menu())),
                    );
                    let mut group = |title: String, keys: &[(&str, &str)]| {
                        list = std::mem::replace(&mut list, column()).child(
                            text(title).text_size(theme::TEXT_XS).text_color(rgba(t.text_tertiary)).px(8.).mt(4.),
                        );
                        for (key, does) in keys {
                            list = std::mem::replace(&mut list, column()).child(
                                row()
                                    .px(8.)
                                    .gap(8.)
                                    .child(text(*key).w(110.).text_size(theme::TEXT_SM))
                                    .child(text(*does).grow().text_wrap(true).text_size(theme::TEXT_SM)),
                            );
                        }
                    };
                    if let Some(panel) = &panel {
                        group(panel.kind_name().to_string(), panel.keys());
                    }
                    group("Anywhere".into(), ANYWHERE_KEYS);
                }
                Menu::Follow => {
                    let (layout, index) = shell.state.with(|s| (s.views.layout().clone(), s.menu_index));
                    let slot = layout.focus();
                    let current = layout.follow(slot);
                    list = list.child(
                        text(format!("{} follows", layout.panel_name(slot).unwrap_or_default()))
                            .text_size(theme::TEXT_XS)
                            .text_color(rgba(t.text_tertiary))
                            .px(8.),
                    );
                    for (i, (label, follow)) in shell.follow_entries(&layout, slot).into_iter().enumerate() {
                        let shell = shell.clone();
                        let mark = if follow == current { "✓" } else { " " };
                        let mut item = menu_item(format!("{mark} {}  {label}", i + 1))
                            .id(format!("follow-{i}"))
                            .on_click(move || shell.set_follow(slot, follow.clone()));
                        if i == index {
                            item = item.bg(rgba(t.selected));
                        }
                        list = list.child(item);
                    }
                }
                Menu::SetPanel => {
                    // Tasks is the old task list: collections replace it.
                    for (panel, label) in shell.available.iter().filter(|(panel, _)| *panel != Panel::Tasks).cloned() {
                        let shell = shell.clone();
                        list = list.child(menu_item(format!("Show {label}")).id(format!("set-panel-{label}")).on_click(
                            move || {
                                shell.close_menu();
                                let panel = panel.clone();
                                shell.change(move |layout| {
                                    let focus = layout.focus();
                                    layout.set_panel(focus, Some(panel))
                                });
                            },
                        ));
                    }
                }
            }
            let panel = column()
                .absolute()
                .rounded(theme::RADIUS_LG)
                .border(1.)
                .border_color(rgba(t.border_strong))
                .bg(rgba(t.menu))
                .child(list);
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
            Some(panel.top(8.).left(if menu == Menu::Layout { 98. } else { 8. }))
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

fn layout_commands() -> Vec<(&'static str, &'static str, fn(&Shell))> {
    vec![
        ("Split Right", "layout-split-right", |s| s.change(|l| { l.split(Axis::Horizontal); true })),
        ("Split Below", "layout-split-below", |s| s.change(|l| { l.split(Axis::Vertical); true })),
        ("Remove Slot", "layout-remove", |s| s.change(|l| l.remove_focused())),
        ("Set Panel…  ⌘P", "layout-set-panel", |s| s.open_menu(Menu::SetPanel)),
        ("Follow…  ⌘⌥P", "layout-follow", |s| s.open_follow()),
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

/// A shortcut shown inside a control (`kbd`).
fn keycap(shell: &Shell, keys: &str) -> View {
    let shell = shell.clone();
    text(keys.to_string())
        .text_size(theme::TEXT_XS)
        .px(4.)
        .rounded(theme::RADIUS_SM)
        .reactive_style(move || {
            let t = shell.tk();
            Styles::new().bg(rgba(t.secondary)).text_color(rgba(t.text_tertiary))
        })
}

fn bar_button_dynamic(shell: &Shell, label: impl Fn() -> String + 'static) -> View {
    let shell = shell.clone();
    let label = Rc::new(label);
    button()
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .reactive_style(move || Styles::new().bg(rgba(shell.tk().secondary)))
        .hover(|style| style.bg(rgba(theme::theme().secondary_hover)))
        .child(switch(move || label(), |label, _| text(label).text_size(theme::TEXT_SM)))
}

/// `build()` with a tooltip that appears after Settings › Appearance's hover delay,
/// rebuilt when the delay changes.
pub(super) fn tip(shell: &Shell, text_: &'static str, build: impl Fn() -> View + 'static) -> View {
    let selector = shell.clone();
    let delay = shell.clone();
    switch(
        move || selector.state.with(|s| s.appearance.hover_ms),
        move |_, _| build().tooltip(Tooltip::from(text_).delay(delay.hover_delay())),
    )
}

/// A menu entry; a shortcut after two spaces ("Set Panel…  ⌘P") sits at the right.
fn menu_item(label: impl Into<String>) -> View {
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

/// Keys that work wherever focus is.
const ANYWHERE_KEYS: &[(&str, &str)] = &[
    ("⌘K", "Search tod"),
    ("⌘⌥V", "Views"),
    ("⌘⌥L", "Layout"),
    ("⌘P", "Set the panel"),
    ("⌘⌥P", "What this panel follows"),
    ("⌘⌥ ←↑→↓", "Focus the next slot"),
    ("⌘⌥⇧ ←↑→↓", "Push a slot's edge"),
    ("⌘Z  ⌘⇧Z", "Undo, redo"),
    ("⌘,", "Settings"),
    ("F1", "These keys"),
];
