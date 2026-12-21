//! What every scrolling list in the app shares: the viewport with the app's
//! scrollbar, and keeping the cursor's row in view as the keys move it.
//! A new list builds on these rather than its own scroll and reveal code
//! (`doc/redesign/ui-principles.md`).

use std::{cell::RefCell, rc::Rc};
use zgx::{
    compose::{NodeHandle, RowAlign, ScrollIntoView, ScrollbarStyle, prelude::*},
    reactive::Signal,
};

/// A vertical viewport for a list's rows, with a scrollbar.
pub(crate) fn scrolled(offset: Signal<f32>) -> View {
    scroll(offset).scrollbar_style(scrollbar_style())
}

/// The app's scrollbar, for a list that builds its own viewport (a virtual list).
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
