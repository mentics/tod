//! Drawing settings: a row for each item, a card for each section, a page for a
//! list of sections (the mockup's Settings pages).

use super::model::{Doc, Item, Kind, Model, Section, on_off};
use crate::{icons::icon, shell::settings::{card, setting_row, toggle}, theme};
use zgx::theme::tok;
use std::{cell::RefCell, rc::Rc};
use zgx::{
    compose::{Context, View, button, component, column, prelude::*, row, switch, switch_keeping_focus, switch_or_none, text, text_input},
    input::{EventContext, EventPhase, InputEvent, Key},
    reactive::Signal,
};

/// The item's saved value, read reactively.
pub(super) fn saved<S: Doc>(model: &Model<S>, item: &'static Item<S>) -> impl FnMut() -> String + Clone + use<S> {
    let doc = model.doc.clone();
    move || doc.with(|doc| doc.as_ref().map(|doc| (item.read)(doc)).unwrap_or_default())
}

/// Why the item's last edit was refused, under its control; nothing otherwise.
pub(super) fn error_line<S: Doc>(model: &Model<S>, item: &'static Item<S>) -> View {
    let errors = model.errors.clone();
    switch_or_none(
        move || errors.with(|errors| errors.get(item.id).cloned()),
        move |error, _| {
            error.map(|error| {
                text(error)
                    .id(format!("{}-error", item.id))
                    .max_w(300.)
                    .text_wrap(true)
                    .selectable(true)
                    .text_size(theme::TEXT_SM)
                    .text_color(tok::DANGER)
            })
        },
    )
}

/// One setting as a row of a card. It is drawn again only as it loads or as
/// what it needs is met or not; a new value or a refusal changes its own part.
pub fn item_row<S: Doc>(model: &Model<S>, item: &'static Item<S>) -> View {
    let watch = model.doc.clone();
    let build = model.clone();
    // A control drawn again keeps the keyboard.
    switch_keeping_focus(
        move || watch.with(|doc| doc.as_ref().map(|doc| item.needs.filter(|(met, _)| !met(doc)).map(|(_, say)| say))),
        move |state: Option<Option<&'static str>>, _| {
            let Some(unmet) = state else {
                return setting_row(item.name, item.hint, text("Loading…").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY).into());
            };
            if let (Kind::List(spec), None) = (&item.kind, unmet) {
                return list_row(&build, item, spec);
            }
            let control = match unmet {
                Some(say) => text(say).id(format!("{}-needs", item.id)).text_size(theme::TEXT_SM).text_color(tok::TEXT_DISABLED).into(),
                None => control(&build, item),
            };
            setting_row(item.name, item.hint, column().gap(4.).items_end().child(control).child(error_line(&build, item)).into())
        },
    )
}

fn control<S: Doc>(model: &Model<S>, item: &'static Item<S>) -> View {
    let model = model.clone();
    match &item.kind {
        Kind::Switch => {
            let value = RefCell::new(saved(&model, item));
            toggle(&format!("setting-{}", item.id), move || (value.borrow_mut())() == "on", move |on| model.change(item, on_off(on)))
        }
        Kind::Segmented(options) => choice(&model, item, options, false),
        Kind::Menu(options) => choice(&model, item, options, true),
        Kind::Integer { unit } => integer(&model, item, unit),
        Kind::Text { placeholder } => text_field(&model, item, placeholder),
        Kind::Tags(options) => super::chips::tags(&model, item, options),
        Kind::Order(options) => super::chips::order(&model, item, options),
        Kind::List(_) => text("Open the list to edit it.").text_size(theme::TEXT_SM).text_color(tok::TEXT_DISABLED).into(),
    }
}

/// A list setting: its name and description over the whole width, then the editor.
fn list_row<S: Doc>(model: &Model<S>, item: &'static Item<S>, spec: &'static super::model::ListSpec) -> View {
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
        .child(super::list_editor::list_editor(model, item, spec))
        .into()
}

/// A field's draft that follows the saved value, unless something else has been
/// typed since. What was sent with Enter is kept in the second cell: once saved,
/// the field shows it as the store has it.
fn following<S: Doc>(cx: &mut Context, model: &Model<S>, item: &'static Item<S>) -> (Signal<String>, Rc<RefCell<String>>) {
    let mut read = saved(model, item);
    let runtime = cx.runtime();
    let first = runtime.untracked(&mut read);
    let draft = cx.state(first.clone());
    let sent = Rc::new(RefCell::new(first.clone()));
    let (mut last, field, pending, errors) = (first, draft.clone(), sent.clone(), model.errors.clone());
    let follow = runtime.effect(move || {
        let now = read();
        if now == last {
            return;
        }
        let typed = field.with_untracked(Clone::clone);
        let refused = errors.with_untracked(|errors| errors.contains_key(item.id));
        if typed == last || (typed == *pending.borrow() && !refused) {
            field.set(now.clone());
        }
        last = now;
    });
    cx.retain(follow);
    (draft, sent)
}

/// Choices as buttons, the chosen one with a tick as well as a fill (CON-VISUAL-01).
fn choice<S: Doc>(model: &Model<S>, item: &'static Item<S>, options: &'static [(&'static str, &'static str)], wrap: bool) -> View {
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
        let key = *key;
        let selected = || {
            let mut value = saved(model, item);
            move || value() == key
        };
        let (mut named, mut styled, mut ticked) = (selected(), selected(), selected());
        let model = model.clone();
        group = group.child(
            button()
                .id(format!("setting-{}-{}", item.id, key))
                .accessible_label_when(move || if named() { format!("{label}, selected") } else { label.to_string() })
                .h(theme::CONTROL_HEIGHT_SM)
                .px(10.)
                .gap(4.)
                .rounded(theme::RADIUS_SM)
                .items_center()
                .border(1.)
                .border_color(tok::SURFACE_SUNKEN)
                .bg(tok::SURFACE_SUNKEN)
                .text_color(tok::TEXT_SECONDARY)
                .reactive_style(move || {
                    if styled() {
                        Styles::new().border_color(tok::BORDER_STRONG).bg(tok::BUTTON_HOVER).text_color(tok::TEXT_PRIMARY)
                    } else {
                        Styles::new()
                    }
                })
                .child(div().child(icon("check", 12.)).reactive_style(move || if ticked() { Styles::new() } else { Styles::new().hidden() }))
                .child(text(label.to_string()).text_size(theme::TEXT_SM))
                .on_click(move || model.change(item, key.to_string())),
        );
    }
    group.into()
}

fn integer<S: Doc>(model: &Model<S>, item: &'static Item<S>, unit: &'static str) -> View {
    let model = model.clone();
    component(move |cx| {
        let (draft, sent) = following(cx, &model, item);
        let mut current = saved(&model, item);
        let runtime = cx.runtime();
        let (keys_draft, keys_model) = (draft.clone(), model.clone());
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
                        let saved = runtime.untracked(&mut current);
                        let handled = match key {
                            Key::ArrowUp | Key::ArrowDown => {
                                let base = keys_draft.get().trim().parse::<i64>().or_else(|_| saved.parse::<i64>()).unwrap_or(0);
                                let by = if modifiers.shift { 10 } else { 1 };
                                let next = if matches!(key, Key::ArrowUp) { base + by } else { (base - by).max(0) };
                                keys_draft.set(next.to_string());
                                true
                            }
                            Key::Enter => {
                                *sent.borrow_mut() = keys_draft.get();
                                keys_model.change(item, keys_draft.get());
                                true
                            }
                            Key::Escape => {
                                keys_draft.set(saved);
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

fn text_field<S: Doc>(model: &Model<S>, item: &'static Item<S>, placeholder: &'static str) -> View {
    let model = model.clone();
    component(move |cx| {
        let (draft, sent) = following(cx, &model, item);
        let mut current = saved(&model, item);
        let runtime = cx.runtime();
        let (keys_draft, keys_model) = (draft.clone(), model.clone());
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
                        *sent.borrow_mut() = keys_draft.get();
                        keys_model.change(item, keys_draft.get());
                        true
                    }
                    Key::Escape => {
                        keys_draft.set(runtime.untracked(&mut current));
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
    // Whether it is unfolded is the model's, so it lasts however the page is drawn.
    let fold = section.items.first().map_or(section.title, |item| item.id);
    component(move |_| {
        let folds = model.unfolded.clone();
        let open = {
            let folds = folds.clone();
            move || folds.with(|folds| folds.contains(fold))
        };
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
                move || (open(), model.doc.with(|doc| doc.is_some()), model.doc.with(|d| d.clone()).map(|_| changed()))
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
        out.child(
            button()
                .id(format!("settings-advanced-{}", section.title.to_lowercase().replace(' ', "-")))
                .accessible_label(format!("Advanced settings of {}", section.title))
                .h(theme::CONTROL_HEIGHT_SM)
                .items_center()
                .child(label)
                .on_click(move || {
                    folds.update(|folds| {
                        if !folds.remove(fold) {
                            folds.insert(fold);
                        }
                    });
                }),
        )
        .child(switch(
            open,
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
    let watch = model.doc.clone();
    let build = model.clone();
    let failed = model.load_error.clone();
    let loading = model.load_error.clone();
    let retry = model.clone();
    let error = switch_or_none(
        move || failed.get(),
        move |error, _| {
            let retry = retry.clone();
            (!error.is_empty()).then(|| {
                column()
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
            })
        },
    );
    // Once loaded the sections stay: a later read that fails is said above them.
    let body = switch(
        move || {
            let loaded = watch.with(|d| d.is_some());
            (loaded, !loaded && !loading.with(|e| e.is_empty()))
        },
        move |(loaded, failed), _| {
            if !loaded {
                return if failed { column() } else { text("Loading…").text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY) };
            }
            let mut out = column().w_full().gap(14.);
            for section in sections {
                out = out.child(section_view(&build, section));
            }
            out
        },
    );
    column().w_full().gap(14.).child(error).child(body).into()
}
