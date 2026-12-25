//! The Log panel (`doc/redesign/status-bar.md`, REQ-LOG-01): what tod, its
//! daemon and its command-line tools logged, newest first, as it is written.
//! It is opened from the status bar's count of new errors and warnings. The
//! files are read by [`feed::Feed`]; the panel shows, filters and copies.

pub mod feed;
pub mod window;

use crate::{
    shell::{
        layout::{Panel, SlotId},
        view::{Shell, Tone},
    },
    theme,
};
use feed::{Feed, News};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ops::RangeInclusive,
    rc::Rc,
    sync::Arc,
};
use tod_core::logging::reader::{Entry, Filter, Level, Source, Unseen};
use zgx::{
    compose::{NodeHandle, prelude::*},
    input::{EventPhase, InputEvent, Key},
    platform::PlatformService,
    reactive::{Effect, Runtime, Signal},
    text_layout::TextOverflow,
    theme::tok,
};
use zgx_desktop::TaskSpawner;

const ROW: f32 = 24.;
/// Rows a page key moves.
const PAGE: isize = 10;
const LEVELS: [(Level, &str); 3] = [(Level::Trace, "All"), (Level::Warn, "Warnings"), (Level::Error, "Errors")];
const SOURCES: [(Option<Source>, &str); 4] =
    [(None, "All"), (Some(Source::App), "App"), (Some(Source::Daemon), "Daemon"), (Some(Source::Tools), "Tools")];

/// What the status bar says of `unseen`, and how strongly.
pub fn count_label(unseen: Unseen) -> (String, Tone) {
    let several = |n: usize, one: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    };
    match (unseen.errors, unseen.warnings) {
        (0, 0) => ("Log".into(), Tone::Quiet),
        (0, warnings) => (several(warnings, "warning"), Tone::Warning),
        (errors, 0) => (several(errors, "error"), Tone::Danger),
        (errors, warnings) => (format!("{}, {}", several(errors, "error"), several(warnings, "warning")), Tone::Danger),
    }
}

/// Log each error a window shows. `shown` reads one of its messages.
pub fn record_errors(runtime: &Runtime, shown: impl Fn() -> String + 'static) -> Effect {
    let last = RefCell::new(String::new());
    runtime.effect_now(move || {
        let now = shown();
        if *last.borrow() != now {
            if !now.is_empty() {
                tracing::error!("{now}");
            }
            *last.borrow_mut() = now;
        }
    })
}

/// Every Log panel of one window.
#[derive(Clone)]
pub struct Logs {
    feed: Feed,
    news: Signal<News>,
    runtime: Runtime,
    tasks: TaskSpawner,
    panels: Rc<RefCell<BTreeMap<SlotId, LogPanel>>>,
    /// Opens Report a problem.
    report: Rc<dyn Fn()>,
}

impl Logs {
    pub fn new(runtime: Runtime, tasks: TaskSpawner, feed: Feed, report: Rc<dyn Fn()>) -> Self {
        let mut told = feed.news();
        let news = runtime.signal(told.borrow_and_update().clone());
        let heard = news.clone();
        tasks.spawn(async move {
            // Ends with the feed.
            while told.changed().await.is_ok() {
                let now = told.borrow_and_update().clone();
                heard.set(now);
            }
        });
        Self { feed, news, runtime, tasks, panels: Default::default(), report }
    }

    /// The panel's title and the status bar's way in.
    pub fn attach(&self, shell: &Shell) {
        let (count, titles) = (self.news.clone(), self.clone());
        shell.set_log(Rc::new(move || count_label(count.with(|news| news.unseen))));
        shell.set_title(&Panel::Log, Rc::new(move |slot| titles.title(slot)));
    }

    fn panel(&self, slot: SlotId) -> LogPanel {
        if let Some(panel) = self.panels.borrow().get(&slot) {
            return panel.clone();
        }
        // Opened because of a count, it starts on what was counted.
        let counted = self.news.with_untracked(|news| news.unseen != Unseen::default());
        let level = if counted { Level::Warn } else { Level::Trace };
        let panel = LogPanel::new(self, slot, Filter { level, ..Default::default() });
        self.panels.borrow_mut().insert(slot, panel.clone());
        panel
    }

    pub fn view(&self, slot: SlotId) -> View {
        self.panel(slot).view()
    }

    fn title(&self, slot: SlotId) -> View {
        self.panel(slot).title()
    }
}

/// One Log panel: its filter, its place, and what is marked.
#[derive(Clone)]
struct LogPanel {
    slot: SlotId,
    logs: Logs,
    level: Signal<Level>,
    source: Signal<Option<Source>>,
    query: Signal<String>,
    shown: Signal<Rc<Vec<Arc<Entry>>>>,
    /// False until the first answer: nothing to say about an empty list yet.
    loaded: Signal<bool>,
    offset: Signal<f32>,
    height: Signal<f32>,
    /// The entry the cursor is on, and the other end of a marked range.
    cursor: Signal<Option<u64>>,
    anchor: Signal<Option<u64>>,
    /// The newest entry when the list was last at its top.
    top: Signal<Option<u64>>,
    /// The latest question asked of the feed: older answers are dropped.
    asked: Rc<Cell<u64>>,
    filter: Rc<RefCell<Filter>>,
    list: Rc<RefCell<Option<NodeHandle>>>,
    search: Rc<RefCell<Option<NodeHandle>>>,
    copied: Signal<String>,
}

fn position(entries: &[Arc<Entry>], seq: u64) -> Option<usize> {
    entries.iter().position(|entry| entry.seq == seq)
}

/// Where the list is to be scrolled so what is at the top of the view stays
/// there when `was` becomes `now`. At the very top it stays at the top, so the
/// newest keep showing.
fn kept_offset(was: &[Arc<Entry>], now: &[Arc<Entry>], offset: f32) -> f32 {
    if offset < 1. {
        return 0.;
    }
    let first = (offset / ROW).floor() as usize;
    was.iter()
        .enumerate()
        .skip(first)
        .find_map(|(at, entry)| Some((at, position(now, entry.seq)?)))
        .map_or(0., |(at, to)| (offset + (to as f32 - at as f32) * ROW).max(0.))
}

/// Scrolled just enough to show the row `index`.
fn revealed(index: usize, offset: f32, height: f32) -> f32 {
    let at = index as f32 * ROW;
    if at < offset {
        at
    } else if at + ROW > offset + height {
        at + ROW - height
    } else {
        offset
    }
}

impl LogPanel {
    fn new(logs: &Logs, slot: SlotId, filter: Filter) -> Self {
        let runtime = &logs.runtime;
        Self {
            slot,
            logs: logs.clone(),
            level: runtime.signal(filter.level),
            source: runtime.signal(filter.source),
            query: runtime.signal(filter.query.clone()),
            shown: runtime.signal(Rc::default()),
            loaded: runtime.signal(false),
            offset: runtime.signal(0.),
            height: runtime.signal(0.),
            cursor: runtime.signal(None),
            anchor: runtime.signal(None),
            top: runtime.signal(None),
            asked: Default::default(),
            filter: Rc::new(RefCell::new(filter)),
            list: Default::default(),
            search: Default::default(),
            copied: runtime.signal(String::new()),
        }
    }

    fn id(&self, name: &str) -> String {
        format!("s{}-log-{name}", self.slot)
    }

    /// Ask for the entries again: something was logged, or the filter changed.
    fn load(&self, filter: Filter) {
        let refiltered = *self.filter.borrow() != filter;
        *self.filter.borrow_mut() = filter.clone();
        let token = self.asked.get() + 1;
        self.asked.set(token);
        // Nothing that counts as new is left out, so showing it is seeing it.
        let all = filter.level <= Level::Warn && filter.source.is_none() && filter.query.trim().is_empty();
        let answer = self.logs.feed.entries(filter);
        let panel = self.clone();
        self.logs.tasks.spawn(async move {
            let entries = match answer.await {
                Ok(entries) => entries,
                Err(error) => {
                    tracing::error!("Could not search the log. {error}");
                    return;
                }
            };
            if panel.asked.get() == token {
                panel.apply(entries, refiltered);
                if all && panel.logs.news.with_untracked(|news| news.unseen != Unseen::default()) {
                    panel.logs.feed.mark_seen();
                }
            }
        });
    }

    fn apply(&self, entries: Vec<Arc<Entry>>, refiltered: bool) {
        let was = self.shown.with_untracked(Rc::clone);
        let offset = if refiltered { 0. } else { kept_offset(&was, &entries, self.offset.with_untracked(|o| *o)) };
        for end in [&self.cursor, &self.anchor] {
            if end.with_untracked(|seq| seq.is_some_and(|seq| position(&entries, seq).is_none())) {
                end.set(None);
            }
        }
        self.shown.set(Rc::new(entries));
        self.offset.set(offset);
        self.loaded.set(true);
    }

    /// The rows marked: the cursor's, or the range to its other end.
    fn marked(&self) -> Option<RangeInclusive<usize>> {
        let (cursor, anchor) = (self.cursor.get()?, self.anchor.get());
        self.shown.with(|shown| {
            let at = position(shown, cursor)?;
            let other = anchor.and_then(|seq| position(shown, seq)).unwrap_or(at);
            Some(at.min(other)..=at.max(other))
        })
    }

    fn point_at(&self, index: usize, extend: bool) {
        let Some(seq) = self.shown.with_untracked(|shown| shown.get(index).map(|entry| entry.seq)) else { return };
        if !extend {
            self.anchor.set(None);
        } else if self.anchor.with_untracked(Option::is_none) {
            self.anchor.set(self.cursor.with_untracked(|cursor| *cursor));
        }
        self.cursor.set(Some(seq));
        self.copied.set(String::new());
        let (offset, height) = (self.offset.with_untracked(|o| *o), self.height.with_untracked(|h| *h));
        if height > 0. {
            self.offset.set(revealed(index, offset, height));
        }
    }

    fn step(&self, by: isize, extend: bool) {
        let count = self.shown.with_untracked(|shown| shown.len());
        if count == 0 {
            return;
        }
        let at = self.cursor.with_untracked(|c| *c).and_then(|seq| self.shown.with_untracked(|shown| position(shown, seq)));
        let to = match at {
            Some(at) => (at as isize).saturating_add(by).clamp(0, count as isize - 1) as usize,
            // The first key goes to the first row in view.
            None => ((self.offset.with_untracked(|o| *o) / ROW).ceil() as usize).min(count - 1),
        };
        self.point_at(to, extend);
    }

    fn unmark(&self) -> bool {
        self.anchor.set(None);
        self.cursor.set(None)
    }

    /// The marked entries as text, in the order they were logged.
    fn text(&self) -> Option<(usize, String)> {
        let marked = self.marked()?;
        Some((marked.clone().count(), self.shown.with(|shown| as_text(&shown[marked]))))
    }

    fn copy(&self, platform: Option<&PlatformService>) -> bool {
        let Some((count, text)) = self.text() else { return false };
        let done = platform.is_some_and(|platform| platform.0.set_clipboard_text(text));
        self.copied.set(match (done, count) {
            (true, 1) => "Copied".into(),
            (true, n) => format!("Copied {n} entries"),
            (false, _) => "Could not copy: the clipboard refused it.".into(),
        });
        true
    }

    fn cycle_level(&self) {
        let now = self.level.with_untracked(|level| *level);
        let at = LEVELS.iter().position(|(level, _)| *level == now).unwrap_or(0);
        self.level.set(LEVELS[(at + 1) % LEVELS.len()].0);
    }

    fn cycle_source(&self) {
        let now = self.source.with_untracked(|source| *source);
        let at = SOURCES.iter().position(|(source, _)| *source == now).unwrap_or(0);
        self.source.set(SOURCES[(at + 1) % SOURCES.len()].0);
    }

    /// The list's keys. `plain`: no modifier but Shift.
    fn key(&self, key: &Key, shift: bool, plain: bool, platform: Option<&PlatformService>) -> bool {
        match key {
            Key::Character(c) if !plain => return c.eq_ignore_ascii_case("c") && self.copy(platform),
            _ if !plain => return false,
            Key::ArrowDown => self.step(1, shift),
            Key::ArrowUp => self.step(-1, shift),
            Key::PageDown => self.step(PAGE, shift),
            Key::PageUp => self.step(-PAGE, shift),
            Key::Home => self.step(isize::MIN / 2, shift),
            Key::End => self.step(isize::MAX / 2, shift),
            // Off the entry first; then Escape is the slot's (it closes a peek).
            Key::Escape => return self.unmark(),
            Key::Character(c) if c == "/" => {
                let search = self.search.borrow().clone();
                if let Some(search) = search {
                    search.focus();
                }
            }
            Key::Character(c) if c.eq_ignore_ascii_case("l") => self.cycle_level(),
            Key::Character(c) if c.eq_ignore_ascii_case("s") => self.cycle_source(),
            Key::Character(c) if c.eq_ignore_ascii_case("c") => return self.copy(platform),
            _ => return false,
        }
        true
    }

    fn focus_list(&self) {
        let list = self.list.borrow().clone();
        if let Some(list) = list {
            list.focus();
        }
    }

    fn title(&self) -> View {
        let (shown, loaded) = (self.shown.clone(), self.loaded.clone());
        row().w_full().min_w(0.).gap(10.).items_center().child(text("Log").text_size(theme::TEXT_MD).font_weight(500)).child(
            text_signal(move || match (loaded.get(), shown.with(|shown| shown.len())) {
                (false, _) => String::new(),
                (true, 1) => "1 entry".into(),
                (true, n) => format!("{n} entries"),
            })
            .id(self.id("count"))
            .text_size(theme::TEXT_SM)
            .text_color(tok::TEXT_TERTIARY),
        )
    }

    /// Buttons of which one is on, in one frame.
    fn choice<T: Copy + PartialEq + 'static>(&self, name: &str, options: &'static [(T, &'static str)], value: &Signal<T>) -> View {
        let mut group = row().p(2.).gap(2.).rounded(theme::RADIUS_MD).border(1.).border_color(tok::BORDER).bg(tok::SURFACE_SUNKEN);
        for &(option, label) in options {
            let (on, set) = (value.clone(), value.clone());
            group = group.child(
                button()
                    .id(self.id(&format!("{name}-{}", label.to_lowercase())))
                    .accessible_label(format!("{name}: {label}"))
                    .focusable(false)
                    .h(20.)
                    .px(8.)
                    .rounded(theme::RADIUS_SM)
                    .items_center()
                    .reactive_style(move || {
                        if on.get() == option {
                            Styles::new().bg(tok::BUTTON_HOVER).text_color(tok::TEXT_PRIMARY)
                        } else {
                            Styles::new().bg(tok::SURFACE_SUNKEN).text_color(tok::TEXT_SECONDARY)
                        }
                    })
                    .child(text(label).text_size(theme::TEXT_SM))
                    .on_click(move || {
                        set.set(option);
                    }),
            );
        }
        group
    }

    fn toolbar(&self) -> View {
        let (mounted, keys, report) = (self.search.clone(), self.clone(), self.logs.report.clone());
        row()
            .w_full()
            .flex_wrap()
            .gap(8.)
            .px(8.)
            .pb(6.)
            .items_center()
            .child(self.choice("level", &LEVELS, &self.level))
            .child(self.choice("source", &SOURCES, &self.source))
            .child(
                text_input("Search the log", self.query.clone())
                    .id(self.id("search"))
                    .placeholder("Search")
                    .grow()
                    .min_w(120.)
                    .h(26.)
                    .px(8.)
                    .rounded(theme::RADIUS_MD)
                    .border(1.)
                    .border_color(tok::BORDER)
                    .bg(tok::SURFACE_SUNKEN)
                    .text_size(theme::TEXT_SM)
                    .on_mount(move |node| *mounted.borrow_mut() = Some(node))
                    .on_event(move |event| {
                        if event.phase == EventPhase::Bubble {
                            return;
                        }
                        let InputEvent::KeyDown { key, .. } = &event.event else { return };
                        match key {
                            // Escape clears the search, then leaves it.
                            Key::Escape => {
                                if keys.query.with_untracked(String::is_empty) {
                                    keys.focus_list();
                                } else {
                                    keys.query.set(String::new());
                                }
                            }
                            Key::Enter | Key::ArrowDown => {
                                keys.focus_list();
                                keys.step(0, false);
                            }
                            _ => return,
                        }
                        event.prevent_default();
                        event.stop_propagation();
                    }),
            )
            .child(
                button()
                    .id(self.id("report"))
                    .h(26.)
                    .px(8.)
                    .shrink_0()
                    .rounded(theme::RADIUS_MD)
                    .items_center()
                    .bg(tok::BUTTON_BG)
                    .hover(|style| style.bg(tok::BUTTON_HOVER))
                    .child(text("Report a problem…").text_size(theme::TEXT_SM))
                    .on_click(move || report()),
            )
    }

    fn row(&self, index: Signal<usize>, entry: &Arc<Entry>) -> View {
        let mark = self.clone();
        let click = self.clone();
        let (seq, at) = (entry.seq, index.clone());
        let small = |words: String, width: f32| text(words).w(width).shrink_0().text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY);
        row()
            .id(self.id(&format!("row-{seq}")))
            .w_full()
            .h(ROW)
            .px(8.)
            .gap(8.)
            .items_center()
            .rounded(theme::RADIUS_SM)
            .focusable(false)
            .hover(|style| style.bg(tok::HOVER))
            .reactive_style(move || {
                if mark.marked().is_some_and(|marked| marked.contains(&at.get())) {
                    Styles::new().bg(tok::SELECTION_ITEM)
                } else {
                    Styles::new()
                }
            })
            .on_click_with(move |modifiers| {
                click.point_at(index.with_untracked(|i| *i), modifiers.shift);
                click.focus_list();
            })
            .child(small(entry.time_text(chrono::Local::now()), 92.))
            .child(text(entry.level.label()).w(50.).shrink_0().text_size(theme::TEXT_XS).text_color(level_color(entry.level)))
            .child(small(entry.source.label().into(), 44.))
            .child(
                text(entry.summary().to_string())
                    .grow()
                    .min_w(0.)
                    .text_size(theme::TEXT_SM)
                    .text_overflow(TextOverflow::Ellipsis),
            )
    }

    fn rows(&self, platform: Option<Rc<PlatformService>>) -> View {
        let (count, keys, build, panel) = (self.shown.clone(), self.shown.clone(), self.shown.clone(), self.clone());
        let (listen, mounted, height) = (self.clone(), self.list.clone(), self.height.clone());
        let active = self.clone();
        let list = zgx::compose::virtual_list(
            self.offset.clone(),
            ROW,
            6,
            move || count.with(|shown| shown.len()),
            move |index| keys.with(|shown| shown.get(index).map_or(u64::MAX, |entry| entry.seq)),
            move |index, _key, _cx| {
                let (build, panel) = (build.clone(), panel.clone());
                let at = index.clone();
                switch(
                    move || {
                        let at = at.get();
                        build.with(|shown| shown.get(at).cloned())
                    },
                    move |entry, _| entry.map_or_else(div, |entry| panel.row(index.clone(), &entry)),
                )
            },
        )
        .id(self.id("rows"))
        .scrollbar_style(crate::list::scrollbar_style())
        .w_full()
        .h_full()
        .focusable(true)
        .accessible_label("Log entries")
        .active_descendant(move || active.cursor.get().map(|seq| active.id(&format!("row-{seq}"))))
        .on_mount(move |node| {
            let sized = node.clone();
            node.on_layout(move || {
                if let Some(scene) = sized.scene() {
                    let now = scene.borrow().bounds(sized.node()).height;
                    if now > 0. && (height.with_untracked(|h| *h) - now).abs() > 0.5 {
                        height.set(now);
                    }
                }
            });
            *mounted.borrow_mut() = Some(node);
        })
        .on_event(move |event| {
            if event.phase != EventPhase::Target {
                return;
            }
            let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
            let plain = !(modifiers.meta || modifiers.control || modifiers.alt);
            if (plain || modifiers.primary_shortcut()) && listen.key(key, modifiers.shift, plain, platform.as_deref()) {
                event.prevent_default();
                event.stop_propagation();
            }
        });
        let empty = self.clone();
        let nothing = switch_or_none(
            move || empty.loaded.get() && empty.shown.with(|shown| shown.is_empty()),
            {
                let id = self.id("empty");
                let panel = self.clone();
                move |is_empty: bool, _| {
                    is_empty.then(|| {
                        let (level, source, query) = (panel.level.clone(), panel.source.clone(), panel.query.clone());
                        text_signal(move || {
                            if level.get() == Level::Trace && source.get().is_none() && query.with(|q| q.trim().is_empty()) {
                                "Nothing has been logged yet.".into()
                            } else {
                                "No entries match.".into()
                            }
                        })
                        .id(id.clone())
                        .absolute()
                        .top(0.)
                        .left(0.)
                        .p(12.)
                        .text_size(theme::TEXT_SM)
                        .text_color(tok::TEXT_SECONDARY)
                    })
                }
            },
        );
        overlay().w_full().h_full().child(list).child(nothing).child(self.newer())
    }

    /// "3 new" over a list that is scrolled away from its top.
    fn newer(&self) -> View {
        let (read, jump) = (self.clone(), self.clone());
        let id = self.id("newer");
        switch_or_none(
            move || {
                let newer = read.top.get().and_then(|top| read.shown.with(|shown| position(shown, top)))?;
                (newer > 0).then_some(newer)
            },
            move |newer, _| {
                newer.map(|newer| {
                    let offset = jump.offset.clone();
                    row().absolute().top(6.).left(0.).right(0.).justify_center().child(
                        button()
                            .id(id.clone())
                            .focusable(false)
                            .h(22.)
                            .px(10.)
                            .gap(4.)
                            .items_center()
                            .rounded(11.)
                            .bg(tok::BUTTON_BG)
                            .hover(|style| style.bg(tok::BUTTON_HOVER))
                            .child(text(format!("↑ {newer} new")).text_size(theme::TEXT_SM))
                            .on_click(move || {
                                offset.set(0.);
                            }),
                    )
                })
            },
        )
    }

    /// The whole of what is marked, as text the user can select, and Copy.
    fn detail(&self, platform: Option<Rc<PlatformService>>) -> View {
        let (read, panel) = (self.clone(), self.clone());
        switch_or_none(
            move || {
                let marked = read.marked()?;
                let shown = read.shown.with(Rc::clone);
                Some((marked.clone().count(), shown[*marked.start()].clone()))
            },
            move |marked, cx| {
                let (count, entry) = marked?;
                let (head, body) = if count == 1 {
                    let from = if entry.target.is_empty() { entry.source.label().to_string() } else { format!("{} · {}", entry.source.label(), entry.target) };
                    let at = entry.at.with_timezone(&chrono::Local).format("%b %-d, %H:%M:%S%.3f");
                    (format!("{} · {at} · {from}", entry.level.label()), entry.message.clone())
                } else {
                    (format!("{count} entries marked"), String::new())
                };
                let (copy, clipboard, copied) = (panel.clone(), platform.clone(), panel.copied.clone());
                let scrolled = cx.runtime().signal(0.);
                let bar = row()
                    .w_full()
                    .gap(8.)
                    .items_center()
                    .child(
                        text(head)
                            .id(panel.id("detail-head"))
                            .grow()
                            .min_w(0.)
                            .text_size(theme::TEXT_SM)
                            .text_color(tok::TEXT_SECONDARY)
                            .text_overflow(TextOverflow::Ellipsis),
                    )
                    .child(text_signal(move || copied.get()).id(panel.id("copied")).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                    .child(
                        button()
                            .id(panel.id("copy"))
                            .focusable(false)
                            .h(22.)
                            .px(8.)
                            .rounded(theme::RADIUS_SM)
                            .items_center()
                            .bg(tok::BUTTON_BG)
                            .hover(|style| style.bg(tok::BUTTON_HOVER))
                            .child(text("Copy").text_size(theme::TEXT_SM))
                            .on_click(move || {
                                copy.copy(clipboard.as_deref());
                            }),
                    );
                let mut out = column()
                    .id(panel.id("detail"))
                    .w_full()
                    .shrink_0()
                    .px(8.)
                    .py(6.)
                    .gap(4.)
                    .selectable(true)
                    .child(div().w_full().h(1.).bg(tok::BORDER))
                    .child(bar);
                if count == 1 {
                    out = out.child(
                        crate::list::scrolled(scrolled).w_full().max_h(180.).child(
                            text(body)
                                .id(panel.id("message"))
                                .w_full()
                                .font_family("Geist Mono")
                                .text_wrap(true)
                                .text_size(theme::TEXT_SM),
                        ),
                    );
                }
                Some(out)
            },
        )
    }

    /// Where the files are, for what the panel does not hold.
    fn footer(&self) -> View {
        let (news, source) = (self.logs.news.clone(), self.source.clone());
        let feed = self.logs.feed.clone();
        text_signal(move || {
            let lead = if news.with(|news| news.older) { "Older entries are in the files: " } else { "Read from " };
            format!("{lead}{}", feed.whereabouts(source.get()))
        })
        .id(self.id("files"))
        .w_full()
        .px(8.)
        .py(4.)
        .selectable(true)
        .text_wrap(true)
        .text_size(theme::TEXT_XS)
        .text_color(tok::TEXT_TERTIARY)
    }

    fn view(&self) -> View {
        let panel = self.clone();
        component(move |cx| {
            // Only a panel that is on screen reads and marks what it shows as seen.
            let ask = panel.clone();
            cx.retain(panel.logs.runtime.effect_now(move || {
                ask.logs.news.with(|news| news.serial);
                ask.load(Filter { level: ask.level.get(), source: ask.source.get(), query: ask.query.get() });
            }));
            let follow = panel.clone();
            cx.retain(panel.logs.runtime.effect_now(move || {
                let newest = follow.shown.with(|shown| shown.first().map(|entry| entry.seq));
                if follow.offset.get() < 1. {
                    follow.top.set(newest);
                }
            }));
            let platform = cx.try_service::<PlatformService>();
            let news = panel.logs.news.clone();
            let error_id = panel.id("error");
            let error = switch_or_none(
                move || news.with(|news| news.error.clone()),
                move |error, _| {
                    error.map(|error| {
                        text(error)
                            .id(error_id.clone())
                            .w_full()
                            .px(8.)
                            .pb(6.)
                            .selectable(true)
                            .text_wrap(true)
                            .text_size(theme::TEXT_SM)
                            .text_color(tok::DANGER)
                    })
                },
            );
            column()
                .id(panel.id("panel"))
                .w_full()
                .h_full()
                .child(panel.toolbar())
                .child(error)
                .child(div().w_full().grow().min_h(0.).px(4.).child(panel.rows(platform.clone())))
                .child(panel.detail(platform))
                .child(panel.footer())
        })
    }
}

/// The status bar says what the daemon logged, and leads to it (part of the
/// window's smoke test, on its scratch data root).
pub async fn smoke_test(feed: &Feed, own: &window::LogWindow, ui: &zgx::widgets::WeakUi, shell: &Shell, view: &zgx::compose::ViewHandle) -> bool {
    match smoke_steps(feed, own, ui, shell, view).await {
        Ok(()) => true,
        Err(error) => {
            eprintln!("The log panel's smoke test failed. {error}");
            false
        }
    }
}

async fn smoke_steps(feed: &Feed, own: &window::LogWindow, ui: &zgx::widgets::WeakUi, shell: &Shell, view: &zgx::compose::ViewHandle) -> Result<(), String> {
    let place = feed.places().iter().find(|(source, _)| *source == Source::Daemon).map(|(_, place)| place.clone());
    let place = place.ok_or("the daemon has no log")?;
    std::fs::create_dir_all(place.parent().ok_or("the daemon's log has no directory")?).map_err(|error| error.to_string())?;
    let now = chrono::Utc::now().to_rfc3339();
    let lines = format!("{now} ERROR tod_agentd: The smoke test broke\n{now}  INFO tod_agentd: The smoke test went on\n");
    std::fs::write(&place, lines).map_err(|error| error.to_string())?;
    let news = feed.news();
    let until = async |what: &str, done: &dyn Fn() -> Result<bool, String>| -> Result<(), String> {
        for _ in 0..100 {
            if done()? {
                return Ok(());
            }
            zgx::timer::sleep(std::time::Duration::from_millis(100)).await;
        }
        Err(format!("{what} did not happen within 10 seconds"))
    };
    until("the status bar's count", &|| Ok(news.borrow().unseen == Unseen { errors: 1, warnings: 0 })).await?;
    crate::click_on(ui, view, "status-log")?;
    until("the log's window", &|| Ok(own.shown().is_some())).await?;
    let first = own.shown().ok_or("the log's window closed")?;
    if shell.layout().float().is_some_and(|float| float.panel == Panel::Log) {
        return Err("the log opened over the slots, not in a window of its own".into());
    }
    let (ui, view, slot) = (&first.ui, &first.view, window::SLOT);
    let click = |id: &str| crate::click_on(ui, view, id);
    let rows = || -> Result<usize, String> {
        let ui = ui.upgrade().ok_or("the window closed")?;
        ui.prepare_frame();
        Ok((0..50).filter(|seq| view.find(&format!("s{slot}-log-row-{seq}")).is_some()).count())
    };
    until("the error in the panel", &|| Ok(rows()? == 1)).await?;
    until("the count's clearing", &|| Ok(news.borrow().unseen == Unseen::default())).await?;
    click(&format!("s{slot}-log-level-all"))?;
    until("showing every level", &|| Ok(rows()? == 2)).await?;
    crate::report::smoke_test(&first.report, place.parent().ok_or("the daemon's log has no directory")?, ui, view, slot).await?;
    // Asked for again it is the same window; closed, it can be opened again.
    shell.open_log();
    if !own.shown().is_some_and(|now| Rc::ptr_eq(&now.window, &first.window)) {
        return Err("asking for the log again did not keep its window".into());
    }
    own.close();
    until("the log's window closing", &|| Ok(first.window.is_closed() && own.shown().is_none())).await?;
    shell.open_log();
    // Left open: the run ends only if it closes with the last of the other windows.
    until("the log's window opening again", &|| Ok(own.shown().is_some())).await
}

fn level_color(level: Level) -> zgx::theme::ColorToken {
    match level {
        Level::Error => tok::DANGER,
        Level::Warn => tok::WARNING,
        _ => tok::TEXT_TERTIARY,
    }
}

/// Entries shown newest first, as text in the order they were logged.
fn as_text(shown: &[Arc<Entry>]) -> String {
    let lines: Vec<String> = shown.iter().rev().map(|entry| entry.text()).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(seqs: &[u64]) -> Vec<Arc<Entry>> {
        seqs.iter()
            .map(|seq| {
                Arc::new(Entry {
                    seq: *seq,
                    at: chrono::Utc::now(),
                    level: Level::Info,
                    source: Source::App,
                    target: String::new(),
                    message: format!("entry {seq}"),
                })
            })
            .collect()
    }

    #[test]
    fn the_status_count_says_what_is_new() {
        let label = |errors, warnings| count_label(Unseen { errors, warnings });
        assert_eq!(label(0, 0), ("Log".into(), Tone::Quiet));
        assert_eq!(label(0, 1), ("1 warning".into(), Tone::Warning));
        assert_eq!(label(1, 0), ("1 error".into(), Tone::Danger));
        assert_eq!(label(2, 5), ("2 errors, 5 warnings".into(), Tone::Danger));
    }

    #[test]
    fn copied_entries_are_in_the_order_they_were_logged() {
        let text = as_text(&entries(&[3, 2]));
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.len() == 2 && lines[0].contains("entry 2") && lines[1].contains("entry 3"), "{text}");
    }

    #[test]
    fn new_entries_do_not_move_what_is_being_read() {
        let was = entries(&[5, 4, 3, 2, 1]);
        assert_eq!(kept_offset(&was, &entries(&[7, 6, 5, 4, 3, 2, 1]), 0.), 0., "at the top the newest show");
        assert_eq!(kept_offset(&was, &entries(&[7, 6, 5, 4, 3, 2, 1]), ROW * 2.5), ROW * 4.5);
        assert_eq!(kept_offset(&was, &entries(&[7, 6, 5, 4, 2, 1]), ROW * 2.), ROW * 3., "the next one left holds the place");
        assert_eq!(kept_offset(&was, &entries(&[9]), ROW * 2.), 0.);
    }

    #[test]
    fn the_cursor_is_scrolled_into_view_and_no_further() {
        assert_eq!(revealed(3, 0., ROW * 10.), 0.);
        assert_eq!(revealed(10, 0., ROW * 10.), ROW);
        assert_eq!(revealed(1, ROW * 4., ROW * 10.), ROW);
    }
}
