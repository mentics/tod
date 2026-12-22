//! Settings: the page list and the chosen page, as two slots over the view until
//! closed (`doc/redesign/settings.md`, the mockup's Settings).

use super::view::Shell;
use crate::{
    appearance::HOVER,
    icons::icon,
    theme::{self, ThemeId},
};
use std::{cell::RefCell, rc::Rc};
use zgx::theme::tok;
use zgx::{
    compose::{View, button, component, column, prelude::*, row, switch, switch_keeping_focus, switch_or_none, text, text_signal, text_input},
    input::{EventContext, EventPhase, InputEvent, Key},
    reactive::{Runtime, Signal},
};

/// One Settings page: its group in the page list, its name, one line saying
/// what it is for, words a search also finds it by, and its content.
pub struct Page {
    pub group: &'static str,
    pub name: &'static str,
    pub about: &'static str,
    pub keywords: &'static str,
    /// The titles of its sections, in page order: each is a palette result that
    /// opens the page and scrolls to it ([`section_block`] marks the heading).
    pub sections: Vec<&'static str>,
    pub build: Rc<dyn Fn() -> View>,
}

/// One setting a search can show: the control itself, operable in place
/// (`settings.md`, REQ-SETTINGS-01). Built when shown, from the page's own model.
pub struct SearchEntry {
    pub page: &'static str,
    pub name: String,
    pub hint: String,
    /// Other words it is found by: its section and the labels of its choices.
    pub words: String,
    pub build: Rc<dyn Fn() -> View>,
}

/// A row of the page list.
#[derive(Clone, PartialEq, Eq, Hash)]
enum NavRow {
    Group(&'static str),
    Page(&'static str),
    NoMatch,
}

/// A Settings jump waiting for its section to be on screen.
struct Jump {
    page: String,
    key: String,
    at: std::time::Instant,
}

/// How long a jump waits for its section to appear (a page loads its document first).
const JUMP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

thread_local! {
    /// The sections on screen, by (page, section key).
    static ANCHORS: RefCell<std::collections::HashMap<(String, String), zgx::compose::NodeHandle>> = RefCell::default();
    static JUMP: RefCell<Option<Jump>> = const { RefCell::new(None) };
    /// The page being built: what a section made now belongs to.
    static SHOWN: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

/// A section's name as a key: lower case, one dash between its words.
pub fn section_key(title: &str) -> String {
    title.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-")
}

/// Mark `view` as the section called `title` of the page being shown, so a
/// palette result can scroll to it and focus its first control.
pub fn anchored(title: &str, view: View) -> View {
    let (page, key) = (SHOWN.get(), section_key(title));
    let mount_key = key.clone();
    view.id(format!("settings-section-{key}")).on_mount(move |node| {
        ANCHORS.with(|anchors| anchors.borrow_mut().insert((page.to_string(), mount_key.clone()), node.clone()));
        // The jump stays pending for its whole wait, not only the first mount: a
        // page opened for the first time builds again when its data arrives,
        // and the section it scrolled to is then a new node.
        let waiting = JUMP.with(|jump| {
            jump.borrow().as_ref().is_some_and(|j| j.page == page && j.key == mount_key && j.at.elapsed() < JUMP_WAIT)
        });
        if waiting {
            arrive(&node);
        }
    })
}

/// Scroll to a section and focus its first control, once the frame is laid out.
fn arrive(node: &zgx::compose::NodeHandle) {
    let node = node.clone();
    let later = node.clone();
    node.after_layout(move || {
        later.scroll_into_view(JUMP_SCROLL);
        // A section with nothing to focus (a note) stays where it scrolled to.
        later.focus_with(false);
    });
    // A page opened for the first time is still loading: rows that arrive above
    // the section push it off screen. Keep it in view while the page settles.
    // Only layout changes run this, never the user's own scrolling.
    let settling = node.clone();
    let until = std::time::Instant::now() + SETTLE_AFTER_JUMP;
    node.on_layout(move || {
        if std::time::Instant::now() < until {
            settling.scroll_into_view(JUMP_SCROLL);
        }
    });
}

/// A jump lands at once: an eased scroll still moving when the page's data
/// arrives would end short of the section, or past it.
const JUMP_SCROLL: zgx::compose::ScrollIntoView = zgx::compose::ScrollIntoView {
    block: zgx::compose::RowAlign::Start,
    inline: zgx::compose::RowAlign::Nearest,
    animate: Some(false),
};

/// How long a jump keeps its section in view while the page is still loading.
const SETTLE_AFTER_JUMP: std::time::Duration = std::time::Duration::from_secs(2);

/// A titled section of a page: its heading over `children`, which a palette
/// result can jump to.
pub fn section_block(title: &str, children: Vec<View>) -> View {
    let mut out = column().w_full().gap(8.).child(section(title));
    for child in children {
        out = out.child(child);
    }
    anchored(title, out.into())
}

/// Whether every word of `query` is in `haystack` (both lower case).
fn has_all_words(haystack: &str, query: &str) -> bool {
    query.split_whitespace().all(|word| haystack.contains(word))
}

/// The most settings a search lists.
const MAX_RESULTS: usize = 40;

/// The groups of the page list, in order (`settings.md`).
const GROUPS: [&str; 5] = ["You", "Agents", "Workspaces", "Process", "Data"];

/// The pages in the order the page list shows them within each group
/// (`doc/redesign/settings.md`, "Pages and sections", which the smoke test
/// checks this against); a page not named here comes last.
pub const PAGE_ORDER: [&str; 19] = [
    "Appearance",
    "General",
    "Notifications",
    "Keyboard shortcuts",
    "Agents",
    "Accounts",
    "Locations",
    "Cloud sandboxes",
    "Cloud VMs",
    "Databases and services",
    "Environment presets",
    "Workflows",
    "Lifecycle",
    "Reviews and requests",
    "Pull requests",
    "Shepherding",
    "Self-improvement",
    "Data and privacy",
    "Changed from default",
];

impl Shell {
    /// Every page with its group and sections, in the page list's order.
    pub fn settings_index(&self) -> Vec<(&'static str, &'static str, Vec<&'static str>)> {
        let pages = self.pages.borrow();
        let mut out = Vec::new();
        for group in GROUPS {
            let mut in_group: Vec<&Page> = pages.iter().filter(|page| page.group == group).collect();
            in_group.sort_by_key(|page| PAGE_ORDER.iter().position(|name| *name == page.name).unwrap_or(usize::MAX));
            out.extend(in_group.into_iter().map(|page| (page.group, page.name, page.sections.clone())));
        }
        out
    }

    /// Show the section `section` of the Settings page `page`: the page opens
    /// in the Settings column, scrolls to the section and focuses its first
    /// control. False when there is no such page or section.
    pub fn open_settings_section(&self, page: &str, section: &str) -> bool {
        let found = self.pages.borrow().iter().find(|p| p.name == page).and_then(|p| p.sections.iter().find(|s| **s == section).map(|s| (p.name, *s)));
        let Some((page, section)) = found else { return false };
        let key = section_key(section);
        // Recorded before Settings opens: opening it builds the page at once,
        // and each section looks for the jump as it mounts. It stays pending
        // for its wait, so a section built again when the page's data arrives
        // is scrolled to as well.
        JUMP.with(|jump| *jump.borrow_mut() = Some(Jump { page: page.to_string(), key: key.clone(), at: std::time::Instant::now() }));
        let already = self.state.with_untracked(|state| state.settings) && self.settings_page.with_untracked(|p| *p == page);
        self.set_settings(true);
        // A search would show its results instead of the page.
        self.settings_query.set(String::new());
        self.show_settings_page(page);
        // A section of the page already on screen mounts no more: go to it.
        // (Any other page builds now, and its section finds the jump.)
        if already && let Some(node) = ANCHORS.with(|a| a.borrow().get(&(page.to_string(), key)).cloned()).filter(|n| n.is_mounted()) {
            arrive(&node);
        }
        true
    }

    /// Show the Settings page called `name`.
    pub fn show_settings_page(&self, name: &'static str) {
        self.settings_page.set(name);
    }

    /// The name of the page Settings shows, to follow it changing.
    pub fn settings_page_signal(&self) -> zgx::reactive::Signal<&'static str> {
        self.settings_page.clone()
    }

    /// The page on screen, or none while Settings is closed. Follows both.
    pub fn shown_settings_page(&self) -> Option<&'static str> {
        let page = self.settings_page.get();
        self.state.with(|state| state.settings).then_some(page)
    }

    /// Add `more` below what the page called `name` already shows.
    pub fn extend_settings_page(&self, name: &str, more: Rc<dyn Fn() -> View>) {
        if let Some(page) = self.pages.borrow_mut().iter_mut().find(|page| page.name == name) {
            let first = page.build.clone();
            page.build = Rc::new(move || column().w_full().gap(14.).child(first()).child(more()).into());
        }
    }

    /// Add a page to Settings, listed under `group` in the page list.
    pub fn add_settings_page(&self, page: Page) {
        self.pages.borrow_mut().push(page);
    }

    /// Settings' own pages: Appearance and Keyboard shortcuts.
    pub(super) fn own_settings_pages(&self) {
        let shell = self.clone();
        self.add_settings_page(Page {
            group: "You",
            name: "Appearance",
            about: "How tod looks.",
            keywords: "theme dark light monochrome hover delay colour",
            sections: Vec::new(),
            build: Rc::new(move || appearance(&shell)),
        });
        let (theme_shell, hover_shell, follow_shell) = (self.clone(), self.clone(), self.clone());
        self.add_settings_entries(vec![
            SearchEntry {
                page: "Appearance",
                name: "Theme".into(),
                hint: "Monochrome uses no colour; greyed out still means inactive.".into(),
                words: "dark light monochrome colour".into(),
                build: Rc::new(move || setting_row("Theme", "Monochrome uses no colour; greyed out still means inactive.", theme_choice(&theme_shell))),
            },
            SearchEntry {
                page: "Appearance",
                name: "Hover delay".into(),
                hint: "How long to hover before information appears.".into(),
                words: "tooltip milliseconds".into(),
                build: Rc::new(move || setting_row("Hover delay", "How long to hover before information appears.", hover_field(&hover_shell))),
            },
            SearchEntry {
                page: "Keyboard shortcuts",
                name: "What a panel follows".into(),
                hint: "Opens the pin of an inspector or conversation.".into(),
                words: "key shortcut pin follow".into(),
                build: Rc::new(move || setting_row("What a panel follows", "Opens the pin of an inspector or conversation.", follow_key_field(&follow_shell))),
            },
        ]);
        let shell = self.clone();
        self.add_settings_page(Page {
            group: "You",
            name: "Keyboard shortcuts",
            about: "Keys you can change. Every hint follows.",
            keywords: "keys shortcut follow pin",
            sections: vec!["Pinned panels", "Commands you can give a key", "Views and slots", "Panels", "Palette commands"],
            build: Rc::new(move || {
                section_block(
                    "Pinned panels",
                    vec![card(vec![setting_row(
                        "What a panel follows",
                        "Opens the pin of an inspector or conversation.",
                        follow_key_field(&shell),
                    )])],
                )
            }),
        });
    }

    /// Add settings a search can show as controls.
    pub fn add_settings_entries(&self, entries: Vec<SearchEntry>) {
        self.search_entries.borrow_mut().extend(entries);
    }

    /// The settings a search finds, those named by it first, then those found
    /// by their description or choices; at most [`MAX_RESULTS`].
    fn search_results(&self, query: &str) -> Vec<(&'static str, View)> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let entries = self.search_entries.borrow();
        let mut named = Vec::new();
        let mut described = Vec::new();
        for entry in entries.iter() {
            if has_all_words(&entry.name.to_lowercase(), &query) {
                named.push(entry);
            } else if has_all_words(&format!("{} {} {} {}", entry.name, entry.hint, entry.words, entry.page).to_lowercase(), &query) {
                described.push(entry);
            }
        }
        named.into_iter().chain(described).take(MAX_RESULTS).map(|entry| (entry.page, (entry.build)())).collect()
    }

    /// The pages a search keeps, grouped and in list order.
    fn visible_pages(&self, query: &str) -> Vec<(&'static str, &'static str)> {
        let query = query.trim().to_lowercase();
        let mut out = Vec::new();
        for (group, name, _) in self.settings_index() {
            let pages = self.pages.borrow();
            let Some(page) = pages.iter().find(|page| page.name == name) else { continue };
            let haystack = format!("{} {} {}", page.name, page.about, page.keywords).to_lowercase();
            if query.is_empty() || query.split_whitespace().all(|word| haystack.contains(word)) {
                out.push((group, page.name));
            }
        }
        out
    }

    fn step_settings_page(&self, down: bool) {
        let visible = self.visible_pages(&self.settings_query.with_untracked(|v| v.clone()));
        let current = self.settings_page.with_untracked(|v| v.clone());
        let at = visible.iter().position(|(_, name)| *name == current);
        let next = match (at, down) {
            (None, _) => 0,
            (Some(at), true) => (at + 1).min(visible.len().saturating_sub(1)),
            (Some(at), false) => at.saturating_sub(1),
        };
        if let Some((_, name)) = visible.get(next) {
            self.settings_page.set(name);
        }
    }

    /// Settings (`Window`, `settings.md`): two slots over the view, the page list
    /// with its search on the left and the chosen page on the right. ↑↓ choose a
    /// page, / finds one, Escape closes.
    pub(super) fn settings_page(&self) -> View {
        let style = self.clone();
        let keys = self.clone();
        let find_node: Rc<RefCell<Option<zgx::compose::NodeHandle>>> = Default::default();
        let focus_find = find_node.clone();
        row()
            .id("settings-page")
            .absolute()
            .w_full()
            .h_full()
            .p(8.)
            .gap(8.)
            .reactive_style(move || {
                let open = style.state.with(|s| s.settings);
                let t = style.tk();
                if open { Styles::new().bg(rgba(t.window)) } else { Styles::new().hidden() }
            })
            .on_event(move |event: &mut EventContext| {
                if event.phase == EventPhase::Bubble {
                    // A search that hides the shown page shows its first match.
                    if keys.settings_finding.with_untracked(|f| *f) {
                        let visible = keys.visible_pages(&keys.settings_query.with_untracked(|q| q.clone()));
                        let current = keys.settings_page.with_untracked(|p| *p);
                        if !visible.iter().any(|(_, name)| *name == current)
                            && let Some((_, first)) = visible.first()
                        {
                            keys.settings_page.set(first);
                        }
                    }
                    return;
                }
                let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
                if modifiers.meta || modifiers.control || modifiers.alt {
                    return;
                }
                let in_find = keys.settings_finding.with_untracked(|v| v.clone());
                let handled = match key {
                    Key::ArrowUp | Key::ArrowDown if in_find || !keys.settings_in_page.with_untracked(|v| v.clone()) => {
                        keys.step_settings_page(matches!(key, Key::ArrowDown));
                        true
                    }
                    Key::Character(c) if c == "/" && !in_find => {
                        if let Some(node) = focus_find.borrow().as_ref() {
                            node.focus();
                        }
                        true
                    }
                    _ => false,
                };
                if handled {
                    event.prevent_default();
                    event.stop_propagation();
                }
            })
            .child(self.settings_list(find_node))
            .child(self.settings_content())
    }

    fn settings_list(&self, find_node: Rc<RefCell<Option<zgx::compose::NodeHandle>>>) -> View {
        View::from(self.settings_list_frame(find_node))
    }

    fn settings_list_frame(&self, find_node: Rc<RefCell<Option<zgx::compose::NodeHandle>>>) -> Frame {
        let close = self.clone();
        let list = self.clone();
        let finding = self.settings_finding.clone();
        let focused = self.settings_finding.clone();
        let in_page = self.settings_in_page.clone();
        let list_node = self.settings_list_node.clone();
        settings_frame(self, "Settings", true)
            .id("settings-list")
            .focusable(true)
            .on_mount(move |node| {
                list_node.replace(Some(node));
            })
            .w(200.)
            .shrink_0()
            .on_event(move |event: &mut EventContext| {
                if event.phase != EventPhase::Bubble && matches!(event.event, InputEvent::PointerDown { .. } | InputEvent::Focus) {
                    in_page.set(false);
                }
            })
            .child_at_title(
                ghost_icon(self, "close", "Close Settings")
                    .id("settings-close")
                    .on_click(move || close.set_settings(false))
                    .tooltip(zgx::compose::Tooltip::from("Close Settings").delay(self.hover_delay())),
            )
            .child(
                row()
                    .mx(8.)
                    .my(6.)
                    .h(theme::CONTROL_HEIGHT_SM + 6.)
                    .px(8.)
                    .gap(6.)
                    .items_center()
                    .rounded(theme::RADIUS_MD)
                    .border(1.)
                    .reactive_style({
                        let shell = self.clone();
                        move || {
                            let t = shell.tk();
                            Styles::new()
                                .bg(rgba(t.field))
                                .border_color(rgba(if focused.get() { t.focus_edge } else { t.field_edge }))
                                .text_color(rgba(t.text_tertiary))
                        }
                    })
                    .child(icon("magnifer", 14.))
                    .child(
                        text_input("Find a setting", self.settings_query.clone())
                            .id("settings-find")
                            .grow()
                            .min_w(0.)
                            // A fixed height: `h_full` under `items_center` measured the
                            // field at its text's 18px and clipped the glyphs.
                            .h(theme::CONTROL_HEIGHT_SM)
                            .bg(rgba(0))
                            .border(0.)
                            .focus(|style| style.border(0.).bg(rgba(0)))
                            .text_size(theme::TEXT_SM)
                            .placeholder("Find a setting")
                            .on_mount(move |node| {
                                find_node.replace(Some(node));
                            })
                            .on_event(move |event: &mut EventContext| {
                                match event.event {
                                    InputEvent::Focus => { finding.set(true); }
                                    InputEvent::Blur => { finding.set(false); }
                                    _ => {}
                                }
                            }),
                    )
                    .child(keycap_text(self, "/")),
            )
            .child(self.settings_nav(list))
    }

    /// The page list's rows: a group heading, a page, or the word that a search
    /// matches none. Only the rows a search adds or takes away change.
    fn settings_nav(&self, list: Shell) -> View {
        let shell = self.clone();
        component(move |cx| {
            let query = shell.settings_query.clone();
            let listed = list.clone();
            crate::list::rows(
                &cx.runtime(),
                move || {
                    let mut out = Vec::new();
                    let mut group = "";
                    let query = query.get();
                    for (page_group, name) in listed.visible_pages(&query) {
                        if page_group != group {
                            group = page_group;
                            out.push((NavRow::Group(group), ()));
                        }
                        out.push((NavRow::Page(name), ()));
                    }
                    if out.is_empty() {
                        out.push((NavRow::NoMatch, ()));
                    }
                    out
                },
                move |row, ()| match row {
                    NavRow::NoMatch => text("No setting matches").p(8.).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
                    NavRow::Group(group) => text(group.to_uppercase()).mt(8.).px(6.).h(18.).text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY),
                    NavRow::Page(name) => nav_button(&list, name),
                },
            )
            .flex_col()
            .w_full()
            .px(6.)
            .gap(1.)
        })
    }

    /// What a search finds: each setting as its own control, its page named
    /// above it, in a column that scrolls.
    fn settings_results_view(&self, query: &str) -> View {
        let found = self.search_results(query);
        let mut results = column().w_full().p(20.).gap(10.);
        if found.is_empty() {
            results = results.child(text("No setting matches. The page list shows pages that do.").id("settings-no-results").text_size(theme::TEXT_MD).text_color(tok::TEXT_SECONDARY));
        }
        for (index, (page, control)) in found.into_iter().enumerate() {
            results = results.child(
                column()
                    .id(format!("settings-result-{index}"))
                    .w_full()
                    .gap(4.)
                    .child(text(page).text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY))
                    .child(card(vec![control])),
            );
        }
        component(move |cx| {
            let offset = cx.state(0f32);
            crate::list::scrolled(offset).id("settings-results").w_full().grow().min_h(0.).child(results).into()
        })
    }

    fn settings_content(&self) -> View {
        View::from(self.settings_content_frame())
    }

    fn settings_content_frame(&self) -> Frame {
        let shell = self.clone();
        let in_page = self.settings_in_page.clone();
        let content = self.clone();
        settings_frame(self, "", false)
            .id("settings-content")
            .grow()
            .min_w(0.)
            .on_event(move |event: &mut EventContext| {
                // Keyboard focus moving into a control (Tab) puts the arrow keys
                // on that control, as a click does.
                if event.phase != EventPhase::Bubble && matches!(event.event, InputEvent::PointerDown { .. } | InputEvent::Focus) {
                    in_page.set(true);
                }
            })
            .child_at_title(switch(
                move || (shell.settings_page.get(), shell.settings_query.get().trim().to_string()),
                |(name, query), _| {
                    let title = if query.is_empty() { name.to_string() } else { format!("Results for “{query}”") };
                    text(title).id("settings-title").text_size(theme::TEXT_MD).font_weight(500)
                },
            ))
            .child(switch(
                {
                    let content = content.clone();
                    // Not the theme: its colours follow it in place, so the page
                    // keeps its scroll, drafts and folds.
                    move || (content.state.with(|s| s.settings), content.settings_page.get(), content.settings_query.get().trim().to_string())
                },
                move |(open, name, query), _| {
                    if !open {
                        return column();
                    }
                    if !query.is_empty() {
                        return content.settings_results_view(&query);
                    }
                    let (about, build) = {
                        let pages = content.pages.borrow();
                        let Some(page) = pages.iter().find(|page| page.name == name) else {
                            return column();
                        };
                        (page.about, page.build.clone())
                    };

                    // A long page scrolls inside its frame.
                    component(move |cx| {
                        let offset = cx.state(0f32);
                        // What the page builds now (its sections) belongs to it.
                        SHOWN.set(name);
                        crate::list::scrolled(offset)
                            .id(format!("settings-page-{}", name.to_lowercase().replace(' ', "-")))
                            .w_full()
                            .grow()
                            .min_h(0.)
                            .child(
                                column()
                                    .w_full()
                                    .p(20.)
                                    .gap(14.)
                                    .child(text(about).text_size(theme::TEXT_MD).text_color(tok::TEXT_SECONDARY))
                                    .child(build()),
                            )
                            .into()
                    })
                },
            ))
    }
}

/// A slot-like frame for Settings: title bar with the gear on its kind tab, the
/// title (filled in by `child_at_title`), then the body.
struct Frame {
    outer: View,
    title: View,
    body: View,
}

impl Frame {
    fn id(mut self, id: &str) -> Self {
        self.outer = self.outer.id(id.to_string());
        self
    }
    fn w(mut self, w: f32) -> Self {
        self.outer = self.outer.w(w);
        self
    }
    fn shrink_0(mut self) -> Self {
        self.outer = self.outer.shrink_0();
        self
    }
    fn grow(mut self) -> Self {
        self.outer = self.outer.grow();
        self
    }
    fn min_w(mut self, w: f32) -> Self {
        self.outer = self.outer.min_w(w);
        self
    }
    fn focusable(mut self, focusable: bool) -> Self {
        self.outer = self.outer.focusable(focusable);
        self
    }
    fn on_mount(mut self, handler: impl Fn(zgx::compose::NodeHandle) + 'static) -> Self {
        self.outer = self.outer.on_mount(handler);
        self
    }
    fn on_event(mut self, handler: impl Fn(&mut EventContext) + 'static) -> Self {
        self.outer = self.outer.on_event(handler);
        self
    }
    fn child_at_title(mut self, child: View) -> Self {
        self.title = self.title.child(child);
        self
    }
    fn child(mut self, child: View) -> Self {
        self.body = self.body.child(child);
        self
    }
}

impl From<Frame> for View {
    fn from(frame: Frame) -> View {
        frame.outer.child(frame.title).child(frame.body)
    }
}

fn settings_frame(shell: &Shell, title: &str, focus_edge: bool) -> Frame {
    let edge = shell.clone();
    let tab = shell.clone();
    let mut title_row = row()
        .h(theme::SLOT_TITLE_HEIGHT)
        .w_full()
        .shrink_0()
        .pr(6.)
        .gap(8.)
        .items_center()
        .child(
            div()
                .w(32.)
                .h_full()
                .items_center()
                .justify_center()
                .reactive_style(move || {
                    let t = tab.tk();
                    if focus_edge {
                        Styles::new().bg(rgba(t.focus_edge)).text_color(rgba(t.window))
                    } else {
                        Styles::new().bg(rgba(t.secondary)).text_color(rgba(t.text_secondary))
                    }
                })
                .child(crate::list::tip(icon("settings", 16.), "Settings")),
        );
    if !title.is_empty() {
        title_row = title_row.child(text(title.to_string()).text_size(theme::TEXT_MD).font_weight(500).grow());
    }
    Frame {
        outer: column()
            .h_full()
            .overflow_hidden()
            .rounded(theme::RADIUS_XL)
            .border(1.)
            .reactive_style(move || {
                let t = edge.tk();
                Styles::new()
                    .bg(rgba(t.surface_base))
                    .border_color(rgba(if focus_edge { t.focus_edge } else { t.border }))
            }),
        title: title_row,
        body: scroll_column(),
    }
}

fn scroll_column() -> View {
    column().w_full().grow().min_h(0.).overflow_hidden()
}

/// A heading over a card of settings (the mockup's "Shepherd", "Blockers").
pub fn section(title: &str) -> View {
    text(title.to_string()).mt(6.).text_size(theme::TEXT_MD).font_weight(600)
}

/// A card of settings rows (Appearance's look in the mockup).
pub fn card(rows: Vec<View>) -> View {
    let mut out = card_box();
    for (index, item) in rows.into_iter().enumerate() {
        if index > 0 {
            out = out.child(divider());
        }
        out = out.child(item);
    }
    out
}

/// A card whose rows follow their data in place ([`crate::list::rows`]): the
/// rows that stay keep their focus and typed text as others come and go.
pub fn keyed_card<K, T>(runtime: &Runtime, mut items: impl FnMut() -> Vec<(K, T)> + 'static, row: impl Fn(K, T) -> View + 'static) -> View
where
    K: Clone + Eq + std::hash::Hash + 'static,
    T: Clone + PartialEq + 'static,
{
    let first: Signal<Option<K>> = runtime.signal(None);
    let top = first.clone();
    card_box().child(
        crate::list::rows(
            runtime,
            move || {
                let now = items();
                top.set(now.first().map(|(key, _)| key.clone()));
                now
            },
            move |key: K, item| {
                let (first, mine) = (first.clone(), key.clone());
                // No line above the first row.
                let line = divider().reactive_style(move || {
                    if first.with(|first| first.as_ref() == Some(&mine)) { Styles::new().hidden() } else { Styles::new() }
                });
                column().w_full().child(line).child(row(key, item))
            },
        )
        .flex_col()
        .w_full(),
    )
}

fn card_box() -> View {
    column()
        .w_full()
        .max_w(760.)
        .rounded(theme::RADIUS_LG)
        .border(1.)
        .border_color(tok::BORDER)
        .bg(tok::SURFACE_RAISED)
}

fn divider() -> View {
    div().h(1.).w_full().bg(tok::BORDER_SUBTLE)
}

/// One setting: its name and what it does on the left, its control on the right.
pub fn setting_row(name: &str, hint: &str, control: View) -> View {
    setting_row_saying(name, text(hint.to_string()), control)
}

/// [`setting_row`] whose line under the name is the caller's text, which may
/// follow data.
pub fn setting_row_saying(name: &str, hint: View, control: View) -> View {
    row()
        .w_full()
        .px(12.)
        .py(9.)
        .gap(16.)
        .items_center()
        .child(
            column()
                .grow()
                .min_w(0.)
                .gap(2.)
                .child(text(name.to_string()).text_size(theme::TEXT_MD))
                .child(hint.w_full().text_wrap(true).text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY)),
        )
        .child(control)
}

/// An on/off switch with its word beside it, so the state is never colour alone
/// (CON-VISUAL-01).
pub fn toggle(id: &str, on: impl Fn() -> bool + 'static, change: impl Fn(bool) + 'static) -> View {
    let on: Rc<dyn Fn() -> bool> = Rc::new(on);
    let (word, label, fill, knob, click) = (on.clone(), on.clone(), on.clone(), on.clone(), on);
    let say = |on: bool| if on { "On" } else { "Off" }.to_string();
    row()
        .gap(8.)
        .items_center()
        .child(text_signal(move || say(word())).id(format!("{id}-state")).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
        .child(
            button()
                .id(id.to_string())
                .accessible_label_when(move || say(label()))
                .w(26.)
                .h(16.)
                .p(2.)
                .rounded(8.)
                .items_center()
                .bg(tok::BORDER_STRONG)
                .reactive_style(move || if fill() { Styles::new().bg(tok::ACCENT) } else { Styles::new() })
                .child(div().reactive_style(move || Styles::new().w(if knob() { 10. } else { 0. })))
                .child(div().w(12.).h(12.).rounded(6.).shrink_0().bg(rgba(0xffffffff)))
                .on_click(move || change(!click())),
        )
}

/// A number field: right-aligned digits and its unit inside one box. Enter
/// commits through `commit`; what it refuses is shown by the caller.
pub fn number_field(id: &str, label: &str, value: zgx::reactive::Signal<String>, unit: &str, commit: impl Fn() + 'static) -> View {
    row()
        .h(theme::CONTROL_HEIGHT_SM + 6.)
        .px(8.)
        .gap(4.)
        .items_center()
        .rounded(theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::BORDER)
        .bg(tok::SURFACE_SUNKEN)
        .child(
            text_input(label.to_string(), value)
                .id(id.to_string())
                .w(if unit.is_empty() { 28. } else { 36. })
                .h_full()
                .bg(rgba(0))
                .border(0.)
                .text_align(zgx::text_layout::TextAlign::Right)
                .font_family("Geist Mono")
                .text_size(theme::TEXT_SM)
                .on_event(move |event: &mut EventContext| {
                    if event.phase == EventPhase::Bubble {
                        return;
                    }
                    if let InputEvent::KeyDown { key: Key::Enter, .. } = &event.event {
                        commit();
                        event.prevent_default();
                        event.stop_propagation();
                    }
                }),
        )
        .children((!unit.is_empty()).then(|| text(unit.to_string()).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY)))
}

fn ghost_icon(shell: &Shell, name: &'static str, label: &str) -> View {
    let shell = shell.clone();
    button()
        .w(theme::CONTROL_HEIGHT_SM)
        .h(theme::CONTROL_HEIGHT_SM)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .justify_center()
        .accessible_label(label)
        .bg(rgba(0))
        .reactive_style(move || Styles::new().text_color(rgba(shell.tk().text_secondary)))
        .hover(|style| style.bg(tok::HOVER))
        .child(icon(name, 14.))
}

fn keycap_text(shell: &Shell, keys: &str) -> View {
    let shell = shell.clone();
    text(keys.to_string())
        .text_size(theme::TEXT_XS)
        .px(5.)
        .rounded(theme::RADIUS_SM)
        .border(1.)
        .reactive_style(move || {
            let t = shell.tk();
            Styles::new().border_color(rgba(t.border_strong)).text_color(rgba(t.text_tertiary))
        })
}

/// The theme choice: a segmented control.
fn theme_choice(shell: &Shell) -> View {
    // A segmented control: the chosen theme has a tick as well as a fill (CON-VISUAL-01).
    let mut themes = row()
        .p(2.)
        .gap(2.)
        .rounded(theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::BORDER)
        .bg(tok::INPUT_BG);
    for id in ThemeId::ALL {
        let chosen = {
            let state = shell.state.clone();
            move || state.with(|s| s.appearance.theme) == id
        };
        let (styled, named, ticked) = (chosen.clone(), chosen.clone(), chosen);
        let (paint, pick) = (shell.clone(), shell.clone());
        themes = themes.child(
            button()
                .id(format!("theme-{}", id.key()))
                .accessible_label_when(move || format!("{} theme{}", id.label(), if named() { ", selected" } else { "" }))
                .h(theme::CONTROL_HEIGHT_SM)
                .px(10.)
                .gap(4.)
                .rounded(theme::RADIUS_SM)
                .items_center()
                .border(1.)
                .reactive_style(move || {
                    let selected = styled();
                    let t = paint.tk();
                    Styles::new()
                        .border_color(rgba(if selected { t.border_strong } else { 0 }))
                        .bg(rgba(if selected { t.secondary_hover } else { 0 }))
                        .text_color(rgba(if selected { t.text_primary } else { t.text_secondary }))
                })
                .child(switch_or_none(ticked, |selected, _| selected.then(|| icon("check", 12.))))
                .child(text(id.label()).text_size(theme::TEXT_SM))
                .on_click(move || pick.set_appearance(|a| a.theme = id)),
        );
    }
    themes.into()
}

/// One page of the page list.
fn nav_button(shell: &Shell, name: &'static str) -> View {
    let chosen = {
        let page = shell.settings_page.clone();
        move || page.get() == name
    };
    let (styled, hovered, named) = (chosen.clone(), chosen.clone(), chosen);
    let open = shell.clone();
    button()
        .id(format!("settings-nav-{}", name.to_lowercase().replace(' ', "-")))
        .accessible_label_when(move || if named() { format!("{name}, shown") } else { name.to_string() })
        .h(theme::CONTROL_HEIGHT_SM + 4.)
        .w_full()
        .px(6.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .reactive_style(move || if styled() { Styles::new().bg(tok::SELECTION_ITEM) } else { Styles::new() })
        .reactive_interaction(move || {
            let hover = Styles::new().bg(if hovered() { tok::SELECTION_ITEM } else { tok::HOVER });
            Some([Some(hover), None, None, None])
        })
        .child(text(name).text_size(theme::TEXT_MD))
        .on_click(move || {
            open.settings_page.set(name);
        })
}

fn appearance(shell: &Shell) -> View {
    card(vec![
        setting_row("Theme", "Monochrome uses no colour; greyed out still means inactive.", theme_choice(shell)),
        setting_row("Hover delay", "How long to hover before information appears.", hover_field(shell)),
    ])
}

/// The one integer field: type digits, ↑/↓ step 1 (Shift 10), Enter commits, Escape
/// reverts, invalid input is refused with a message beside the field.
fn hover_field(shell: &Shell) -> View {
    let shell = shell.clone();
    component(move |cx| {
    let edge = shell.clone();
    let saved = shell.state.with(|s| s.appearance.hover_ms);
    let draft = cx.state(saved.to_string());
    let message = cx.state(String::new());
    let shell = shell.clone();
    let (keys_draft, keys_message, keys_shell) = (draft.clone(), message.clone(), shell.clone());
    let show = message.clone();
    row()
        .gap(8.)
        .items_center()
        .child(
            text_input("Hover delay", draft.clone())
                .id("hover-delay")
                .w(90.)
                .h(theme::CONTROL_HEIGHT)
                .px(8.)
                .rounded(theme::RADIUS_MD)
                .border(1.)
                .reactive_style(move || Styles::new().border_color(rgba(edge.tk().field_edge)))
                .bg(tok::INPUT_BG)
                .on_event(move |event: &mut EventContext| {
                    if event.phase == EventPhase::Bubble {
                        return;
                    }
                    let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
                    let current = keys_shell.state.with_untracked(|s| s.appearance.hover_ms);
                    let handled = match key {
                        Key::ArrowUp | Key::ArrowDown => {
                            let base = HOVER.parse(&keys_draft.get()).unwrap_or(current);
                            let next = HOVER.step(base, matches!(key, Key::ArrowUp), modifiers.shift);
                            keys_draft.set(next.to_string());
                            keys_message.set(String::new());
                            true
                        }
                        Key::Enter => {
                            match HOVER.parse(&keys_draft.get()) {
                                Ok(value) => {
                                    keys_message.set(String::new());
                                    keys_draft.set(value.to_string());
                                    keys_shell.set_appearance(|a| a.hover_ms = value);
                                }
                                Err(error) => {
                                    keys_message.set(error);
                                }
                            }
                            true
                        }
                        Key::Escape => {
                            keys_draft.set(current.to_string());
                            keys_message.set(String::new());
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        event.prevent_default();
                        event.stop_propagation();
                    }
                }),
        )
        .child(text(HOVER.unit).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
        .child(switch(
            move || show.get(),
            move |message, _| text(message).text_size(theme::TEXT_SM).text_color(tok::DANGER),
        ))
    })
}

/// The ⌘⌥P shortcut: shows the combination, and Change waits for a new one.
fn follow_key_field(shell: &Shell) -> View {
    let state = shell.state.clone();
    let shell = shell.clone();
    switch_keeping_focus(
        move || state.with(|s| (s.appearance.follow_key, s.recording.clone())),
        move |(current, recording), _| {
            let start = shell.clone();
            let paint = shell.clone();
            let shown = match &recording {
                Some(_) => "Press the new keys…  Esc cancels".to_string(),
                None => current.label(),
            };
            let mut out = column().gap(4.).child(
                row()
                    .gap(8.)
                    .items_center()
                    .child(text(shown).id("follow-key").text_size(theme::TEXT_MD))
                    .child(
                        button()
                            .id("follow-key-change")
                            .h(theme::CONTROL_HEIGHT_SM + 4.)
                            .px(10.)
                            .rounded(theme::RADIUS_MD)
                            .items_center()
                            .reactive_style(move || Styles::new().bg(rgba(paint.tk().secondary)))
                            .child(text("Change").text_size(theme::TEXT_SM))
                            .on_click(move || start.start_recording()),
                    ),
            );
            if let Some(refused) = recording.filter(|r| !r.is_empty()) {
                out = out.child(text(refused).id("follow-key-error").text_size(theme::TEXT_SM).text_color(tok::DANGER));
            }
            out
        },
    )
}
