//! GraphView: the one frame every node-and-edge display sits in
//! (`doc/redesign/visual-language.md`, "Graphs use GraphView"). It opens at a
//! readable size (100%, never shrunk unless asked), pans (drag the background,
//! scroll), zooms (pinch, Ctrl and the wheel, the corner buttons, `+` `-`),
//! fits the whole graph (`F`), and keeps the selection in view. The graph is
//! never clipped: what is off screen is a pan away.
//!
//! The geometry is a plain [`Camera`], tested without a window. [`GraphView`]
//! holds it as a signal and frames the content: the content is laid out once,
//! at 100%, and drawn through the camera (`left`/`top` and `scale`).
//!
//! A stand-in: when tod adopts a real graph editor component (animated
//! re-layout and the rest), it replaces this module (see visual-language.md).

use std::{cell::RefCell, rc::Rc};
use zgx::{
    compose::{NodeHandle, prelude::*},
    input::{EventContext, EventPhase, InputEvent, PointerButton},
    reactive::{Runtime, Signal},
    scene::NodeId,
    style::Styles,
};

use crate::{BACKGROUND, INK, LINE, MUTED, PANEL};

pub const MIN_ZOOM: f32 = 0.1;
pub const MAX_ZOOM: f32 = 2.5;
/// How much of the graph always stays on screen when panning.
const KEEP: f32 = 64.;
/// Space left around what is brought into view.
const MARGIN: f32 = 16.;
/// A zoom step, by key or button.
const STEP: f32 = 1.25;

/// Where the graph is seen from: `pan` is where the content's top left lies in
/// the viewport, `zoom` its scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub pan: (f32, f32),
    pub zoom: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { pan: (0., 0.), zoom: 1. }
    }
}

impl Camera {
    pub fn to_viewport(&self, p: (f32, f32)) -> (f32, f32) {
        (self.pan.0 + p.0 * self.zoom, self.pan.1 + p.1 * self.zoom)
    }

    pub fn to_content(&self, p: (f32, f32)) -> (f32, f32) {
        ((p.0 - self.pan.0) / self.zoom, (p.1 - self.pan.1) / self.zoom)
    }

    /// Zoom by `factor` keeping the content under `at` (viewport point) still.
    pub fn zoom_about(&mut self, factor: f32, at: (f32, f32)) {
        let before = self.to_content(at);
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.pan = (at.0 - before.0 * self.zoom, at.1 - before.1 * self.zoom);
    }

    /// The whole graph in the viewport, centred: the zoom that shows all of it
    /// (never above 100%).
    pub fn fit(content: (f32, f32), viewport: (f32, f32)) -> Self {
        if content.0 <= 0. || content.1 <= 0. || viewport.0 <= 0. || viewport.1 <= 0. {
            return Self::default();
        }
        let room = ((viewport.0 - 2. * MARGIN).max(1.), (viewport.1 - 2. * MARGIN).max(1.));
        let zoom = (room.0 / content.0).min(room.1 / content.1).clamp(MIN_ZOOM, 1.);
        Self {
            zoom,
            pan: (
                (viewport.0 - content.0 * zoom) / 2.,
                (viewport.1 - content.1 * zoom) / 2.,
            ),
        }
    }

    /// Move the view by `delta` viewport points, then keep some of the graph on
    /// screen.
    pub fn pan_by(&mut self, delta: (f32, f32), content: (f32, f32), viewport: (f32, f32)) {
        self.pan = (self.pan.0 + delta.0, self.pan.1 + delta.1);
        self.clamp(content, viewport);
    }

    /// Never lose the graph: at least `KEEP` points of it (or all of it, if it
    /// is smaller) stay in the viewport on each axis.
    pub fn clamp(&mut self, content: (f32, f32), viewport: (f32, f32)) {
        let axis = |pan: f32, content: f32, viewport: f32| {
            let size = content * self.zoom;
            let keep = KEEP.min(size).min(viewport);
            pan.clamp(keep - size, viewport - keep)
        };
        self.pan = (
            axis(self.pan.0, content.0, viewport.0),
            axis(self.pan.1, content.1, viewport.1),
        );
    }

    /// Scroll just far enough that `rect` (content `x, y, w, h`) is in the
    /// viewport with a margin; an item larger than the viewport shows its top
    /// left. Zoom is not changed.
    pub fn reveal(&mut self, rect: (f32, f32, f32, f32), viewport: (f32, f32)) {
        let axis = |pan: f32, at: f32, size: f32, room: f32| {
            let (low, high) = (at * self.zoom, (at + size) * self.zoom);
            if high - low + 2. * MARGIN >= room {
                MARGIN - low
            } else if pan + low < MARGIN {
                MARGIN - low
            } else if pan + high > room - MARGIN {
                room - MARGIN - high
            } else {
                pan
            }
        };
        if viewport.0 <= 0. || viewport.1 <= 0. {
            return;
        }
        self.pan = (
            axis(self.pan.0, rect.0, rect.2, viewport.0),
            axis(self.pan.1, rect.1, rect.3, viewport.1),
        );
    }

    /// Whether `rect` (content coordinates) lies wholly in the viewport.
    pub fn shows(&self, rect: (f32, f32, f32, f32), viewport: (f32, f32)) -> bool {
        let (x0, y0) = self.to_viewport((rect.0, rect.1));
        let (x1, y1) = self.to_viewport((rect.0 + rect.2, rect.1 + rect.3));
        x0 >= 0. && y0 >= 0. && x1 <= viewport.0 && y1 <= viewport.1
    }
}

/// The size of the overview in the corner.
pub const MINI: (f32, f32) = (132., 92.);

/// The overview's own geometry: the whole graph scaled into `MINI`, centred.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Minimap {
    pub scale: f32,
    pub origin: (f32, f32),
}

impl Minimap {
    pub fn of(content: (f32, f32)) -> Self {
        let scale = (MINI.0 / content.0.max(1.)).min(MINI.1 / content.1.max(1.));
        Self {
            scale,
            origin: ((MINI.0 - content.0 * scale) / 2., (MINI.1 - content.1 * scale) / 2.),
        }
    }

    pub fn rect(&self, r: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
        (
            self.origin.0 + r.0 * self.scale,
            self.origin.1 + r.1 * self.scale,
            r.2 * self.scale,
            r.3 * self.scale,
        )
    }

    /// A point in the overview as a point of the graph.
    pub fn to_content(&self, p: (f32, f32)) -> (f32, f32) {
        ((p.0 - self.origin.0) / self.scale, (p.1 - self.origin.1) / self.scale)
    }
}

impl Camera {
    /// The part of the graph in the viewport (content `x, y, w, h`).
    pub fn visible(&self, viewport: (f32, f32)) -> (f32, f32, f32, f32) {
        let (x, y) = self.to_content((0., 0.));
        (x, y, viewport.0 / self.zoom, viewport.1 / self.zoom)
    }

    /// The overview shows only when some of the graph is out of view.
    pub fn needs_minimap(&self, content: (f32, f32), viewport: (f32, f32)) -> bool {
        viewport.0 > 0. && !self.shows((0., 0., content.0, content.1), viewport)
    }

    /// Put the content point `p` in the middle of the viewport.
    pub fn center_on(&mut self, p: (f32, f32), content: (f32, f32), viewport: (f32, f32)) {
        self.pan = (viewport.0 / 2. - p.0 * self.zoom, viewport.1 / 2. - p.1 * self.zoom);
        self.clamp(content, viewport);
    }
}

/// A graph's frame: its camera, and the node that is its viewport.
#[derive(Clone)]
pub struct GraphView {
    camera: Signal<Camera>,
    viewport: Rc<RefCell<Option<NodeHandle>>>,
    /// The viewport's size, republished by each layout that changes it.
    extent: Signal<(f32, f32)>,
    runtime: Runtime,
    follow: Rc<RefCell<Option<zgx::reactive::Effect>>>,
    /// The graph's size at 100%, asked when it matters.
    content: Rc<dyn Fn() -> (f32, f32)>,
    /// The background (the canvas under the steps), which a drag pans from.
    ground: Rc<RefCell<Vec<NodeId>>>,
    panning: Rc<RefCell<Option<(f32, f32)>>>,
    /// The steps' boxes at 100%, for the overview.
    boxes: Rc<RefCell<Rc<dyn Fn() -> Vec<(f32, f32, f32, f32)>>>>,
    overview: Rc<RefCell<Option<NodeHandle>>>,
    steering: Rc<std::cell::Cell<bool>>,
}

impl GraphView {
    pub fn new(runtime: &Runtime, content: impl Fn() -> (f32, f32) + 'static) -> Self {
        Self {
            camera: runtime.signal(Camera::default()),
            viewport: Rc::default(),
            extent: runtime.signal((0., 0.)),
            runtime: runtime.clone(),
            follow: Rc::default(),
            content: Rc::new(content),
            ground: Rc::default(),
            panning: Rc::default(),
            boxes: Rc::new(RefCell::new(Rc::new(Vec::new))),
            overview: Rc::default(),
            steering: Rc::default(),
        }
    }

    /// What the overview draws for the steps.
    pub fn with_boxes(self, boxes: impl Fn() -> Vec<(f32, f32, f32, f32)> + 'static) -> Self {
        *self.boxes.borrow_mut() = Rc::new(boxes);
        self
    }

    pub fn minimap_shown(&self) -> bool {
        self.camera.get().needs_minimap((self.content)(), self.size_tracked())
    }

    /// Move the view so the overview point `local` is centred.
    fn steer(&self, local: (f32, f32)) {
        let content = (self.content)();
        let at = Minimap::of(content).to_content(local);
        let mut camera = self.camera.get();
        camera.center_on(at, content, self.size());
        self.camera.set(camera);
    }

    pub fn camera(&self) -> Camera {
        self.camera.get()
    }

    /// The viewport's size, or zero before it is laid out.
    pub fn size(&self) -> (f32, f32) {
        self.extent.with_untracked(|s| *s)
    }

    /// `size`, for what is drawn from it: it follows the viewport.
    fn size_tracked(&self) -> (f32, f32) {
        self.extent.get()
    }

    /// Back to 100% from the top left.
    pub fn reset(&self) {
        self.camera.set(Camera::default());
    }

    pub fn fit(&self) {
        self.camera.set(Camera::fit((self.content)(), self.size()));
    }

    pub fn actual_size(&self) {
        let size = self.size();
        self.zoom(1. / self.camera.get().zoom, (size.0 / 2., size.1 / 2.));
    }

    pub fn zoom_in(&self) {
        let size = self.size();
        self.zoom(STEP, (size.0 / 2., size.1 / 2.));
    }

    pub fn zoom_out(&self) {
        let size = self.size();
        self.zoom(1. / STEP, (size.0 / 2., size.1 / 2.));
    }

    pub fn zoom(&self, factor: f32, at: (f32, f32)) {
        let mut camera = self.camera.get();
        camera.zoom_about(factor, at);
        camera.clamp((self.content)(), self.size());
        self.camera.set(camera);
    }

    pub fn pan_by(&self, delta: (f32, f32)) {
        let mut camera = self.camera.get();
        camera.pan_by(delta, (self.content)(), self.size());
        self.camera.set(camera);
    }

    /// Bring `rect` (content coordinates) into view, if it is not wholly.
    pub fn reveal(&self, rect: (f32, f32, f32, f32)) {
        let size = self.size();
        let mut camera = self.camera.get();
        if size.0 <= 0. || camera.shows(rect, size) {
            return;
        }
        camera.reveal(rect, size);
        self.camera.set(camera);
    }

    /// A window point as a point of the content, while the viewport shows.
    pub fn content_point(&self, window: (f32, f32)) -> Option<(f32, f32)> {
        let bounds = self.viewport.borrow().as_ref()?.window_bounds()?;
        Some(self.camera.get().to_content((window.0 - bounds.x, window.1 - bounds.y)))
    }

    /// The camera as the content's style: where it lies and how large.
    pub fn placement(&self) -> impl FnMut() -> Styles + 'static {
        let camera = self.camera.clone();
        move || {
            let camera = camera.get();
            Styles::new()
                .left(camera.pan.0)
                .top(camera.pan.1)
                .transform_origin(0., 0.)
                .scale(camera.zoom)
        }
    }

    /// Mark a node (the graph's own background) as ground a drag pans from.
    pub fn ground(&self, node: NodeHandle) {
        *self.ground.borrow_mut() = vec![node.node()];
    }

    /// The frame around `content` (laid out at 100%, its top left at the
    /// origin): the viewport that clips and pans, the corner buttons.
    pub fn frame(&self, id: &str, content: View) -> View {
        let mount = self.viewport.clone();
        let extent = self.extent.clone();
        let runtime = self.runtime.clone();
        let follow = self.follow.clone();
        let events = self.clone();
        let placed = self.placement();
        div()
            .id(id.to_owned())
            .relative()
            .w_full()
            .grow()
            .min_h(0.)
            .min_w(0.)
            .overflow_hidden()
            .on_mount(move |node| {
                if let Some(size) = node.observe_size() {
                    let extent = extent.clone();
                    follow.replace(Some(runtime.effect(move || {
                        extent.set(size.get());
                    })));
                }
                mount.replace(Some(node));
            })
            .on_event(move |event: &mut EventContext| events.pointer(event))
            .child(
                div()
                    .absolute()
                    .reactive_style(placed)
                    .child(content),
            )
            .child(self.minimap())
            .child(self.controls())
    }

    /// The overview: the whole graph small, the visible part outlined; a press
    /// or drag in it moves the view. Hidden while all the graph is in view.
    fn minimap(&self) -> View {
        let draw = self.clone();
        let shown = self.clone();
        let events = self.clone();
        let mount = self.overview.clone();
        canvas(move |_| {
            let mut canvas = zgx::canvas::Canvas::new();
            if !draw.minimap_shown() {
                return canvas;
            }
            let palette = crate::theme::theme();
            let content = (draw.content)();
            let map = Minimap::of(content);
            let rectangle = |r: (f32, f32, f32, f32)| {
                zgx::canvas::Path::rectangle(zgx::scene::Rect { x: r.0, y: r.1, width: r.2, height: r.3 })
            };
            canvas.fill(rectangle((0., 0., MINI.0, MINI.1)), rgba(palette.surface_raised));
            let boxes = draw.boxes.borrow().clone();
            for step in boxes() {
                let r = map.rect(step);
                canvas.fill(rectangle((r.0, r.1, r.2.max(2.), r.3.max(2.))), rgba(palette.text_tertiary));
            }
            let view = draw.camera.get().visible(draw.size_tracked());
            let r = map.rect(view);
            let r = (r.0.max(0.), r.1.max(0.), r.2.min(MINI.0 - r.0.max(0.)), r.3.min(MINI.1 - r.1.max(0.)));
            canvas.stroke(
                rectangle((r.0 + 0.5, r.1 + 0.5, (r.2 - 1.).max(1.), (r.3 - 1.).max(1.))),
                rgba(palette.info),
                zgx::canvas::Stroke { width: 1.5, ..zgx::canvas::Stroke::default() },
            );
            canvas
        })
        .id("graph-view-minimap")
        .accessible_label("Overview of the whole graph: drag to move the view")
        .absolute()
        .left(8.)
        .bottom(8.)
        .w(MINI.0)
        .h(MINI.1)
        .rounded(6.)
        .border_color(LINE)
        .reactive_style({
            // The frame goes with the drawing: nothing at all while every step is in view.
            let framed = self.clone();
            move || Styles::new().border(if framed.minimap_shown() { 1. } else { 0. })
        })
        .pointer_events_when(move || shown.minimap_shown())
        .on_mount(move |node| {
            mount.replace(Some(node));
        })
        .on_event(move |event: &mut EventContext| events.overview_pointer(event))
    }

    fn overview_pointer(&self, event: &mut EventContext) {
        if event.phase == EventPhase::Capture {
            return;
        }
        let local = |x: f32, y: f32| {
            self.overview
                .borrow()
                .as_ref()
                .and_then(NodeHandle::window_bounds)
                .map(|b| (x - b.x, y - b.y))
        };
        match event.event.clone() {
            InputEvent::PointerDown { x, y, button: PointerButton::Primary } => {
                self.steering.set(true);
                event.capture_pointer();
                if let Some(at) = local(x, y) {
                    self.steer(at);
                }
            }
            InputEvent::PointerMove { x, y } if self.steering.get() => {
                if let Some(at) = local(x, y) {
                    self.steer(at);
                }
            }
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel if self.steering.get() => {
                self.steering.set(false);
                event.release_pointer();
            }
            _ => return,
        }
        event.prevent_default();
        event.stop_propagation();
    }

    fn controls(&self) -> View {
        let readout = self.camera.clone();
        let (out, fit, actual, into) = (self.clone(), self.clone(), self.clone(), self.clone());
        row()
            .absolute()
            .right(8.)
            .bottom(8.)
            .gap(2.)
            .items_center()
            .rounded(6.)
            .bg(PANEL)
            .border(1.)
            .border_color(LINE)
            .px(4.)
            .py(2.)
            .child(zoom_button("Zoom out", "\u{2212}", format!("{}-out", "graph-view"), move || out.zoom_out()))
            .child(
                text_signal(move || format!("{:.0}%", readout.get().zoom * 100.))
                    .id("graph-view-zoom")
                    .text_size(10.)
                    .text_color(MUTED)
                    .w(34.),
            )
            .child(zoom_button("Zoom in", "+", "graph-view-in".into(), move || into.zoom_in()))
            .child(zoom_button("Fit the whole graph (F)", "Fit", "graph-view-fit".into(), move || fit.fit()))
            .child(zoom_button("Actual size (0)", "1:1", "graph-view-actual".into(), move || actual.actual_size()))
    }

    fn pointer(&self, event: &mut EventContext) {
        if event.phase == EventPhase::Capture {
            return;
        }
        let on_ground = |view: &Self, event: &EventContext| {
            let viewport = view.viewport.borrow().as_ref().map(NodeHandle::node);
            Some(event.target) == viewport || view.ground.borrow().contains(&event.target)
        };
        match event.event.clone() {
            InputEvent::PointerDown { x, y, button: PointerButton::Primary }
                if on_ground(self, event) =>
            {
                self.panning.replace(Some((x, y)));
                event.capture_pointer();
            }
            InputEvent::PointerMove { x, y } if self.panning.borrow().is_some() => {
                let from = self.panning.replace(Some((x, y))).unwrap_or((x, y));
                self.pan_by((x - from.0, y - from.1));
            }
            InputEvent::PointerUp { .. } | InputEvent::PointerCancel
                if self.panning.borrow().is_some() =>
            {
                self.panning.replace(None);
                event.release_pointer();
            }
            InputEvent::Scroll { x, y, delta_x, delta_y } => {
                let modifiers = event.pointer_modifiers();
                if modifiers.control || modifiers.meta {
                    let at = self.local(x, y);
                    self.zoom((-delta_y * 0.01).exp(), at);
                } else {
                    self.pan_by((-delta_x, -delta_y));
                }
            }
            InputEvent::Pinch { x, y, delta } => {
                let at = self.local(x, y);
                self.zoom(1. + delta, at);
            }
            _ => return,
        }
        event.prevent_default();
        event.stop_propagation();
    }

    /// A window point as a viewport point.
    fn local(&self, x: f32, y: f32) -> (f32, f32) {
        self.viewport
            .borrow()
            .as_ref()
            .and_then(NodeHandle::window_bounds)
            .map_or((x, y), |bounds| (x - bounds.x, y - bounds.y))
    }
}

fn zoom_button(label: &str, glyph: &str, id: String, run: impl Fn() + 'static) -> View {
    button()
        .id(id)
        .focusable(false)
        .focus_on_press(false)
        .accessible_label(label.to_owned())
        .h(20.)
        .min_w(22.)
        .px(5.)
        .rounded(4.)
        .items_center()
        .justify_center()
        .bg(BACKGROUND)
        .hover(|style| style.bg(crate::ACCENT))
        .child(text(glyph.to_owned()).text_size(11.).text_color(INK))
        .on_click(run)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: (f32, f32) = (1400., 300.);
    const NARROW: (f32, f32) = (300., 400.);

    #[test]
    fn fit_shows_a_wide_graph_whole_in_a_narrow_window() {
        let camera = Camera::fit(WIDE, NARROW);
        assert!(camera.zoom < 1. && camera.zoom >= MIN_ZOOM);
        assert!(camera.shows((0., 0., WIDE.0, WIDE.1), NARROW), "all of it is on screen: {camera:?}");
    }

    #[test]
    fn fit_never_enlarges_and_centres_a_small_graph() {
        let camera = Camera::fit((200., 100.), (800., 600.));
        assert_eq!(camera.zoom, 1.);
        assert_eq!(camera.pan, (300., 250.));
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        let mut camera = Camera { pan: (-120., 40.), zoom: 1. };
        let at = (150., 90.);
        let before = camera.to_content(at);
        camera.zoom_about(1.6, at);
        let after = camera.to_content(at);
        assert!((before.0 - after.0).abs() < 1e-3 && (before.1 - after.1).abs() < 1e-3);
        camera.zoom_about(1000., at);
        assert_eq!(camera.zoom, MAX_ZOOM);
        camera.zoom_about(1e-6, at);
        assert_eq!(camera.zoom, MIN_ZOOM);
    }

    #[test]
    fn the_graph_cannot_be_panned_out_of_sight() {
        let mut camera = Camera::default();
        camera.pan_by((-10_000., 10_000.), WIDE, NARROW);
        assert!(camera.pan.0 <= 64. - WIDE.0 + 1. && camera.pan.0 >= 64. - WIDE.0 - 1., "{camera:?}");
        assert!(camera.pan.1 >= NARROW.1 - 64. - 1.);
        // A graph smaller than the window can be moved, but some of it stays on screen.
        let mut camera = Camera::default();
        camera.pan_by((5_000., 0.), (100., 100.), NARROW);
        assert_eq!(camera.pan.0, NARROW.0 - 64.);
    }

    #[test]
    fn reveal_scrolls_a_far_item_into_a_narrow_window() {
        let mut camera = Camera::default();
        let far = (1200., 100., 148., 54.);
        assert!(!camera.shows(far, NARROW));
        camera.reveal(far, NARROW);
        assert!(camera.shows(far, NARROW), "{camera:?}");
        // Already in view: nothing moves.
        let seen = camera;
        camera.reveal(far, NARROW);
        assert_eq!(camera, seen);
        // And back to the start.
        camera.reveal((24., 24., 148., 54.), NARROW);
        assert!(camera.shows((24., 24., 148., 54.), NARROW));
    }

    #[test]
    fn the_overview_shows_only_when_part_of_the_graph_is_out_of_view() {
        let fits = Camera::fit(WIDE, NARROW);
        assert!(!fits.needs_minimap(WIDE, NARROW), "all in view: hidden");
        assert!(Camera::default().needs_minimap(WIDE, NARROW), "cut off: shown");
        assert!(!Camera::default().needs_minimap((200., 100.), (800., 600.)));
        assert!(!Camera::default().needs_minimap(WIDE, (0., 0.)), "unknown size: hidden");
    }

    #[test]
    fn the_overview_maps_the_whole_graph_and_the_view_and_steers() {
        let map = Minimap::of(WIDE);
        let whole = map.rect((0., 0., WIDE.0, WIDE.1));
        assert!(whole.0 >= 0. && whole.0 + whole.2 <= MINI.0 + 1e-3 && whole.1 + whole.3 <= MINI.1 + 1e-3);
        let camera = Camera::default();
        let visible = camera.visible(NARROW);
        assert_eq!(visible, (0., 0., 300., 400.));
        let mut camera = camera;
        // Clicking the far right of the overview centres the view there.
        let right = map.rect((1300., 100., 0., 0.));
        camera.center_on(map.to_content((right.0, right.1)), WIDE, NARROW);
        let seen = camera.visible(NARROW);
        assert!(seen.0 > 1000. - 1. && seen.0 + seen.2 <= WIDE.0 + 64. / camera.zoom + 1., "{seen:?}");
        // Round trip.
        let p = map.to_content((map.rect((500., 50., 0., 0.)).0, map.rect((500., 50., 0., 0.)).1));
        assert!((p.0 - 500.).abs() < 1e-2 && (p.1 - 50.).abs() < 1e-2);
    }

    #[test]
    fn an_item_wider_than_the_window_shows_its_start() {
        let mut camera = Camera { pan: (-900., 0.), zoom: 1. };
        camera.reveal((100., 0., 600., 50.), NARROW);
        assert!(camera.pan.0 + 100. >= 0. && camera.pan.0 + 100. <= MARGIN + 1.);
    }
}
