//! The list editor (`doc/redesign/settings.md`, "List editor"): entries with
//! several fields, folded to one line each and opened in place. Add, edit,
//! remove and (where order matters) move entries, then **Save list**: the
//! whole list goes through [`Model::change`], so the store's own refusals show
//! under the list and nothing is kept that it did not accept.

use super::model::{Doc, Item, ListSpec, Model, decode_rows, encode_rows};
use crate::theme;
use std::{cell::RefCell, rc::Rc};
use zgx::{
    compose::{View, button, column, component, prelude::*, row, switch, text, text_input},
    reactive::Signal,
    theme::tok,
};

fn small_button(id: String, label: &str, on_click: impl Fn() + 'static) -> View {
    button()
        .id(id)
        .accessible_label(label.to_string())
        .h(theme::CONTROL_HEIGHT_SM + 2.)
        .px(10.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(label.to_string()).text_size(theme::TEXT_SM))
        .on_click(on_click)
        .into()
}

type Drafts = Rc<RefCell<Vec<Vec<Signal<String>>>>>;

fn collect(drafts: &Drafts) -> Vec<Vec<String>> {
    drafts.borrow().iter().map(|row| row.iter().map(|field| field.with_untracked(Clone::clone)).collect()).collect()
}

/// The editor of one list item, whose saved value is `saved`.
pub fn list_editor<S: Doc>(model: &Model<S>, item: &'static Item<S>, spec: &'static ListSpec, saved: &str) -> View {
    let initial = match decode_rows(saved) {
        Ok(rows) => rows,
        Err(error) => return text(error).id(format!("{}-unreadable", item.id)).selectable(true).text_wrap(true).text_color(tok::DANGER).into(),
    };
    let model = model.clone();
    let saved = saved.to_string();
    component(move |cx| {
        let rows = cx.state(initial);
        let open: Signal<Option<usize>> = cx.state(None);
        // Bumped by every change of shape, so the entries are drawn again.
        let epoch = cx.state(0u32);
        let drafts: Drafts = Rc::new(RefCell::new(Vec::new()));

        // Take what is typed into the entries, change the shape, draw again.
        let restructure = {
            let (rows, open, epoch, drafts) = (rows.clone(), open.clone(), epoch.clone(), drafts.clone());
            Rc::new(move |change: &dyn Fn(&mut Vec<Vec<String>>, &mut Option<usize>)| {
                let mut values = collect(&drafts);
                let mut shown = open.with_untracked(Clone::clone);
                change(&mut values, &mut shown);
                rows.set(values);
                open.set(shown);
                epoch.update(|n| *n += 1);
            })
        };

        let body = {
            let (rows, open, epoch, drafts, restructure, model) =
                (rows.clone(), open.clone(), epoch.clone(), drafts.clone(), restructure.clone(), model.clone());
            switch(
                move || (rows.get(), open.get(), epoch.get()),
                move |(entries, shown, _), cx| {
                    let mut made: Vec<Vec<Signal<String>>> = Vec::new();
                    let mut out = column().w_full().gap(6.);
                    if entries.is_empty() {
                        out = out.child(text(format!("No {}s yet.", spec.noun)).id(format!("{}-none", item.id)).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY));
                    }
                    let last = entries.len().saturating_sub(1);
                    for (index, values) in entries.iter().enumerate() {
                        let signals: Vec<Signal<String>> = spec.fields.iter().enumerate().map(|(i, _)| cx.state(values.get(i).cloned().unwrap_or_default())).collect();
                        made.push(signals.clone());
                        let is_open = shown == Some(index);
                        let id = format!("{}-{index}", item.id);
                        let mut header = row().w_full().gap(6.).items_center().child(
                            text((spec.summary)(values)).id(format!("{id}-summary")).grow().min_w(0.).text_wrap(true).selectable(true).text_size(theme::TEXT_MD),
                        );
                        let r = restructure.clone();
                        header = header.child(small_button(format!("{id}-edit"), if is_open { "Close" } else { "Edit" }, move || {
                            r(&|_, shown| *shown = if *shown == Some(index) { None } else { Some(index) })
                        }));
                        if spec.ordered {
                            if index > 0 {
                                let r = restructure.clone();
                                header = header.child(small_button(format!("{id}-up"), "Up", move || {
                                    r(&|rows, shown| {
                                        rows.swap(index, index - 1);
                                        if *shown == Some(index) { *shown = Some(index - 1) }
                                    })
                                }));
                            }
                            if index < last {
                                let r = restructure.clone();
                                header = header.child(small_button(format!("{id}-down"), "Down", move || {
                                    r(&|rows, shown| {
                                        rows.swap(index, index + 1);
                                        if *shown == Some(index) { *shown = Some(index + 1) }
                                    })
                                }));
                            }
                        }
                        let r = restructure.clone();
                        header = header.child(small_button(format!("{id}-remove"), "Remove", move || {
                            r(&|rows, shown| {
                                rows.remove(index);
                                *shown = None;
                            })
                        }));
                        let mut entry = column().w_full().gap(6.).py(6.).child(header);
                        if is_open {
                            let mut fields = column().w_full().gap(6.).pl(8.);
                            for (field, signal) in spec.fields.iter().zip(&signals) {
                                let name = text(field.label.to_string()).w(150.).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY);
                                let control: View = if field.choices.is_empty() {
                                    text_input(field.label.to_string(), signal.clone())
                                        .id(format!("{id}-{}", field.id))
                                        .placeholder(field.placeholder)
                                        .w(300.)
                                        .h(theme::CONTROL_HEIGHT_SM + 6.)
                                        .px(8.)
                                        .rounded(theme::RADIUS_MD)
                                        .border(1.)
                                        .border_color(tok::BORDER)
                                        .bg(tok::SURFACE_SUNKEN)
                                        .text_size(theme::TEXT_SM)
                                        .into()
                                } else {
                                    choices(&id, field, signal.clone())
                                };
                                fields = fields.child(row().gap(8.).items_center().child(name).child(control));
                            }
                            entry = entry.child(fields);
                        }
                        out = out.child(entry);
                    }
                    *drafts.borrow_mut() = made;
                    let add = restructure.clone();
                    let (save_model, save_drafts) = (model.clone(), drafts.clone());
                    out.child(
                        row()
                            .gap(8.)
                            .child(small_button(format!("{}-add", item.id), &format!("Add {}", spec.noun), move || {
                                add(&|rows, shown| {
                                    rows.push((spec.blank)());
                                    *shown = Some(rows.len() - 1);
                                })
                            }))
                            .child(small_button(format!("{}-save", item.id), "Save list", move || {
                                save_model.change(item, encode_rows(&collect(&save_drafts)))
                            })),
                    )
                    .into()
                },
            )
        };

        let errors = {
            let model = model.clone();
            switch(
                move || model.errors.with(|errors| errors.get(item.id).cloned()),
                move |error, _| match error {
                    Some(error) => text(error).id(format!("{}-error", item.id)).w_full().text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::DANGER).into(),
                    None => column().into(),
                },
            )
        };
        let revert = {
            let (rows, open, epoch, model) = (rows.clone(), open.clone(), epoch.clone(), model.clone());
            let saved = saved.clone();
            small_button(format!("{}-revert", item.id), "Put back the saved list", move || {
                if let Ok(back) = decode_rows(&saved) {
                    rows.set(back);
                    open.set(None);
                    epoch.update(|n| *n += 1);
                    model.errors.update(|errors| {
                        errors.remove(item.id);
                    });
                }
            })
        };
        column().w_full().gap(8.).child(body).child(errors).child(revert).into()
    })
}

fn choices(id: &str, field: &'static super::model::Field, signal: Signal<String>) -> View {
    let id = id.to_string();
    switch(
        {
            let signal = signal.clone();
            move || signal.get()
        },
        move |value, _| {
            let mut group = row().p(2.).gap(2.).rounded(theme::RADIUS_MD).border(1.).border_color(tok::BORDER).bg(tok::SURFACE_SUNKEN).flex_wrap().max_w(420.);
            for (key, label) in field.choices {
                let selected = *key == value;
                let (set, key) = (signal.clone(), key.to_string());
                group = group.child(
                    button()
                        .id(format!("{id}-{}-{}", field.id, key))
                        .accessible_label(if selected { format!("{label}, selected") } else { label.to_string() })
                        .h(theme::CONTROL_HEIGHT_SM)
                        .px(10.)
                        .rounded(theme::RADIUS_SM)
                        .items_center()
                        .bg(if selected { tok::BUTTON_HOVER } else { tok::SURFACE_SUNKEN })
                        .text_color(if selected { tok::TEXT_PRIMARY } else { tok::TEXT_SECONDARY })
                        .child(text(if selected { format!("✓ {label}") } else { label.to_string() }).text_size(theme::TEXT_SM))
                        .on_click(move || {
                            set.set(key.clone());
                        }),
                );
            }
            group.into()
        },
    )
}
