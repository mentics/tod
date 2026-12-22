//! Resolve blockers (`doc/redesign/supervision.md`, REQ-BLOCKERS-01): a queue
//! of what waits on the user on the left, one brief on the right. Its tasks
//! come from the saved collection; a task is in it when
//! `tod_core::supervision` says it is for the user (a request, a permission,
//! a ready draft).

use crate::list::InView;
use super::{
    Item, SavedCollection, Slot, control, decision, decision_cards,
    draft::{self, Draft, Drafts},
    model,
};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc, sync::Arc};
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
    drafts: Option<Drafts>,
    /// The draft under the cursor: its task, and what GitHub said (`None`
    /// while it is being read).
    draft: Signal<Option<(Arc<str>, Option<Result<Draft, String>>)>>,
    /// The reviewer (a login) and priority label chosen for it.
    reviewer: Signal<Option<String>>,
    priority: Signal<Option<String>>,
    /// The note being written to send it back (`None`: not writing).
    note: Signal<Option<String>>,
    note_text: Signal<String>,
    /// What is being sent, and why the last send failed.
    busy: Signal<Option<&'static str>>,
    error: Signal<String>,
    /// Drafts marked ready or sent back here: they leave the queue.
    resolved: Signal<BTreeSet<Arc<str>>>,
    /// The task the brief is about, as it now is.
    shown: Signal<Option<Item>>,
    /// Where the queue and the brief are scrolled to.
    queue_scroll: Signal<f32>,
    brief_scroll: Signal<f32>,
    /// The answer being written in the user's own words (Enter on a decision).
    own: Signal<bool>,
    own_text: Signal<String>,
    /// The diagram's part chosen with ←→.
    part: Signal<usize>,
    /// The collapsed sections of the brief that are open ("found", "requirements").
    opened: Signal<BTreeSet<&'static str>>,
    recorder: super::shepherd::Recorder,
    watch: Rc<RefCell<Option<zgx::reactive::Effect>>>,
}

/// The status of a task with a request waiting on the user.
const NEEDS_DECISION: &str = "Needs a decision";

/// Whether the task waits on the user for its draft, not a decision.
fn is_draft(saved: &SavedCollection, item: &Item) -> bool {
    item.status == READY_FOR_YOU
        && !decision::for_item(&saved.decisions.get(), &item.id).iter().any(|d| d.is_open())
}

/// A task's status as its icon, coloured as in the collection's rows.
fn status_mark(status: &'static str) -> View {
    match model::status_glyph(status) {
        Some((glyph, color)) => crate::list::tip(
            crate::icons::icon(glyph, 14.)
                .accessible_label(status)
                .reactive_style(move || Styles::new().text_color(rgba(color(crate::theme::theme())))),
            status,
        ),
        None => div().w(14.).h(14.),
    }
}

/// The task's first decision waiting on the user.
fn open_decision(saved: &SavedCollection, item: &str) -> Option<decision::Decision> {
    decision::for_item(&saved.decisions.get(), item).into_iter().find(|d| d.is_open()).cloned()
}

/// The queue's three groups, in the order shown.
#[derive(Default)]
pub(super) struct Queue {
    pub waiting: Vec<Item>,
    /// Requests triage is still handling: an agent tries first.
    pub trying: Vec<Item>,
    pub later: Vec<Item>,
}

/// What waits on the user, in the collection's order: tasks with an
/// unanswered decision or a ready draft, then those an agent is trying first,
/// then those skipped for now.
/// `source` is the collection the panel takes tasks from; none is every item.
pub(super) fn queue(
    saved: &SavedCollection,
    source: Option<&model::Config>,
    skipped: &BTreeSet<Arc<str>>,
    resolved: &BTreeSet<Arc<str>>,
) -> Queue {
    let decisions = saved.decisions.get();
    let every = model::Config { id: String::new(), name: String::new(), chips: Vec::new() };
    let config = source.unwrap_or(&every).clone();
    let mut seen = BTreeSet::new();
    let mut out = Queue::default();
    for row in saved.rows(&config, &BTreeSet::new()) {
        let Some(item) = row.item else { continue };
        if !seen.insert(item.id.clone()) {
            continue;
        }
        let mine = decision::for_item(&decisions, &item.id);
        let asks = mine.iter().any(|d| d.is_open());
        let ready = item.status == READY_FOR_YOU && !resolved.contains(item.id.as_ref());
        // "Needs a decision" with no question at all: a plan step handed back
        // to the user (`tod_core::attention`). It waits on them all the same.
        // (A decision just answered here leaves the queue at once, before the
        // status catches up.)
        let handoff = mine.is_empty() && item.status == NEEDS_DECISION;
        if !asks && !ready && !handoff {
            if mine.iter().any(|d| d.trying) {
                out.trying.push(item);
            }
            continue;
        }
        if skipped.contains(item.id.as_ref()) {
            out.later.push(item);
        } else {
            out.waiting.push(item);
        }
    }
    out
}

/// One line of the queue.
#[derive(Clone, PartialEq)]
enum Line {
    Empty,
    Heading { id: &'static str, name: &'static str, count: usize },
    Task { id: Arc<str>, name: String, status: &'static str, under: String },
}

impl Blockers {
    /// The collection this panel takes its tasks from; none is every item.
    pub(super) fn source(&self) -> Option<model::Config> {
        self.saved.source_of(self.slot)
    }

    pub(super) fn new(
        slot: Slot,
        saved: Rc<SavedCollection>,
        discuss: Option<Rc<dyn Fn(&str)>>,
        drafts: Option<Drafts>,
        recorder: super::shepherd::Recorder,
    ) -> Self {
        let runtime = saved.runtime.clone();
        let made = Self {
            slot,
            saved,
            cursor: runtime.signal((None, 0)),
            skipped: runtime.signal(BTreeSet::new()),
            discuss,
            drafts,
            draft: runtime.signal(None),
            reviewer: runtime.signal(None),
            priority: runtime.signal(None),
            note: runtime.signal(None),
            note_text: runtime.signal(String::new()),
            busy: runtime.signal(None),
            error: runtime.signal(String::new()),
            resolved: runtime.signal(BTreeSet::new()),
            shown: runtime.signal(None),
            queue_scroll: runtime.signal(0.),
            brief_scroll: runtime.signal(0.),
            own: runtime.signal(false),
            own_text: runtime.signal(String::new()),
            part: runtime.signal(0),
            opened: runtime.signal(BTreeSet::new()),
            recorder,
            watch: Rc::default(),
        };
        // Follow the task under the cursor, and read its draft from GitHub
        // when it changes. Only another task starts the brief afresh: new data
        // about the same one leaves its scroll and what is being typed.
        let reader = made.clone();
        let effect = runtime.effect(move || {
            let under = reader.current();
            let id = under.as_ref().map(|item| item.id.clone());
            if reader.shown.with_untracked(|shown| shown.as_ref().map(|item| item.id.clone())) != id {
                reader.brief_scroll.set(0.);
                reader.own.set(false);
                reader.part.set(0);
            }
            reader.shown.set(under.clone());
            let current = under.filter(|item| is_draft(&reader.saved, item)).map(|item| item.id);
            let shown = reader.draft.with_untracked(|draft| draft.as_ref().map(|(id, _)| id.clone()));
            if current != shown {
                reader.load(current);
            }
        });
        *made.watch.borrow_mut() = Some(effect);
        made
    }

    /// Start reading `task`'s draft (or forget the one shown).
    fn load(&self, task: Option<Arc<str>>) {
        self.reviewer.set(None);
        self.priority.set(None);
        self.note.set(None);
        self.error.set(String::new());
        let (Some(task), Some(drafts)) = (task, &self.drafts) else {
            self.draft.set(None);
            return;
        };
        self.draft.set(Some((task.clone(), None)));
        match draft::now((drafts.load)(task.to_string())) {
            Ok(read) => self.loaded_draft(task, read),
            Err(pending) => {
                let panel = self.clone();
                self.saved.tasks.spawn(async move {
                    let read = pending.await;
                    panel.loaded_draft(task, read);
                });
            }
        }
    }

    fn loaded_draft(&self, task: Arc<str>, read: Result<Draft, String>) {
        if self.draft.with_untracked(|d| d.as_ref().map(|(id, _)| id.clone())) != Some(task.clone()) {
            return;
        }
        if let Ok(draft) = &read {
            self.priority.set(draft.priority.clone());
            self.reviewer.set(draft.reviewers.first().map(|r| r.login.clone()));
        }
        self.draft.set(Some((task, Some(read))));
    }

    /// The draft under the cursor, once read.
    fn loaded(&self) -> Option<(Arc<str>, Draft)> {
        self.draft.with(|draft| match draft {
            Some((id, Some(Ok(draft)))) => Some((id.clone(), draft.clone())),
            _ => None,
        })
    }

    /// R: the next reviewer.
    fn next_reviewer(&self) -> bool {
        let Some((_, draft)) = self.loaded() else { return false };
        let logins: Vec<String> = draft.reviewers.iter().map(|r| r.login.clone()).collect();
        self.reviewer.set(draft::cycle(&logins, self.reviewer.get().as_deref()).cloned());
        true
    }

    /// P: the next priority.
    fn next_priority(&self) -> bool {
        let Some((_, draft)) = self.loaded() else { return false };
        if draft.priorities.is_empty() {
            self.error.set("This repository has no priority labels.".into());
            return true;
        }
        self.priority.set(draft::cycle(&draft.priorities, self.priority.get().as_deref()).cloned());
        true
    }

    /// 1: mark the draft ready with the chosen reviewer and priority.
    pub(super) fn mark_ready(&self) -> bool {
        let (Some(drafts), Some((task, _))) = (&self.drafts, self.loaded()) else { return false };
        let Some(reviewer) = self.reviewer.get() else {
            self.error.set("Choose a reviewer first: press R.".into());
            return true;
        };
        let pending = (drafts.mark_ready)(task.to_string(), reviewer, self.priority.get());
        self.send("Marking it ready…", task, pending);
        true
    }

    /// 2: start writing the note that sends the draft back.
    fn write_note(&self) -> bool {
        if self.drafts.is_none() || self.draft.with(Option::is_none) {
            return false;
        }
        self.note_text.set(String::new());
        self.note.set(Some(String::new()));
        true
    }

    /// Enter in the note: send the draft back with it.
    pub(super) fn send_back(&self) {
        let (Some(drafts), Some((task, _))) = (&self.drafts, self.draft.get()) else { return };
        let note = self.note_text.get().trim().to_string();
        if note.is_empty() {
            self.error.set("Say what to change before sending it back.".into());
            return;
        }
        let pending = (drafts.send_back)(task.to_string(), note);
        self.note.set(None);
        self.send("Sending it back…", task, pending);
    }

    fn send(&self, doing: &'static str, task: Arc<str>, pending: draft::Pending<()>) {
        self.error.set(String::new());
        match draft::now(pending) {
            Ok(result) => self.sent(task, result),
            Err(pending) => {
                self.busy.set(Some(doing));
                let panel = self.clone();
                self.saved.tasks.spawn(async move {
                    let result = pending.await;
                    panel.busy.set(None);
                    panel.sent(task, result);
                });
            }
        }
    }

    /// The draft was marked ready or sent back (it leaves the queue and the
    /// next task is under the cursor), or why not.
    fn sent(&self, task: Arc<str>, result: Result<(), String>) {
        match result {
            Ok(()) => {
                let at = self.all().iter().position(|i| i.id == task).unwrap_or(0);
                self.cursor.set((None, at));
                self.resolved.update(|resolved| {
                    resolved.insert(task);
                });
                if let Some(next) = self.current() {
                    self.saved.select(self.slot, &next.id);
                }
            }
            Err(error) => {
                self.error.set(error);
            }
        }
    }

    /// The reviewer and priority chosen, and the panel's message.
    pub(super) fn draft_choice(&self) -> (Option<String>, Option<String>, String) {
        (self.reviewer.get(), self.priority.get(), self.error.get())
    }

    /// The smoke test's typing into the note.
    pub(super) fn set_note(&self, note: &str) {
        self.note_text.set(note.into());
    }

    pub(super) fn skipped_now(&self) -> BTreeSet<Arc<str>> {
        self.skipped.get()
    }

    pub(super) fn resolved_now(&self) -> BTreeSet<Arc<str>> {
        self.resolved.get()
    }

    /// Every task in the order shown: waiting, an agent trying first, skipped.
    fn all(&self) -> Vec<Item> {
        let Queue { mut waiting, trying, later } = queue(&self.saved, self.source().as_ref(), &self.skipped.get(), &self.resolved.get());
        waiting.extend(trying);
        waiting.extend(later);
        waiting
    }

    /// Enter on a decision: write an answer in the user's own words.
    fn write_own(&self) -> bool {
        let Some(item) = self.current() else { return false };
        if open_decision(&self.saved, &item.id).is_none() {
            return false;
        }
        self.own_text.set(String::new());
        self.own.set(true);
        true
    }

    /// Enter while writing: answer with those words.
    pub(super) fn send_own(&self) {
        let Some(item) = self.current() else { return };
        let Some(open) = open_decision(&self.saved, &item.id) else { return };
        let words = self.own_text.get();
        if words.trim().is_empty() {
            self.error.set("Write an answer first, or press Escape.".into());
            return;
        }
        self.own.set(false);
        self.error.set(String::new());
        let at = self.all().iter().position(|i| i.id == item.id).unwrap_or(0);
        self.cursor.set((None, at));
        self.saved.give(&open.id, decision::Given::Text(words));
    }

    /// The smoke test's typing into the answer.
    pub(super) fn set_own(&self, words: &str) {
        self.own_text.set(words.into());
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
        self.part.set(0);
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
        if let Some(record) = self.recorder.borrow().clone() {
            let (back, again, id) = (self.skipped.clone(), self.skipped.clone(), item.id.clone());
            let redo_id = id.clone();
            record(crate::shell::layout::Action {
                label: format!("Skipped {}", item.name),
                undo: Rc::new(move || {
                    back.update(|skipped| {
                        skipped.remove(&id);
                    });
                }),
                redo: Rc::new(move || {
                    again.update(|skipped| {
                        skipped.insert(redo_id.clone());
                    });
                }),
            });
        }
        self.cursor.set((None, at));
        if let Some(next) = self.current() {
            self.saved.select(self.slot, &next.id);
        }
    }

    /// Answer the task's first open decision with option `index` (0-based).
    pub(super) fn answer(&self, index: usize) -> bool {
        let Some(item) = self.current() else { return false };
        let Some(open) = open_decision(&self.saved, &item.id) else {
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
        // While an answer or a note is written only Enter and Escape are the panel's.
        if self.own.get() {
            match key {
                Key::Enter => self.send_own(),
                Key::Escape => {
                    self.own.set(false);
                }
                _ => return false,
            }
            return true;
        }
        if self.note.with(Option::is_some) {
            match key {
                Key::Enter => self.send_back(),
                Key::Escape => {
                    self.note.set(None);
                }
                _ => return false,
            }
            return true;
        }
        if self.busy.with(Option::is_some) {
            return false;
        }
        let on_draft = self.current().is_some_and(|item| is_draft(&self.saved, &item));
        match key {
            Key::Character(c) if on_draft && c == "1" => return self.mark_ready(),
            Key::Character(c) if on_draft && c == "2" => return self.write_note(),
            Key::Character(c) if on_draft && c.eq_ignore_ascii_case("r") => return self.next_reviewer(),
            Key::Character(c) if on_draft && c.eq_ignore_ascii_case("p") => return self.next_priority(),
            _ => {}
        }
        match key {
            Key::ArrowDown => self.step(1),
            Key::ArrowUp => self.step(-1),
            Key::ArrowLeft | Key::ArrowRight => {
                let parts = if on_draft {
                    self.draft.get().and_then(|(_, read)| read).and_then(Result::ok).and_then(|d| d.brief).and_then(|b| b.diagram)
                        .map_or(0, |d| d.parts.len())
                } else {
                    self.current()
                        .and_then(|item| open_decision(&self.saved, &item.id))
                        .and_then(|d| d.brief.diagram)
                        .map_or(0, |d| d.parts.len())
                };
                if parts == 0 {
                    return false;
                }
                let at = self.part.get().min(parts - 1);
                let to = if matches!(key, Key::ArrowLeft) { at.saturating_sub(1) } else { (at + 1).min(parts - 1) };
                self.part.set(to);
            }
            Key::Enter => return self.write_own(),
            Key::Character(c) if c.eq_ignore_ascii_case("n") => self.skip(),
            Key::Character(c) if c.eq_ignore_ascii_case("d") => match (&self.discuss, self.current()) {
                (Some(discuss), Some(item)) => discuss(&item.id),
                _ => return false,
            },
            Key::Character(c) => {
                let options =
                    self.current().and_then(|item| open_decision(&self.saved, &item.id)).map_or(0, |d| d.options.len());
                return decision::option_for_key(c, options).is_some_and(|index| self.answer(index));
            }
            _ => return false,
        }
        true
    }

    /// What the queue lists: each group's heading and its tasks, keyed by what
    /// they are. Also says which task is under the cursor (`marked`).
    fn lines(&self, marked: &Signal<Option<Arc<str>>>) -> Vec<(String, Line)> {
        let Queue { waiting, trying, later } =
            queue(&self.saved, self.source().as_ref(), &self.skipped.get(), &self.resolved.get());
        marked.set(self.current().map(|item| item.id));
        let decisions = self.saved.decisions.get();
        let mut out = Vec::new();
        if waiting.is_empty() {
            out.push(("empty".to_string(), Line::Empty));
        }
        let (drafts, decide): (Vec<Item>, Vec<Item>) =
            waiting.into_iter().partition(|item| item.status == READY_FOR_YOU);
        for (id, name, items) in [
            ("blockers-decide", "Decide", decide),
            ("blockers-drafts", "Look over the draft", drafts),
            ("blockers-trying", "An agent is trying first", trying),
            ("blockers-later", "Skipped for now", later),
        ] {
            if items.is_empty() {
                continue;
            }
            out.push((id.to_string(), Line::Heading { id, name, count: items.len() }));
            for item in items {
                let under = if item.status == READY_FOR_YOU {
                    "Look it over, then pick a reviewer".to_string()
                } else {
                    decision::for_item(&decisions, &item.id)
                        .into_iter()
                        .find(|d| d.is_open() || d.trying)
                        .map(|d| tod_core::collection::title::plain_title(&d.question))
                        .unwrap_or_default()
                };
                let line = Line::Task { id: item.id.clone(), name: item.name.to_string(), status: item.status, under };
                out.push((format!("task:{}", item.id), line));
            }
        }
        out
    }

    fn line(&self, line: Line, marked: &Signal<Option<Arc<str>>>, in_view: &InView) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        match line {
            Line::Empty => text("Nothing waits on you here.")
                .id(slot.id("blockers-empty"))
                .text_size(crate::theme::TEXT_SM)
                .text_color(tok::TEXT_SECONDARY)
                .px(6.)
                .py(10.),
            Line::Heading { id, name, count } => row()
                .id(slot.id(id))
                .gap(6.)
                .px(6.)
                .pt(10.)
                .pb(4.)
                .child(text(name).text_size(12.).text_color(tok::TEXT_SECONDARY))
                .child(text(count.to_string()).text_size(12.).text_color(tok::TEXT_TERTIARY)),
            Line::Task { id, name, status, under } => {
                let pick = self.clone();
                let (picked, mine, key) = (id.clone(), id.clone(), id.clone());
                let (marked, in_view) = (marked.clone(), in_view.clone());
                button()
                    .id(slot.id(&format!("blocker-{id}")))
                    .accessible_label(name.clone())
                    .focusable(false)
                    .justify_start()
                    .on_mount(move |node| in_view.mounted(&key, node))
                    .on_click(move || {
                        if let Some(at) = pick.all().iter().position(|i| i.id == picked) {
                            pick.put(at);
                        }
                    })
                    .w_full()
                    .px(6.)
                    .py(5.)
                    .gap(8.)
                    .items_start()
                    .rounded(crate::theme::RADIUS_SM)
                    .reactive_style(move || {
                        if marked.with(|on| on.as_ref() == Some(&mine)) {
                            Styles::new().bg(tok::SELECTION_ITEM)
                        } else {
                            Styles::new()
                        }
                    })
                    .child(div().pt(1.).child(status_mark(status)))
                    .child(
                        column()
                            .grow()
                            .min_w(0.)
                            .gap(1.)
                            .child(
                                text(name)
                                    .w_full()
                                    .text_size(crate::theme::TEXT_SM)
                                    .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                            )
                            .child(
                                text(under)
                                    .w_full()
                                    .text_size(12.)
                                    .text_color(tok::TEXT_SECONDARY)
                                    .text_overflow(zgx::text_layout::TextOverflow::Ellipsis),
                            ),
                    )
            }
        }
    }

    fn queue_view(&self) -> View {
        let runtime = self.saved.runtime.clone();
        let marked: Signal<Option<Arc<str>>> = runtime.signal(None);
        let in_view = InView::default();
        let (read, mark) = (self.clone(), marked.clone());
        let (draw, mine, shown) = (self.clone(), marked.clone(), in_view.clone());
        let list = crate::list::rows(
            &runtime,
            move || read.lines(&mark),
            move |_, line| draw.line(line, &mine, &shown),
        )
        .flex_col()
        .w_full()
        .gap(1.);
        // The row under the cursor stays in view.
        let follow = runtime.effect(move || {
            if let Some(id) = marked.get() {
                in_view.show(&id);
            }
        });
        crate::list::scrolled(self.queue_scroll.clone())
            .focusable(false)
            .w_full()
            .grow()
            .min_h(0.)
            .on_mount(move |node| node.retain(follow))
            .child(list)
    }

    pub(super) fn view(&self) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let keys = self.clone();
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
                    .w(220.)
                    .min_w(120.)
                    .flex_shrink(1.)
                    .h_full()
                    .px(6.)
                    .pb(6.)
                    .child(self.queue_view()),
            )
            .child(div().w(1.).h_full().bg(tok::BORDER_SUBTLE))
            .child(column().grow().w(320.).flex_shrink(1.).min_w(0.).h_full().child(switch(
                {
                    let read = brief.clone();
                    move || read.shown.with(Option::is_some)
                },
                move |some, _| {
                    if some {
                        brief.brief()
                    } else {
                        text("Select a task in the queue.")
                            .p(16.)
                            .text_size(crate::theme::TEXT_SM)
                            .text_color(tok::TEXT_SECONDARY)
                    }
                },
            )))
    }

    /// The shown task's decisions.
    fn mine(&self) -> Vec<decision::Decision> {
        let Some(id) = self.shown.with(|item| item.as_ref().map(|item| item.id.clone())) else {
            return Vec::new();
        };
        decision::for_item(&self.saved.decisions.get(), &id).into_iter().cloned().collect()
    }

    /// The first of them that is open, or that an agent is trying.
    fn asked(&self) -> Option<decision::Decision> {
        self.mine().into_iter().find(|d| d.is_open() || d.trying)
    }

    fn shown_is_draft(&self) -> Option<Arc<str>> {
        self.shown.with(|item| item.as_ref().filter(|item| is_draft(&self.saved, item)).map(|item| item.id.clone()))
    }

    /// The brief of the task under the cursor. It is built once: each part
    /// follows its own data, so the scroll view and the fields being typed in
    /// stay as they are.
    fn brief(&self) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let skip = self.clone();
        let discuss = self.clone();

        let head = self.clone();
        let head = switch_or_none(
            move || {
                head.shown.with(|item| {
                    item.as_ref().map(|item| {
                        (item.detail.clone().unwrap_or_else(|| item.id.clone()), item.phase.clone(), item.name.clone())
                    })
                })
            },
            move |shown, _| {
                let (reference, phase, name) = shown?;
                let mut top = row().flex_wrap().gap(10.).items_center().child(
                    text(reference.to_string()).font_family("Geist Mono").text_size(12.).text_color(tok::ACCENT),
                );
                if !phase.is_empty() {
                    top = top.child(
                        text(tod_core::collection::model::phase_label(&phase)).text_size(12.).text_color(tok::TEXT_TERTIARY),
                    );
                }
                Some(column().w_full().gap(10.).child(top).child(
                    text(name.to_string())
                        .id(slot.id("blocker-title"))
                        .w_full()
                        .font_weight(600)
                        .text_size(20.)
                        .text_wrap(true),
                ))
            },
        );

        let who = self.clone();
        let who = switch_or_none(
            move || {
                who.asked().and_then(|open| {
                    let mut who = Vec::new();
                    if let Some(asked_by) = &open.brief.asked_by {
                        who.push(format!("Asked by the {asked_by} agent"));
                    }
                    if open.brief.triaged {
                        who.push("triage could not clear it".into());
                    }
                    (!who.is_empty()).then(|| who.join(" · "))
                })
            },
            move |who, _| {
                who.map(|who| {
                    text(who)
                        .id(slot.id("blocker-asked"))
                        .text_size(crate::theme::TEXT_XS)
                        .text_color(tok::TEXT_SECONDARY)
                })
            },
        );

        // Built once for the task shown: its decision cards follow the
        // decisions themselves, so an answer or a new one leaves what is being
        // written in them alone.
        let (read, saved) = (self.clone(), self.saved.clone());
        let card = switch_or_none(
            {
                let read = read.clone();
                move || read.shown.with(|item| item.as_ref().map(|item| item.id.clone()))
            },
            move |id, _| {
                let id = id?;
                let read = read.clone();
                let handoff = switch_or_none(
                    move || {
                        let mine = read.mine();
                        let status = read.shown.with(|item| item.as_ref().map(|item| item.status));
                        status == Some(NEEDS_DECISION) && mine.is_empty()
                    },
                    move |handed, _| {
                        handed.then(|| {
                            text("A plan step was handed back to you: it is blocked, or only partly done. Discuss it with an agent (D), or see the step in the task's inspector.")
                                .id(slot.id("blocker-handoff"))
                                .w_full()
                                .text_wrap(true)
                                .text_size(crate::theme::TEXT_SM)
                                .text_color(tok::TEXT_SECONDARY)
                        })
                    },
                );
                Some(column().w_full().gap(10.).child(decision_cards(slot, &saved, &id, false)).child(handoff))
            },
        );

        let read = self.clone();
        let diagram = switch_or_none(
            move || {
                let diagram = read.asked().and_then(|open| open.brief.diagram);
                diagram.map(|diagram| {
                    let chosen = read.part.get().min(diagram.parts.len().saturating_sub(1));
                    (diagram, chosen)
                })
            },
            move |shown, _| shown.map(|(diagram, chosen)| diagram_view(slot, &diagram, chosen)),
        );

        // What was found and the requirements it touches come after the
        // question, its options and the diagram, collapsed to a line each.
        let found = self.section("What was found", "found", |brief| brief.found.clone());
        let requirements =
            self.section("Requirements it touches", "requirements", |brief| brief.requirements.clone());

        let read = self.clone();
        let trying = switch_or_none(
            move || {
                let mine = read.mine();
                !mine.iter().any(|d| d.is_open()) && mine.iter().any(|d| d.trying)
            },
            move |trying, _| {
                trying.then(|| {
                    text("An agent is trying to clear this first. It comes to you only if it can't.")
                        .id(slot.id("blocker-trying"))
                        .text_size(crate::theme::TEXT_SM)
                        .text_wrap(true)
                        .text_color(tok::TEXT_SECONDARY)
                })
            },
        );

        let (read, draw) = (self.clone(), self.clone());
        let draft = switch_or_none(move || read.shown_is_draft(), move |draft, _| draft.map(|_| draw.draft_view()));

        let out = column()
            .w_full()
            .gap(10.)
            .child(head)
            .child(who)
            .child(card)
            .child(diagram)
            .child(found)
            .child(requirements)
            .child(trying)
            .child(draft);

        // Pinned below the brief: the answer field, Discuss and Skip.
        // Or an answer in the user's own words: a field and Answer.
        let (read, draw) = (self.clone(), self.clone());
        let field = switch_or_none(
            move || {
                let open = read.mine().into_iter().find(|d| d.is_open());
                open.map(|open| (open.id.to_string(), read.own.get()))
            },
            move |open, _| open.map(|(_, writing)| draw.own_row(writing)),
        );
        let read = self.clone();
        let refused = switch_or_none(
            move || {
                let error = read.error.get();
                (!error.is_empty() && read.shown_is_draft().is_none() && read.mine().iter().any(|d| d.is_open()))
                    .then_some(error)
            },
            move |error, _| {
                error.map(|error| {
                    text(error)
                        .id(slot.id("blocker-message"))
                        .text_size(crate::theme::TEXT_SM)
                        .text_color(tok::DANGER)
                })
            },
        );
        let foot = column().w_full().px(12.).pt(8.).gap(6.).child(field).child(refused);

        let bar_button = |id: &str, label: &str, key: &str| {
            button()
                .id(slot.id(id))
                .accessible_label(label.to_string())
                .h(28.)
                .px(8.)
                .gap(6.)
                .rounded(crate::theme::RADIUS_SM)
                .items_center()
                .bg(rgba(0))
                .hover(|style| style.bg(tok::HOVER))
                .child(text(label.to_string()).text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
                .child(
                    text(key.to_string())
                        .px(4.)
                        .h(16.)
                        .rounded(3.)
                        .border(1.)
                        .border_color(tok::BORDER)
                        .text_size(10.)
                        .text_color(tok::TEXT_TERTIARY),
                )
        };
        let mut actions = row().w_full().h(44.).px(12.).gap(4.).items_center().justify_end();
        if self.discuss.is_some() {
            actions = actions.child(bar_button("blocker-discuss", "Discuss", "D").on_click(move || {
                if let (Some(open), Some(item)) = (&discuss.discuss, discuss.current()) {
                    open(&item.id);
                }
            }));
        }
        actions = actions.child(bar_button("blocker-skip", "Skip", "N").on_click(move || skip.skip()));
        column()
            .w_full()
            .h_full()
            .child(
                crate::list::scrolled(self.brief_scroll.clone())
                    .w_full()
                    .grow()
                    .min_h(0.)
                    .child(out.p(16.).max_w(640.)),
            )
            .child(div().w_full().h(1.).bg(tok::BORDER_SUBTLE))
            .child(foot)
            .child(actions)
    }

    /// One collapsed section of the brief (`opened` says whether it is open).
    fn section(
        &self,
        title: &'static str,
        key: &'static str,
        lines: fn(&decision::Brief) -> Vec<Arc<str>>,
    ) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let id = format!("blocker-{key}");
        let read = self.clone();
        let panel = self.clone();
        let count = Rc::new(move || read.asked().map_or(0, |open| lines(&open.brief).len()));
        let any = count.clone();
        switch_or_none(
            move || any() > 0,
            move |any, _| {
                any.then(|| {
                    let toggle = panel.opened.clone();
                    let (mark, label, body) = (panel.opened.clone(), count.clone(), panel.clone());
                    let (named, body_id) = (count.clone(), id.clone());
                    column()
                        .w_full()
                        .gap(4.)
                        .id(slot.id(&id))
                        .child(
                            button()
                                .id(slot.id(&format!("{id}-toggle")))
                                .accessible_label(format!("{title} ({})", named()))
                                .w_full()
                                .h(26.)
                                .gap(6.)
                                .items_center()
                                .justify_start()
                                .bg(rgba(0))
                                .hover(|style| style.bg(tok::HOVER))
                                .child(switch(
                                    move || mark.with(|set| set.contains(key)),
                                    |shown, _| {
                                        crate::icons::icon(if shown { "alt-arrow-down" } else { "alt-arrow-right" }, 12.)
                                            .text_color(tok::TEXT_TERTIARY)
                                    },
                                ))
                                .child(
                                    text_signal(move || format!("{title} ({})", label()))
                                        .text_size(crate::theme::TEXT_XS)
                                        .text_color(tok::TEXT_SECONDARY),
                                )
                                .on_click(move || {
                                    toggle.update(|set| {
                                        if !set.remove(key) {
                                            set.insert(key);
                                        }
                                    });
                                }),
                        )
                        .child(switch_or_none(
                            move || {
                                let open = body.opened.with(|set| set.contains(key));
                                body.asked().filter(|_| open).map(|asked| lines(&asked.brief))
                            },
                            move |shown, _| {
                                let shown = shown?;
                                let mut part = column().w_full().gap(4.);
                                for (n, line) in shown.iter().enumerate() {
                                    part = part.child(
                                        row()
                                            .w_full()
                                            .gap(6.)
                                            .pl(18.)
                                            .items_start()
                                            .child(text("•").text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                                            .child(
                                                crate::markdown::view(line, &slot.id(&format!("{body_id}-{n}")), crate::theme::TEXT_SM, 400)
                                                    .grow()
                                                    .min_w(0.),
                                            ),
                                    );
                                }
                                Some(part)
                            },
                        ))
                })
            },
        )
    }

    /// The answer in the user's own words: the field (while `writing`, else
    /// the button that opens it) and Answer.
    fn own_row(&self, writing: bool) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let start = self.clone();
        let send = self.clone();
        let field = if writing {
            zgx::compose::prelude::text_input("Or answer in your own words", self.own_text.clone())
                .id(slot.id("blocker-own"))
                .grow()
                .min_w(0.)
                .h(30.)
                .px(8.)
                .border(1.)
                .border_color(tok::ACCENT)
                .rounded(crate::theme::RADIUS_SM)
                .on_mount(|node| {
                    node.focus();
                })
        } else {
            button()
                .id(slot.id("blocker-own-start"))
                .accessible_label("Answer in your own words (Enter)")
                .grow()
                .min_w(0.)
                .h(30.)
                .px(8.)
                .justify_start()
                .items_center()
                .border(1.)
                .border_color(tok::BORDER)
                .rounded(crate::theme::RADIUS_SM)
                .bg(tok::SURFACE_SUNKEN)
                .child(
                    text("Or answer in your own words")
                        .min_w(0.)
                        .text_overflow(zgx::text_layout::TextOverflow::Ellipsis)
                        .text_size(crate::theme::TEXT_SM)
                        .text_color(tok::TEXT_TERTIARY),
                )
                .on_click(move || {
                    start.write_own();
                })
        };
        row().w_full().gap(6.).items_center().child(field).child(
            control("Answer").id(slot.id("blocker-own-send")).on_click(move || {
                if send.own.get() {
                    send.send_own();
                } else {
                    send.write_own();
                }
            }),
        )
    }

    /// The slot's title bar: the panel, the collection it reads from, and how
    /// many tasks are left (`ResolveBlockers`).
    pub(super) fn title_view(&self) -> View {
        use zgx::theme::tok;
        let read = self.clone();
        row()
            .w_full()
            .min_w(0.)
            .gap(10.)
            .items_center()
            .child(text("Resolve blockers").text_size(13.).font_weight(500))
            .child({
                // The source collection, chosen here (REQ-BLOCKERS-01).
                let pick = read.clone();
                let named = read.clone();
                button()
                    .id(self.slot.id("blockers-source"))
                    .focusable(false)
                    .h(22.)
                    .px(6.)
                    .gap(4.)
                    .rounded(crate::theme::RADIUS_SM)
                    .items_center()
                    .text_color(tok::TEXT_SECONDARY)
                    .hover(|style| style.bg(tok::SELECTION_ITEM))
                    .child(crate::icons::icon("list", 13.))
                    .child(switch(
                        move || named.source().map_or_else(|| "Every item".to_string(), |c| c.name),
                        |name, _| text(name).text_size(12.).text_color(tok::TEXT_SECONDARY),
                    ))
                    .child(crate::icons::icon("alt-arrow-down", 11.))
                    .on_click(move || {
                        if let Some(open) = pick.saved.pick_source.borrow().clone() {
                            open(pick.slot.0);
                        }
                    })
            })
            .child(div().grow())
            .child(switch(
                move || queue(&read.saved, read.source().as_ref(), &read.skipped.get(), &read.resolved.get()).waiting.len(),
                |left, _| {
                    text(format!("{left} left"))
                        .id("blockers-left")
                        .text_size(12.)
                        .text_color(tok::TEXT_TERTIARY)
                },
            ))
    }

    /// The draft's part of the brief: what GitHub said, the reviewer and
    /// priority chosen, and Mark ready / Send back.
    fn draft_view(&self) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let small = |s: String| text(s).text_size(crate::theme::TEXT_SM).text_wrap(true);
        let out = column().w_full().gap(6.).child(small(
            "This draft is ready: nothing is left for an agent or to wait for.".into(),
        ));
        if self.drafts.is_none() {
            return out.child(small("Drafts can't be marked ready without a data root.".into()));
        }
        let (read, draw) = (self.clone(), self.clone());
        let body = switch(
            move || read.draft.with(|draft| draft.as_ref().and_then(|(_, read)| read.clone())),
            move |read, _| draw.draft_body(read),
        );
        let read = self.clone();
        let note_text = self.note_text.clone();
        let note = switch_or_none(
            move || read.note.with(Option::is_some),
            move |writing, _| {
                writing.then(|| {
                    column()
                        .w_full()
                        .gap(6.)
                        .child(small("What should change? Enter sends it back to implementation, Escape cancels.".into()))
                        .child(
                            zgx::compose::prelude::text_input("Note for sending the draft back", note_text.clone())
                                .id(slot.id("draft-note"))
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
                })
            },
        );
        let busy = self.busy.clone();
        let busy = switch_or_none(
            move || busy.get(),
            move |doing, _| doing.map(|doing| small(doing.into()).id(slot.id("draft-busy"))),
        );
        let error = self.error.clone();
        let failed = switch_or_none(
            move || error.get(),
            move |error, _| (!error.is_empty()).then(|| small(error).id(slot.id("draft-message")).text_color(tok::DANGER)),
        );
        out.child(body).child(note).child(busy).child(failed)
    }

    /// What GitHub said about the draft.
    fn draft_body(&self, read: Option<Result<Draft, String>>) -> View {
        use zgx::theme::tok;
        let slot = self.slot;
        let small = |s: String| text(s).text_size(crate::theme::TEXT_SM).text_wrap(true);
        let draft = match read {
            None => return small("Reading the draft from GitHub…".into()).id(slot.id("draft-loading")),
            Some(Err(error)) => return small(error).id(slot.id("draft-error")).text_color(tok::DANGER),
            Some(Ok(draft)) => draft,
        };
        let mut out = column().w_full().gap(6.);
        // What changed, then the warnings, then the diagram, then why it is ready.
        match &draft.brief {
            Some(brief) => {
                out = out
                    .child(text("What changed").text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_TERTIARY))
                    .child(small(brief.summary.clone()).id(slot.id("draft-changed")));
                if draft.brief_stale {
                    out = out.child(
                        small("⚠ The draft has commits since this was written.".into())
                            .id(slot.id("draft-changed-stale"))
                            .text_color(tok::WARNING),
                    );
                }
            }
            None => {
                out = out.child(
                    small("The pull request agent has not said what changed yet.".into())
                        .text_color(tok::TEXT_SECONDARY),
                );
            }
        }
        for warning in &draft.warnings {
            out = out.child(small(format!("⚠ {warning}")).text_color(tok::WARNING));
        }
        if let Some(diagram) = draft.brief.as_ref().and_then(|b| b.diagram.as_ref()) {
            let diagram = decision::Diagram::from(diagram);
            let part = self.part.clone();
            let parts = diagram.parts.len();
            out = out.child(switch(
                move || part.get().min(parts.saturating_sub(1)),
                move |chosen, _| diagram_view(slot, &diagram, chosen),
            ));
        }
        let (reviewer, reviewers) = (self.reviewer.clone(), draft.reviewers.clone());
        let priority = self.priority.clone();
        let line = |compute: Box<dyn FnMut() -> String>| {
            text_signal(compute).text_size(crate::theme::TEXT_SM).text_wrap(true)
        };
        out = out
            .child(small(draft.why_ready.clone()).id(slot.id("draft-why")))
            .child(small(draft.url.clone()).text_color(tok::TEXT_SECONDARY))
            .child(
                line(Box::new(move || {
                    let chosen = reviewer.get().map_or_else(
                        || "none".to_string(),
                        |login| reviewers.iter().find(|r| r.login == login).map_or(login, |r| r.label.clone()),
                    );
                    format!("Reviewer: {chosen}   R")
                }))
                .id(slot.id("draft-reviewer")),
            )
            .child(
                line(Box::new(move || format!("Priority: {}   P", priority.get().unwrap_or_else(|| "none".into()))))
                    .id(slot.id("draft-priority")),
            );
        let ready = self.clone();
        let back = self.clone();
        out.child(
            row()
                .gap(6.)
                .child(control("1  Mark ready").id(slot.id("draft-ready")).on_click(move || {
                    ready.mark_ready();
                }))
                .child(control("2  Send back").id(slot.id("draft-back")).on_click(move || {
                    back.write_note();
                })),
        )
        .child(
            small("Marking it ready asks the reviewer on GitHub, so it can't be undone.".into())
                .text_color(tok::TEXT_TERTIARY),
        )
    }
}

/// A brief's diagram: each part with its state mark and value, the links out of
/// it, and the chosen part's why and code.
fn diagram_view(slot: Slot, diagram: &decision::Diagram, chosen: usize) -> View {
    use zgx::theme::tok;
    let mut out = column().id(slot.id("blocker-diagram")).w_full().gap(4.).child(
        text("What is behind it  ←→ choose a part")
            .text_size(crate::theme::TEXT_XS)
            .text_color(tok::TEXT_TERTIARY)
            .mt(6.),
    );
    for (index, part) in diagram.parts.iter().enumerate() {
        let mut line = format!("{} {}", part.mark(), part.label);
        if let Some(value) = &part.value {
            line.push_str(&format!(" — {value}"));
        }
        let mut row_view = column()
            .id(slot.id(&format!("blocker-part-{index}")))
            .w_full()
            .px(6.)
            .py(3.)
            .rounded(crate::theme::RADIUS_SM)
            .border(1.)
            .border_color(if part.state.as_ref() == "failing" { tok::DANGER } else { tok::BORDER })
            .child(text(line).w_full().text_wrap(true).text_size(crate::theme::TEXT_SM));
        for (from, to, label) in &diagram.links {
            if *from == index && let Some(target) = diagram.parts.get(*to) {
                let what = label.as_deref().map(|l| format!("{l} ")).unwrap_or_default();
                row_view = row_view.child(
                    text(format!("  → {what}{}", target.label))
                        .text_size(crate::theme::TEXT_XS)
                        .text_color(tok::TEXT_SECONDARY),
                );
            }
        }
        if index == chosen {
            row_view = row_view.bg(tok::SELECTION);
            for detail in [part.why.as_deref(), part.code.as_deref()].into_iter().flatten() {
                row_view = row_view.child(
                    text(detail.to_string())
                        .id(slot.id(&format!("blocker-part-{index}-detail")))
                        .w_full()
                        .text_wrap(true)
                        .text_size(crate::theme::TEXT_XS),
                );
            }
        }
        out = out.child(row_view);
    }
    out
}
