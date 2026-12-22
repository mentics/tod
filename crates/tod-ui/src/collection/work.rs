//! The inspector's work sections: a task's obligations, plan steps and review
//! findings, shown and edited (`tod_core::collection::work` holds the rules).
//!
//! One cursor runs over all three lists while the inspector has focus, so
//! every edit has a key as well as a button; the row it is on shows what can
//! be done to it. Edits run one at a time, each planned from what the last one
//! left, and each is one step to undo.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use tod_core::collection::work::{self, NO_SECTION, NewObligation, ObligationLine, Score, StepLine, Work, obligation_section};
use tod_store::interview::{InterviewCommand, short_id};
use tod_store::outline::{KIND_CONSTRAINT, KIND_REQUIREMENT};
use tod_store::review::{FINDING_OPEN, IMPORTANCE_BLOCKER, ReviewFinding};
use uuid::Uuid;
use zgx::{
    compose::{NodeHandle, prelude::*},
    input::{EventContext, EventPhase, InputEvent, Key, Modifiers, PointerButton},
    reactive::{Runtime, Signal},
};
use zgx::theme::tok;

use super::designer::Shared;
use super::inspect_more::{Cache, Extras, chip, field_input, label, link_button};
use super::{Item, Job, SavedCollection, Slot, control};
use crate::list::{InView, rows};

/// Where the sections read and write, off the UI thread.
pub(crate) trait WorkStore {
    fn work(&self, item: &str) -> Job<Work>;
    /// Write one edit as the user's.
    fn edit(&self, command: InterviewCommand) -> Job<()>;
}

/// A row the cursor can be on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum At {
    Obligation(Uuid),
    Step(Uuid),
    Finding(Uuid),
}

impl At {
    fn id(self) -> Uuid {
        match self {
            At::Obligation(id) | At::Step(id) | At::Finding(id) => id,
        }
    }
}

/// What is being typed.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Form {
    NewObligation(NewObligation),
    Obligation(Uuid),
    NewStep { after: Option<Uuid> },
    Step(Uuid),
}

type Plan = Box<dyn FnOnce(&Work) -> Result<Option<InterviewCommand>, String>>;

struct Edit {
    item: String,
    plan: Plan,
    /// It is the open form's: close the form once it is saved, not before, so
    /// a refusal never loses what was typed. The inspector it is in, which
    /// focus goes back to.
    form: Option<Slot>,
    /// Where the cursor goes once it is made.
    then: Option<At>,
}

pub(super) struct Panel {
    loaded: Cache<Work>,
    /// The item and row the cursor is on.
    cursor: Signal<Option<(String, At)>>,
    /// The row whose statuses are offered.
    choosing: Signal<Option<(String, At)>>,
    form: Signal<Option<(String, Form)>>,
    body: Signal<String>,
    section: Signal<String>,
    /// The form was just opened, so it takes focus; one shown again because
    /// its item was selected again does not.
    fresh: Cell<bool>,
    /// What went wrong, and on which item.
    error: Signal<Option<(String, String)>>,
    queue: RefCell<VecDeque<Edit>>,
    running: Cell<bool>,
    /// The form's edit is being written.
    saving: Cell<bool>,
    in_view: InView,
    /// Each inspector's own node: focus goes back to it when a form closes.
    homes: RefCell<HashMap<String, NodeHandle>>,
}

impl Panel {
    pub fn new(runtime: &Runtime) -> Self {
        Self {
            loaded: Cache::default(),
            cursor: runtime.signal(None),
            choosing: runtime.signal(None),
            form: runtime.signal(None),
            body: runtime.signal(String::new()),
            section: runtime.signal(String::new()),
            fresh: Cell::new(false),
            error: runtime.signal(None),
            queue: RefCell::default(),
            running: Cell::new(false),
            saving: Cell::new(false),
            in_view: InView::default(),
            homes: RefCell::default(),
        }
    }

    /// Whether keys typed on `item` belong to its form or status choices.
    pub fn taking_keys(&self, item: &str) -> bool {
        self.form_on(item) || self.choosing.with(|open| open.as_ref().is_some_and(|(of, _)| of == item))
    }

    fn form_on(&self, item: &str) -> bool {
        self.form.with(|open| open.as_ref().is_some_and(|(of, _)| of == item))
    }

    fn fail(&self, item: &str, error: String) {
        self.error.set(Some((item.to_string(), error)));
    }

    pub fn home(&self, slot: Slot, node: NodeHandle) {
        self.homes.borrow_mut().insert(slot.id("work"), node);
    }

    fn go_home(&self, slot: Slot) {
        if let Some(node) = self.homes.borrow().get(&slot.id("work")).cloned() {
            node.focus();
        }
    }

    fn cursor_on(&self, item: &str) -> Option<At> {
        self.cursor.with(|held| held.as_ref().filter(|(of, _)| of == item).map(|(_, at)| *at))
    }

    pub(super) fn smoke_loaded(&self, item: &str, generation: u64, work: Work) {
        let first = work.obligations.first().map(|line| line.obligation.id);
        self.loaded.loaded(item, generation, Some(work));
        if let Some(first) = first {
            self.put_cursor(item, At::Obligation(first));
        }
    }

    fn put_cursor(&self, item: &str, at: At) {
        self.cursor.set(Some((item.to_string(), at)));
        self.choosing.update(|open| {
            if open.as_ref().is_some_and(|(_, on)| *on != at) {
                *open = None;
            }
        });
    }

    fn close_form(&self) {
        self.form.set(None);
        self.error.set(None);
    }
}

// ---- pure rules, tested without a window -----------------------------

/// Every row the cursor stops at, in the order shown.
fn stops(work: &Work) -> Vec<At> {
    let obligations = work.obligations.iter().map(|l| At::Obligation(l.obligation.id));
    let steps = work.steps.iter().map(|l| At::Step(l.step.id));
    obligations.chain(steps).chain(work.findings.iter().map(|f| At::Finding(f.id))).collect()
}

/// The row one up or down from `at`; the first (or last) when it is on none.
fn stepped(stops: &[At], at: Option<At>, up: bool) -> Option<At> {
    let now = at.and_then(|at| stops.iter().position(|s| *s == at));
    let to = match (now, up) {
        (Some(now), true) => now.saturating_sub(1),
        (Some(now), false) => (now + 1).min(stops.len().saturating_sub(1)),
        (None, true) => stops.len().saturating_sub(1),
        (None, false) => 0,
    };
    stops.get(to).copied()
}

/// Where the cursor goes when `at` is deleted: the next row of its own list,
/// else the one before it.
fn after_deleting(stops: &[At], at: At) -> Option<At> {
    let same = |other: &At| std::mem::discriminant(other) == std::mem::discriminant(&at);
    let list: Vec<At> = stops.iter().copied().filter(same).collect();
    let now = list.iter().position(|s| *s == at)?;
    list.get(now + 1).or_else(|| now.checked_sub(1).and_then(|before| list.get(before))).copied()
}

/// What a key does to the row the cursor is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Do {
    Cursor { up: bool },
    Move { up: bool },
    Edit,
    AddBelow,
    Delete,
    Approve,
    Status,
    Score(Score),
}

fn key_action(key: &Key, modifiers: &Modifiers, at: Option<At>) -> Option<Do> {
    if modifiers.meta || modifiers.control {
        return None;
    }
    let vertical = match key {
        Key::ArrowUp => Some(true),
        Key::ArrowDown => Some(false),
        _ => None,
    };
    if let Some(up) = vertical {
        return if modifiers.alt { at.map(|_| Do::Move { up }) } else { Some(Do::Cursor { up }) };
    }
    if modifiers.alt {
        return None;
    }
    let letter = match key {
        Key::Character(value) => value.to_ascii_lowercase(),
        _ => String::new(),
    };
    match (at, key, letter.as_str()) {
        (None | Some(At::Obligation(_) | At::Step(_)), _, "n") => Some(Do::AddBelow),
        (Some(At::Obligation(_) | At::Step(_)), Key::Enter, _) => Some(Do::Edit),
        (Some(At::Finding(_)), Key::Enter, _) | (Some(At::Finding(_) | At::Step(_)), _, "s") => Some(Do::Status),
        (Some(At::Obligation(_) | At::Step(_)), Key::Delete | Key::Backspace, _) => Some(Do::Delete),
        (Some(At::Obligation(_)), _, "p") => Some(Do::Approve),
        (Some(At::Finding(_)), _, "i") => Some(Do::Score(Score::Importance)),
        (Some(At::Finding(_)), _, "x") => Some(Do::Score(Score::Impact)),
        (Some(At::Finding(_)), _, "c") => Some(Do::Score(Score::Complexity)),
        _ => None,
    }
}

/// The statuses a row offers, numbered from 1 in this order.
fn choices(work: &Work, at: At) -> Vec<(&'static str, String)> {
    match at {
        At::Step(id) => work.step(id).map(|l| Work::step_choices(&l.step.status)).unwrap_or_default(),
        At::Finding(id) => work.finding(id).map(|f| work::finding_choices(&f.status)).unwrap_or_default(),
        At::Obligation(_) => Vec::new(),
    }
}

// ---- reading and writing ---------------------------------------------

impl Extras {
    /// The item's obligations, plan and findings, asking for them the first
    /// time and again after a refresh. Only nodes have any.
    pub fn work(self: &Rc<Self>, item: &str) -> Option<Work> {
        let generation = self.generation.get();
        if let Some(store) = self.store.clone()
            && item.parse::<Uuid>().is_ok()
            && self.work.loaded.start(item, generation)
        {
            let job = store.work(item);
            let me = self.clone();
            let item = item.to_string();
            self.tasks.spawn(async move {
                let read = job.await;
                if let Err(error) = &read {
                    me.work.fail(&item, format!("Could not read the obligations, plan and findings. {error}"));
                }
                me.work.loaded.loaded(&item, generation, read.ok());
                me.bump();
            });
        }
        self.work.loaded.get(item)
    }

    /// Queue an edit; it is planned when its turn comes.
    fn edit(self: &Rc<Self>, edit: Edit) {
        self.work.queue.borrow_mut().push_back(edit);
        if self.work.running.replace(true) {
            return;
        }
        let me = self.clone();
        self.tasks.spawn(async move {
            let mut wrote = false;
            loop {
                let next = me.work.queue.borrow_mut().pop_front();
                let Some(edit) = next else { break };
                let item = edit.item.clone();
                me.work.saving.set(edit.form.is_some());
                let done = me.run(edit).await;
                me.work.saving.set(false);
                match done {
                    Ok(changed) => wrote |= changed,
                    Err(error) => {
                        me.work.fail(&item, error);
                        // What was queued behind it was meant for what it would
                        // have made.
                        me.work.queue.borrow_mut().clear();
                    }
                }
            }
            me.work.running.set(false);
            if wrote {
                me.refresh();
                me.bump();
            }
        });
    }

    /// Plan and write one edit, then read the item again. `false` when there
    /// was nothing to change.
    async fn run(self: &Rc<Self>, edit: Edit) -> Result<bool, String> {
        let store = self.store.clone().ok_or("This data root cannot be written from here.")?;
        let work = self.work.loaded.get(&edit.item).ok_or("The item is still being read. Try again.")?;
        let command = (edit.plan)(&work)?;
        let changed = command.is_some();
        if let Some(command) = command {
            store.edit(command).await.map_err(|error| format!("Could not save. {error}"))?;
            let read = store.work(&edit.item).await.map_err(|error| format!("Saved, but could not read it back. {error}"))?;
            self.work.loaded.loaded(&edit.item, self.generation.get(), Some(read));
        }
        self.work.error.set(None);
        if let Some(slot) = edit.form {
            self.work.form.set(None);
            self.work.go_home(slot);
        }
        if let Some(at) = edit.then {
            self.work.put_cursor(&edit.item, at);
        }
        self.bump();
        Ok(changed)
    }

    fn plan(self: &Rc<Self>, item: &str, then: Option<At>, plan: impl FnOnce(&Work) -> Result<Option<InterviewCommand>, String> + 'static) {
        self.edit(Edit { item: item.to_string(), plan: Box::new(plan), form: None, then });
    }

    fn open_form(&self, item: &str, form: Form) {
        let (body, section) = self
            .work
            .loaded
            .get(item)
            .map(|work| match &form {
                Form::NewObligation(at) => (String::new(), at.section.clone().unwrap_or_default()),
                Form::Obligation(id) => work
                    .obligation(*id)
                    .map(|l| (l.obligation.body.clone(), l.obligation.section.clone().unwrap_or_default()))
                    .unwrap_or_default(),
                Form::NewStep { .. } => Default::default(),
                Form::Step(id) => (work.step(*id).map(|l| l.step.body.clone()).unwrap_or_default(), String::new()),
            })
            .unwrap_or_default();
        self.work.choosing.set(None);
        self.work.error.set(None);
        self.work.fresh.set(true);
        self.work.body.set(body);
        self.work.section.set(section);
        self.work.form.set(Some((item.to_string(), form)));
    }

    fn save_form(self: &Rc<Self>, slot: Slot) {
        // A second Enter while it is being saved would add it twice.
        if self.work.queue.borrow().iter().any(|edit| edit.form.is_some()) || self.work.saving.get() {
            return;
        }
        let Some((item, form)) = self.work.form.get() else { return };
        let Ok(node) = item.parse::<Uuid>() else { return };
        let (body, section) = (self.work.body.get(), self.work.section.get());
        let new = Uuid::new_v4();
        let then = match &form {
            Form::NewObligation(_) => At::Obligation(new),
            Form::Obligation(id) => At::Obligation(*id),
            Form::NewStep { .. } => At::Step(new),
            Form::Step(id) => At::Step(*id),
        };
        let plan: Plan = Box::new(move |work| match form {
            Form::NewObligation(at) => work.add_obligation(node, new, &at, &section, &body).map(Some),
            Form::Obligation(id) => work.edit_obligation(id, &section, &body),
            Form::NewStep { after } => work.add_step(node, new, after, &body).map(Some),
            Form::Step(id) => work.edit_step(id, &body),
        });
        self.edit(Edit { item, plan, form: Some(slot), then: Some(then) });
    }

    fn add(self: &Rc<Self>, item: &str, near: Option<At>, step: bool) {
        let Some(work) = self.work.loaded.get(item) else { return };
        let form = match near {
            Some(At::Step(id)) => Form::NewStep { after: Some(id) },
            _ if step => Form::NewStep { after: None },
            Some(At::Obligation(id)) => Form::NewObligation(work.new_obligation(None, Some(id))),
            _ => Form::NewObligation(work.new_obligation(None, None)),
        };
        self.open_form(item, form);
    }

    fn act(self: &Rc<Self>, slot: Slot, item: &str, at: Option<At>, what: Do) {
        let Some(work) = self.work.loaded.get(item) else { return };
        if let Do::Cursor { up } = what {
            if let Some(to) = stepped(&stops(&work), at, up) {
                self.work.put_cursor(item, to);
                self.work.in_view.show(&slot.id(&to.id().to_string()));
            }
            return;
        }
        let Some(at) = at else {
            if what == Do::AddBelow {
                self.add(item, None, false);
            }
            return;
        };
        let id = at.id();
        match (what, at) {
            (Do::AddBelow, _) => self.add(item, Some(at), false),
            (Do::Edit, At::Obligation(_)) => self.open_form(item, Form::Obligation(id)),
            (Do::Edit, At::Step(_)) => self.open_form(item, Form::Step(id)),
            (Do::Status, _) => {
                let open = self.work.choosing.with(|open| open.as_ref() == Some(&(item.to_string(), at)));
                self.work.choosing.set((!open).then(|| (item.to_string(), at)));
            }
            (Do::Move { up }, At::Obligation(_)) => self.plan(item, Some(at), move |w| w.move_obligation(id, up)),
            (Do::Move { up }, At::Step(_)) => self.plan(item, Some(at), move |w| w.move_step(id, up)),
            (Do::Delete, At::Obligation(_)) => {
                self.plan(item, after_deleting(&stops(&work), at), move |w| w.delete_obligation(id).map(Some))
            }
            (Do::Delete, At::Step(_)) => {
                self.plan(item, after_deleting(&stops(&work), at), move |w| w.delete_step(id).map(Some))
            }
            (Do::Approve, _) => self.plan(item, Some(at), move |w| w.approve_obligation(id)),
            (Do::Score(score), _) => self.plan(item, Some(at), move |w| w.next_score(id, score).map(Some)),
            // Findings are in the order the review recorded them.
            (Do::Move { .. } | Do::Delete | Do::Edit, At::Finding(_)) | (Do::Cursor { .. }, _) => {}
        }
    }

    fn choose(self: &Rc<Self>, item: &str, at: At, status: &'static str) {
        self.work.choosing.set(None);
        let id = at.id();
        self.plan(item, Some(at), move |w| match at {
            At::Finding(_) => w.answer_finding(id, status),
            _ => w.set_step_status(id, status),
        });
    }

    /// A key pressed in the inspector. Returns whether it was one of the work
    /// sections'. The inspector asks before its own shortcuts.
    pub fn work_key(self: &Rc<Self>, slot: Slot, item: &Item, event: &EventContext) -> bool {
        let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return false };
        let id = item.id.as_ref();
        let Some(work) = self.work.loaded.get(id) else { return false };
        if self.work.form_on(id) {
            // The form's own handler takes its keys.
            return false;
        }
        // A focused button keeps Enter and Space.
        let own = event.target == event.current_target;
        if let Some((_, at)) = self.work.choosing.with(|open| open.clone().filter(|(of, _)| of == id)) {
            let options = choices(&work, at);
            match key {
                Key::Escape => {
                    self.work.choosing.set(None);
                }
                Key::Character(value) => match value.parse::<usize>().ok().and_then(|n| options.get(n.checked_sub(1)?)) {
                    Some((status, _)) => self.choose(id, at, status),
                    None if value.eq_ignore_ascii_case("s") => {
                        self.work.choosing.set(None);
                    }
                    None => return false,
                },
                Key::ArrowUp | Key::ArrowDown => return self.cursor_key(slot, id, &work, key, modifiers),
                _ => return false,
            }
            return true;
        }
        if self.forms_open(id) || (matches!(key, Key::Enter) && !own) {
            return false;
        }
        self.cursor_key(slot, id, &work, key, modifiers)
    }

    fn cursor_key(self: &Rc<Self>, slot: Slot, id: &str, work: &Work, key: &Key, modifiers: &Modifiers) -> bool {
        let at = self.work.cursor_on(id).filter(|at| stops(work).contains(at));
        let Some(what) = key_action(key, modifiers, at) else { return false };
        match what {
            Do::Cursor { .. } if stops(work).is_empty() => return false,
            Do::Cursor { .. } => {}
            _ if !work.editable && !matches!(at, Some(At::Finding(_))) => return false,
            _ => {}
        }
        self.act(slot, id, at, what);
        true
    }
}

// ---- views ------------------------------------------------------------

#[derive(Clone, PartialEq, Eq, Hash)]
enum RowKey {
    Head,
    Group(String),
    Section(String, String),
    Item(Uuid),
    Chosen(Uuid),
    Form,
    Note,
    Coverage(usize),
}

#[derive(Clone, PartialEq)]
enum Line {
    Head { title: String, add: Option<&'static str> },
    Group(String),
    Section(String),
    Obligation(Box<ObligationLine>),
    Step { line: Box<StepLine>, links: Vec<String> },
    Finding(Box<ReviewFinding>),
    Form(Form),
    Note(String),
    Coverage { what: String, result: String, missing: bool },
}

/// The form's row, when it belongs in this list right after (or in place of) `at`.
fn form_in(form: &Option<Form>, place: impl Fn(&Form) -> bool) -> Option<(RowKey, Line)> {
    form.as_ref().filter(|form| place(form)).map(|form| (RowKey::Form, Line::Form(form.clone())))
}

fn obligation_lines(work: &Work, form: &Option<Form>) -> Vec<(RowKey, Line)> {
    if !work.editable && work.obligations.is_empty() && work.chosen.is_empty() {
        return Vec::new();
    }
    let title = format!("Obligations ({})", work.obligations.len());
    let mut out = vec![(RowKey::Head, Line::Head { title, add: work.editable.then_some("Add obligation") })];
    let (mut group, mut section) = (String::new(), None);
    for line in &work.obligations {
        let obligation = &line.obligation;
        let (now_group, now_section) = (work::group_label(obligation), obligation_section(obligation).to_string());
        if now_group != group {
            out.push((RowKey::Group(now_group.clone()), Line::Group(now_group.clone())));
            section = None;
        }
        if section.as_ref() != Some(&now_section) && now_section != NO_SECTION {
            out.push((RowKey::Section(now_group.clone(), now_section.clone()), Line::Section(now_section.clone())));
        }
        (group, section) = (now_group, Some(now_section));
        match form_in(form, |f| *f == Form::Obligation(obligation.id)) {
            Some(editing) => out.push(editing),
            None => out.push((RowKey::Item(obligation.id), Line::Obligation(Box::new(line.clone())))),
        }
        out.extend(form_in(form, |f| matches!(f, Form::NewObligation(at) if at.after == Some(obligation.id))));
    }
    out.extend(form_in(form, |f| matches!(f, Form::NewObligation(at) if at.after.is_none())));
    if !work.chosen.is_empty() {
        out.push((RowKey::Group("chosen".into()), Line::Group(format!("Chosen from products ({})", work.chosen.len()))));
        out.extend(work.chosen.iter().map(|l| (RowKey::Chosen(l.obligation.id), Line::Obligation(Box::new(l.clone())))));
    }
    out
}

fn step_lines(work: &Work, form: &Option<Form>) -> Vec<(RowKey, Line)> {
    if !work.editable && work.steps.is_empty() {
        return Vec::new();
    }
    let done = work.steps.iter().filter(|l| tod_store::outline::repos::plan_steps::satisfies_dependency(&l.step.status)).count();
    let title = if work.steps.is_empty() { "Plan steps (0)".into() } else { format!("Plan steps ({done} of {} done)", work.steps.len()) };
    let mut out = vec![(RowKey::Head, Line::Head { title, add: work.editable.then_some("Add plan step") })];
    for line in &work.steps {
        match form_in(form, |f| *f == Form::Step(line.step.id)) {
            Some(editing) => out.push(editing),
            None => out.push((RowKey::Item(line.step.id), Line::Step { line: Box::new(line.clone()), links: work.step_links(line) })),
        }
        out.extend(form_in(form, |f| *f == Form::NewStep { after: Some(line.step.id) }));
    }
    out.extend(form_in(form, |f| *f == Form::NewStep { after: None }));
    out
}

fn finding_lines(work: &Work) -> Vec<(RowKey, Line)> {
    if work.findings.is_empty() && work.coverage.is_none() {
        return Vec::new();
    }
    let open = work.findings.iter().filter(|f| f.is_open()).count();
    let title = format!("Review findings ({open} open of {})", work.findings.len());
    let mut out = vec![(RowKey::Head, Line::Head { title, add: None })];
    if work.findings.is_empty() {
        out.push((RowKey::Note, Line::Note("The latest review found nothing.".into())));
    }
    out.extend(work.findings.iter().map(|f| (RowKey::Item(f.id), Line::Finding(Box::new(f.clone())))));
    let Some(coverage) = &work.coverage else { return out };
    out.push((RowKey::Group("coverage".into()), Line::Group(format!("Latest review: {}", coverage.summary_label()))));
    let mut rows: Vec<(String, String, bool)> =
        coverage.entries.iter().map(|e| (e.pass.title().to_string(), e.result_label(), false)).collect();
    rows.extend(coverage.gaps.missing_lenses.iter().map(|l| (l.title.to_string(), "not recorded".to_string(), true)));
    if coverage.gaps.saturation_missing {
        rows.push(("Saturation pass".into(), "not recorded".into(), true));
    }
    out.extend(rows.into_iter().enumerate().map(|(n, (what, result, missing))| (RowKey::Coverage(n), Line::Coverage { what, result, missing })));
    out
}

/// What a row offers from elsewhere: the visual designer of the inspected
/// task, and what opens the code its text names.
#[derive(Clone)]
struct With {
    designer: Option<(Uuid, Shared)>,
    open: Option<crate::markdown::Opener>,
}

/// The three sections, each following only its own rows.
pub(super) fn sections(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let id = item.id.to_string();
    let extras = saved.extras.clone();
    let with = With { designer: item.id.parse::<Uuid>().ok().zip(saved.designer.borrow().clone()), open: saved.opener(&item.id) };
    if let Some((node, designer)) = &with.designer {
        designer.load(*node);
    }
    let list = |name: &'static str, lines: fn(&Work, &Option<Form>) -> Vec<(RowKey, Line)>| {
        let (reads, of) = (extras.clone(), id.clone());
        let (extras, id, with) = (extras.clone(), id.clone(), with.clone());
        rows(
            &saved.runtime,
            move || {
                reads.version.get();
                let form = reads.work.form.with(|open| open.as_ref().filter(|(item, _)| *item == of).map(|(_, form)| form.clone()));
                reads.work(&of).map(|work| lines(&work, &form)).unwrap_or_default()
            },
            move |key, line| line_view(slot, &extras, &id, &key, line, &with),
        )
        .id(slot.id(name))
        .flex_col()
        .w_full()
        .gap(1.)
    };
    let error = error_line(slot, &extras, &id, Place::Top);
    column()
        .w_full()
        .gap(2.)
        .child(error)
        .child(list("obligations", obligation_lines))
        .child(list("plan-steps", step_lines))
        .child(list("findings", |work, _| finding_lines(work)))
}

/// Where the item's error shows: in the open form, else under the cursor's
/// row, else above the sections.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Form,
    Row(At),
    Top,
}

fn error_line(slot: Slot, extras: &Rc<Extras>, item: &str, place: Place) -> View {
    let (reads, of) = (extras.clone(), item.to_string());
    switch_or_none(
        move || {
            let (_, message) = reads.work.error.get().filter(|(on, _)| *on == of)?;
            reads.version.get();
            let row = || reads.work.cursor_on(&of).filter(|at| reads.work.loaded.get(&of).is_some_and(|w| stops(&w).contains(at)));
            let now = if reads.work.form_on(&of) { Place::Form } else { row().map_or(Place::Top, Place::Row) };
            (now == place).then_some(message)
        },
        move |message: Option<String>, _| {
            message.map(|message| {
                text(message)
                    .id(slot.id("work-error"))
                    .selectable(true)
                    .w_full()
                    .text_wrap(true)
                    .text_size(crate::theme::TEXT_SM)
                    .text_color(tok::DANGER)
            })
        },
    )
}

fn line_view(slot: Slot, extras: &Rc<Extras>, item: &str, key: &RowKey, line: Line, with: &With) -> View {
    match line {
        Line::Head { title, add } => {
            let mut head = row().w_full().items_center().child(label(&title)).child(div().grow());
            if let Some(words) = add {
                let (extras, item, step) = (extras.clone(), item.to_string(), words == "Add plan step");
                let id = slot.id(if step { "plan-step-add" } else { "obligation-add" });
                head = head.child(link_button(id, "Add", words.into()).mt(8.).on_click(move || extras.add(&item, None, step)));
            }
            head
        }
        Line::Group(title) => text(title).mt(4.).text_size(crate::theme::TEXT_XS).font_weight(500).text_color(tok::TEXT_SECONDARY),
        Line::Section(title) => {
            text(title).selectable(true).mt(2.).text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_TERTIARY)
        }
        Line::Note(words) => text(words).text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_TERTIARY),
        Line::Coverage { what, result, missing } => row()
            .w_full()
            .gap(8.)
            .items_start()
            .child(text(what).w(150.).shrink_0().text_wrap(true).text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_SECONDARY))
            .child(
                text(result)
                    .selectable(true)
                    .grow()
                    .w(0.)
                    .text_wrap(true)
                    .text_size(crate::theme::TEXT_XS)
                    .text_color(if missing { tok::DANGER } else { tok::TEXT_TERTIARY }),
            ),
        Line::Form(form) => form_view(slot, extras, item, form),
        Line::Obligation(line) => obligation_view(slot, extras, item, &line, matches!(key, RowKey::Chosen(_)), with),
        Line::Step { line, links } => step_view(slot, extras, item, &line, links, with),
        Line::Finding(finding) => finding_view(slot, extras, item, &finding, with),
    }
}

/// A row the cursor can be on: pressing it puts the cursor there, and what can
/// be done to it shows under it while it is. The text above is not built again
/// when the cursor comes or goes, so a selection in it lasts.
fn cursor_row(slot: Slot, extras: &Rc<Extras>, item: &str, at: At, content: View, more: impl Fn() -> View + 'static) -> View {
    let (press, press_item) = (extras.clone(), item.to_string());
    let (cursor, cursor_item) = (extras.work.cursor.clone(), item.to_string());
    let here = move || cursor.with(|held| held.as_ref().is_some_and(|(of, on)| *of == cursor_item && *on == at));
    let lit = here.clone();
    let mounted = extras.clone();
    let name = slot.id(&at.id().to_string());
    let error = error_line(slot, extras, item, Place::Row(at));
    column()
        .id(slot.id(&format!(
            "{}-{}",
            match at {
                At::Obligation(_) => "obligation-row",
                At::Step(_) => "plan-step-row",
                At::Finding(_) => "finding-row",
            },
            short_id(at.id())
        )))
        .w_full()
        .gap(4.)
        .px(6.)
        .py(4.)
        .rounded(crate::theme::RADIUS_SM)
        .reactive_style(move || if lit() { Styles::new().bg(tok::SELECTION_ITEM) } else { Styles::new() })
        .on_mount(move |node| mounted.work.in_view.mounted(&name, node))
        .on_event(move |event| {
            if event.phase != EventPhase::Bubble && matches!(event.event, InputEvent::PointerDown { button: PointerButton::Primary, .. }) {
                press.work.put_cursor(&press_item, at);
            }
        })
        .child(content)
        .child(switch_or_none(here, move |on, _| on.then(&more)))
        .child(error)
}

fn danger_chip(words: String) -> View {
    chip(words).text_color(tok::DANGER)
}

fn mono(id: Uuid) -> View {
    text(short_id(id)).selectable(true).font_family("Geist Mono").text_size(10.).text_color(tok::TEXT_TERTIARY)
}

fn aside(words: String) -> View {
    text(words).selectable(true).w_full().text_wrap(true).text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_SECONDARY)
}

/// One of the buttons under the cursor's row.
fn action(slot: Slot, extras: &Rc<Extras>, item: &str, at: At, words: &str, keys: &str, what: Do) -> View {
    let (extras, item) = (extras.clone(), item.to_string());
    let name = format!("work-{}-{}", words.to_lowercase().replace(' ', "-"), short_id(at.id()));
    control(words)
        .id(slot.id(&name))
        .h(24.)
        .px(7.)
        .text_size(crate::theme::TEXT_XS)
        .accessible_label(format!("{words} ({keys})"))
        .on_click(move || extras.act(slot, &item, Some(at), what))
        .tooltip(zgx::compose::Tooltip::from(format!("{words}  {keys}")))
}

fn obligation_view(slot: Slot, extras: &Rc<Extras>, item: &str, line: &ObligationLine, chosen: bool, with: &With) -> View {
    let obligation = &line.obligation;
    let id = obligation.id;
    let mut chips = row().flex_wrap().gap(4.).items_center();
    chips = chips.child(if line.alarming() { danger_chip(line.standing()) } else { chip(line.standing()) });
    chips = chips.children(line.authority().map(|words| chip(words.into())));
    chips = chips.children(obligation.code_only.is_some().then(|| chip("code-only".into())));
    chips = chips.children(line.product.clone().map(|product| chip(format!("From {product}"))));
    let mut content = column()
        .w_full()
        .gap(3.)
        .child(crate::markdown::linked(&obligation.body, &slot.id(&format!("obligation-{}", short_id(id))), crate::theme::TEXT_SM, 400, with.open.clone()))
        .child(chips.child(mono(id)));
    content = content.children(line.blocked_on.clone().map(|on| aside(format!("Waiting on you: {on}")).text_color(tok::DANGER)));
    if chosen {
        return content.id(slot.id(&format!("chosen-row-{}", short_id(id)))).px(6.).py(4.);
    }
    if let Some((node, designer)) = &with.designer {
        let (cursor, of) = (extras.work.cursor.clone(), item.to_string());
        let here = move || cursor.with(|held| held.as_ref().is_some_and(|(on, at)| *on == of && *at == At::Obligation(id)));
        content = content.child(designer.row(slot, *node, id, here));
    }
    let (acts, of, evidence) = (extras.clone(), item.to_string(), line.evidence.clone());
    let (approve, code_only) = (line.can_approve(), obligation.code_only.clone());
    let editable = extras.work.loaded.get(item).is_some_and(|work| work.editable);
    let at = At::Obligation(id);
    cursor_row(slot, extras, item, at, content, move || {
        let button = |words, keys, what| action(slot, &acts, &of, at, words, keys, what);
        let mut more = column().w_full().gap(4.);
        more = more.children(evidence.clone().map(|words| aside(format!("Evidence: {words}"))));
        more = more.children(code_only.clone().map(|why| aside(format!("Checked in the code alone: {why}"))));
        if !editable {
            return more;
        }
        let mut buttons = row().flex_wrap().gap(4.).child(button("Edit", "↵", Do::Edit));
        if approve {
            buttons = buttons.child(button("Approve", "P", Do::Approve));
        }
        more.child(
            buttons
                .child(button("Add below", "N", Do::AddBelow))
                .child(button("Move up", "⌥↑", Do::Move { up: true }))
                .child(button("Move down", "⌥↓", Do::Move { up: false }))
                .child(button("Delete", "⌫", Do::Delete)),
        )
    })
}

/// The button showing a row's status, which opens what it can be set to.
fn status_button(slot: Slot, extras: &Rc<Extras>, item: &str, at: At, status: &str, tone: Tone) -> View {
    let words = work::status_words(status);
    let (extras, item) = (extras.clone(), item.to_string());
    button()
        .id(slot.id(&format!("work-status-{}", short_id(at.id()))))
        .accessible_label(format!("Status: {words}. Press to change it (S)"))
        .px(6.)
        .h(18.)
        .min_h(0.)
        .rounded(4.)
        .bg(tok::HOVER)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(words).text_size(crate::theme::TEXT_XS).text_color(match tone {
            Tone::Plain => tok::TEXT_SECONDARY,
            Tone::Active => tok::ACCENT,
            Tone::Bad => tok::DANGER,
        }))
        .on_click(move || {
            extras.work.put_cursor(&item, at);
            extras.act(slot, &item, Some(at), Do::Status);
        })
}

#[derive(Clone, Copy)]
enum Tone {
    Plain,
    Active,
    Bad,
}

/// The numbered statuses, while they are offered.
fn choice_list(slot: Slot, extras: &Rc<Extras>, item: &str, at: At) -> View {
    let (reads, of) = (extras.clone(), item.to_string());
    let (extras, id) = (extras.clone(), item.to_string());
    switch_or_none(
        move || {
            reads.version.get();
            let open = reads.work.choosing.with(|open| open.as_ref() == Some(&(of.clone(), at)));
            if !open {
                return Vec::new();
            }
            reads.work.loaded.get(&of).map(|work| choices(&work, at)).unwrap_or_default()
        },
        move |options: Vec<(&'static str, String)>, _| {
            (!options.is_empty()).then(|| {
                row().id(slot.id("work-choices")).w_full().flex_wrap().gap(4.).children(options.into_iter().enumerate().map(|(n, (status, words))| {
                    let (extras, id) = (extras.clone(), id.clone());
                    control(format!("{}  {words}", n + 1))
                        .id(slot.id(&format!("work-choice-{status}")))
                        .accessible_label(format!("{words} ({})", n + 1))
                        .h(24.)
                        .px(7.)
                        .text_size(crate::theme::TEXT_XS)
                        .on_click(move || extras.choose(&id, at, status))
                }))
            })
        },
    )
}

fn step_view(slot: Slot, extras: &Rc<Extras>, item: &str, line: &StepLine, links: Vec<String>, with: &With) -> View {
    let step = &line.step;
    let at = At::Step(step.id);
    let tone = match step.status.as_str() {
        "blocked" | "failed" => Tone::Bad,
        "in_progress" | "partial" => Tone::Active,
        _ => Tone::Plain,
    };
    let editable = extras.work.loaded.get(item).is_some_and(|work| work.editable);
    let mut chips = row().flex_wrap().gap(4.).items_center().child(if editable {
        status_button(slot, extras, item, at, &step.status, tone)
    } else {
        chip(work::status_words(&step.status))
    });
    chips = chips.children((step.phase != "active").then(|| chip(format!("In {}", step.phase))));
    chips = chips.children(links.into_iter().map(|words| text(words).selectable(true).text_size(10.).text_color(tok::TEXT_TERTIARY)));
    let mut content = column()
        .w_full()
        .gap(3.)
        .child(
            row()
                .w_full()
                .gap(6.)
                .items_start()
                .child(text(format!("{}.", step.ordinal)).text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_TERTIARY))
                .child(column().grow().w(0.).child(crate::markdown::linked(
                    &step.body,
                    &slot.id(&format!("plan-step-{}", short_id(step.id))),
                    crate::theme::TEXT_SM,
                    400,
                    with.open.clone(),
                ))),
        )
        .child(chips);
    let why: Vec<String> = step.reason.as_ref().map(|r| r.describe()).into_iter().chain(step.note.clone()).collect();
    content = content.children(why.into_iter().map(aside));
    let (acts, of) = (extras.clone(), item.to_string());
    cursor_row(slot, extras, item, at, content, move || {
        if !editable {
            return column();
        }
        let button = |words, keys, what| action(slot, &acts, &of, at, words, keys, what);
        column().w_full().gap(4.).child(choice_list(slot, &acts, &of, at)).child(
            row()
                .flex_wrap()
                .gap(4.)
                .child(button("Edit", "↵", Do::Edit))
                .child(button("Status", "S", Do::Status))
                .child(button("Add below", "N", Do::AddBelow))
                .child(button("Move up", "⌥↑", Do::Move { up: true }))
                .child(button("Move down", "⌥↓", Do::Move { up: false }))
                .child(button("Delete", "⌫", Do::Delete)),
        )
    })
}

fn finding_view(slot: Slot, extras: &Rc<Extras>, item: &str, finding: &ReviewFinding, with: &With) -> View {
    let at = At::Finding(finding.id);
    let tone = if finding.status == FINDING_OPEN { Tone::Active } else { Tone::Plain };
    let mut chips = row().flex_wrap().gap(4.).items_center().child(status_button(slot, extras, item, at, &finding.status, tone));
    for (score, key) in Score::ALL.into_iter().zip(["I", "X", "C"]) {
        let value = score.of(finding).to_string();
        let bad = score == Score::Importance && value == IMPORTANCE_BLOCKER;
        let (acts, of) = (extras.clone(), item.to_string());
        chips = chips.child(
            button()
                .id(slot.id(&format!("finding-{}-{}", score.label(), short_id(finding.id))))
                .accessible_label(format!("{}: {value}. Press for the next ({key})", work::status_words(score.label())))
                .px(6.)
                .h(18.)
                .min_h(0.)
                .rounded(4.)
                .bg(tok::HOVER)
                .hover(|style| style.bg(tok::BUTTON_HOVER))
                .child(
                    text(if score == Score::Impact { format!("{value} impact") } else { value })
                        .text_size(crate::theme::TEXT_XS)
                        .text_color(if bad { tok::DANGER } else { tok::TEXT_SECONDARY }),
                )
                .on_click(move || {
                    acts.work.put_cursor(&of, at);
                    acts.act(slot, &of, Some(at), Do::Score(score));
                })
                .tooltip(zgx::compose::Tooltip::from(format!("Next {}  {key}", score.label()))),
        );
    }
    let summary = crate::markdown::linked(&finding.summary, &slot.id(&format!("finding-{}", short_id(finding.id))), crate::theme::TEXT_SM, 400, with.open.clone());
    let mut content = column().w_full().gap(3.).child(if finding.dismissed() { summary.text_color(tok::TEXT_TERTIARY) } else { summary });
    content = content.children(finding.location().map(|place| {
        // As code: a link where it names a line and something can open it.
        crate::markdown::linked(&format!("`{place}`"), &slot.id(&format!("finding-{}-at", short_id(finding.id))), crate::theme::TEXT_XS, 400, with.open.clone())
    }));
    content = content.child(chips).children(finding.response.clone().map(aside));
    let named = |name: &str, value: &Option<String>| value.as_ref().map(|value| format!("{name}: {value}"));
    let details: Vec<String> =
        [finding.detail.clone(), named("Root cause", &finding.root_cause), named("Rule", &finding.rule)].into_iter().flatten().collect();
    let (acts, of) = (extras.clone(), item.to_string());
    cursor_row(slot, extras, item, at, content, move || {
        column().w_full().gap(4.).children(details.iter().cloned().map(aside)).child(choice_list(slot, &acts, &of, at))
    })
}

fn form_view(slot: Slot, extras: &Rc<Extras>, item: &str, form: Form) -> View {
    let (keys, escape, save, cancel) = (extras.clone(), extras.clone(), extras.clone(), extras.clone());
    let focus = extras.clone();
    let error = error_line(slot, extras, item, Place::Form);
    let step = matches!(form, Form::NewStep { .. } | Form::Step(_));
    let mut out = column().id(slot.id("work-form")).w_full().gap(4.).py(4.).on_event(move |event| {
        if event.phase == EventPhase::Bubble {
            return;
        }
        let InputEvent::KeyDown { key, .. } = &event.event else { return };
        if *key == Key::Escape {
            escape.work.close_form();
            escape.work.go_home(slot);
            event.prevent_default();
        }
    });
    // Enter saves from the fields only: on a button it presses the button.
    let mut fields = column().w_full().gap(4.).on_event(move |event| {
        if event.phase == EventPhase::Bubble {
            return;
        }
        let InputEvent::KeyDown { key: Key::Enter, modifiers, .. } = &event.event else { return };
        // Shift+Enter is a new line.
        if !modifiers.shift {
            keys.save_form(slot);
            event.prevent_default();
        }
    });
    if let Form::NewObligation(at) = &form {
        out = out.child(row().gap(4.).children([(KIND_REQUIREMENT, "Requirement"), (KIND_CONSTRAINT, "Constraint")].map(|(kind, words)| {
            let (extras, at) = (extras.clone(), at.clone());
            let on = at.kind == kind;
            control(words)
                .id(slot.id(&format!("obligation-kind-{kind}")))
                .accessible_label(if on { format!("{words}, chosen") } else { words.to_string() })
                .h(24.)
                .text_size(crate::theme::TEXT_XS)
                .text_color(if on { tok::ACCENT } else { tok::TEXT_SECONDARY })
                .on_click(move || {
                    // Its place is told by its neighbour, which is of its kind.
                    let at = if on { at.clone() } else { NewObligation { kind: kind.into(), after: None, ..at.clone() } };
                    extras.work.form.update(|open| {
                        if let Some((_, form)) = open {
                            *form = Form::NewObligation(at);
                        }
                    });
                })
        })));
    }
    let words = if step { "What this step does" } else { "What must hold" };
    fields = fields.child(
        crate::text_box::text_box(words, extras.work.body.clone(), 76., move |area| {
            area.id(slot.id("work-body-input")).p(8.).border(1.).border_color(tok::ACCENT).rounded(5.).on_mount(move |node| {
                if focus.work.fresh.replace(false) {
                    node.focus();
                }
            })
        }),
    );
    if !step {
        fields = fields.child(field_input("Section (optional)", extras.work.section.clone(), slot.id("work-section-input"), false));
    }
    out.child(fields).child(error).child(
        row()
            .gap(6.)
            .child(control("Save  ↵").id(slot.id("work-save")).accessible_label("Save").on_click(move || save.save_form(slot)))
            .child(control("Cancel").id(slot.id("work-cancel")).on_click(move || {
                cancel.work.close_form();
                cancel.work.go_home(slot);
            })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> [Uuid; 5] {
        std::array::from_fn(|n| Uuid::from_u128(n as u128 + 1))
    }

    #[test]
    fn the_cursor_runs_over_all_three_lists_and_stops_at_the_ends() {
        let [a, b, c, ..] = ids();
        let stops = [At::Obligation(a), At::Step(b), At::Finding(c)];
        assert_eq!(stepped(&stops, None, false), Some(stops[0]));
        assert_eq!(stepped(&stops, None, true), Some(stops[2]));
        assert_eq!(stepped(&stops, Some(stops[0]), false), Some(stops[1]));
        assert_eq!(stepped(&stops, Some(stops[2]), false), Some(stops[2]));
        assert_eq!(stepped(&stops, Some(stops[0]), true), Some(stops[0]));
        assert_eq!(stepped(&[], None, false), None);
    }

    #[test]
    fn deleting_leaves_the_cursor_in_the_same_list() {
        let [a, b, c, ..] = ids();
        let stops = [At::Obligation(a), At::Obligation(b), At::Step(c)];
        assert_eq!(after_deleting(&stops, stops[0]), Some(stops[1]));
        assert_eq!(after_deleting(&stops, stops[1]), Some(stops[0]), "not on into the plan");
        assert_eq!(after_deleting(&stops, stops[2]), None);
    }

    #[test]
    fn keys_act_on_what_the_cursor_is_on() {
        let [a, ..] = ids();
        let plain = Modifiers::default();
        let alt = Modifiers { alt: true, ..Modifiers::default() };
        let command = Modifiers { meta: true, ..Modifiers::default() };
        let ch = |c: &str| Key::Character(c.into());
        let (obligation, step, finding) = (Some(At::Obligation(a)), Some(At::Step(a)), Some(At::Finding(a)));
        assert_eq!(key_action(&Key::ArrowDown, &plain, None), Some(Do::Cursor { up: false }));
        assert_eq!(key_action(&Key::ArrowUp, &alt, step), Some(Do::Move { up: true }));
        assert_eq!(key_action(&Key::ArrowUp, &alt, None), None);
        assert_eq!(key_action(&Key::Enter, &plain, obligation), Some(Do::Edit));
        assert_eq!(key_action(&Key::Enter, &plain, finding), Some(Do::Status));
        assert_eq!(key_action(&Key::Enter, &plain, None), None);
        assert_eq!(key_action(&ch("p"), &plain, obligation), Some(Do::Approve));
        assert_eq!(key_action(&ch("p"), &plain, step), None);
        assert_eq!(key_action(&ch("s"), &plain, step), Some(Do::Status));
        assert_eq!(key_action(&ch("I"), &plain, finding), Some(Do::Score(Score::Importance)));
        assert_eq!(key_action(&Key::Backspace, &plain, finding), None, "a finding is answered, never deleted");
        assert_eq!(key_action(&ch("n"), &command, step), None);
        // The inspector's own letters stay its own.
        for letter in ["a", "d", "e", "l", "m", "t", "1"] {
            assert!([None, obligation, step, finding].iter().all(|at| key_action(&ch(letter), &plain, *at).is_none()), "{letter}");
        }
    }
}
