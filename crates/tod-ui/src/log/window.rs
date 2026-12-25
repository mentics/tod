//! The log's own window (`doc/redesign/status-bar.md`, REQ-LOG-01): one Log
//! panel in an ordinary window the user moves and resizes, beside the views.
//! There is one for the whole app, whichever window asks for it.

use super::{Logs, feed::Feed};
use crate::{report::Report, shell::layout::SlotId, theme};
use std::{cell::RefCell, rc::Rc};
use zgx::{
    compose::{ViewHandle, prelude::*},
    theme::tok,
    widgets::WeakUi,
};
use zgx_desktop::{WindowFactory, WindowHandle, WindowOptions};

/// The number its one panel goes by, which names its elements.
pub const SLOT: SlotId = 0;

/// What the open window shows.
#[derive(Clone)]
pub struct Shown {
    pub window: Rc<WindowHandle>,
    pub ui: WeakUi,
    pub view: ViewHandle,
    pub report: Report,
}

/// The window, while it is open. Cheap to clone; every clone is the same one.
#[derive(Clone, Default)]
pub struct LogWindow {
    handle: Rc<RefCell<Option<WindowHandle>>>,
    shown: Rc<RefCell<Option<Shown>>>,
}

fn options() -> WindowOptions {
    WindowOptions { title: "Log".into(), width: 900., height: 560., min_size: Some((640., 360.)), ..Default::default() }
}

impl LogWindow {
    /// Bring the window to the front, opening it if it is closed.
    pub fn show(&self, windows: &WindowFactory, feed: &Feed) {
        if let Some(window) = self.handle.borrow().as_ref().filter(|window| !window.is_closed()) {
            window.set_minimized(false);
            window.request_focus();
            return;
        }
        let (me, feed) = (self.clone(), feed.clone());
        let handle = windows.open(options(), move |cx| {
            theme::follow(&cx.ui);
            let report = Report::new(cx, feed.clone());
            let ask = report.clone();
            let logs = Logs::new(cx.ui.runtime.clone(), cx.tasks.clone(), feed, Rc::new(move || ask.open()));
            let view = cx.render(
                overlay()
                    .w_full()
                    .h_full()
                    .bg(tok::BACKGROUND)
                    .text_color(tok::TEXT_PRIMARY)
                    .font_family("Geist")
                    .child(column().w_full().h_full().pt(8.).child(logs.view(SLOT)))
                    .child(report.view()),
            );
            crate::text_box::register_window(&cx.ui, &view);
            // The keys go to the list at once, as they do in a slot.
            logs.panel(SLOT).focus_list();
            let window = Rc::new(cx.window.clone());
            *me.shown.borrow_mut() = Some(Shown { window: window.clone(), ui: cx.ui.downgrade(), view, report });
            // Only what this window showed: another may have opened since.
            cx.on_closed(move || {
                me.shown.borrow_mut().take_if(|shown| Rc::ptr_eq(&shown.window, &window));
            });
        });
        *self.handle.borrow_mut() = Some(handle);
    }

    pub fn close(&self) {
        if let Some(window) = self.handle.take() {
            window.close();
        }
    }

    /// The window once it is on screen, for the smoke test to drive.
    pub fn shown(&self) -> Option<Shown> {
        self.shown.borrow().clone()
    }
}
