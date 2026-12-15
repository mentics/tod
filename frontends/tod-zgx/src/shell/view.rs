//! The shell's views: title bar, slots with their title bars and focus edge, the
//! Layout and view menus, and the keys that drive them. Panel bodies are mounted
//! once and positioned by their slot's rectangle, so a panel keeps its state when
//! the arrangement changes.

use super::{
    layout::{Axis, Dir, History, Layout, PUSH_STEP, Panel, SlotId},
    views::Views,
};
use crate::theme::{self, theme};
use std::rc::Rc;
use zgx::{
    compose::{View, button, column, div, overlay, prelude::*, row, switch, switch_or_none, text},
    input::{EventContext, EventPhase, InputEvent, Key, Modifiers},
    layout::Length,
    reactive::Signal,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Layout,
    Views,
    SetPanel,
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
}

/// What a slot holds that the shell can show: its panel and the body view.
pub struct Hosted {
    pub panel: Panel,
    pub title: String,
    pub body: View,
}

#[derive(Clone)]
pub struct Shell {
    pub state: Signal<State>,
    pub available: Rc<Vec<(Panel, String)>>,
}

impl Shell {
    pub fn new(cx: &mut zgx_desktop::WindowContext, views: Views, available: Vec<(Panel, String)>) -> Self {
        Shell {
            state: cx.ui.signal(State {
                views,
                history: History::new(),
                error: String::new(),
                menu: None,
                active: true,
            }),
            available: Rc::new(available),
        }
    }

    pub fn layout(&self) -> Layout {
        self.state.with_untracked(|state| state.views.layout().clone())
    }

    /// Apply `change` to the layout as one undoable, auto-saved step.
    pub fn change(&self, change: impl FnOnce(&mut Layout) -> bool) {
        self.state.update(|state| {
            let before = state.views.layout().clone();
            let mut layout = before.clone();
            if !change(&mut layout) {
                return;
            }
            state.history.record(before);
            if let Err(error) = state.views.update(layout) {
                state.error = format!("Could not save the view: {error}");
            }
        });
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

    pub fn undo(&self) {
        self.state.update(|state| {
            let current = state.views.layout().clone();
            if let Some(previous) = state.history.undo(&current)
                && let Err(error) = state.views.update(previous)
            {
                state.error = format!("Could not save the view: {error}");
            }
        });
    }

    pub fn redo(&self) {
        self.state.update(|state| {
            let current = state.views.layout().clone();
            if let Some(next) = state.history.redo(&current)
                && let Err(error) = state.views.update(next)
            {
                state.error = format!("Could not save the view: {error}");
            }
        });
    }

    pub fn open_menu(&self, menu: Menu) {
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

    /// Keys of the shell. True when handled.
    pub fn key(&self, key: &Key, modifiers: Modifiers) -> bool {
        let primary = modifiers.primary_shortcut();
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
            match c.to_ascii_lowercase().as_str() {
                "z" if modifiers.shift => self.redo(),
                "z" => self.undo(),
                "p" => self.open_menu(Menu::SetPanel),
                _ => return false,
            }
            return true;
        }
        if matches!(key, Key::Escape) && self.state.with(|state| state.menu.is_some()) {
            self.close_menu();
            return true;
        }
        false
    }

    /// The window chrome around the slot area: title bar, the slots, menus, error.
    pub fn view(&self, hosted: Vec<Hosted>, search: impl Fn() + 'static, settings: impl Fn() + 'static) -> View {
        let shell = self.clone();
        let mut area = overlay().grow().min_w(0.).min_h(0.).relative();
        for host in hosted {
            area = area.child(self.slot_host(host));
        }
        area = area
            .child(self.empty_slots())
            .child(self.menus());
        column()
            .takes_unfocused_keys()
            .w_full()
            .h_full()
            .bg(rgba(theme().window))
            .text_color(rgba(theme().text_primary))
            .text_size(theme::TEXT_MD)
            .on_event(move |event: &mut EventContext| {
                if event.phase == EventPhase::Bubble {
                    return;
                }
                if let InputEvent::KeyDown { key, modifiers, repeat: _ } = &event.event
                    && shell.key(key, *modifiers)
                {
                    event.prevent_default();
                    event.stop_propagation();
                }
            })
            .child(self.title_bar(search, settings))
            .child(area.p(8.))
            .child(self.error_bar())
    }

    fn title_bar(&self, search: impl Fn() + 'static, settings: impl Fn() + 'static) -> View {
        let t = theme();
        let picker = self.clone();
        let layout_menu = self.clone();
        let state = self.state.clone();
        row()
            .h(theme::TITLEBAR_HEIGHT)
            .w_full()
            .px(12.)
            .gap(8.)
            .items_center()
            .border_color(rgba(t.border_subtle))
            .child(
                bar_button_dynamic(move || state.with(|s| format!("{}  ⌘⌥V", s.views.current_name())))
                    .id("view-picker")
                    .accessible_label("View picker")
                    .on_click(move || picker.open_menu(Menu::Views)),
            )
            .child(bar_button("Layout  ⌘⌥L").id("layout-menu").on_click(move || layout_menu.open_menu(Menu::Layout)))
            .child(div().grow())
            .child(
                bar_button(if cfg!(target_os = "macos") { "Search tod  ⌘K" } else { "Search tod  Ctrl+K" })
                    .id("open-palette")
                    .on_click(search),
            )
            .child(bar_button("Settings  ⌘,").id("open-settings").on_click(settings))
    }

    /// One mounted panel: its slot's title bar, the body, and the focus edge.
    fn slot_host(&self, host: Hosted) -> View {
        let t = theme();
        let Hosted { panel, title, body } = host;
        let rect_shell = self.clone();
        let click_shell = self.clone();
        let rect_panel = panel.clone();
        let tab = panel.kind_name().chars().next().unwrap_or('?').to_string();
        let kind = panel.kind_name();
        column()
            .id(format!("slot-{}", kind.to_lowercase()))
            .absolute()
            .overflow_hidden()
            .rounded(theme::RADIUS_XL)
            .border(1.)
            .bg(rgba(t.surface_base))
            .reactive_style(move || {
                let state = rect_shell.state.get();
                let layout = state.views.layout();
                let Some(slot) = slot_of(layout, &rect_panel) else {
                    return Styles::new().hidden();
                };
                let t = theme();
                let focused = slot == layout.focus();
                place(layout.rects()[&slot]).border_color(rgba(if focused && state.active {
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
                    if let Some(slot) = slot_of(&layout, &panel) {
                        click_shell.focus(slot);
                    }
                }
            })
            .child(
                row()
                    .h(theme::SLOT_TITLE_HEIGHT)
                    .w_full()
                    .items_center()
                    .child(
                        div()
                            .w(28.)
                            .h_full()
                            .items_center()
                            .justify_center()
                            .bg(rgba(t.focus_edge))
                            .accessible_label(kind)
                            .child(text(tab).text_size(theme::TEXT_SM).text_color(rgba(t.window))),
                    )
                    .child(text(title).px(10.).text_size(theme::TEXT_MD)),
            )
            .child(div().grow().min_h(0.).child(body))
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
                        layout
                            .slots()
                            .filter(|slot| {
                                layout.panel(*slot).is_none_or(|panel| !available.iter().any(|(held, _)| held == panel))
                            })
                            .map(|slot| (slot, slot == layout.focus(), layout.rects()[&slot].into_key()))
                            .collect::<Vec<_>>()
                    })
                }
            },
            move |slots, _| {
                let t = theme();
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
        switch_or_none(move || state.with(|s| s.menu), move |menu, _| {
            let menu = menu?;
            let t = theme();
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
                Menu::SetPanel => {
                    for (panel, label) in shell.available.iter().cloned() {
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
            Some(
                column()
                    .absolute()
                    .top(8.)
                    .left(if menu == Menu::Layout { 150. } else { 8. })
                    .rounded(theme::RADIUS_LG)
                    .border(1.)
                    .border_color(rgba(t.border_strong))
                    .bg(rgba(t.menu))
                    .child(list),
            )
        })
    }

    fn error_bar(&self) -> View {
        let state = self.state.clone();
        let dismiss = self.clone();
        switch_or_none(move || state.with(|s| s.error.clone()), move |error, _| {
            if error.is_empty() {
                return None;
            }
            let dismiss = dismiss.clone();
            let t = theme();
            Some(
                row()
                    .w_full()
                    .p(8.)
                    .gap(8.)
                    .items_center()
                    .bg(rgba(t.surface_raised))
                    .child(text("⊗").text_color(rgba(t.danger)))
                    .child(text(error).grow().text_wrap(true))
                    .child(bar_button("Dismiss").on_click(move || { dismiss.state.update(|s| s.error.clear()); })),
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
        ("Undo  ⌘Z", "layout-undo", |s| s.undo()),
        ("Redo  ⌘⇧Z", "layout-redo", |s| s.redo()),
    ]
}

fn bar_button(label: impl Into<String>) -> View {
    let t = theme();
    button()
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(rgba(t.secondary))
        .hover(|style| style.bg(rgba(theme().secondary_hover)))
        .child(text(label.into()).text_size(theme::TEXT_SM))
}

fn bar_button_dynamic(label: impl Fn() -> String + 'static) -> View {
    let t = theme();
    let label = Rc::new(label);
    button()
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(rgba(t.secondary))
        .hover(|style| style.bg(rgba(theme().secondary_hover)))
        .child(switch(move || label(), |label, _| text(label).text_size(theme::TEXT_SM)))
}

fn menu_item(label: impl Into<String>) -> View {
    button()
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .w_full()
        .px(8.)
        .rounded(theme::RADIUS_SM)
        .items_center()
        .hover(|style| style.bg(rgba(theme().hover)))
        .child(text(label.into()).text_size(theme::TEXT_MD))
}
