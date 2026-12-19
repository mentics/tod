//! Drawing settings: a row for each item, a card for each section, a page for a
//! list of sections (the mockup's Settings pages).

use super::model::{Doc, Item, Kind, Model, Section, on_off};
use crate::{icons::icon, shell::settings::{card, setting_row, toggle}, theme};
use zgx::theme::tok;
use zgx::{
    compose::{View, button, component, column, prelude::*, row, switch, switch_keeping_focus, text, text_input},
    input::{EventContext, EventPhase, InputEvent, Key},
};

/// What one row shows and depends on: the saved value, whether it can apply, and
/// why its last edit was refused.
type Shown = (Option<String>, Option<&'static str>, Option<String>);

fn shown<S: Doc>(model: &Model<S>, item: &'static Item<S>) -> Shown {
    let (value, unmet) = model.doc.with(|doc| match doc {
        Some(doc) => ((Some((item.read)(doc))), item.needs.filter(|(met, _)| !met(doc)).map(|(_, say)| say)),
        None => (None, None),
    });
    (value, unmet, model.errors.with(|errors| errors.get(item.id).cloned()))
}

/// One setting as a row of a card.
pub fn item_row<S: Doc>(model: &Model<S>, item: &'static Item<S>) -> View {
    let watch = model.clone();
    let build = model.clone();
    // A control drawn again when its value changes keeps the keyboard.
    switch_keeping_focus(
        move || shown(&watch, item),
        move |(value, unmet, error), _| {
            let Some(value) = value else {
                return setting_row(item.name, item.hint, text("Loading…").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY).into());
            };
            if let (Kind::List(spec), None) = (&item.kind, unmet) {
                return list_row(&build, item, spec, &value);
            }
            let control = match unmet {
                Some(say) => text(say).id(format!("{}-needs", item.id)).text_size(theme::TEXT_SM).text_color(tok::TEXT_DISABLED).into(),
                None => control(&build, item, &value),
            };
            let mut stack = column().gap(4.).items_end().child(control);
            if let Some(error) = error {
                stack = stack.child(
                    text(error)
                        .id(format!("{}-error", item.id))
                        .max_w(300.)
                        .text_wrap(true)
                        .selectable(true)
                        .text_size(theme::TEXT_SM)
                        .text_color(tok::DANGER),
                );
            }
            setting_row(item.name, item.hint, stack.into())
        },
    )
}

fn control<S: Doc>(model: &Model<S>, item: &'static Item<S>, value: &str) -> View {
    match &item.kind {
        Kind::Switch => {
            let model = model.clone();
            toggle(&format!("setting-{}", item.id), value == "on", move |on| model.change(item, on_off(on)))
        }
        Kind::Segmented(options) => choice(model, item, options, value, false),
        Kind::Menu(options) => choice(model, item, options, value, true),
        Kind::Integer { unit } => integer(model, item, value, unit),
        Kind::Text { placeholder } => text_field(model, item, value, placeholder),
        Kind::Tags(options) => super::chips::tags(model, item, options, value),
        Kind::Order(options) => super::chips::order(model, item, options, value),
        Kind::List(_) => text("Open the list to edit it.").text_size(theme::TEXT_SM).text_color(tok::TEXT_DISABLED).into(),
    }
}

/// A list setting: its name and description over the whole width, then the editor.
fn list_row<S: Doc>(model: &Model<S>, item: &'static Item<S>, spec: &'static super::model::ListSpec, value: &str) -> View {
    column()
        .w_full()
        .px(12.)
        .py(9.)
        .gap(8.)
        .child(
            column()
                .gap(2.)
                .child(text(item.name.to_string()).text_size(theme::TEXT_MD))
                .child(text(item.hint.to_string()).w_full().text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY)),
        )
        .child(super::list_editor::list_editor(model, item, spec, value))
        .into()
}

/// Choices as buttons, the chosen one with a tick as well as a fill (CON-VISUAL-01).
fn choice<S: Doc>(model: &Model<S>, item: &'static Item<S>, options: &'static [(&'static str, &'static str)], value: &str, wrap: bool) -> View {
    let mut group = row()
        .p(2.)
        .gap(2.)
        .rounded(theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::BORDER)
        .bg(tok::SURFACE_SUNKEN);
    if wrap {
        group = group.flex_wrap().max_w(360.);
    }
    for (key, label) in options {
        let selected = *key == value;
        let model = model.clone();
        let key = *key;
        group = group.child(
            button()
                .id(format!("setting-{}-{}", item.id, key))
                .accessible_label(if selected { format!("{label}, selected") } else { label.to_string() })
                .h(theme::CONTROL_HEIGHT_SM)
                .px(10.)
                .gap(4.)
                .rounded(theme::RADIUS_SM)
                .items_center()
                .border(1.)
                .border_color(if selected { tok::BORDER_STRONG } else { tok::SURFACE_SUNKEN })
                .bg(if selected { tok::BUTTON_HOVER } else { tok::SURFACE_SUNKEN })
                .text_color(if selected { tok::TEXT_PRIMARY } else { tok::TEXT_SECONDARY })
                .children(selected.then(|| icon("check", 12.)))
                .child(text(label.to_string()).text_size(theme::TEXT_SM))
                .on_click(move || model.change(item, key.to_string())),
        );
    }
    group.into()
}

fn integer<S: Doc>(model: &Model<S>, item: &'static Item<S>, value: &str, unit: &'static str) -> View {
    let model = model.clone();
    let saved = value.to_string();
    component(move |cx| {
        let draft = cx.state(saved.clone());
        let (keys_draft, keys_model, saved) = (draft.clone(), model.clone(), saved.clone());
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
                text_input(item.name.to_string(), draft)
                    .id(format!("setting-{}", item.id))
                    .w(if unit.is_empty() { 56. } else { 72. })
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
                        let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
                        let handled = match key {
                            Key::ArrowUp | Key::ArrowDown => {
                                let base = keys_draft.get().trim().parse::<i64>().or_else(|_| saved.parse::<i64>()).unwrap_or(0);
                                let by = if modifiers.shift { 10 } else { 1 };
                                let next = if matches!(key, Key::ArrowUp) { base + by } else { (base - by).max(0) };
                                keys_draft.set(next.to_string());
                                true
                            }
                            Key::Enter => {
                                keys_model.change(item, keys_draft.get());
                                true
                            }
                            Key::Escape => {
                                keys_draft.set(saved.clone());
                                keys_model.errors.update(|errors| {
                                    errors.remove(item.id);
                                });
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
            .children((!unit.is_empty()).then(|| text(unit.to_string()).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY)))
            .into()
    })
}

fn text_field<S: Doc>(model: &Model<S>, item: &'static Item<S>, value: &str, placeholder: &'static str) -> View {
    let model = model.clone();
    let saved = value.to_string();
    component(move |cx| {
        let draft = cx.state(saved.clone());
        let (keys_draft, keys_model, saved) = (draft.clone(), model.clone(), saved.clone());
        text_input(item.name.to_string(), draft)
            .id(format!("setting-{}", item.id))
            .placeholder(placeholder)
            .w(260.)
            .h(theme::CONTROL_HEIGHT_SM + 6.)
            .px(8.)
            .rounded(theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER)
            .bg(tok::SURFACE_SUNKEN)
            .text_size(theme::TEXT_SM)
            .on_event(move |event: &mut EventContext| {
                if event.phase == EventPhase::Bubble {
                    return;
                }
                let InputEvent::KeyDown { key, .. } = &event.event else { return };
                let handled = match key {
                    Key::Enter => {
                        keys_model.change(item, keys_draft.get());
                        true
                    }
                    Key::Escape => {
                        keys_draft.set(saved.clone());
                        keys_model.errors.update(|errors| {
                            errors.remove(item.id);
                        });
                        true
                    }
                    _ => false,
                };
                if handled {
                    event.prevent_default();
                    event.stop_propagation();
                }
            })
            .into()
    })
}

/// A section: its heading, note and card. An advanced one is folded behind a
/// button that says how many of its settings were changed.
pub fn section_view<S: Doc>(model: &Model<S>, section: &'static Section<S>) -> View {
    let inner = section_inner(model, section);
    if section.title.is_empty() { inner } else { crate::shell::settings::anchored(section.title, inner) }
}

fn section_inner<S: Doc>(model: &Model<S>, section: &'static Section<S>) -> View {
    let rows = |model: &Model<S>| card(section.items.iter().map(|item| item_row(model, item)).collect());
    let mut out = column().w_full().gap(8.);
    if !section.title.is_empty() {
        out = out.child(crate::shell::settings::section(section.title));
    }
    if !section.note.is_empty() {
        out = out.child(text(section.note).w_full().text_wrap(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY));
    }
    if !section.advanced {
        return out.child(rows(model)).into();
    }
    let model = model.clone();
    component(move |cx| {
        let open = cx.state(false);
        let toggle_open = open.clone();
        let changed = {
            let model = model.clone();
            move || {
                let sections = [section];
                model.changed(&sections).len()
            }
        };
        let body = model.clone();
        let label = switch(
            {
                let open = open.clone();
                let model = model.clone();
                move || (open.get(), model.doc.with(|doc| doc.is_some()), model.doc.with(|d| d.clone()).map(|_| changed()))
            },
            move |(is_open, _, count), _| {
                let tail = match count {
                    Some(n) if n > 0 => format!(" · {n} changed"),
                    _ => String::new(),
                };
                row()
                    .gap(6.)
                    .items_center()
                    .child(icon(if is_open { "alt-arrow-down" } else { "alt-arrow-right" }, 12.))
                    .child(text(format!("Advanced{tail}")).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
                    .into()
            },
        );
        let shown = open.clone();
        out.child(
            button()
                .id(format!("settings-advanced-{}", section.title.to_lowercase().replace(' ', "-")))
                .accessible_label(format!("Advanced settings of {}", section.title))
                .h(theme::CONTROL_HEIGHT_SM)
                .items_center()
                .child(label)
                .on_click(move || {
                    toggle_open.update(|v| *v = !*v);
                }),
        )
        .child(switch(
            move || shown.get(),
            move |is_open, _| if is_open { rows_of(&body, section) } else { column().into() },
        ))
        .into()
    })
}

fn rows_of<S: Doc>(model: &Model<S>, section: &'static Section<S>) -> View {
    card(section.items.iter().map(|item| item_row(model, item)).collect()).into()
}

/// A page of sections, loading the document first. A document that cannot be read
/// says so and offers Try again; it is never replaced by defaults.
pub fn page_view<S: Doc>(model: &Model<S>, sections: &'static [Section<S>]) -> View {
    model.ensure_loaded();
    let watch = model.clone();
    let build = model.clone();
    switch(
        move || (watch.doc.with(|d| d.is_some()), watch.load_error.get()),
        move |(loaded, error), _| {
            if !error.is_empty() {
                let retry = build.clone();
                return column()
                    .gap(8.)
                    .child(text(error).id("settings-load-error").selectable(true).text_wrap(true).text_color(tok::DANGER))
                    .child(
                        button()
                            .id("settings-retry")
                            .h(theme::CONTROL_HEIGHT_SM + 4.)
                            .px(10.)
                            .rounded(theme::RADIUS_MD)
                            .items_center()
                            .bg(tok::BUTTON_BG)
                            .child(text("Try again").text_size(theme::TEXT_SM))
                            .on_click(move || retry.reload()),
                    )
                    .into();
            }
            if !loaded {
                return text("Loading…").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY).into();
            }
            let mut out = column().w_full().gap(14.);
            for section in sections {
                out = out.child(section_view(&build, section));
            }
            out.into()
        },
    )
}
