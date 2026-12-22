//! What every list in the app shares: rows that follow their data in place
//! ([`rows`]), the viewport with the app's scrollbar, and keeping the cursor's
//! row in view as the keys move it.
//! A new list builds on these rather than its own scroll and reveal code
//! (`doc/redesign/ui-principles.md`).

use std::{cell::RefCell, collections::HashMap, hash::Hash, rc::Rc};
use zgx::{
    compose::{NodeHandle, RowAlign, ScrollIntoView, ScrollbarStyle, column, keyed, prelude::*, switch},
    reactive::{Runtime, Signal},
};

/// A list's rows, following the data in place: a row is built when its key
/// appears, moved when it moves, removed when it goes, and built again only
/// when its own item changes. The other rows, and the viewport around them,
/// are left as they are, so the scroll position, focus and typed text in them
/// last. Every list that can change while it shows is built with this
/// (`doc/redesign/ui-principles.md`).
///
/// `items` reads the list, keyed by what identifies an item (never its place);
/// keys are unique. `row` builds one row from its item: state that outlasts a
/// change to the item (typed text, open or closed) is held outside it.
pub(crate) fn rows<K, T>(
    runtime: &Runtime,
    mut items: impl FnMut() -> Vec<(K, T)> + 'static,
    row: impl Fn(K, T) -> View + 'static,
) -> View
where
    K: Clone + Eq + Hash + 'static,
    T: Clone + PartialEq + 'static,
{
    let held: Signal<Rc<HashMap<K, T>>> = runtime.signal(Rc::default());
    let row = Rc::new(row);
    let read = held.clone();
    keyed(
        move || {
            let now = items();
            let keys = now.iter().map(|(key, _)| key.clone()).collect();
            held.set(Rc::new(now.into_iter().collect()));
            keys
        },
        move |key: K, _| {
            let (read, row, mine) = (read.clone(), row.clone(), key.clone());
            switch(
                move || read.with(|held| held.get(&mine).cloned()),
                move |item, _| match item {
                    Some(item) => row(key.clone(), item),
                    // Gone: the list removes this row next.
                    None => column(),
                },
            )
        },
    )
}

/// [`rows`] for rows that are never built again: each is built once for its
/// key and follows its item through the signal it is given, changing its own
/// text and styles. Use it where a row's shape doesn't depend on the item.
pub(crate) fn live<K, T>(
    runtime: &Runtime,
    mut items: impl FnMut() -> Vec<(K, T)> + 'static,
    row: impl Fn(K, Signal<T>) -> View + 'static,
) -> View
where
    K: Clone + Eq + Hash + 'static,
    T: Clone + PartialEq + 'static,
{
    let held: Rc<RefCell<HashMap<K, Signal<T>>>> = Rc::default();
    let (read, runtime) = (held.clone(), runtime.clone());
    keyed(
        move || {
            let now = items();
            let mut held = held.borrow_mut();
            let mut was = std::mem::take(&mut *held);
            now.into_iter()
                .map(|(key, item)| {
                    let signal = match was.remove(&key) {
                        Some(signal) => {
                            signal.set(item);
                            signal
                        }
                        None => runtime.signal(item),
                    };
                    held.insert(key.clone(), signal);
                    key
                })
                .collect()
        },
        move |key: K, _| {
            let item = read.borrow()[&key].clone();
            row(key, item)
        },
    )
}

/// A vertical viewport for a list's rows, with a scrollbar.
pub(crate) fn scrolled(offset: Signal<f32>) -> View {
    scroll(offset).scrollbar_style(scrollbar_style())
}

/// The app's one scrollbar, for a list that builds its own viewport (a virtual
/// list). It never hides: `hint` holds it shown where the system hides
/// scrollbars at rest (`doc/redesign/visual-language.md`, "Scrollbars never
/// hide"). `chat/ds/scrollbar.luau` is the same bar for the chat's views:
/// change both together.
pub(crate) fn scrollbar_style() -> ScrollbarStyle {
    ScrollbarStyle {
        platform: Some(false),
        strip: Some(14.),
        hint: Some(Rc::new(|| true)),
        track_fill: Some(true),
        // The list's own keys scroll it: the bar is no focus stop of its own.
        focusable: Some(false),
        ..Default::default()
    }
}

/// The row to scroll into view once it is built: ask for it when the cursor
/// moves, and each row tells it when it mounts.
#[derive(Clone, Default)]
pub(crate) struct Reveal(Rc<RefCell<Option<String>>>);

impl Reveal {
    /// The row `key` is to be shown, when it is next built.
    pub fn ask(&self, key: &str) {
        *self.0.borrow_mut() = Some(key.to_string());
    }

    /// Called from the row `key`'s `on_mount`: scrolls it into view if asked for.
    pub fn mounted(&self, key: &str, node: NodeHandle) {
        if self.0.borrow().as_deref() != Some(key) {
            return;
        }
        self.0.borrow_mut().take();
        let later = node.clone();
        node.after_layout(move || {
            later.scroll_into_view(ScrollIntoView { block: RowAlign::Nearest, ..Default::default() });
        });
    }
}

/// Keeps a list's highlighted row in view as the keys move it. A row that
/// follows its data in place (`crate::list::rows`) is not built again when the
/// cursor reaches it, so it is remembered from its mount.
#[derive(Clone, Default)]
pub(crate) struct InView {
    nodes: Rc<RefCell<HashMap<String, NodeHandle>>>,
    wanted: Rc<RefCell<Option<String>>>,
}

impl InView {
    /// Show the row `key`, now or when it is built.
    pub fn show(&self, key: &str) {
        *self.wanted.borrow_mut() = Some(key.to_string());
        let node = self.nodes.borrow().get(key).cloned();
        if let Some(node) = node {
            self.scroll(key, node);
        }
    }

    /// Called from the row `key`'s `on_mount`.
    pub fn mounted(&self, key: &str, node: NodeHandle) {
        self.nodes.borrow_mut().insert(key.to_string(), node.clone());
        if self.wanted.borrow().as_deref() == Some(key) {
            self.scroll(key, node);
        }
    }

    fn scroll(&self, key: &str, node: NodeHandle) {
        let (wanted, key) = (self.wanted.clone(), key.to_string());
        let later = node.clone();
        node.after_layout(move || {
            later.scroll_into_view(ScrollIntoView { block: RowAlign::Nearest, ..Default::default() });
            if wanted.borrow().as_deref() == Some(key.as_str()) {
                wanted.borrow_mut().take();
            }
        });
    }
}

thread_local! {
    static HOVER_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(400) };
}

/// Settings › Appearance's hover delay, for tooltips built from here on.
pub(crate) fn set_hover_delay(ms: u32) {
    HOVER_MS.with(|delay| delay.set(ms as u64));
}

/// `view` with a tooltip after the hover delay: every icon says what it is
/// (and, if it acts and has a shortcut, the shortcut). Style `view` fully
/// first: `tooltip` wraps it, so anything chained after lands on the wrapper.
pub(crate) fn tip(view: View, words: impl Into<String>) -> View {
    let delay = std::time::Duration::from_millis(HOVER_MS.with(|delay| delay.get()));
    view.tooltip(zgx::compose::Tooltip::from(words.into()).delay(delay))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::path::{Path, PathBuf};
    use zgx::{compose::text, widgets::Ui};

    fn sources(dir: &str, extension: &str) -> Vec<(PathBuf, String)> {
        fn walk(dir: &Path, extension: &str, out: &mut Vec<(PathBuf, String)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, extension, out);
                } else if path.extension().is_some_and(|e| e == extension) {
                    let text = std::fs::read_to_string(&path).unwrap();
                    out.push((path, text));
                }
            }
        }
        let mut out = Vec::new();
        walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join(dir), extension, &mut out);
        assert!(!out.is_empty(), "no .{extension} files under {dir}");
        out
    }

    /// The table a Luau call opens on its first line, without what the tables
    /// and functions in it hold: its own props.
    fn own_props(lines: &[&str]) -> String {
        let (mut depth, mut out) = (0, String::new());
        for (n, line) in lines.iter().enumerate() {
            let code = line.split("--").next().unwrap_or_default();
            let code = if n == 0 { &code[code.find("ui.").unwrap_or(0)..] } else { code };
            for c in code.chars() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return out;
                        }
                    }
                    c if depth == 1 => out.push(c),
                    _ => {}
                }
            }
            out.push('\n');
        }
        out
    }

    /// Scrollbars never hide (`doc/redesign/visual-language.md`): every view
    /// that scrolls carries the app's one always-shown bar. A view that cannot
    /// yet says why in a `no-scrollbar:` comment just above it.
    #[test]
    fn every_scrolling_view_has_the_always_shown_scrollbar() {
        let mut bare = Vec::new();
        for (path, text) in sources("chat", "luau") {
            let lines: Vec<&str> = text.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                let code = line.split("--").next().unwrap_or_default();
                // A text box scrolls its own text with no bar: it takes the
                // app's from `TextScrollbar` (chat/ds/text_scrollbar.luau).
                if code.contains("ui.textarea(") || code.contains("ui.textarea {") {
                    let excused = lines[n.saturating_sub(3)..n].iter().any(|line| line.contains("-- no-scrollbar:"));
                    if !excused && !code.contains("ar.on(") {
                        bare.push(format!("{}:{}", path.display(), n + 1));
                    }
                }
                if !["ui.scroll {", "ui.scroll_x {", "ui.list {"].iter().any(|call| code.contains(call)) {
                    continue;
                }
                let excused = lines[n.saturating_sub(3)..n].iter().any(|line| line.contains("-- no-scrollbar:"));
                let props = own_props(&lines[n..]);
                // (`ancestor`: scrolled by the view around it, whose bar it is.)
                if !excused
                    && !props.contains("scrollbar = Scrollbar")
                    && !props.contains("scrollbar = ds.Scrollbar")
                    && !props.contains("virtualize = \"ancestor\"")
                {
                    bare.push(format!("{}:{}", path.display(), n + 1));
                }
            }
        }
        for (path, text) in sources("src", "rs") {
            if path.ends_with("src/list.rs") {
                continue;
            }
            let text_box = path.ends_with("src/text_box.rs");
            for (n, line) in text.lines().enumerate() {
                let call = line.trim_start();
                // (`crate::text_box::text_box` is a multi-line box with its bar.)
                if !text_box && call.contains("text_area(") && !call.starts_with("//") {
                    bare.push(format!("{}:{}", path.display(), n + 1));
                }
                if call.starts_with("scroll(") || call.starts_with("scroll_x(") || line.contains("compose::scroll") {
                    bare.push(format!("{}:{}", path.display(), n + 1));
                }
            }
        }
        assert!(bare.is_empty(), "these scroll without the app's always-shown scrollbar:\n{}", bare.join("\n"));
    }

    /// Shown at rest, never scrolled, where the system hides scrollbars.
    #[test]
    fn the_scrollbar_shows_at_rest_where_the_system_hides_scrollbars() {
        assert!(scrollbar_style().hint.is_some_and(|hint| hint()));
        assert_ne!(scrollbar_style().always_overlay, Some(true));
    }

    #[test]
    fn a_change_rebuilds_only_the_rows_that_changed_and_keeps_the_scroll() {
        let mut ui = Ui::new(200., 100.);
        let items = ui.signal((0..20).map(|n| (n, format!("row {n}"))).collect::<Vec<_>>());
        let offset = ui.signal(0.);
        let builds = Rc::new(Cell::new(0));
        let (read, count) = (items.clone(), builds.clone());
        let runtime = ui.runtime.clone();
        let view = ui.mount(
            scrolled(offset.clone()).w_full().h(100.).child(
                rows(&runtime, move || read.get(), move |n: i32, words: String| {
                    count.set(count.get() + 1);
                    text(words).id(format!("row-{n}")).h(20.)
                })
                .flex_col()
                .w_full()
                .gap(4.),
            ),
        );
        ui.prepare_frame();
        let top = |ui: &mut Ui, id: &str| {
            ui.prepare_frame();
            let node = view.find(id).unwrap_or_else(|| panic!("missing {id}"));
            ui.scene.borrow().bounds(node).y
        };
        assert_eq!(builds.get(), 20);
        assert_eq!(top(&mut ui, "row-1") - top(&mut ui, "row-0"), 24., "the caller's gap applies");
        offset.set(96.);
        let before = top(&mut ui, "row-10");
        let kept = view.find("row-10").unwrap();

        items.update(|all| all[3].1 = "changed".into());
        assert_eq!(builds.get(), 21, "only the changed row is built again");
        assert_eq!(top(&mut ui, "row-10"), before);
        assert_eq!(offset.get(), 96., "the viewport keeps its place");
        assert_eq!(view.find("row-10"), Some(kept), "another row is the same node");

        items.update(|all| {
            all.remove(15);
            all.push((99, "new".into()));
        });
        assert_eq!(builds.get(), 22, "only the added row is built");
        assert!(view.find("row-15").is_none() && view.find("row-99").is_some());
        assert_eq!(offset.get(), 96.);
    }

    #[test]
    fn what_opens_over_other_content_is_solid() {
        for id in crate::theme::ThemeId::ALL {
            let theme = id.tokens();
            for (name, color) in [("menu", theme.menu), ("popover", theme.popover)] {
                assert_eq!(color & 0xff, 0xff, "{name} is see-through in {id:?}");
            }
        }
        let mut bare = Vec::new();
        for (path, text) in sources("src", "rs") {
            for (n, line) in text.lines().enumerate() {
                let call = line.trim_start();
                if call.starts_with("modal(") && call != "modal(label.into(), open)" {
                    bare.push(format!("{}:{}", path.display(), n + 1));
                }
            }
        }
        assert!(bare.is_empty(), "start a dialog from `dialog` (src/main.rs): {bare:?}");
    }
}
