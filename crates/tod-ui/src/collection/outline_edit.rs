//! Editing the outline from the window: one dialog that creates, renames,
//! describes, moves or deletes an item, and the moves made by key. What an
//! edit does is `tod_core::outline_edit`; this is its form
//! (`doc/redesign/collection-panel.md`, "Editing the outline").

use super::{Job, Panels, SavedCollection};
use crate::theme;
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};
use tod_core::collection::model::Item;
use tod_core::outline_edit::{Created, Editable, Impact, Place, Step};
use tod_store::fleet::AffectedLocation;
use uuid::Uuid;
use zgx::{
    compose::prelude::*,
    input::{EventPhase, InputEvent, Key, Modifiers},
    reactive::Signal,
    semantics::Live,
    theme::tok,
};

/// Where the edits are made: the data root, off the UI thread.
pub(crate) trait OutlineStore {
    fn read(&self, id: Uuid) -> Job<Editable>;
    fn create(&self, text: String, place: Place, task: bool) -> Job<Created>;
    fn rename(&self, id: Uuid, title: String) -> Job<()>;
    fn describe(&self, id: Uuid, opened: String, body: String) -> Job<()>;
    /// A move answers with what must be removed before it can be made; empty
    /// when it was made.
    fn move_into(&self, id: Uuid, target: Uuid) -> Job<Vec<AffectedLocation>>;
    fn step(&self, id: Uuid, step: Step) -> Job<Vec<AffectedLocation>>;
    /// Copy an item, with what is below it, into another.
    fn copy_into(&self, id: Uuid, target: Uuid) -> Job<Created>;
    /// Copy a generated ticket to where its list puts accepted ones.
    fn accept(&self, id: Uuid) -> Job<Created>;
    fn delete_impact(&self, id: Uuid) -> Job<Impact>;
    /// Each step of the removal is said on `progress` as it starts.
    fn delete(&self, shown: Impact, progress: tokio::sync::mpsc::UnboundedSender<String>) -> Job<()>;
}

/// An edit a key, a button or a command asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edit {
    /// Beside the item.
    New,
    /// Inside the item.
    NewChild,
    Rename,
    Describe,
    Move,
    Delete,
    /// Remember the item, for Paste.
    Copy,
    /// Copy the remembered item into this one.
    Paste,
    /// Accept a generated ticket.
    Accept,
    Step(Step),
}

impl Edit {
    /// The palette command `id` stands for.
    pub fn command(id: &str) -> Option<Self> {
        Some(match id {
            "new-item" => Self::New,
            "new-child-item" => Self::NewChild,
            "rename-item" => Self::Rename,
            "describe-item" => Self::Describe,
            "move-item" => Self::Move,
            "delete-item" => Self::Delete,
            "copy-item" => Self::Copy,
            "paste-item" => Self::Paste,
            "accept-ticket" => Self::Accept,
            _ => return None,
        })
    }

    /// What a key pressed on a row asks for.
    pub fn row_key(key: &Key, modifiers: Modifiers) -> Option<Self> {
        let primary = modifiers.primary_shortcut();
        let plain = !primary && !modifiers.alt && !modifiers.control;
        Some(match key {
            Key::Character(c) if plain && c.eq_ignore_ascii_case("n") => {
                if modifiers.shift { Self::NewChild } else { Self::New }
            }
            Key::Character(c) if plain && c.eq_ignore_ascii_case("m") => Self::Move,
            Key::Character(c) if primary && !modifiers.alt && !modifiers.shift && c.eq_ignore_ascii_case("c") => Self::Copy,
            Key::Character(c) if primary && !modifiers.alt && !modifiers.shift && c.eq_ignore_ascii_case("v") => Self::Paste,
            Key::Function(2) if plain => Self::Rename,
            Key::Backspace | Key::Delete if primary && !modifiers.alt => Self::Delete,
            Key::ArrowUp if modifiers.alt && !primary => Self::Step(Step::Up),
            Key::ArrowDown if modifiers.alt && !primary => Self::Step(Step::Down),
            Key::ArrowLeft if modifiers.alt && !primary => Self::Step(Step::Out),
            Key::ArrowRight if modifiers.alt && !primary => Self::Step(Step::In),
            _ => return None,
        })
    }
}

/// The dialog's form.
#[derive(Clone, Debug, PartialEq)]
enum Form {
    New { place: Place, beside: String },
    Rename { id: Uuid },
    Describe { id: Uuid, name: String, opened: String },
    Move { id: Uuid, name: String },
    Delete { id: Uuid, name: String },
}

/// The window's files dialog (`crate::files_impact`): lists these worktrees and
/// sandboxes, offers what each needs, and runs the last argument once they are
/// all gone. The words are the edit ("Move", "Delete") and the item's name.
pub(crate) type ClearFiles = Rc<dyn Fn(Vec<AffectedLocation>, &str, &str, Box<dyn FnOnce()>)>;

/// How tall what a delete removes can be before it scrolls.
const IMPACT_HEIGHT: f32 = 320.;

/// How many places the move list shows at once; the rest need a longer search.
const MOVE_SHOWN: usize = 40;

pub(super) struct Editor {
    store: Rc<dyn OutlineStore>,
    items: Signal<Rc<[Item]>>,
    open: Signal<bool>,
    form: Signal<Option<Form>>,
    /// The title, the description or the search, by form.
    words: Signal<String>,
    /// A new item is a task (else a plain item to hold others).
    task: Signal<bool>,
    /// Which place of the move list Enter takes.
    at: Signal<usize>,
    impact: Signal<Option<Impact>>,
    /// What is being done now; empty when nothing is.
    busy: Signal<String>,
    error: Signal<String>,
    /// Counts opened forms, so an answer for a closed one changes nothing.
    turn: std::cell::Cell<u64>,
    runtime: zgx::reactive::Runtime,
    tasks: zgx_desktop::TaskSpawner,
    /// Says something in the window (its toast).
    say: Rc<dyn Fn(String)>,
    clear: ClearFiles,
    /// Shows an item, once the list has it.
    show: Rc<dyn Fn(&str)>,
    waiting: Rc<RefCell<Option<String>>>,
    /// The item Copy remembered, and its name.
    copied: RefCell<Option<(Uuid, String)>>,
    _arrivals: zgx::reactive::Effect,
}

fn in_outline(item: &Item) -> bool {
    matches!(item.kind, "Outline" | "Node" | "Task" | "Product definition") && item.id.parse::<Uuid>().is_ok()
}

/// Where `id` can go: every item of its outline and the outline itself, except
/// itself, what is below it, and the parent it has; as (id, name, where it is),
/// those whose name or path holds `search`.
fn targets(items: &[Item], id: &str, search: &str) -> Vec<(Arc<str>, String, String)> {
    let by_id: HashMap<&str, &Item> = items.iter().filter(|item| in_outline(item)).map(|item| (item.id.as_ref(), item)).collect();
    // From the item up to its outline; bounded, so a broken chain ends.
    let chain = |item: &Item| {
        let mut up = Vec::new();
        let mut next = item.parent.clone();
        while let Some(parent) = next.filter(|_| up.len() < 200).and_then(|parent| by_id.get(parent.as_ref()).copied()) {
            up.push(parent);
            next = parent.parent.clone();
        }
        up
    };
    let Some(moved) = by_id.get(id) else { return Vec::new() };
    let Some(outline) = chain(moved).last().map(|top| top.id.clone()) else { return Vec::new() };
    let search = search.trim().to_lowercase();
    items
        .iter()
        .filter(|item| in_outline(item) && item.id.as_ref() != id && moved.parent.as_ref() != Some(&item.id))
        .filter_map(|item| {
            let up = chain(item);
            let same = item.id == outline || up.last().is_some_and(|top| top.id == outline);
            if !same || up.iter().any(|above| above.id.as_ref() == id) {
                return None;
            }
            let path = if item.id == outline {
                "The top level of the outline".to_string()
            } else {
                up.iter().rev().map(|above| above.name.as_ref()).collect::<Vec<_>>().join(" / ")
            };
            (search.is_empty() || item.name.to_lowercase().contains(&search) || path.to_lowercase().contains(&search))
                .then(|| (item.id.clone(), item.name.to_string(), path))
        })
        .collect()
}

impl Editor {
    fn new(saved: &Rc<SavedCollection>, store: Rc<dyn OutlineStore>, say: Rc<dyn Fn(String)>, clear: ClearFiles, show: Rc<dyn Fn(&str)>) -> Rc<Self> {
        let runtime = &saved.runtime;
        let waiting: Rc<RefCell<Option<String>>> = Default::default();
        let arrivals = {
            let (items, waiting, show, own) = (saved.items.clone(), waiting.clone(), show.clone(), runtime.clone());
            runtime.effect(move || {
                let items = items.get();
                let arrived = waiting.borrow().clone().filter(|id| items.iter().any(|item| item.id.as_ref() == id));
                if let Some(id) = arrived {
                    waiting.replace(None);
                    own.untracked(|| show(&id));
                }
            })
        };
        Rc::new(Self {
            store,
            items: saved.items.clone(),
            open: runtime.signal(false),
            form: runtime.signal(None),
            words: runtime.signal(String::new()),
            task: runtime.signal(true),
            at: runtime.signal(0),
            impact: runtime.signal(None),
            busy: runtime.signal(String::new()),
            error: runtime.signal(String::new()),
            turn: Default::default(),
            runtime: runtime.clone(),
            tasks: saved.tasks.clone(),
            say,
            clear,
            show,
            waiting,
            copied: Default::default(),
            _arrivals: arrivals,
        })
    }

    /// Show `id` now, or when the list has it.
    fn show_when_there(&self, id: String) {
        if self.items.with_untracked(|items| items.iter().any(|item| item.id.as_ref() == id)) {
            (self.show)(&id);
        } else {
            self.waiting.replace(Some(id));
        }
    }

    fn start(&self, form: Form, words: String) -> u64 {
        self.turn.set(self.turn.get() + 1);
        self.words.set(words);
        self.at.set(0);
        self.impact.set(None);
        self.busy.set(String::new());
        self.error.set(String::new());
        self.form.set(Some(form));
        self.open.set(true);
        self.turn.get()
    }

    /// Whether the form opened as `turn` is still the one shown.
    fn current(&self, turn: u64) -> bool {
        self.turn.get() == turn && self.open.with_untracked(Clone::clone)
    }

    fn ask(self: &Rc<Self>, edit: Edit, item: Option<Item>) {
        // With nothing selected a new item goes to the first outline.
        let item = item.filter(in_outline).or_else(|| {
            matches!(edit, Edit::New | Edit::NewChild)
                .then(|| self.items.with_untracked(|items| items.iter().find(|item| item.kind == "Outline").cloned()))
                .flatten()
        });
        // As it is now: a button may hold the item from before its last change.
        let item = item.map(|item| self.items.with_untracked(|items| items.iter().find(|now| now.id == item.id).cloned()).unwrap_or(item));
        let Some(item) = item else {
            return (self.say)("Select an item of the outline first.".into());
        };
        let id: Uuid = match item.id.parse() {
            Ok(id) => id,
            Err(error) => return (self.say)(format!("{} cannot be edited: its id cannot be read. {error}", item.name)),
        };
        let name = item.name.to_string();
        if item.kind == "Outline" && !matches!(edit, Edit::New | Edit::NewChild | Edit::Paste) {
            return (self.say)("An outline itself cannot be renamed, moved, copied or deleted.".into());
        }
        match edit {
            Edit::New if item.kind != "Outline" => {
                self.start(Form::New { place: Place::After(id), beside: name }, String::new());
            }
            Edit::New | Edit::NewChild => {
                self.start(Form::New { place: Place::Under(id), beside: name }, String::new());
            }
            // The stored title and description, not what the list shows: the
            // list's name has the ticket in it.
            Edit::Rename | Edit::Describe => {
                let (me, job) = (self.clone(), self.store.read(id));
                self.tasks.spawn(async move {
                    match job.await {
                        Ok(found) if edit == Edit::Rename => match found.fixed {
                            Some(why) => (me.say)(format!("{name}: {why}")),
                            None => {
                                me.start(Form::Rename { id }, found.title);
                            }
                        },
                        Ok(found) => {
                            me.start(Form::Describe { id, name, opened: found.description.clone() }, found.description);
                        }
                        Err(error) => (me.say)(format!("Could not read {name}. {error}")),
                    }
                });
            }
            Edit::Move => {
                self.start(Form::Move { id, name }, String::new());
            }
            Edit::Delete => {
                self.start(Form::Delete { id, name }, String::new());
                self.check();
            }
            Edit::Step(step) => {
                self.take_step(id, name, step);
            }
            Edit::Copy => {
                (self.say)(format!("Copied {name}. Paste puts a copy in the item you select."));
                self.copied.replace(Some((id, name)));
            }
            Edit::Paste => {
                let Some((source, what)) = self.copied.borrow().clone() else {
                    return (self.say)("Nothing is copied. Copy an item first.".into());
                };
                self.make_copy(self.store.copy_into(source, id), format!("Could not paste {what} into {name}."), None);
            }
            Edit::Accept => {
                self.make_copy(self.store.accept(id), format!("Could not accept {name}."), Some("Accepted"));
            }
        }
    }

    fn take_step(self: &Rc<Self>, id: Uuid, name: String, step: Step) {
        let (me, job) = (self.clone(), self.store.step(id, step));
        self.tasks.spawn(async move {
            match job.await {
                Ok(left) if left.is_empty() => {}
                Ok(left) => {
                    let (again, named) = (me.clone(), name.clone());
                    (me.clear)(left, "Move", &named, Box::new(move || again.take_step(id, name, step)));
                }
                Err(error) => (me.say)(format!("Could not move {name}. {error}")),
            }
        });
    }

    /// Run a write that makes a copy, then show the copy.
    fn make_copy(self: &Rc<Self>, job: Job<Created>, failed: String, done: Option<&'static str>) {
        let me = self.clone();
        self.tasks.spawn(async move {
            match job.await {
                Ok(made) => {
                    if let Some(done) = done {
                        (me.say)(format!("{done} {}.", made.title));
                    }
                    me.show_when_there(made.node.to_string());
                }
                Err(error) => (me.say)(format!("{failed} {error}")),
            }
        });
    }

    /// Read what the delete removes, again.
    fn check(self: &Rc<Self>) {
        let Some(Form::Delete { id, .. }) = self.form.with_untracked(Clone::clone) else { return };
        let turn = self.turn.get();
        self.impact.set(None);
        self.busy.set("Checking what this removes…".into());
        let (me, job) = (self.clone(), self.store.delete_impact(id));
        self.tasks.spawn(async move {
            let found = job.await;
            if !me.current(turn) {
                return;
            }
            me.busy.set(String::new());
            match found {
                Ok(impact) => {
                    me.impact.set(Some(impact));
                }
                Err(error) => {
                    me.error.set(error);
                }
            }
        });
    }

    /// Run a form's write: the dialog closes when it is done and stays, with
    /// why, when it is not.
    fn write<T: 'static>(self: &Rc<Self>, busy: &str, job: Job<T>, done: impl FnOnce(&Rc<Self>, T) + 'static) {
        let turn = self.turn.get();
        self.error.set(String::new());
        self.busy.set(busy.into());
        let me = self.clone();
        self.tasks.spawn(async move {
            let result = job.await;
            let shown = me.current(turn);
            if shown {
                me.busy.set(String::new());
            }
            match result {
                Ok(value) => {
                    if shown {
                        me.open.set(false);
                    }
                    done(&me, value);
                }
                Err(error) if shown => {
                    me.error.set(error);
                }
                Err(error) => (me.say)(error),
            }
        });
    }

    fn submit(self: &Rc<Self>) {
        if !self.busy.with_untracked(Clone::clone).is_empty() {
            return;
        }
        let Some(form) = self.form.with_untracked(Clone::clone) else { return };
        let words = self.words.with_untracked(Clone::clone);
        match form {
            Form::New { place, .. } => {
                let job = self.store.create(words, place, self.task.with_untracked(Clone::clone));
                self.write("Creating…", job, |me, made| {
                    if made.existing {
                        (me.say)(format!("{} is already here.", made.title));
                    }
                    me.show_when_there(made.node.to_string());
                });
            }
            Form::Rename { id } => {
                let job = self.store.rename(id, words);
                self.write("Renaming…", job, |_, ()| {});
            }
            Form::Describe { id, opened, .. } => {
                let job = self.store.describe(id, opened, words);
                self.write("Saving…", job, |_, ()| {});
            }
            Form::Move { id, .. } => {
                let found = self.items.with_untracked(|items| targets(items, &id.to_string(), &words));
                let Some((target, ..)) = found.get(self.at.with_untracked(Clone::clone)) else {
                    self.error.set("Choose where to move it.".into());
                    return;
                };
                self.move_to(id, target);
            }
            Form::Delete { .. } => {
                if let Some(shown) = self.impact.with_untracked(Clone::clone).filter(Impact::ready) {
                    self.delete(shown);
                }
            }
        }
    }

    fn move_to(self: &Rc<Self>, id: Uuid, target: &str) {
        match target.parse() {
            Ok(target) => {
                let job = self.store.move_into(id, target);
                let (again, target) = (self.clone(), target.to_string());
                self.write("Moving…", job, move |me, left| {
                    if left.is_empty() {
                        return me.show_when_there(id.to_string());
                    }
                    let name = me.items.with_untracked(|items| {
                        items.iter().find(|item| item.id.as_ref() == id.to_string()).map(|item| item.name.to_string())
                    });
                    (me.clear)(left, "Move", &name.unwrap_or_else(|| "the item".into()), Box::new(move || again.move_to(id, &target)));
                });
            }
            Err(error) => {
                self.error.set(format!("That place's id cannot be read. {error}"));
            }
        }
    }

    /// Settle the uncommitted work a delete is held by in the files dialog,
    /// which removes each worktree and sandbox; then delete the item.
    fn settle(self: &Rc<Self>) {
        let Some(shown) = self.impact.with_untracked(Clone::clone).filter(|impact| impact.refused.is_none()) else { return };
        self.open.set(false);
        let affected = shown.locations.iter().map(|location| location.made.clone()).collect();
        let (me, title) = (self.clone(), shown.title.clone());
        let rest = Impact { locations: Vec::new(), ..shown };
        (self.clear)(affected, "Delete", &title, Box::new(move || me.delete(rest)));
    }

    fn delete(self: &Rc<Self>, shown: Impact) {
        let turn = self.turn.get();
        let (steps, mut heard) = tokio::sync::mpsc::unbounded_channel::<String>();
        let title = shown.title.clone();
        let job = self.store.delete(shown, steps);
        let me = self.clone();
        self.tasks.spawn(async move {
            while let Some(step) = heard.recv().await {
                if me.current(turn) && !me.busy.with_untracked(Clone::clone).is_empty() {
                    me.busy.set(step);
                }
            }
        });
        let me = self.clone();
        self.error.set(String::new());
        self.busy.set("Deleting…".into());
        self.tasks.spawn(async move {
            let result = job.await;
            let shown = me.current(turn);
            if shown {
                me.busy.set(String::new());
            }
            match result {
                Ok(()) => {
                    if shown {
                        me.open.set(false);
                    }
                    (me.say)(format!("Deleted {title}. ⌘Z brings it back."));
                }
                // What is there may have changed: look again, and keep why.
                Err(error) if shown => {
                    me.check();
                    me.error.set(error);
                }
                Err(error) => (me.say)(error),
            }
        });
    }

    fn move_highlight(&self, by: isize) {
        let Some(Form::Move { id, .. }) = self.form.with_untracked(Clone::clone) else { return };
        let count = self
            .items
            .with_untracked(|items| targets(items, &id.to_string(), &self.words.with_untracked(Clone::clone)).len())
            .min(MOVE_SHOWN);
        if count > 0 {
            let next = self.at.with_untracked(Clone::clone).min(count - 1) as isize + by;
            self.at.set(next.clamp(0, count as isize - 1) as usize);
        }
    }

    /// The dialog's keys. Escape is the dialog's own (it closes).
    fn key(self: &Rc<Self>, key: &Key, modifiers: Modifiers) -> bool {
        let command = modifiers.primary_shortcut() || modifiers.control;
        let form = self.form.with_untracked(Clone::clone);
        match (key, &form) {
            (Key::Enter, Some(Form::Describe { .. })) if !command => false,
            // Enter on a button presses it, and a delete is confirmed by its button.
            (Key::Enter, Some(Form::Delete { .. })) => false,
            (Key::Enter, _) => {
                self.submit();
                true
            }
            (Key::ArrowDown, Some(Form::Move { .. })) => {
                self.move_highlight(1);
                true
            }
            (Key::ArrowUp, Some(Form::Move { .. })) => {
                self.move_highlight(-1);
                true
            }
            _ => false,
        }
    }
}

fn say_button(id: &str, label: &str, click: impl Fn() + 'static) -> View {
    button()
        .id(id.to_string())
        .h(theme::CONTROL_HEIGHT_SM + 6.)
        .px(12.)
        .rounded(theme::RADIUS_MD)
        .items_center()
        .bg(tok::BUTTON_BG)
        .hover(|style| style.bg(tok::BUTTON_HOVER))
        .child(text(label.to_string()).text_size(theme::TEXT_SM))
        .on_click(click)
}

fn small(words: impl Into<String>) -> View {
    text(words.into()).w_full().text_wrap(true).selectable(true).text_size(theme::TEXT_SM).text_color(tok::TEXT_SECONDARY)
}

/// Words that come and go, with no room kept for them while there are none.
fn said(id: &'static str, words: Signal<String>, danger: bool) -> View {
    let color = if danger { tok::DANGER } else { tok::TEXT_SECONDARY };
    switch_or_none(
        move || Some(words.get()).filter(|words| !words.is_empty()),
        move |words, _| words.map(|words| small(words).id(id).text_color(color).live(Live::Polite)),
    )
}

fn heading(words: String) -> View {
    text(words).id("outline-edit-title").w_full().text_wrap(true).text_size(theme::TEXT_MD).font_weight(600)
}

/// A line of text: focused, with what it holds selected.
fn line(label: &str, placeholder: &str, words: &Signal<String>) -> View {
    let held = words.clone();
    text_input(label.to_string(), words.clone())
        .id("outline-edit-text")
        .placeholder(placeholder.to_string())
        .w_full()
        .h(32.)
        .px(8.)
        .rounded(theme::RADIUS_MD)
        .border(1.)
        .border_color(tok::ACCENT)
        .text_size(theme::TEXT_MD)
        .on_mount(move |node| {
            let end = held.with_untracked(String::len);
            let later = node.clone();
            node.after_layout(move || {
                later.focus();
                later.set_selection(0, end);
            });
        })
}

fn segment(id: &str, label: &'static str, on: bool, value: &Signal<bool>) -> View {
    let (value, shown) = (value.clone(), value.clone());
    button()
        .id(id.to_string())
        .accessible_label(label)
        .h(theme::CONTROL_HEIGHT_SM)
        .px(10.)
        .rounded(theme::RADIUS_SM)
        .items_center()
        .reactive_style(move || {
            if shown.get() == on {
                Styles::new().bg(tok::BUTTON_HOVER).text_color(tok::TEXT_PRIMARY)
            } else {
                Styles::new().bg(rgba(0)).text_color(tok::TEXT_SECONDARY)
            }
        })
        .child(text(label).text_size(theme::TEXT_SM))
        .on_click(move || {
            value.set(on);
        })
}

fn new_form(me: &Rc<Editor>, place: Place, beside: &str) -> View {
    let title = match place {
        Place::After(_) => format!("New item after {beside}"),
        Place::Under(_) => format!("New item in {beside}"),
    };
    column()
        .w_full()
        .gap(9.)
        .child(heading(title))
        .child(line("Title", "Title, or a Linear ticket (ENG-123 or its link)", &me.words))
        .child(
            row()
                .gap(8.)
                .items_center()
                .child(
                    row()
                        .p(2.)
                        .gap(2.)
                        .rounded(theme::RADIUS_MD)
                        .border(1.)
                        .border_color(tok::BORDER)
                        .child(segment("outline-edit-task", "Task", true, &me.task))
                        .child(segment("outline-edit-plain", "Plain item", false, &me.task)),
                )
                .child(text("A plain item only holds others.").text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY)),
        )
}

fn move_form(me: &Rc<Editor>, id: Uuid, name: &str) -> View {
    let (list, id) = (me.clone(), id.to_string());
    let reset = me.at.clone();
    let found = {
        let (items, words, id) = (me.items.clone(), me.words.clone(), id.clone());
        move || targets(&items.get(), &id, &words.get())
    };
    column()
        .w_full()
        .gap(9.)
        .child(heading(format!("Move {name} to")))
        .child(line("Search for where to move it", "Search by name or path", &me.words).on_event(move |event| {
            if event.phase == EventPhase::Target
                && matches!(event.event, InputEvent::Text(_) | InputEvent::ImeCommit(_) | InputEvent::KeyDown { key: Key::Backspace | Key::Delete, .. })
            {
                reset.set(0);
            }
        }))
        .child(crate::list::scrolled(me.scroll()).w_full().h(280.).child(switch(found, move |found, _| {
            let more = found.len().saturating_sub(MOVE_SHOWN);
            let mut out = column().id("outline-edit-places").w_full().gap(1.);
            if found.is_empty() {
                out = out.child(small("No other place matches."));
            }
            for (at, (target, name, path)) in found.into_iter().take(MOVE_SHOWN).enumerate() {
                let (pick, here, id) = (list.clone(), list.at.clone(), id.clone());
                out = out.child(
                    button()
                        .id(format!("outline-edit-place-{at}"))
                        .accessible_label(format!("{name}, {path}"))
                        .w_full()
                        .px(8.)
                        .py(4.)
                        .rounded(theme::RADIUS_SM)
                        .justify_start()
                        .reactive_style(move || if here.get() == at { Styles::new().bg(tok::HOVER) } else { Styles::new().bg(rgba(0)) })
                        .child(
                            column()
                                .grow()
                                .min_w(0.)
                                .child(text(name).text_size(theme::TEXT_SM).text_overflow(TextOverflow::Ellipsis))
                                .child(text(path).text_size(theme::TEXT_XS).text_color(tok::TEXT_TERTIARY).text_overflow(TextOverflow::Ellipsis)),
                        )
                        .on_click(move || {
                            if let (true, Ok(id)) = (pick.busy.with_untracked(Clone::clone).is_empty(), id.parse()) {
                                pick.move_to(id, &target);
                            }
                        }),
                );
            }
            if more > 0 {
                out = out.child(small(format!("{more} more. Type to narrow the list.")));
            }
            out
        })))
}

fn delete_form(me: &Rc<Editor>, name: &str) -> View {
    let (impact, again) = (me.impact.clone(), me.clone());
    let scroll = me.scroll();
    let tall = me.runtime.signal(0_f32);
    column().w_full().gap(9.).child(heading(format!("Delete {name}?"))).child(switch_or_none(
        move || impact.get(),
        move |impact, _| {
            let impact = impact?;
            let mut out = column().id("outline-edit-impact").w_full().gap(6.);
            let count = impact.below.len();
            out = out.child(small(match count {
                0 => "Nothing is below it.".to_string(),
                1 => "The item below it is deleted too:".to_string(),
                n => format!("The {n} items below it are deleted too:"),
            }));
            for (_, depth, title) in &impact.below {
                out = out.child(
                    text(title.clone())
                        .w_full()
                        .pl(12. * *depth as f32)
                        .text_wrap(true)
                        .selectable(true)
                        .text_size(theme::TEXT_SM),
                );
            }
            if !impact.locations.is_empty() {
                out = out.child(small("These are removed first:"));
                for (n, location) in impact.locations.iter().enumerate() {
                    out = out.child(
                        column()
                            .id(format!("outline-edit-location-{n}"))
                            .w_full()
                            .pl(12.)
                            .child(
                                text(format!("{} ({})", location.described, location.made.node_title))
                                    .w_full()
                                    .text_wrap(true)
                                    .selectable(true)
                                    .text_size(theme::TEXT_SM),
                            )
                            .child(small(location.says()).text_color(if location.ready() { tok::TEXT_TERTIARY } else { tok::DANGER })),
                    );
                }
                out = out.child(small("Undoing the delete brings the items back, not a removed worktree or sandbox."));
            }
            if let Some(why) = &impact.refused {
                out = out.child(small(why.clone()).id("outline-edit-refused").text_color(tok::DANGER));
            }
            // As tall as what it lists, up to a point, then it scrolls.
            let tall = tall.clone();
            let shown = tall.clone();
            let out = out.on_mount(move |node| {
                let (measured, tall) = (node.clone(), tall.clone());
                node.on_layout(move || {
                    if let Some(scene) = measured.scene() {
                        tall.set(scene.borrow().bounds(measured.node()).height);
                    }
                });
            });
            let list = crate::list::scrolled(scroll.clone())
                .w_full()
                .reactive_style(move || Styles::new().h(shown.get().clamp(1., IMPACT_HEIGHT)))
                .child(out);
            let ready = impact.ready();
            let dirty = impact.refused.is_none() && impact.locations.iter().any(|location| location.dirty());
            let again = again.clone();
            Some(column().w_full().gap(8.).child(list).children((!ready).then(|| {
                let settle = again.clone();
                row()
                    .gap(8.)
                    .children(dirty.then(|| say_button("outline-edit-settle", "Commit or discard\u{2026}", move || settle.settle())))
                    .child(say_button("outline-edit-check", "Check again", move || {
                        again.error.set(String::new());
                        again.check();
                    }))
            })))
        },
    ))
}

/// The dialog, over the whole window.
fn view(me: Rc<Editor>) -> View {
    let (form, build) = (me.form.clone(), me.clone());
    let keys = me.clone();
    let (busy, error) = (me.busy.clone(), me.error.clone());
    let (submit, cancel, shown) = (me.clone(), me.open.clone(), me.clone());
    crate::dialog("Edit the outline", me.open.clone())
        .id("outline-edit")
        .w(520.)
        .p(16.)
        .gap(10.)
        .rounded(theme::RADIUS_LG)
        .text_color(tok::TEXT_PRIMARY)
        .font_family("Geist")
        .dismiss_on_backdrop(false)
        .on_event(move |event| {
            if event.phase == EventPhase::Bubble {
                return;
            }
            // Enter on Cancel, or on a choice, is that button's.
            if let InputEvent::KeyDown { key, modifiers, repeat: false } = &event.event
                && keys.key(key, *modifiers)
            {
                event.prevent_default();
                event.stop_propagation();
            }
        })
        .child(switch_or_none(
            move || form.get(),
            move |form, _| {
                Some(match form? {
                    Form::New { place, beside } => new_form(&build, place, &beside),
                    Form::Rename { .. } => column().w_full().gap(9.).child(heading("Rename".into())).child(line("Title", "Title", &build.words)),
                    Form::Describe { name, .. } => column()
                        .w_full()
                        .gap(9.)
                        .child(heading(format!("Description of {name}")))
                        .child(
                            crate::text_box::text_box("Description, in Markdown", build.words.clone(), 280., |area| {
                                area.id("outline-edit-text")
                                    .p(8.)
                                    .rounded(theme::RADIUS_MD)
                                    .border(1.)
                                    .border_color(tok::ACCENT)
                                    .text_size(theme::TEXT_MD)
                                    .autofocus(true)
                            }),
                        )
                        .child(small("⌘Enter saves. Esc leaves it as it was.")),
                    Form::Move { id, name } => move_form(&build, id, &name),
                    Form::Delete { name, .. } => delete_form(&build, &name),
                })
            },
        ))
        .child(said("outline-edit-busy", busy, false))
        .child(said("outline-edit-error", error, true))
        .child(
            row()
                .gap(8.)
                .child(switch_or_none(
                    move || {
                        let ready = shown.impact.with(|impact| impact.as_ref().is_some_and(Impact::ready));
                        let idle = shown.busy.with(String::is_empty);
                        match shown.form.get()? {
                            Form::New { .. } => Some("Create"),
                            Form::Rename { .. } => Some("Rename"),
                            Form::Describe { .. } => Some("Save"),
                            Form::Move { .. } => Some("Move"),
                            // Only once what it removes is shown and nothing is in the way.
                            Form::Delete { .. } => (ready && idle).then_some("Delete"),
                        }
                    },
                    move |label, _| {
                        let submit = submit.clone();
                        label.map(|label| say_button("outline-edit-apply", label, move || submit.submit()))
                    },
                ))
                .child(say_button("outline-edit-cancel", "Cancel", move || {
                    cancel.set(false);
                })),
        )
}

impl Editor {
    fn scroll(&self) -> Signal<f32> {
        self.runtime.signal(0.)
    }
}

impl SavedCollection {
    /// Ask for `edit` on `item`. False when the outline cannot be edited here.
    pub(super) fn edit_outline(&self, edit: Edit, item: Option<Item>) -> bool {
        let editor = self.editor.borrow().clone();
        let Some(editor) = editor else { return false };
        editor.ask(edit, item);
        true
    }

    /// Whether `item` can be edited here.
    pub(super) fn outline_editable(&self, item: &Item) -> bool {
        self.editor.borrow().is_some() && in_outline(item) && item.kind != "Outline"
    }
}

impl Panels {
    /// Make the outline editable: `say` shows a message in the window, `show`
    /// opens an item. Returns the dialog, to put over the window.
    pub fn outline_editor(&self, store: Rc<dyn OutlineStore>, say: Rc<dyn Fn(String)>, clear: ClearFiles) -> View {
        let panels = self.clone();
        let show: Rc<dyn Fn(&str)> = Rc::new(move |id| {
            panels.open_item(id);
        });
        let editor = Editor::new(&self.saved, store, say, clear, show);
        *self.saved.editor.borrow_mut() = Some(editor.clone());
        view(editor)
    }

    /// The palette's outline commands: on the item in the focused inspector,
    /// else the current row of the active collection.
    pub fn edit_current(&self, edit: Edit) -> bool {
        self.saved.edit_outline(edit, self.current_item())
    }

    /// The item commands act on: the one the focused inspector shows, else the
    /// collection's current row.
    pub(crate) fn current_item(&self) -> Option<Item> {
        let shown = self.current_layout().and_then(|layout| {
            let focus = layout.focus();
            matches!(layout.panel(focus), Some(crate::shell::layout::Panel::Inspector)).then(|| self.shown(&layout, focus)).flatten()
        });
        match shown {
            Some(id) => super::inspect_more::shown_item(&self.saved, &id),
            None => self.active().and_then(|pane| pane.current_row_item()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u128, name: &str, kind: &'static str, parent: Option<u128>) -> Item {
        Item {
            id: Uuid::from_u128(id).to_string().into(),
            name: name.into(),
            kind,
            parent: parent.map(|parent| Uuid::from_u128(parent).to_string().into()),
            status: "",
            phase: "".into(),
            tags: Arc::new([]),
            cost: None,
            unpriced: 0,
            detail: None,
            at: 0,
            session: None,
        }
    }

    #[test]
    fn an_item_moves_anywhere_in_its_outline_but_below_itself_or_where_it_is() {
        let items = [
            item(1, "Work", "Outline", None),
            item(2, "Billing", "Node", Some(1)),
            item(3, "Invoices", "Task", Some(2)),
            item(4, "Totals", "Task", Some(3)),
            item(5, "Search", "Node", Some(1)),
            item(6, "Other", "Outline", None),
            item(7, "Elsewhere", "Node", Some(6)),
        ];
        let names = |id: u128, search: &str| -> Vec<String> {
            targets(&items, &Uuid::from_u128(id).to_string(), search).into_iter().map(|(_, name, path)| format!("{name} | {path}")).collect()
        };
        assert_eq!(names(3, ""), ["Work | The top level of the outline", "Search | Work"]);
        assert_eq!(names(4, "bill"), ["Billing | Work"]);
        assert_eq!(names(5, "invoices"), ["Invoices | Work / Billing", "Totals | Work / Billing / Invoices"]);
        assert!(names(9, "").is_empty());
    }

    #[test]
    fn row_keys_ask_for_edits() {
        let none = Modifiers::default();
        let shift = Modifiers { shift: true, ..none };
        let alt = Modifiers { alt: true, ..none };
        assert_eq!(Edit::row_key(&Key::Character("n".into()), none), Some(Edit::New));
        assert_eq!(Edit::row_key(&Key::Character("N".into()), shift), Some(Edit::NewChild));
        assert_eq!(Edit::row_key(&Key::Function(2), none), Some(Edit::Rename));
        assert_eq!(Edit::row_key(&Key::ArrowRight, alt), Some(Edit::Step(Step::In)));
        assert_eq!(Edit::row_key(&Key::Backspace, none), None);
        let primary = Modifiers { meta: cfg!(target_os = "macos"), control: !cfg!(target_os = "macos"), ..none };
        assert_eq!(Edit::row_key(&Key::Character("c".into()), primary), Some(Edit::Copy));
        assert_eq!(Edit::row_key(&Key::Character("v".into()), primary), Some(Edit::Paste));
        assert_eq!(Edit::row_key(&Key::Character("c".into()), none), None);
        assert_eq!(Edit::row_key(&Key::ArrowUp, none), None);
    }
}
