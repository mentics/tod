//! Self-improvement in the collection panels and the inspector
//! (`doc/redesign/self-improvement.md`): the evidence behind a lesson, pattern,
//! change, analysis or metric with each line followable to its record,
//! **Improve this** on any item, **Analyze** over a selection or the whole
//! view, and watching a metric for a change. The rules are
//! `tod_core::self_improvement`'s; this only draws them and asks the data root
//! (through [`Ops`], off the UI thread) to act.

use super::{
    Collection, Item, RowKey, SavedCollection, Slot,
    draft::{self, Pending},
    inspect_more::unique,
};
use crate::list::rows;
use std::{cell::Cell, rc::Rc, sync::Arc};
use tod_core::self_improvement::{
    detail::{Action, Detail, Line, Link},
    items, metrics,
};
use uuid::Uuid;
use zgx::{
    compose::prelude::*,
    input::{EventPhase, InputEvent, Key},
    reactive::Signal,
};

/// A lesson to record, and where it was captured.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Capture {
    /// The item the lesson is about (a task, or an improvement item).
    pub item: String,
    pub text: String,
    /// `chat` or `item`.
    pub surface: String,
    pub key: String,
    pub session: String,
    pub turn: Option<i64>,
    pub excerpt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AnalyzeArgs {
    pub name: String,
    pub source: String,
    pub members: Vec<String>,
    pub every_hours: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WatchArgs {
    pub change: Option<Uuid>,
    pub measure: String,
    pub view: String,
    pub direction: String,
    pub threshold: f64,
    pub window_days: i64,
}

/// Where a line that names a conversation leads: the item's conversation, at
/// the session and message a lesson was captured in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatLink {
    pub item: String,
    pub session: Option<String>,
    pub turn: Option<i64>,
    pub excerpt: String,
}

/// How the panels reach the data root's self-improvement.
#[derive(Clone)]
pub(crate) struct Ops {
    pub detail: Rc<dyn Fn(String) -> Pending<Detail>>,
    pub act: Rc<dyn Fn(Action) -> Pending<String>>,
    pub capture: Rc<dyn Fn(Capture) -> Pending<String>>,
    pub analyze: Rc<dyn Fn(AnalyzeArgs) -> Pending<String>>,
    pub watch: Rc<dyn Fn(WatchArgs) -> Pending<String>>,
    /// What a commit changed (node, sha).
    pub commit: Rc<dyn Fn(Uuid, String) -> Pending<String>>,
}

/// Do `pending` and then `done`: at once when it needs no worker.
fn run<T: 'static, R>(saved: &SavedCollection, pending: Pending<T>, done: impl FnOnce(Result<T, String>) -> R + 'static) {
    match draft::now(pending) {
        Ok(result) => drop(done(result)),
        Err(pending) => saved.tasks.spawn(async move { drop(done(pending.await)) }),
    }
}

#[derive(Clone, PartialEq)]
enum Load {
    Loading,
    Ready(Detail),
    Failed(String),
}

/// The form for watching a metric for a change.
#[derive(Clone)]
struct WatchForm {
    measure: Signal<usize>,
    view: Signal<usize>,
    above: Signal<bool>,
    threshold: Signal<String>,
    days: Signal<String>,
}

fn small(text_: impl Into<String>) -> View {
    use zgx::theme::tok;
    text(text_.into()).text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_SECONDARY).text_wrap(true).selectable(true)
}

fn heading(text_: &str) -> View {
    use zgx::theme::tok;
    text(text_.to_uppercase()).text_size(10.).font_weight(500).text_color(tok::TEXT_TERTIARY).mt(10.).mb(2.)
}

fn push_button<R>(id: String, label: String, on: impl Fn() -> R + 'static) -> View {
    use zgx::theme::tok;
    button()
        .id(id)
        .h(crate::theme::CONTROL_HEIGHT_SM + 6.)
        .px(10.)
        .rounded(crate::theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(label).text_size(crate::theme::TEXT_SM))
        .on_click(move || drop(on()))
}

/// A [`push_button`] whose label follows what it chooses.
fn cycle_button<R>(id: String, label: impl FnMut() -> String + 'static, on: impl Fn() -> R + 'static) -> View {
    use zgx::theme::tok;
    button()
        .id(id)
        .h(crate::theme::CONTROL_HEIGHT_SM + 6.)
        .px(10.)
        .rounded(crate::theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(switch(label, |label: String, _| text(label).text_size(crate::theme::TEXT_SM)))
        .on_click(move || drop(on()))
}

/// Enter runs `submit` and Escape `cancel`, while focus is in this region.
fn on_enter_escape<A, B>(view: View, submit: impl Fn() -> A + 'static, cancel: impl Fn() -> B + 'static) -> View {
    view.on_event(move |event| {
        if event.phase == EventPhase::Bubble {
            return;
        }
        let InputEvent::KeyDown { key, .. } = &event.event else { return };
        match key {
            Key::Enter => {
                drop(submit());
                event.prevent_default();
            }
            Key::Escape => {
                drop(cancel());
                event.prevent_default();
            }
            _ => {}
        }
    })
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

/// Kept for as long as the inspector shows the item, so what is typed, open
/// or chosen here lasts through every data update.
struct State {
    slot: Slot,
    saved: Rc<SavedCollection>,
    ops: Rc<Ops>,
    item: Item,
    load: Signal<Load>,
    notice: Signal<String>,
    editing: Signal<bool>,
    text: Signal<String>,
    /// An item the user just made (a lesson, a metric), to open.
    made: Signal<Option<String>>,
    /// A commit's changes, or why they could not be shown.
    commit: Signal<Option<(String, Result<String, String>)>>,
    watching: Signal<Option<Uuid>>,
    form: WatchForm,
}

impl State {
    fn select(&self, id: &str) {
        self.saved.select(self.slot, id);
    }

    fn follow(&self, link: &Link) {
        match link {
            Link::Item(id) => self.select(id),
            Link::Chat { item, session, turn, excerpt } => {
                let hook = self.saved.follow_chat.borrow().clone();
                match hook {
                    Some(hook) => hook(ChatLink { item: item.clone(), session: session.clone(), turn: *turn, excerpt: excerpt.clone() }),
                    None => {
                        self.notice.set("There is no conversation panel to open it in.".into());
                    }
                }
            }
            Link::Commit { node, sha } => {
                let sha = sha.clone();
                let shown = self.commit.clone();
                shown.set(Some((sha.clone(), Err("Reading the commit…".into()))));
                run(&self.saved, (self.ops.commit)(*node, sha.clone()), move |result| shown.set(Some((sha, result))));
            }
        }
    }

    fn act(self: &Rc<Self>, action: Action) {
        if let Action::WatchFor(change) = action {
            self.watching.set(Some(change));
            return;
        }
        let state = self.clone();
        self.notice.set(format!("{}…", action.label()));
        run(&self.saved, (self.ops.act)(action), move |result| {
            state.notice.set(result.unwrap_or_else(|error| error));
        });
    }

    fn save_lesson(self: &Rc<Self>) {
        let text_ = self.text.get();
        if text_.trim().is_empty() {
            self.notice.set("Write what should be different first.".into());
            return;
        }
        let state = self.clone();
        let capture = Capture {
            item: self.item.id.to_string(),
            text: text_,
            surface: "item".into(),
            key: self.item.id.to_string(),
            session: String::new(),
            turn: None,
            excerpt: self.item.name.to_string(),
        };
        self.notice.set("Recording the lesson…".into());
        run(&self.saved, (self.ops.capture)(capture), move |result| match result {
            Ok(id) => {
                state.editing.set(false);
                state.text.set(String::new());
                state.made.set(Some(id));
                state.notice.set("Lesson recorded.".into());
            }
            Err(error) => {
                state.notice.set(error);
            }
        });
    }

    fn start_watch(self: &Rc<Self>, change: Uuid) {
        let views = self.saved.configs.with(|c| c.collections.iter().map(|c| c.id.clone()).collect::<Vec<_>>());
        let form = &self.form;
        let (Some(view), Some((measure, ..))) = (views.get(form.view.get()), metrics::MEASURES.get(form.measure.get())) else {
            self.notice.set("There is no saved collection to watch.".into());
            return;
        };
        let (Ok(threshold), Ok(days)) = (form.threshold.get().trim().parse::<f64>(), form.days.get().trim().parse::<i64>()) else {
            self.notice.set("The threshold and the days must be numbers.".into());
            return;
        };
        if days < 1 {
            self.notice.set("Each comparison group is at least one day.".into());
            return;
        }
        let args = WatchArgs {
            change: Some(change),
            measure: (*measure).into(),
            view: view.clone(),
            direction: if form.above.get() { "above" } else { "below" }.into(),
            threshold,
            window_days: days,
        };
        let state = self.clone();
        self.notice.set("Setting up the metric…".into());
        run(&self.saved, (self.ops.watch)(args), move |result| match result {
            Ok(id) => {
                state.watching.set(None);
                state.made.set(Some(id));
                state.notice.set("Watching. The metric is an item you can open.".into());
            }
            Err(error) => {
                state.notice.set(error);
            }
        });
    }
}

fn line_view(state: &Rc<State>, number: usize, line: &Line) -> View {
    use zgx::theme::tok;
    let value = match &line.link {
        Some(link) => {
            let go = state.clone();
            let link = link.clone();
            button()
                .id(state.slot.id(&format!("improve-link-{number}")))
                .accessible_label(format!("{} {}", line.label, line.text))
                .p(0.)
                .min_h(0.)
                .justify_start()
                .bg(rgba(0))
                .hover(|style| style.bg(rgba(0)))
                .child(text(line.text.clone()).text_wrap(true).text_size(crate::theme::TEXT_SM).text_color(tok::ACCENT))
                .on_click(move || go.follow(&link))
        }
        None => text(line.text.clone()).text_wrap(true).text_size(crate::theme::TEXT_SM).selectable(true),
    };
    row()
        .w_full()
        .gap(8.)
        .items_start()
        .min_h(20.)
        .child(text(line.label.clone()).w(96.).shrink_0().text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
        .child(value.grow().min_w(0.))
}

fn watch_form(state: &Rc<State>, change: Uuid) -> View {
    use zgx::theme::tok;
    let form = state.form.clone();
    let measure = form.measure.clone();
    let view = form.view.clone();
    let above = form.above.clone();
    let views = {
        let saved = state.saved.clone();
        move || saved.configs.with(|c| c.collections.iter().map(|c| (c.id.clone(), c.name.clone())).collect::<Vec<_>>())
    };
    let explained = form.measure.clone();
    let explanation = switch(
        move || explained.get(),
        |chosen: usize, _| {
            let (measure, ..) = metrics::MEASURES[chosen.min(metrics::MEASURES.len() - 1)];
            small(format!("Watch a metric for this change. {}", metrics::definition(measure)))
        },
    );
    let (measure_label, view_label, direction_label) = (form.measure.clone(), form.view.clone(), form.above.clone());
    let (view_names, view_count) = (views.clone(), views);
    let go = state.clone();
    let cancel = state.clone();
    let submit = state.clone();
    let esc = state.clone();
    on_enter_escape(
        column()
            .w_full()
            .gap(6.)
            .p(8.)
            .rounded(crate::theme::RADIUS_MD)
            .border(1.)
            .border_color(tok::BORDER)
            .child(explanation)
            .child(
                row()
                    .gap(6.)
                    .flex_wrap()
                    .child(cycle_button(
                        state.slot.id("watch-measure"),
                        move || format!("Measure: {}", metrics::MEASURES.get(measure_label.get()).map_or("", |(_, label, _)| *label)),
                        move || measure.update(|m| *m = (*m + 1) % metrics::MEASURES.len()),
                    ))
                    .child(cycle_button(
                        state.slot.id("watch-view"),
                        move || {
                            let views = view_names();
                            format!("View: {}", views.get(view_label.get()).map_or("(no saved collection)", |(_, name)| name.as_str()))
                        },
                        move || {
                            let count = view_count().len().max(1);
                            view.update(|v| *v = (*v + 1) % count)
                        },
                    ))
                    .child(cycle_button(
                        state.slot.id("watch-direction"),
                        move || format!("Alert when {}", if direction_label.get() { "above" } else { "below" }),
                        move || above.update(|a| *a = !*a),
                    )),
            )
            .child(
                row()
                    .gap(6.)
                    .items_center()
                    .child(small("Threshold"))
                    .child(
                        zgx::compose::prelude::text_input("Threshold", form.threshold.clone())
                            .id(state.slot.id("watch-threshold"))
                            .w(80.)
                            .h(28.)
                            .px(8.)
                            .border(1.)
                            .border_color(tok::BORDER)
                            .rounded(crate::theme::RADIUS_SM),
                    )
                    .child(small("Each group, days"))
                    .child(
                        zgx::compose::prelude::text_input("Days", form.days.clone())
                            .id(state.slot.id("watch-days"))
                            .w(48.)
                            .h(28.)
                            .px(8.)
                            .border(1.)
                            .border_color(tok::BORDER)
                            .rounded(crate::theme::RADIUS_SM),
                    ),
            )
            .child(
                row()
                    .gap(6.)
                    .child(push_button(state.slot.id("watch-save"), "Watch".into(), move || go.start_watch(change)))
                    .child(push_button(state.slot.id("watch-cancel"), "Cancel".into(), move || cancel.watching.set(None))),
            ),
        move || submit.start_watch(change),
        move || esc.watching.set(None),
    )
}

fn improve_editor(state: &Rc<State>) -> View {
    use zgx::theme::tok;
    let save = state.clone();
    let cancel = state.clone();
    let submit = state.clone();
    let esc = state.clone();
    on_enter_escape(
        column()
            .w_full()
            .gap(6.)
            .mt(6.)
            .child(small("What should be different? Your words are kept, with where you wrote them. Enter saves, Escape cancels."))
            .child(
                zgx::compose::prelude::text_input("What should be different?", state.text.clone())
                    .id(state.slot.id("improve-text"))
                    .w_full()
                    .h(32.)
                    .px(8.)
                    .border(1.)
                    .border_color(tok::ACCENT)
                    .rounded(5.)
                    .on_mount(|node| {
                        node.focus();
                    }),
            )
            .child(
                row()
                    .gap(6.)
                    .child(push_button(state.slot.id("improve-save"), "Save lesson".into(), move || save.save_lesson()))
                    .child(push_button(state.slot.id("improve-cancel"), "Cancel".into(), move || cancel.editing.set(false))),
            ),
        move || submit.save_lesson(),
        move || esc.editing.set(false),
    )
}

/// A row of the evidence: a section's heading, or one of its lines.
#[derive(Clone, PartialEq)]
enum Evidence {
    Heading(String),
    Line { number: usize, line: Line },
}

fn evidence_rows(detail: &Detail) -> Vec<((String, usize), Evidence)> {
    let mut out = Vec::new();
    let mut number = 0;
    for section in &detail.sections {
        out.push((format!("heading {}", section.heading), Evidence::Heading(section.heading.clone())));
        for line in &section.lines {
            out.push((
                format!("{}\n{}\n{}", section.heading, line.label, line.text),
                Evidence::Line { number, line: line.clone() },
            ));
            number += 1;
        }
    }
    unique(out)
}

/// The evidence and actions of an improvement item, read again each time the
/// data changes and shown in place.
fn evidence(state: &Rc<State>) -> View {
    let latest: Rc<Cell<u64>> = Rc::default();
    let read = {
        let state = state.clone();
        let refreshed = state.saved.extras.refreshed.clone();
        switch_or_none(
            move || refreshed.get(),
            move |_, _| {
                let asked = latest.get() + 1;
                latest.set(asked);
                let (load, latest) = (state.load.clone(), latest.clone());
                run(&state.saved, (state.ops.detail)(state.item.id.to_string()), move |result| {
                    // A later read's answer is not replaced by an earlier one's.
                    if latest.get() == asked {
                        load.set(match result {
                            Ok(detail) => Load::Ready(detail),
                            Err(error) => Load::Failed(error),
                        });
                    }
                });
                None
            },
        )
    };
    let (failed, small_id) = (state.load.clone(), state.slot);
    let status = switch_or_none(
        move || match failed.get() {
            Load::Loading => Some(Ok(())),
            Load::Failed(error) => Some(Err(error)),
            Load::Ready(_) => None,
        },
        move |status, _| {
            status.map(|status| match status {
                Ok(()) => small("Reading the evidence…").id(small_id.id("improve-loading")),
                Err(error) => small(error).id(small_id.id("improve-failed")),
            })
        },
    );
    let (load, lines) = (state.load.clone(), state.clone());
    let sections = rows(
        &state.saved.runtime,
        move || match load.get() {
            Load::Ready(detail) => evidence_rows(&detail),
            _ => Vec::new(),
        },
        move |_, row| match row {
            Evidence::Heading(words) => heading(&words),
            Evidence::Line { number, line } => line_view(&lines, number, &line),
        },
    )
    .flex_col()
    .w_full()
    .gap(2.);
    let (commit, slot) = (state.commit.clone(), state.slot);
    let changes = switch_or_none(
        move || commit.get(),
        move |commit, _| {
            commit.map(|(sha, result)| {
                let shown = match result {
                    Ok(text_) | Err(text_) => text_,
                };
                column().w_full().gap(2.).child(heading(&format!("What {sha} changed"))).child(
                    text(shown)
                        .id(slot.id("improve-commit"))
                        .font_family("Geist Mono")
                        .text_size(crate::theme::TEXT_XS)
                        .text_wrap(true)
                        .selectable(true),
                )
            })
        },
    );
    let (load, any, go) = (state.load.clone(), state.load.clone(), state.clone());
    let actions = switch_or_none(
        move || matches!(any.get(), Load::Ready(detail) if !detail.actions.is_empty()),
        move |any, _| {
            any.then(|| {
                let (load, go) = (load.clone(), go.clone());
                let listed = go.clone();
                rows(
                    &go.saved.runtime.clone(),
                    move || match load.get() {
                        Load::Ready(detail) => {
                            // A problem's lesson has Mark fixed and Dismiss above instead.
                            let problem = listed.saved.problem.borrow().as_ref().is_some_and(|p| p.is_problem(&listed.item.id));
                            let kept = detail.actions.into_iter().filter(|a| !(problem && matches!(a, Action::Decline(_) | Action::Reopen(_))));
                            unique(kept.enumerate().map(|(n, action)| (action.label().to_string(), (n, action))))
                        }
                        _ => Vec::new(),
                    },
                    move |_, (n, action): (usize, Action)| {
                        let go = go.clone();
                        push_button(go.slot.id(&format!("improve-action-{n}")), action.label().into(), move || go.act(action.clone()))
                    },
                )
                .flex_row()
                .flex_wrap()
                .gap(6.)
                .mt(8.)
            })
        },
    );
    column().w_full().gap(2.).child(read).child(status).child(sections).child(changes).child(actions)
}

/// The inspector's self-improvement part for `item`: for an improvement item
/// its evidence and actions, and for every item **Improve this**. Built once
/// for the item the inspector shows.
pub(super) fn inspector(slot: Slot, saved: &Rc<SavedCollection>, item: &Item) -> View {
    let Some(ops) = saved.improve.borrow().clone() else { return div() };
    let runtime = &saved.runtime;
    let is_activity = tod_core::collection::model::ACTIVITY_KINDS.contains(&item.kind);
    let is_improvement = items::is_improvement_kind(item.kind) || is_activity;
    let state = Rc::new(State {
        slot,
        saved: saved.clone(),
        ops: ops.clone(),
        item: item.clone(),
        load: runtime.signal(Load::Loading),
        notice: runtime.signal(String::new()),
        editing: runtime.signal(false),
        text: runtime.signal(String::new()),
        made: runtime.signal(None),
        commit: runtime.signal(None),
        watching: runtime.signal(None),
        form: WatchForm {
            measure: runtime.signal(0),
            view: runtime.signal(0),
            above: runtime.signal(true),
            threshold: runtime.signal(String::new()),
            days: runtime.signal("7".into()),
        },
    });
    let mut out = column().w_full().gap(2.);
    if is_improvement {
        out = out.child(evidence(&state));
    }
    let (watching, form_state) = (state.watching.clone(), state.clone());
    out = out.child(switch_or_none(
        move || watching.get(),
        move |change, _| change.map(|change| watch_form(&form_state, change)),
    ));
    // An Activity entry is a record, not something to improve.
    if !is_activity {
        let start = state.clone();
        let (made, open) = (state.made.clone(), state.clone());
        out = out.child(
            row()
                .mt(8.)
                .gap(6.)
                .items_center()
                .child(
                    push_button(state.slot.id("improve-this"), "Improve this".into(), move || {
                        start.editing.set(true);
                    })
                    .accessible_description("Record what should be different about this item"),
                )
                .child(switch_or_none(
                    move || made.get(),
                    move |id, _| {
                        id.map(|id| {
                            let open = open.clone();
                            push_button(open.slot.id("improve-open-made"), "Open what was made".into(), move || open.select(&id))
                        })
                    },
                )),
        );
    }
    let (editing, editor_state) = (state.editing.clone(), state.clone());
    out = out.child(switch_or_none(
        move || editing.get(),
        move |editing, _| editing.then(|| improve_editor(&editor_state)),
    ));
    let (notice, slot) = (state.notice.clone(), state.slot);
    out.child(switch_or_none(
        move || notice.get(),
        move |notice, _| (!notice.is_empty()).then(|| small(notice).id(slot.id("improve-notice")).mt(4.)),
    ))
}

/// **Analyze** in a collection's title bar: the marked rows, or every item
/// the collection shows. The analysis is an item of its own.
pub(super) fn analyze_button(collection: &Collection) -> View {
    let Some(ops) = collection.saved.improve.borrow().clone() else { return div() };
    let slot = collection.slot;
    let target = collection.clone();
    let result: Signal<Option<Result<String, String>>> = collection.saved.runtime.signal(None);
    let ops = Rc::new(ops);
    let shown = result.clone();
    let open_saved = collection.saved.clone();
    row()
        .gap(6.)
        .items_center()
        .child(switch(
            move || shown.get(),
            move |found, _| match found {
                None => div(),
                Some(Ok(id)) => {
                    let open = open_saved.clone();
                    push_button(slot.id("analysis-open"), "Open the analysis".into(), move || open.select(slot, &id))
                }
                Some(Err(error)) => small(error).id(slot.id("analysis-error")),
            },
        ))
        .child({
            use zgx::theme::tok;
            // A quiet icon in the title bar, as the mockup's header has no
            // labelled buttons: the label is its tooltip and accessible name.
            button()
                .id(slot.id("analyze"))
                .size(crate::theme::CONTROL_HEIGHT_SM, crate::theme::CONTROL_HEIGHT_SM)
                .rounded(crate::theme::RADIUS_MD)
                .items_center()
                .justify_center()
                .text_color(tok::TEXT_TERTIARY)
                .hover(|style| style.bg(tok::BUTTON_HOVER).text_color(tok::TEXT_PRIMARY))
                .child(crate::icons::icon("magic-stick", 14.))
                .accessible_label("Analyze")
                .on_click({
                    let result = result.clone();
                    move || analyze(&target, &ops, &result)
                })
                .tooltip(zgx::compose::Tooltip::from("Analyze the marked items, or every item in this collection"))
        })
}

/// Ask for an analysis of the marked rows, else of everything the collection
/// shows; `result` says how it went.
pub(super) fn analyze(target: &Collection, ops: &Ops, result: &Signal<Option<Result<String, String>>>) {
    let marked: Vec<Arc<str>> = target
        .panel
        .with(|panel| panel.marked.iter().filter_map(|key| key.item_id().cloned()).collect());
    let (source, members) = if marked.is_empty() {
        let members = target.rows().into_iter().filter_map(|row| row.item.map(|item| item.id)).collect::<Vec<_>>();
        (format!("view:{}", target.config_id()), members)
    } else {
        ("selection".to_string(), marked)
    };
    if members.is_empty() {
        result.set(Some(Err("There is nothing to analyze.".into())));
        return;
    }
    let name = format!(
        "{} {}, {}",
        if source == "selection" { "Selection from" } else { "View" },
        target.config().name,
        tod_core::self_improvement::detail::when(now_ms()),
    );
    let args = AnalyzeArgs { name, source, members: members.iter().map(|id| id.to_string()).collect(), every_hours: None };
    result.set(Some(Err("Analyzing…".into())));
    let result = result.clone();
    run(&target.saved, (ops.analyze)(args), move |done| result.set(Some(done)));
}
