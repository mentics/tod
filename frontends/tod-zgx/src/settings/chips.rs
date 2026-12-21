//! Toggle tags and the ordered list (`doc/redesign/settings.md`, "Controls").
//!
//! **Toggle tags** are any number from a fixed set: click a tag, or ← → to move
//! over them and Space or Enter to turn the one under the cursor on or off.
//! **Ordered list** is a priority order: ↑ ↓ move the cursor, Shift ↑ ↓ move
//! the item, Delete takes it out, and a left-out item is added back from the
//! row beneath (click, or ↓ to it and Enter). Dragging an item by its grip
//! reorders it too. Each change is saved at once through [`Model::change`], so
//! the model's refusals show under the control as for any item.

use super::model::{DEFAULT_ORDER, Doc, Item, Model, split_keys};
use crate::{icons::icon, theme};
use std::{cell::{Cell, RefCell}, rc::Rc};
use zgx::{
    compose::{Context, NodeHandle, View, button, column, component, div, prelude::*, row, switch_keeping_focus, text, text_signal},
    reactive::Signal,
    input::{EventContext, EventPhase, InputEvent, Key, PointerButton},
    theme::tok,
};

type Options = &'static [(&'static str, &'static str)];

/// The value of a set of tags with `key` turned on or off, in the set's order.
pub fn toggled(options: Options, value: &str, key: &str) -> String {
    let mut chosen = split_keys(value);
    match chosen.iter().position(|k| *k == key) {
        Some(at) => {
            chosen.remove(at);
        }
        None => chosen.push(key),
    }
    options.iter().map(|(k, _)| *k).filter(|k| chosen.contains(k)).collect::<Vec<_>>().join(",")
}

/// `order` with the item at `from` moved to `to` (clamped), as a value.
pub fn moved(order: &[String], from: usize, to: usize) -> Vec<String> {
    let mut next = order.to_vec();
    if from >= next.len() {
        return next;
    }
    let item = next.remove(from);
    next.insert(to.min(next.len()), item);
    next
}

/// The space bar, however the platform reports it.
fn space(key: &Key) -> &Key {
    match key {
        Key::Character(c) if c == " " => &Key::Space,
        other => other,
    }
}

/// What a key does over toggle tags.
#[derive(Debug, PartialEq, Eq)]
pub enum TagStep {
    Move(usize),
    Toggle(usize),
}

/// The effect of `key` on a strip of `len` tags with the cursor at `at`.
pub fn tag_step(len: usize, at: usize, key: &Key) -> Option<TagStep> {
    let key = space(key);
    let last = len.saturating_sub(1);
    let at = at.min(last);
    match key {
        Key::ArrowLeft => Some(TagStep::Move(at.saturating_sub(1))),
        Key::ArrowRight => Some(TagStep::Move((at + 1).min(last))),
        Key::Home => Some(TagStep::Move(0)),
        Key::End => Some(TagStep::Move(last)),
        Key::Enter | Key::Space if len > 0 => Some(TagStep::Toggle(at)),
        _ => None,
    }
}

/// What a key does over the ordered list.
#[derive(Debug, PartialEq, Eq)]
pub enum OrderStep {
    Move(usize),
    /// Save this order, and put the cursor at `at`.
    Save { next: Vec<String>, at: usize },
}

/// The effect of `key` with the cursor at `at`, over `order` (in use) then
/// `left_out`. Shift ↑ ↓ move an item, Delete removes it, Enter adds a left-out one.
pub fn order_step(order: &[String], left_out: &[&str], at: usize, key: &Key, shift: bool) -> Option<OrderStep> {
    let key = space(key);
    let total = order.len() + left_out.len();
    let at = at.min(total.saturating_sub(1));
    let in_order = at < order.len();
    match key {
        Key::ArrowUp | Key::ArrowDown => {
            let up = *key == Key::ArrowUp;
            if !shift {
                return Some(OrderStep::Move(if up { at.saturating_sub(1) } else { (at + 1).min(total.saturating_sub(1)) }));
            }
            if !in_order {
                return None;
            }
            let to = if up { at.checked_sub(1)? } else { (at + 1 < order.len()).then_some(at + 1)? };
            Some(OrderStep::Save { next: moved(order, at, to), at: to })
        }
        Key::Delete | Key::Backspace if in_order => {
            let mut next = order.to_vec();
            next.remove(at);
            Some(OrderStep::Save { next, at: at.saturating_sub(1) })
        }
        Key::Enter | Key::Space if !in_order && total > 0 => {
            let mut next = order.to_vec();
            next.push(left_out[at - order.len()].to_string());
            let at = next.len() - 1;
            Some(OrderStep::Save { next, at })
        }
        _ => None,
    }
}

fn handled(event: &mut EventContext) {
    event.prevent_default();
    event.stop_propagation();
}

/// Focus the control when one of its parts is clicked.
fn focus_back(node: &Rc<RefCell<Option<NodeHandle>>>) {
    if let Some(node) = node.borrow().as_ref() {
        node.focus();
    }
}

/// Track whether the control has keyboard focus, so the cursor shows only then.
fn track_focus(event: &EventContext, focused: &zgx::reactive::Signal<bool>) {
    match event.event {
        InputEvent::Focus => {
            focused.set(true);
        }
        InputEvent::Blur => {
            focused.set(false);
        }
        _ => {}
    }
}

/// The saved value of `item`, followed.
fn following<S: Doc>(cx: &mut Context, model: &Model<S>, item: &'static Item<S>) -> Signal<String> {
    let mut read = super::view::saved(model, item);
    let runtime = cx.runtime();
    let held = cx.state(runtime.untracked(&mut read));
    let write = held.clone();
    cx.retain(runtime.effect(move || {
        write.set(read());
    }));
    held
}

/// Toggle tags for `item`: built once, each tag following the saved value.
pub fn tags<S: Doc>(model: &Model<S>, item: &'static Item<S>, options: Options) -> View {
    let model = model.clone();
    component(move |cx| {
        let at = cx.state(model.cursor(item.id));
        let focused = cx.state(model.has_cursor(item.id));
        let node: Rc<RefCell<Option<NodeHandle>>> = Rc::default();
        let value = following(cx, &model, item);
        let (key_at, key_model, key_saved, key_focus, mount) = (at.clone(), model.clone(), value.clone(), focused.clone(), node.clone());
        let strip = {
            let (at, focused, model, value, node) = (at.clone(), focused.clone(), model.clone(), value.clone(), node.clone());
            {
                let mut chips = row().flex_wrap().gap(4.);
                for (index, (key, label)) in options.iter().enumerate() {
                    let on = {
                        let value = value.clone();
                        move || value.with(|value| split_keys(value).contains(key))
                    };
                    let (named, styled, ticked) = (on.clone(), on.clone(), on);
                    let (ring_at, ring_focus) = (at.clone(), focused.clone());
                    let (click_model, click_saved, click_at, click_node) = (model.clone(), value.clone(), at.clone(), node.clone());
                    chips = chips.child(
                        div()
                            .id(format!("setting-{}-{}", item.id, key))
                            .role(zgx::semantics::Role::CheckBox)
                            .accessible_label_when(move || if named() { format!("{label}, on") } else { format!("{label}, off") })
                            .h(theme::CONTROL_HEIGHT_SM)
                            .px(10.)
                            .gap(4.)
                            .flex()
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .border(1.)
                            .reactive_style(move || {
                                let ringed = ring_focus.get() && ring_at.get() == index;
                                let on = styled();
                                Styles::new()
                                    .border_color(if ringed { tok::ACCENT } else if on { tok::BORDER_STRONG } else { tok::SURFACE_SUNKEN })
                                    .bg(if on { tok::BUTTON_HOVER } else { tok::SURFACE_SUNKEN })
                                    .text_color(if on { tok::TEXT_PRIMARY } else { tok::TEXT_SECONDARY })
                            })
                            .hover(|style| style.bg(tok::BUTTON_HOVER))
                            .child(div().child(icon("check", 12.)).reactive_style(move || if ticked() { Styles::new() } else { Styles::new().hidden() }))
                            .child(text(label.to_string()).text_size(theme::TEXT_SM))
                            .on_event(move |event: &mut EventContext| {
                                if event.phase == EventPhase::Bubble {
                                    return;
                                }
                                if let InputEvent::PointerDown { button: PointerButton::Primary, .. } = &event.event {
                                    click_at.set(index);
                                    click_model.remember(item.id, index);
                                    focus_back(&click_node);
                                    click_model.change(item, toggled(options, &click_saved.get(), key));
                                    handled(event);
                                }
                            }),
                    );
                }
                chips
            }
        };
        column()
            .id(format!("setting-{}", item.id))
            .accessible_label(item.name.to_string())
            .focusable(true)
            .max_w(420.)
            .p(3.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER)
            .bg(tok::SURFACE_SUNKEN)
            .focus(|style| style.border_color(tok::ACCENT))
            .on_mount(move |handle| {
                mount.replace(Some(handle));
            })
            .on_event(move |event: &mut EventContext| {
                track_focus(event, &key_focus);
                if event.phase == EventPhase::Bubble {
                    return;
                }
                let InputEvent::KeyDown { key, .. } = &event.event else { return };
                match tag_step(options.len(), key_at.with_untracked(|i| *i), key) {
                    Some(TagStep::Move(to)) => {
                        key_at.set(to);
                    }
                    Some(TagStep::Toggle(at)) => {
                        key_model.change(item, toggled(options, &key_saved.get(), options[at].0));
                    }
                    None => return,
                }
                key_model.remember(item.id, key_at.with_untracked(|i| *i));
                handled(event);
            })
            .child(strip)
            .into()
    })
}

const ROW_H: f32 = 30.;
const ROW_GAP: f32 = 2.;

/// A line of the ordered list.
#[derive(Clone, PartialEq, Eq, Hash)]
enum OrderKey {
    Used(String),
    Empty,
    Left(&'static str),
}

/// The ordered list for `item`. With no order set it says so; otherwise its
/// rows move, come and go in place.
pub fn order<S: Doc>(model: &Model<S>, item: &'static Item<S>, options: Options) -> View {
    let mut value = super::view::saved(model, item);
    let model = model.clone();
    switch_keeping_focus(
        move || value() == DEFAULT_ORDER,
        move |by_role, _| if by_role { no_order(&model, item, options) } else { ordered(&model, item, options) },
    )
}

fn no_order<S: Doc>(model: &Model<S>, item: &'static Item<S>, options: Options) -> View {
        let model = model.clone();
        let first = options.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(",");
        column()
            .gap(6.)
            .items_end()
            .child(text("No order set: each role uses its own provider.").id(format!("{}-by-role", item.id)).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
            .child(
                button()
                    .id(format!("setting-{}-set", item.id))
                    .accessible_label("Set an order")
                    .h(theme::CONTROL_HEIGHT_SM + 4.)
                    .px(10.)
                    .rounded(theme::RADIUS_MD)
                    .items_center()
                    .bg(tok::BUTTON_BG)
                    .hover(|style| style.bg(tok::BUTTON_HOVER))
                    .child(text("Set an order").text_size(theme::TEXT_SM))
                    .on_click(move || model.change(item, first.clone())),
            )
            .into()
}

fn ordered<S: Doc>(model: &Model<S>, item: &'static Item<S>, options: Options) -> View {
    let label_of = move |key: &str| options.iter().find(|(k, _)| *k == key).map_or(key.to_string(), |(_, l)| l.to_string());
    let model = model.clone();
    component(move |cx| {
        // The cursor runs over the ordered items, then the left-out ones.
        let at = cx.state(model.cursor(item.id));
        let focused = cx.state(model.has_cursor(item.id));
        let runtime = cx.runtime();
        // What is in use, in order, then what is left out, as saved now.
        let value = following(cx, &model, item);
        let split: Rc<dyn Fn() -> (Vec<String>, Vec<&'static str>)> = {
            let value = value.clone();
            Rc::new(move || {
                value.with(|value| {
                    let order: Vec<String> = split_keys(value).into_iter().map(str::to_string).collect();
                    let left = options.iter().map(|(k, _)| *k).filter(|k| !order.iter().any(|o| o == k)).collect();
                    (order, left)
                })
            })
        };
        let node: Rc<RefCell<Option<NodeHandle>>> = Rc::default();
        // Where a drag started: the item, and the pointer's y.
        let grab: Rc<Cell<Option<(usize, f32)>>> = Rc::default();
        let save = {
            let (model, at) = (model.clone(), at.clone());
            move |next: &[String]| {
                model.remember(item.id, at.with_untracked(|i| *i));
                model.change(item, next.join(","));
            }
        };
        let rows = {
            let (at, focused, split, save, grab, node) = (at.clone(), focused.clone(), split.clone(), save.clone(), grab.clone(), node.clone());
            let lines = split.clone();
            crate::list::live(
                &runtime,
                move || {
                    let (order, left_out) = lines();
                    let used = order.len();
                    let mut out: Vec<(OrderKey, usize)> = order.into_iter().enumerate().map(|(at, key)| (OrderKey::Used(key), at)).collect();
                    if used == 0 {
                        out.push((OrderKey::Empty, 0));
                    }
                    out.extend(left_out.into_iter().enumerate().map(|(at, key)| (OrderKey::Left(key), used + at)));
                    out
                },
                move |which, place: Signal<usize>| {
                    let now = {
                        let place = place.clone();
                        move || place.with_untracked(|i| *i)
                    };
                    let ring = {
                        let (at, focused, place) = (at.clone(), focused.clone(), place.clone());
                        move || Styles::new().border_color(if focused.get() && at.get() == place.get() { tok::ACCENT } else { tok::SURFACE_SUNKEN })
                    };
                    match which {
                        OrderKey::Used(key) => {
                            let label = label_of(&key);
                            let (drag_grab, drag_split, drag_save, drag_at, drag_node, drag_place) = (grab.clone(), split.clone(), save.clone(), at.clone(), node.clone(), now.clone());
                            let (rm_split, rm_save, rm_place) = (split.clone(), save.clone(), now.clone());
                            let number = place.clone();
                            let grip = div()
                                .id(format!("setting-{}-grip-{}", item.id, key))
                                .accessible_label(format!("Drag {label} to reorder"))
                                .w(18.)
                                .h(ROW_H - 6.)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor(zgx::cursor::Cursor::Grab)
                                .text_color(tok::TEXT_TERTIARY)
                                .child(text("⋮⋮").text_size(theme::TEXT_SM))
                                .on_event(move |event: &mut EventContext| {
                                    if event.phase == EventPhase::Bubble {
                                        return;
                                    }
                                    match event.event.clone() {
                                        InputEvent::PointerDown { y, button: PointerButton::Primary, .. } => {
                                            drag_grab.set(Some((drag_place(), y)));
                                            drag_at.set(drag_place());
                                            focus_back(&drag_node);
                                            event.capture_pointer();
                                            handled(event);
                                        }
                                        InputEvent::PointerUp { y, button: PointerButton::Primary, .. } => {
                                            if let Some((from, start)) = drag_grab.take() {
                                                event.release_pointer();
                                                let order = drag_split().0;
                                                let steps = ((y - start) / (ROW_H + ROW_GAP)).round() as i64;
                                                let to = (from as i64 + steps).clamp(0, order.len() as i64 - 1) as usize;
                                                if to != from {
                                                    drag_at.set(to);
                                                    drag_save(&moved(&order, from, to));
                                                }
                                            }
                                            handled(event);
                                        }
                                        InputEvent::PointerCancel | InputEvent::Blur => {
                                            if drag_grab.take().is_some() {
                                                event.release_pointer();
                                            }
                                        }
                                        _ => {}
                                    }
                                });
                            let remove = button()
                                .id(format!("setting-{}-remove-{}", item.id, key))
                                .accessible_label(format!("Remove {label}"))
                                .h(theme::CONTROL_HEIGHT_SM)
                                .px(8.)
                                .rounded(theme::RADIUS_SM)
                                .items_center()
                                .hover(|style| style.bg(tok::BUTTON_HOVER))
                                .child(text("Remove").text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
                                .on_click(move || {
                                    let mut next = rm_split().0;
                                    next.remove(rm_place());
                                    rm_save(&next);
                                });
                            row()
                                .id(format!("setting-{}-row-{}", item.id, key))
                                .h(ROW_H)
                                .px(4.)
                                .gap(6.)
                                .items_center()
                                .rounded(theme::RADIUS_SM)
                                .border(1.)
                                .reactive_style(ring)
                                .child(grip)
                                .child(text_signal(move || (number.get() + 1).to_string()).w(14.).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                                .child(text(label).grow().text_size(theme::TEXT_MD))
                                .child(remove)
                        }
                        OrderKey::Empty => text("Nothing left to use.").id(format!("{}-empty", item.id)).p(6.).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
                        OrderKey::Left(key) => {
                            let (add_split, add_save, add_at) = (split.clone(), save.clone(), at.clone());
                            let label = label_of(key);
                            button()
                                .id(format!("setting-{}-add-{}", item.id, key))
                                .accessible_label(format!("Use {label}"))
                                .h(ROW_H)
                                .px(8.)
                                .gap(6.)
                                .items_center()
                                .rounded(theme::RADIUS_SM)
                                .border(1.)
                                .reactive_style(ring)
                                .hover(|style| style.bg(tok::BUTTON_HOVER))
                                .child(text("Add").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                                .child(text(label).text_size(theme::TEXT_MD).text_color(tok::TEXT_SECONDARY))
                                .on_click(move || {
                                    let mut next = add_split().0;
                                    next.push(key.to_string());
                                    add_at.set(next.len() - 1);
                                    add_save(&next);
                                })
                        }
                    }
                },
            )
            .flex_col()
            .w_full()
            .gap(ROW_GAP)
        };
        let (key_at, key_split, key_save, key_focus, mount) = (at.clone(), split.clone(), save.clone(), focused.clone(), node.clone());
        let remember = model.clone();
        let list = column()
            .id(format!("setting-{}", item.id))
            .accessible_label(item.name.to_string())
            .focusable(true)
            .w(320.)
            .p(3.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER)
            .bg(tok::SURFACE_SUNKEN)
            .focus(|style| style.border_color(tok::ACCENT))
            .on_mount(move |handle| {
                mount.replace(Some(handle));
            })
            .on_event(move |event: &mut EventContext| {
                track_focus(event, &key_focus);
                if event.phase == EventPhase::Bubble {
                    return;
                }
                let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
                let (order, left_out) = key_split();
                match order_step(&order, &left_out, key_at.with_untracked(|i| *i), key, modifiers.shift) {
                    Some(OrderStep::Move(to)) => {
                        key_at.set(to);
                    }
                    Some(OrderStep::Save { next, at }) => {
                        key_at.set(at);
                        key_save(&next);
                    }
                    None => return,
                }
                remember.remember(item.id, key_at.with_untracked(|i| *i));
                handled(event);
            })
            .child(rows);
        let by_role = {
            let model = model.clone();
            button()
                .id(format!("setting-{}-by-role", item.id))
                .accessible_label("Use each role's own provider")
                .h(theme::CONTROL_HEIGHT_SM)
                .px(8.)
                .rounded(theme::RADIUS_SM)
                .items_center()
                .hover(|style| style.bg(tok::BUTTON_HOVER))
                .child(text("Use each role’s own provider").text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
                .on_click(move || model.change(item, DEFAULT_ORDER.to_string()))
        };
        column().gap(4.).items_end().child(list).child(by_role).into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SET: Options = &[("active", "Active"), ("review", "Review"), ("done", "Done")];

    #[test]
    fn a_tag_turns_on_and_off_and_the_value_keeps_the_sets_order() {
        assert_eq!(toggled(SET, "active,done", "review"), "active,review,done");
        assert_eq!(toggled(SET, "active,review", "active"), "review");
        assert_eq!(toggled(SET, "review", "review"), "");
        assert_eq!(toggled(SET, "", "done"), "done");
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn keys_move_over_the_tags_and_toggle_the_one_under_the_cursor() {
        assert_eq!(tag_step(3, 0, &Key::ArrowRight), Some(TagStep::Move(1)));
        assert_eq!(tag_step(3, 2, &Key::ArrowRight), Some(TagStep::Move(2)));
        assert_eq!(tag_step(3, 0, &Key::ArrowLeft), Some(TagStep::Move(0)));
        assert_eq!(tag_step(3, 1, &Key::End), Some(TagStep::Move(2)));
        assert_eq!(tag_step(3, 1, &Key::Space), Some(TagStep::Toggle(1)));
        assert_eq!(tag_step(3, 1, &Key::Enter), Some(TagStep::Toggle(1)));
        assert_eq!(tag_step(3, 1, &Key::Escape), None);
        assert_eq!(tag_step(0, 0, &Key::Enter), None);
    }

    #[test]
    fn keys_reorder_remove_and_add_back_over_the_ordered_list() {
        let order = strings(&["claude", "open_ai"]);
        // ↓ moves the cursor on, over the left-out ones too.
        assert_eq!(order_step(&order, &["cursor"], 1, &Key::ArrowDown, false), Some(OrderStep::Move(2)));
        assert_eq!(order_step(&order, &[], 1, &Key::ArrowDown, false), Some(OrderStep::Move(1)));
        // Shift ↑ ↓ move the item and the cursor goes with it.
        assert_eq!(order_step(&order, &[], 1, &Key::ArrowUp, true), Some(OrderStep::Save { next: strings(&["open_ai", "claude"]), at: 0 }));
        assert_eq!(order_step(&order, &[], 0, &Key::ArrowUp, true), None);
        assert_eq!(order_step(&order, &[], 1, &Key::ArrowDown, true), None);
        // Delete takes the item out.
        assert_eq!(order_step(&order, &[], 0, &Key::Delete, false), Some(OrderStep::Save { next: strings(&["open_ai"]), at: 0 }));
        // Enter on a left-out one adds it at the end.
        let one = strings(&["claude"]);
        assert_eq!(order_step(&one, &["open_ai"], 1, &Key::Enter, false), Some(OrderStep::Save { next: strings(&["claude", "open_ai"]), at: 1 }));
        assert_eq!(order_step(&one, &["open_ai"], 0, &Key::Enter, false), None);
    }

    #[test]
    fn an_item_moves_within_the_list() {
        let order = ["a", "b", "c"].map(String::from).to_vec();
        assert_eq!(moved(&order, 0, 2), ["b", "c", "a"]);
        assert_eq!(moved(&order, 2, 0), ["c", "a", "b"]);
        assert_eq!(moved(&order, 1, 9), ["a", "c", "b"]);
        assert_eq!(moved(&order, 5, 0), order);
    }
}
