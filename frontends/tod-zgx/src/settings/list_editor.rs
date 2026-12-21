//! The list editor (`doc/redesign/settings.md`, "List editor"): entries with
//! several fields, folded to one line each and opened in place. Add, edit,
//! remove and (where order matters) move entries, then **Save list**: the
//! whole list goes through [`Model::change`], so the store's own refusals show
//! under the list and nothing is kept that it did not accept.
//!
//! The entries are built once each and hold what is typed: a refusal, a move or
//! a save changes only what it touches, so edits, focus and the open entry last.

use super::model::{Doc, Item, ListSpec, Model, decode_rows, encode_rows};
use crate::theme;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};
use zgx::{
    compose::{View, button, column, component, prelude::*, row, switch, switch_keeping_focus, switch_or_none, text, text_input},
    reactive::{Runtime, Signal},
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

/// The entries being edited: their order, and each one's typed fields. An entry
/// keeps its number for as long as it is in the list; ids are made from it.
#[derive(Clone)]
struct Drafts {
    runtime: Runtime,
    order: Signal<Vec<u64>>,
    open: Signal<Option<u64>>,
    fields: Rc<RefCell<HashMap<u64, Vec<Signal<String>>>>>,
    next: Rc<Cell<u64>>,
    width: usize,
}

impl Drafts {
    /// A new entry holding `values`, not yet in the order.
    fn make(&self, values: &[String]) -> u64 {
        let id = self.next.replace(self.next.get() + 1);
        let fields = (0..self.width).map(|i| self.runtime.signal(values.get(i).cloned().unwrap_or_default())).collect();
        self.fields.borrow_mut().insert(id, fields);
        id
    }

    fn entry(&self, id: u64) -> Vec<Signal<String>> {
        self.fields.borrow().get(&id).cloned().unwrap_or_default()
    }

    /// Every entry's values, in order.
    fn collect(&self) -> Vec<Vec<String>> {
        self.order
            .with_untracked(Clone::clone)
            .iter()
            .map(|id| self.entry(*id).iter().map(|field| field.with_untracked(Clone::clone)).collect())
            .collect()
    }

    /// Make the entries hold `values`: the ones there take them by place, so an
    /// entry that stays is not built again.
    fn adopt(&self, values: &[Vec<String>]) {
        let had = self.order.with_untracked(Clone::clone);
        let order: Vec<u64> = values
            .iter()
            .enumerate()
            .map(|(at, values)| match had.get(at) {
                Some(id) => {
                    for (i, field) in self.entry(*id).iter().enumerate() {
                        field.set(values.get(i).cloned().unwrap_or_default());
                    }
                    *id
                }
                None => self.make(values),
            })
            .collect();
        self.order.set(order);
        if self.open.with_untracked(|open| open.is_some_and(|id| !self.order.with_untracked(|order| order.contains(&id)))) {
            self.open.set(None);
        }
    }
}

/// The editor of one list item.
pub fn list_editor<S: Doc>(model: &Model<S>, item: &'static Item<S>, spec: &'static ListSpec) -> View {
    let model = model.clone();
    let read = {
        let doc = model.doc.clone();
        move || doc.with(|doc| doc.as_ref().map(|doc| (item.read)(doc)))
    };
    component(move |cx| {
        let runtime = cx.runtime();
        let saved = runtime.untracked(&read).unwrap_or_default();
        let initial = match decode_rows(&saved) {
            Ok(rows) => rows,
            Err(error) => return text(error).id(format!("{}-unreadable", item.id)).selectable(true).text_wrap(true).text_color(tok::DANGER).into(),
        };
        let drafts = Drafts {
            runtime: runtime.clone(),
            order: cx.state(Vec::new()),
            open: cx.state(None),
            fields: Rc::default(),
            next: Rc::default(),
            width: spec.fields.len(),
        };
        drafts.adopt(&initial);
        // What Save list last sent: once saved, the entries show it as stored.
        let sent: Rc<RefCell<Option<String>>> = Rc::default();

        // Follow the saved list while the entries hold it, or what was just
        // saved; edits that are not saved are kept.
        let follow = {
            let (drafts, sent, errors, mut last) = (drafts.clone(), sent.clone(), model.errors.clone(), saved);
            let read = read.clone();
            runtime.clone().effect(move || {
                let Some(now) = read() else { return };
                if now == last {
                    return;
                }
                drafts.runtime.clone().untracked(|| {
                    let mine = encode_rows(&drafts.collect());
                    let accepted = sent.borrow().as_ref() == Some(&mine) && !errors.with_untracked(|errors| errors.contains_key(item.id));
                    if (mine == last || accepted)
                        && let Ok(back) = decode_rows(&now)
                    {
                        drafts.adopt(&back);
                    }
                });
                last = now;
            })
        };
        cx.retain(follow);

        let entries = {
            let (order, drafts) = (drafts.order.clone(), drafts.clone());
            crate::list::rows(
                &runtime,
                move || order.get().into_iter().map(|id| (id, ())).collect(),
                move |id, ()| entry(item, spec, &drafts, id),
            )
            .flex_col()
            .w_full()
            .gap(6.)
        };
        let none = {
            let order = drafts.order.clone();
            switch_or_none(
                move || order.with(Vec::is_empty),
                move |empty, _| {
                    empty.then(|| text(format!("No {}s yet.", spec.noun)).id(format!("{}-none", item.id)).text_size(theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                },
            )
        };
        let buttons = {
            let (add, save, save_model) = (drafts.clone(), drafts.clone(), model.clone());
            row()
                .gap(8.)
                .child(small_button(format!("{}-add", item.id), &format!("Add {}", spec.noun), move || {
                    let id = add.make(&(spec.blank)());
                    add.order.update(|order| order.push(id));
                    add.open.set(Some(id));
                }))
                .child(small_button(format!("{}-save", item.id), "Save list", move || {
                    let value = encode_rows(&save.collect());
                    *sent.borrow_mut() = Some(value.clone());
                    save_model.change(item, value);
                }))
        };
        let errors = {
            let model = model.clone();
            switch_or_none(
                move || model.errors.with(|errors| errors.get(item.id).cloned()),
                move |error, _| {
                    error.map(|error| text(error).id(format!("{}-error", item.id)).w_full().text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::DANGER))
                },
            )
        };
        let revert = {
            let (drafts, model, read) = (drafts.clone(), model.clone(), read.clone());
            small_button(format!("{}-revert", item.id), "Put back the saved list", move || {
                if let Some(Ok(back)) = drafts.runtime.untracked(&read).map(|saved| decode_rows(&saved)) {
                    drafts.open.set(None);
                    drafts.adopt(&back);
                    model.errors.update(|errors| {
                        errors.remove(item.id);
                    });
                }
            })
        };
        column()
            .w_full()
            .gap(8.)
            .child(column().w_full().gap(6.).child(none).child(entries).child(buttons))
            .child(errors)
            .child(revert)
            .into()
    })
}

/// One entry: its line, and its fields while it is open.
fn entry<S: Doc>(item: &'static Item<S>, spec: &'static ListSpec, drafts: &Drafts, id: u64) -> View {
    let signals = drafts.entry(id);
    let key = format!("{}-{id}", item.id);
    let is_open = {
        let open = drafts.open.clone();
        move || open.get() == Some(id)
    };
    let summary = {
        let (signals, key) = (signals.clone(), key.clone());
        switch(
            move || (spec.summary)(&signals.iter().map(Signal::get).collect::<Vec<_>>()),
            move |summary, _| text(summary).id(format!("{key}-summary")).grow().min_w(0.).text_wrap(true).selectable(true).text_size(theme::TEXT_MD),
        )
    };
    let edit = {
        let (open, key) = (drafts.open.clone(), key.clone());
        switch_keeping_focus(is_open.clone(), move |is_open, _| {
            let open = open.clone();
            small_button(format!("{key}-edit"), if is_open { "Close" } else { "Edit" }, move || {
                open.set((!is_open).then_some(id));
            })
        })
    };
    let mut header = row().w_full().gap(6.).items_center().child(summary).child(edit);
    if spec.ordered {
        let (order, key) = (drafts.order.clone(), key.clone());
        let place = {
            let order = order.clone();
            move || order.with(|order| order.iter().position(|other| *other == id).map(|at| (at > 0, at + 1 < order.len())))
        };
        header = header.child(switch_keeping_focus(place, move |place, _| {
            let (up, down) = place.unwrap_or_default();
            // Swap the entry with its neighbour; it keeps its fields.
            let by = |step: isize, order: &Signal<Vec<u64>>| {
                let order = order.clone();
                move || {
                    order.update(|order| {
                        if let Some(at) = order.iter().position(|other| *other == id)
                            && let Some(to) = at.checked_add_signed(step).filter(|to| *to < order.len())
                        {
                            order.swap(at, to);
                        }
                    });
                }
            };
            let mut out = row().gap(6.);
            if up {
                out = out.child(small_button(format!("{key}-up"), "Up", by(-1, &order)));
            }
            if down {
                out = out.child(small_button(format!("{key}-down"), "Down", by(1, &order)));
            }
            out
        }));
    }
    let remove = drafts.clone();
    header = header.child(small_button(format!("{key}-remove"), "Remove", move || {
        if remove.open.with_untracked(|open| *open == Some(id)) {
            remove.open.set(None);
        }
        remove.order.update(|order| order.retain(|other| *other != id));
    }));
    let fields = switch_or_none(is_open, move |is_open, _| {
        is_open.then(|| {
            let mut fields = column().w_full().gap(6.).pl(8.);
            for (field, signal) in spec.fields.iter().zip(&signals) {
                let name = text(field.label.to_string()).w(150.).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY);
                let control: View = if field.choices.is_empty() {
                    text_input(field.label.to_string(), signal.clone())
                        .id(format!("{key}-{}", field.id))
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
                    choices(&key, field, signal.clone())
                };
                fields = fields.child(row().gap(8.).items_center().child(name).child(control));
            }
            fields
        })
    });
    column().w_full().gap(6.).py(6.).child(header).child(fields)
}

fn choices(id: &str, field: &'static super::model::Field, signal: Signal<String>) -> View {
    let mut group = row().p(2.).gap(2.).rounded(theme::RADIUS_MD).border(1.).border_color(tok::BORDER).bg(tok::SURFACE_SUNKEN).flex_wrap().max_w(420.);
    for (key, label) in field.choices {
        let chosen = {
            let signal = signal.clone();
            move || signal.with(|value| value == key)
        };
        let (styled, named, ticked) = (chosen.clone(), chosen.clone(), chosen);
        let set = signal.clone();
        group = group.child(
            button()
                .id(format!("{id}-{}-{}", field.id, key))
                .accessible_label_when(move || if named() { format!("{label}, selected") } else { label.to_string() })
                .h(theme::CONTROL_HEIGHT_SM)
                .px(10.)
                .rounded(theme::RADIUS_SM)
                .items_center()
                .reactive_style(move || {
                    let selected = styled();
                    Styles::new()
                        .bg(if selected { tok::BUTTON_HOVER } else { tok::SURFACE_SUNKEN })
                        .text_color(if selected { tok::TEXT_PRIMARY } else { tok::TEXT_SECONDARY })
                })
                .child(switch(ticked, move |selected, _| text(if selected { format!("✓ {label}") } else { label.to_string() }).text_size(theme::TEXT_SM)))
                .on_click(move || {
                    set.set(key.to_string());
                }),
        );
    }
    group.into()
}
