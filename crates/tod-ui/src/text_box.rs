//! Multi-line text boxes with the app's scrollbar. zgx's text area scrolls its
//! own text but draws no bar, so the bar is a scroll view of its own over the
//! box's right edge, as long as the text, tied to the text area's scroll both
//! ways ([`follow`]). Every multi-line box uses this: [`text_box`] in Rust,
//! `chat/ds/text_scrollbar.luau` in the chat (which asks for [`follow`] through
//! the host action `text_box.follow`). A text area without it fails a test in
//! `list.rs`.

use std::{cell::Cell, cell::RefCell, rc::Rc};

use zgx::{
    compose::{NodeHandle, ViewHandle, component, prelude::*, switch_or_none},
    input::InputEvent,
    reactive::Signal,
    scene::NodeId,
    widgets::{EditorHandle, Ui, WeakUi},
};

/// Across the box, the room its scrollbar takes.
pub(crate) const STRIP: f32 = 14.;

/// The open windows, for reaching a text area's own from its scene.
type Windows = RefCell<Vec<(WeakUi, ViewHandle)>>;
thread_local! {
    static WINDOWS: Windows = const { RefCell::new(Vec::new()) };
}

/// Say what a window shows, once it is mounted: its text boxes' scrollbars
/// move their text through it.
pub(crate) fn register_window(ui: &Ui, view: &ViewHandle) {
    WINDOWS.with_borrow_mut(|windows| {
        windows.retain(|(ui, _)| ui.upgrade().is_some());
        windows.push((ui.downgrade(), view.clone()));
    });
}

/// The registered window whose UI `is`.
fn window(is: impl Fn(&Ui) -> bool) -> Option<(Ui, ViewHandle)> {
    WINDOWS.with_borrow(|windows| {
        windows.iter().find_map(|(ui, view)| {
            let ui = ui.upgrade()?;
            is(&ui).then(|| (ui, view.clone()))
        })
    })
}

/// Whether `node`, in the window of `within`, is a text box, which keeps the
/// keys that edit it (undo and redo) from the window.
pub(crate) fn is_text(within: &NodeHandle, node: NodeId) -> bool {
    within
        .scene()
        .and_then(|scene| window(|ui| Rc::ptr_eq(&ui.scene, &scene)))
        .is_some_and(|(ui, _)| ui.is_editor(node))
}

/// A number kept with a text area: a Rust view's, or one the chat shares.
#[derive(Clone)]
pub(crate) enum Number {
    Own(Signal<f32>),
    Shared(Rc<zgx_script::Shared>),
}

impl Number {
    fn read(value: &zgx_script::Value) -> f32 {
        value.as_f64().unwrap_or(0.) as f32
    }
    fn get(&self) -> f32 {
        match self {
            Self::Own(signal) => signal.get(),
            Self::Shared(shared) => shared.signal().with(Self::read),
        }
    }
    fn get_untracked(&self) -> f32 {
        match self {
            Self::Own(signal) => signal.with_untracked(|value| *value),
            Self::Shared(shared) => shared.signal().with_untracked(Self::read),
        }
    }
    fn set(&self, to: f32) {
        match self {
            Self::Own(signal) => {
                signal.set(to);
            }
            Self::Shared(shared) => {
                shared.set(zgx_script::Value::from(f64::from(to)));
            }
        }
    }
}

/// How far the text of `editor` can scroll down: its height past what shows.
fn limit_of(ui: &Ui, editor: &EditorHandle) -> f32 {
    let shown = {
        let scene = ui.scene.borrow();
        // The caret is drawn in the box the text shows in.
        let Some(viewport) = scene.parent(editor.caret) else {
            return 0.;
        };
        scene.bounds(viewport)
    };
    editor
        .text_metrics(shown.width)
        .map_or(0., |text| (text.wrapped_height - shown.height).max(0.))
}

/// Keep `offset` and `limit` (a scroll view's offset and how far it goes) as
/// the text area at `node` scrolls, and scroll its text as `offset` is set.
/// `within` is any node of the same window.
fn follow(ui: &mut Ui, node: NodeId, within: NodeHandle, offset: Number, limit: Number) {
    let Some(editor) = ui.editor(node) else { return };
    // The bar's view takes a longer text only once it is laid out, and holds
    // `offset` to the old length until then: that is not someone scrolling.
    let settling = Rc::new(Cell::new(false));
    let drawn = {
        let (weak, offset, limit, settling) = (ui.downgrade(), offset.clone(), limit.clone(), settling.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some(editor) = ui.editor(node) else { return };
            let to = limit_of(&ui, &editor);
            if (to - limit.get_untracked()).abs() > 0.01 {
                limit.set(to);
                if !settling.replace(true) {
                    let (weak, offset, settling) = (ui.downgrade(), offset.clone(), settling.clone());
                    within.after_layout(move || {
                        settling.set(false);
                        if let Some(editor) = weak.upgrade().and_then(|ui| ui.editor(node)) {
                            offset.set(editor.scroll_offset().1);
                        }
                    });
                }
            }
            let at = editor.scroll_offset().1;
            if !settling.get() && (at - offset.get_untracked()).abs() > 0.01 {
                offset.set(at);
            }
        }
    };
    editor.on_drawn(drawn);
    let weak = ui.downgrade();
    ui.bind(node, move || {
        let to = offset.get();
        let limit = limit.get_untracked();
        let Some(ui) = weak.upgrade().filter(|_| !settling.get()) else { return };
        let Some(editor) = ui.editor(node) else { return };
        let delta = to.clamp(0., limit) - editor.scroll_offset().1;
        if delta.abs() > 0.01 {
            // As a wheel would: the text moves and its caret stays.
            let at = ui.scene.borrow().transformed_bounds(node);
            let scroll = InputEvent::Scroll { x: at.x, y: at.y, delta_x: 0., delta_y: delta };
            ui.input.dispatch_to(&ui.scene, node, scroll);
        }
    });
    editor.refresh();
}

/// [`follow`] for the chat's text area with the element id `id`, in the window
/// of `within`, published as numbers.
pub(crate) fn follow_id(id: &str, within: &NodeHandle, offset: Number, limit: Number) -> Result<(), String> {
    let scene = within.scene().ok_or("the window is closed")?;
    let (mut ui, view) = window(|ui| Rc::ptr_eq(&ui.scene, &scene)).ok_or("the window is not registered")?;
    let node = view.find(id).ok_or_else(|| format!("no text area `{id}` is shown"))?;
    follow(&mut ui, node, within.clone(), offset, limit);
    Ok(())
}

/// A multi-line text box, `height` tall, with the app's scrollbar whenever it
/// holds more than it shows. `style` is the text area's own look.
pub(crate) fn text_box(
    label: impl Into<String>,
    value: Signal<String>,
    height: f32,
    style: impl FnOnce(View) -> View + 'static,
) -> View {
    let label = label.into();
    component(move |cx| {
        let (offset, limit) = (cx.state(0_f32), cx.state(0_f32));
        let (follow_offset, follow_limit) = (Number::Own(offset.clone()), Number::Own(limit.clone()));
        let area = style(text_area(label, value))
            .w_full()
            .h(height)
            .pr(STRIP + 4.)
            .on_mount(move |node| {
                let within = node.clone();
                let Some(scene) = node.scene() else { return };
                // (Its window is registered once all of it is mounted.)
                node.after_layout(move || {
                    if let Some((mut ui, _)) = window(|ui| Rc::ptr_eq(&ui.scene, &scene)) {
                        follow(&mut ui, within.node(), within, follow_offset, follow_limit);
                    }
                });
            });
        let overflows = limit.clone();
        overlay().w_full().h(height).child(area).child(switch_or_none(
            move || overflows.get() > 0.,
            move |more, _| {
                let limit = limit.clone();
                more.then(|| {
                    crate::list::scrolled(offset.clone())
                        .absolute()
                        .right(1.)
                        .top(1.)
                        .w(STRIP)
                        .h(height - 2.)
                        .child(
                            div()
                                .w(1.)
                                .shrink_0()
                                .reactive_style(move || Styles::new().h(height - 2. + limit.get())),
                        )
                })
            },
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zgx::input::PointerButton;

    struct Box_ {
        ui: Ui,
        view: ViewHandle,
        value: Signal<String>,
    }
    impl Box_ {
        fn new(text: &str) -> Self {
            let mut ui = Ui::new(300., 200.);
            let value = ui.signal(text.to_owned());
            let view = ui.mount(
                div().w(300.).h(200.).child(text_box("Notes", value.clone(), 100., |area| area.id("notes").p(8.))),
            );
            register_window(&ui, &view);
            let mut own = Self { ui, view, value };
            own.settle();
            own
        }
        fn settle(&mut self) {
            for _ in 0..4 {
                self.ui.prepare_frame();
            }
        }
        fn editor(&self) -> EditorHandle {
            self.ui.editor(self.view.find("notes").unwrap()).unwrap()
        }
        fn at(&self) -> f32 {
            self.editor().scroll_offset().1
        }
        fn wheel(&mut self, y: f32) {
            self.ui.dispatch(InputEvent::Scroll { x: 50., y: 50., delta_x: 0., delta_y: y });
            self.settle();
        }
        /// The bar's thumb: where a press on the strip's middle would drag.
        fn drag(&mut self, from: f32, to: f32) {
            let x = 300. - 1. - STRIP / 2.;
            self.ui.dispatch(InputEvent::PointerDown { x, y: from, button: PointerButton::Primary });
            self.ui.dispatch(InputEvent::PointerMove { x, y: to });
            self.ui.dispatch(InputEvent::PointerUp { x, y: to, button: PointerButton::Primary });
            self.settle();
        }
    }
    fn lines(n: usize) -> String {
        (0..n).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_wheel_over_the_text_goes_exactly_as_far_as_the_bar_says() {
        let mut own = Box_::new(&lines(40));
        let limit = limit_of(&own.ui, &own.editor());
        assert!(limit > 100., "{limit}");
        own.wheel(30.);
        assert_eq!(own.at(), 30.);
        own.wheel(100_000.);
        assert!((own.at() - limit).abs() < 0.5, "{} of {limit}", own.at());
    }

    #[test]
    fn dragging_the_bar_scrolls_the_text() {
        let mut own = Box_::new(&lines(40));
        own.wheel(-100_000.);
        assert_eq!(own.at(), 0.);
        own.drag(8., 50.);
        let half = own.at();
        assert!(half > 100., "{half}");
        own.drag(50., 200.);
        let limit = limit_of(&own.ui, &own.editor());
        assert!((own.at() - limit).abs() < 1., "{} of {limit}", own.at());
    }

    #[test]
    fn typing_past_the_end_keeps_the_caret_in_view() {
        let mut own = Box_::new(&lines(3));
        let node = own.view.find("notes").unwrap();
        own.ui.input.focus(&own.ui.scene, Some(node));
        for n in 0..30 {
            own.ui.dispatch(InputEvent::Text(format!("\nmore {n}")));
            own.settle();
            let limit = limit_of(&own.ui, &own.editor());
            assert!((own.at() - limit).abs() < 0.5, "after {n}: {} of {limit}", own.at());
        }
        // Shorter again: no bar, nothing scrolled.
        own.value.set("one".into());
        own.settle();
        assert_eq!(own.at(), 0.);
        assert_eq!(limit_of(&own.ui, &own.editor()), 0.);
    }
}
