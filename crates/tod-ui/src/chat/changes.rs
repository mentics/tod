//! What the open conversation changed in the outline, under its header: each
//! change with its text before and now, and Reverse for one or for all
//! (`tod_core::chat::changes`). Reversing that would also lose something else
//! says what and waits for the user.

use std::rc::Rc;

use tod_core::chat::changes::{Ask, Change, Outcome};
use uuid::Uuid;
use zgx::{
    compose::prelude::*,
    reactive::{Runtime, Signal},
    theme::tok,
};

use super::{Panel, Shown};
use crate::{form, list, theme};

/// Where one panel's change list stands.
#[derive(Clone)]
pub(super) struct Changes {
    open: Signal<bool>,
    scroll: Signal<f32>,
    ask_scroll: Signal<f32>,
    /// What was asked for, until it is done, refused or let go.
    step: Signal<Step>,
}

#[derive(Clone, PartialEq, Default)]
enum Step {
    #[default]
    None,
    Working,
    Confirm { conversation: Uuid, actions: Vec<i64>, again: bool, ask: Rc<Ask> },
    Failed(String),
}

impl Changes {
    pub fn new(runtime: &Runtime) -> Self {
        Self {
            open: runtime.signal(false),
            scroll: runtime.signal(0.),
            ask_scroll: runtime.signal(0.),
            step: runtime.signal(Step::None),
        }
    }

    /// Another conversation is shown: its list starts closed.
    pub fn clear(&self) {
        self.open.set(false);
        self.step.set(Step::None);
        self.scroll.set(0.);
    }
}

fn quiet(words: impl Into<String>) -> View {
    text(words.into()).w_full().text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY)
}

/// The actions that reverse every change still in effect.
fn all(changes: &[Change]) -> Vec<i64> {
    changes.iter().filter(|change| !change.reversed).flat_map(|change| change.actions.iter().copied()).collect()
}

fn changes(shown: &Option<Shown>) -> &[Change] {
    shown.as_ref().and_then(Shown::chat).map_or(&[], |chat| &chat.changes)
}

impl Panel {
    /// Reverse `actions`; `confirmed` is what the user was told of. `again` is
    /// a change already reversed, applied once more.
    fn reverse(&self, conversation: Uuid, actions: Vec<i64>, again: bool, confirmed: Option<Rc<Ask>>) {
        let step = self.changes.step.clone();
        if step.with_untracked(|step| *step == Step::Working) {
            return;
        }
        step.set(Step::Working);
        let (panel, asked) = (self.clone(), actions.clone());
        self.chats.0.tasks.spawn(async move {
            let done = panel.chats.0.source.reverse(conversation, asked, confirmed.map(|ask| (*ask).clone())).await;
            if panel.conversation() != Some(conversation) {
                return;
            }
            step.set(match done {
                Ok(Outcome::Reversed) => Step::None,
                Ok(Outcome::Confirm(ask)) => Step::Confirm { conversation, actions, again, ask: Rc::new(ask) },
                Err(error) => Step::Failed(error),
            });
            panel.refresh();
        });
    }

    /// The changes, when there are any. `fixed` says they can only be read.
    pub(super) fn change_list(&self, fixed: bool) -> View {
        let (count, panel) = (self.clone(), self.clone());
        switch_or_none(
            move || {
                count.shown.with(|shown| {
                    let changes = changes(shown);
                    let left = changes.iter().filter(|change| !change.reversed).count();
                    (!changes.is_empty()).then_some((changes.len(), left))
                })
            },
            move |counts, _| counts.map(|(total, left)| panel.change_block(total, left, fixed)),
        )
    }

    fn change_block(&self, total: usize, left: usize, fixed: bool) -> View {
        let (open, toggle, shown, panel, asked) =
            (self.changes.open.clone(), self.changes.open.clone(), self.changes.open.clone(), self.clone(), self.clone());
        let words = match (total, total - left) {
            (1, 0) => "1 change".to_string(),
            (n, 0) => format!("{n} changes"),
            (n, reversed) => format!("{n} changes, {reversed} reversed"),
        };
        let every = self.clone();
        let (step, confirming) = (self.changes.step.clone(), self.changes.step.clone());
        column()
            .id(self.id("chat-changes"))
            .w_full()
            .gap(4.)
            .child(
                row()
                    .w_full()
                    .gap(6.)
                    .items_center()
                    .child(
                        button()
                            .id(self.id("chat-changes-open"))
                            .accessible_label(format!("{words} this conversation made"))
                            .expanded_when(move || open.get())
                            .grow()
                            .min_w(0.)
                            .h(theme::CONTROL_HEIGHT_SM)
                            .gap(6.)
                            .items_center()
                            .justify_start()
                            .rounded(theme::RADIUS_MD)
                            .bg(rgba(0))
                            .hover(|style| style.bg(tok::HOVER))
                            .child(crate::icons::icon("pen-new-square", 13.))
                            .child(text(words).text_size(theme::TEXT_SM))
                            .on_click(move || {
                                toggle.update(|open| *open = !*open);
                            }),
                    )
                    .children((!fixed && left > 1).then(|| {
                        form::link(self.id("chat-reverse-all"), "Reverse all", "Reverse all changes of this conversation".into(), move || {
                            if let Some(id) = every.conversation() {
                                every.reverse(id, every.shown.with_untracked(|shown| all(changes(shown))), false, None);
                            }
                        })
                    })),
            )
            // While something is asked, only that: the slot may be short.
            .child(switch_or_none(
                move || shown.get() && !confirming.with(|step| matches!(step, Step::Confirm { .. })),
                move |open, _| open.then(|| panel.change_rows(fixed)),
            ))
            .child(switch_or_none(move || step.get(), move |step, _| asked.step_view(step)))
    }

    fn change_rows(&self, fixed: bool) -> View {
        let (read, panel) = (self.clone(), self.clone());
        let rows = move || read.shown.with(|shown| changes(shown).iter().map(|change| ((change.entity.as_str(), change.item), change.clone())).collect());
        list::scrolled(self.changes.scroll.clone()).id(self.id("chat-change-list")).w_full().max_h(260.).child(
            list::rows(&self.chats.0.runtime, rows, move |(entity, item), change: Change| {
                let actions = (!fixed).then(|| {
                    let (panel, actions, again) = (panel.clone(), change.actions.clone(), change.reversed);
                    let label = if again { "Apply again" } else { "Reverse" };
                    form::link(format!("chat-reverse-{entity}-{item}"), label, format!("{label}: {}", change.text), move || {
                        if let Some(id) = panel.conversation() {
                            panel.reverse(id, actions.clone(), again, None);
                        }
                    })
                });
                change_row(&change, actions)
            })
            .flex_col()
            .w_full()
            .gap(6.)
            // Clear of the scrollbar.
            .pr(16.),
        )
    }

    fn step_view(&self, step: Step) -> Option<View> {
        let close = {
            let step = self.changes.step.clone();
            move || {
                step.set(Step::None);
            }
        };
        match step {
            Step::None => None,
            Step::Working => Some(quiet("Working…")),
            Step::Failed(error) => Some(
                column()
                    .w_full()
                    .gap(4.)
                    .child(quiet(error).id(self.id("chat-reverse-failed")).text_color(tok::DANGER))
                    .child(row().child(form::action(self.id("chat-reverse-close"), "Close", close))),
            ),
            Step::Confirm { conversation, actions, again, ask } => {
                let part = |heading: &'static str, lines: Vec<String>| {
                    (!lines.is_empty()).then(|| {
                        column()
                            .w_full()
                            .gap(2.)
                            .child(text(heading).w_full().text_wrap(true).text_size(theme::TEXT_SM).font_weight(600))
                            .children(lines.into_iter().map(|line| quiet(format!("• {line}"))))
                    })
                };
                let named = |change: &Change| match &change.on {
                    Some(on) => format!("{} on \"{on}\": {}", change.what, change.text),
                    None => format!("{}: {}", change.what, change.text),
                };
                let panel = self.clone();
                let confirmed = ask.clone();
                Some(
                    column()
                        .id(self.id("chat-reverse-confirm"))
                        .w_full()
                        .p(6.)
                        .gap(6.)
                        .rounded(theme::RADIUS_MD)
                        .border(1.)
                        .border_color(tok::BORDER)
                        .child(
                            list::scrolled(self.changes.ask_scroll.clone()).w_full().max_h(200.).child(
                                column()
                                    .w_full()
                                    .pr(16.)
                                    .gap(6.)
                                    .children(part("Changed again since, and those edits would be lost", ask.changed_since.iter().map(named).collect()))
                                    .children(part("Depends on it, and would be reversed too", ask.also.iter().map(named).collect()))
                                    .children(part("Not made by this conversation, and would be removed too", ask.others.clone())),
                            ),
                        )
                        .child(
                            row()
                                .gap(6.)
                                .child(form::action(
                                    self.id("chat-reverse-yes"),
                                    if again { "Apply again anyway" } else { "Reverse anyway" },
                                    move || panel.reverse(conversation, actions.clone(), again, Some(confirmed.clone())),
                                ))
                                .child(form::action(self.id("chat-reverse-no"), "Cancel", close)),
                        ),
                )
            }
        }
    }
}

fn change_row(change: &Change, action: Option<View>) -> View {
    let heading = match &change.on {
        Some(on) => format!("{} on {on}", change.what),
        None => change.what.clone(),
    };
    column()
        .w_full()
        .gap(2.)
        .child(
            row()
                .w_full()
                .gap(6.)
                .items_center()
                .child(
                    text(heading)
                        .grow()
                        .min_w(0.)
                        .selectable(true)
                        .text_size(theme::TEXT_XS)
                        .text_color(tok::TEXT_TERTIARY)
                        .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                )
                .children(action),
        )
        .children(change.was.as_ref().map(|was| quiet(format!("Was: {was}"))))
        .child(
            text(change.text.clone())
                .w_full()
                .text_wrap(true)
                .selectable(true)
                .text_size(theme::TEXT_SM)
                .text_color(if change.reversed { tok::TEXT_TERTIARY } else { tok::TEXT_PRIMARY }),
        )
        .children(change.notes.iter().map(|note| quiet(note.clone())))
        .children(change.unsure.as_ref().map(|why| quiet(format!("Not sure: {why}"))))
}
