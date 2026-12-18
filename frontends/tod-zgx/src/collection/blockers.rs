//! Resolve blockers (`doc/redesign/supervision.md`, REQ-BLOCKERS-01): a queue
//! of what waits on the user on the left, one brief on the right. Its tasks
//! come from the saved collection; a task is in it when
//! `tod_core::supervision` says it is for the user (a request, a permission,
//! a ready draft).

use super::{Item, SavedCollection, Slot, control, decision, decision_card, model};
use std::{collections::BTreeSet, rc::Rc, sync::Arc};
use zgx::{
    compose::prelude::*,
    input::{EventPhase, InputEvent, Key},
    reactive::Signal,
};

/// The status of a draft that is ready for the user (`tod_core::supervision`).
pub(super) const READY_FOR_YOU: &str = "Ready for you";

/// One panel's own state.
#[derive(Clone)]
pub(super) struct Blockers {
    slot: Slot,
    saved: Rc<SavedCollection>,
    /// The task under the cursor, and its place, so resolving one goes on to
    /// the next.
    cursor: Signal<(Option<Arc<str>>, usize)>,
    skipped: Signal<BTreeSet<Arc<str>>>,
    discuss: Option<Rc<dyn Fn(&str)>>,
}

/// What waits on the user, in the collection's order: tasks with an
/// unanswered decision, then ready drafts, then those skipped for now.
pub(super) fn queue(saved: &SavedCollection, skipped: &BTreeSet<Arc<str>>) -> (Vec<Item>, Vec<Item>) {
    let items = saved.items.get();
    let decisions = saved.decisions.get();
    let config = saved.config.get();
    let mut seen = BTreeSet::new();
    let (mut waiting, mut later) = (Vec::new(), Vec::new());
    for row in model::rows(&items, &config, &BTreeSet::new()) {
        let Some(item) = row.item else { continue };
        if !seen.insert(item.id.clone()) {
            continue;
        }
        let asks = decision::for_item(&decisions, &item.id).iter().any(|d| d.answer.is_none());
        if !asks && item.status != READY_FOR_YOU {
            continue;
        }
        if skipped.contains(item.id.as_ref()) {
            later.push(item);
        } else {
            waiting.push(item);
        }
    }
    (waiting, later)
}

impl Blockers {
    pub(super) fn new(slot: Slot, saved: Rc<SavedCollection>, discuss: Option<Rc<dyn Fn(&str)>>) -> Self {
        let runtime = saved.runtime.clone();
        Self {
            slot,
            saved,
            cursor: runtime.signal((None, 0)),
            skipped: runtime.signal(BTreeSet::new()),
            discuss,
        }
    }

    pub(super) fn skipped_now(&self) -> BTreeSet<Arc<str>> {
        self.skipped.get()
    }

    /// Every task in the order shown: waiting, then skipped.
    fn all(&self) -> Vec<Item> {
        let (mut waiting, later) = queue(&self.saved, &self.skipped.get());
        waiting.extend(later);
        waiting
    }

    /// The task under the cursor: the one it was on, or, once that one is
    /// resolved, the one now in its place.
    pub(super) fn current(&self) -> Option<Item> {
        let all = self.all();
        let (id, index) = self.cursor.get();
        id.and_then(|id| all.iter().find(|item| item.id == id).cloned())
            .or_else(|| all.get(index.min(all.len().saturating_sub(1))).cloned())
    }

    fn put(&self, index: usize) {
        let all = self.all();
        let Some(item) = all.get(index) else { return };
        self.cursor.set((Some(item.id.clone()), index));
        // The task under the cursor is the selected one (REQ-FOLLOW-01).
        self.saved.select(self.slot, &item.id);
    }

    fn step(&self, by: isize) {
        let all = self.all();
        if all.is_empty() {
            return;
        }
        let at = self
            .current()
            .and_then(|current| all.iter().position(|item| item.id == current.id))
            .unwrap_or(0);
        self.put((at as isize + by).clamp(0, all.len() as isize - 1) as usize);
    }

    /// Skip: change nothing, move it to "Skipped for now", go on to the next.
    pub(super) fn skip(&self) {
        let Some(item) = self.current() else { return };
        let at = self.all().iter().position(|i| i.id == item.id).unwrap_or(0);
        self.skipped.update(|skipped| {
            skipped.insert(item.id.clone());
        });
        self.cursor.set((None, at));
        if let Some(next) = self.current() {
            self.saved.select(self.slot, &next.id);
        }
    }

    /// Answer the task's first open decision with option `index` (0-based).
    pub(super) fn answer(&self, index: usize) -> bool {
        let Some(item) = self.current() else { return false };
        let all = self.saved.decisions.get();
        let Some(open) = decision::for_item(&all, &item.id).into_iter().find(|d| d.answer.is_none()) else {
            return false;
        };
        if index >= open.options.len() {
            return false;
        }
        let at = self.all().iter().position(|i| i.id == item.id).unwrap_or(0);
        // Once answered the task leaves the queue: the cursor goes on to the next.
        self.cursor.set((None, at));
        self.saved.answer(&open.id.to_string(), index);
        true
    }

    fn key(&self, key: &Key) -> bool {
        match key {
            Key::ArrowDown => self.step(1),
            Key::ArrowUp => self.step(-1),
            Key::Character(c) if c.eq_ignore_ascii_case("n") => self.skip(),
            Key::Character(c) if c.eq_ignore_ascii_case("d") => match (&self.discuss, self.current()) {
                (Some(discuss), Some(item)) => discuss(&item.id),
                _ => return false,
            },
            Key::Character(c) => {
                let options = self.current().map_or(0, |item| {
                    let all = self.saved.decisions.get();
                    decision::for_item(&all, &item.id)
                        .into_iter()
                        .find(|d| d.answer.is_none())
                        .map_or(0, |d| d.options.len())
                });
                return decision::option_for_key(c, options).is_some_and(|index| self.answer(index));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn view(&self) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let keys = self.clone();
        let list = self.clone();
        let brief = self.clone();
        row()
            .id(slot.id("blockers"))
            .w_full()
            .h_full()
            .focusable(true)
            .accessible_label("Resolve blockers")
            .on_event(move |event| {
                if event.phase == EventPhase::Bubble {
                    return;
                }
                let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
                if modifiers.meta || modifiers.control || modifiers.alt {
                    return;
                }
                if keys.key(key) {
                    event.prevent_default();
                    event.stop_propagation();
                }
            })
            .child(
                column()
                    .id(slot.id("blockers-queue"))
                    .w(230.)
                    .h_full()
                    .p(8.)
                    .gap(2.)
                    .border_color(tok::BORDER)
                    .child(switch(
                        move || {
                            let (waiting, later) = queue(&list.saved, &list.skipped.get());
                            (waiting, later, list.current().map(|item| item.id))
                        },
                        move |(waiting, later, current), _| {
                            let mut out = column().w_full().gap(2.).child(
                                text(format!("Waiting for you · {}", waiting.len()))
                                    .text_size(crate::theme::TEXT_XS)
                                    .text_color(tok::TEXT_TERTIARY),
                            );
                            if waiting.is_empty() {
                                out = out.child(
                                    text("Nothing waits on you here.")
                                        .id(slot.id("blockers-empty"))
                                        .text_size(crate::theme::TEXT_SM)
                                        .py(6.),
                                );
                            }
                            let row_of = |item: &Item| {
                                let on = current.as_ref() == Some(&item.id);
                                let reason = if item.status == READY_FOR_YOU { "Draft ready" } else { "Decision" };
                                let mut line = column()
                                    .id(slot.id(&format!("blocker-{}", item.id)))
                                    .w_full()
                                    .px(6.)
                                    .py(4.)
                                    .rounded(crate::theme::RADIUS_SM)
                                    .child(text(item.name.to_string()).text_size(crate::theme::TEXT_SM).text_wrap(true))
                                    .child(text(reason).text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_SECONDARY));
                                if on {
                                    line = line.bg(tok::SELECTION);
                                }
                                line
                            };
                            for item in &waiting {
                                out = out.child(row_of(item));
                            }
                            if !later.is_empty() {
                                out = out.child(
                                    text("Skipped for now")
                                        .text_size(crate::theme::TEXT_XS)
                                        .text_color(tok::TEXT_TERTIARY)
                                        .mt(8.),
                                );
                                for item in &later {
                                    out = out.child(row_of(item));
                                }
                            }
                            out
                        },
                    )),
            )
            .child(
                column().grow().min_w(0.).h_full().p(10.).gap(6.).child(switch(
                    {
                        let read = brief.clone();
                        move || (read.current(), read.saved.decisions.get())
                    },
                    move |(current, _), _| brief.brief(current),
                )),
            )
    }

    fn brief(&self, item: Option<Item>) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let Some(item) = item else {
            return text("Select a task in the queue.").text_size(crate::theme::TEXT_SM);
        };
        let skip = self.clone();
        let discuss = self.clone();
        let mut out = column()
            .w_full()
            .gap(6.)
            .child(text(item.name.to_string()).id(slot.id("blocker-title")).font_bold().text_wrap(true))
            .child(text(item.id.to_string()).text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_TERTIARY));
        if let Some(card) = decision_card(slot, &self.saved, &item.id) {
            out = out.child(card);
        }
        if item.status == READY_FOR_YOU {
            out = out.child(
                text(
                    "This draft is ready: nothing is left for an agent or to wait for. Marking it ready and \
                     choosing a reviewer from here is not built yet; do it on GitHub.",
                )
                .text_wrap(true)
                .text_size(crate::theme::TEXT_SM),
            );
        }
        let mut actions = row().gap(6.).child(
            control("Skip  N").id(slot.id("blocker-skip")).on_click(move || skip.skip()),
        );
        if self.discuss.is_some() {
            actions = actions.child(control("Discuss  D").id(slot.id("blocker-discuss")).on_click(move || {
                if let (Some(open), Some(item)) = (&discuss.discuss, discuss.current()) {
                    open(&item.id);
                }
            }));
        }
        out.child(actions)
    }
}
