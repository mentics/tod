//! What the inspector adds to an item's fields: typed relationships you can
//! define and follow (REQ-RELATIONSHIP-01), tags you can edit with a preview of
//! the obligations each change adds or removes and each tag's description
//! (REQ-TAG-01), and the item's
//! own history and agent cost (`tod_core::collection::detail`).
//!
//! Everything the store holds is read and written through an
//! [`InspectorStore`], off the UI thread; a refusal is shown, never dropped.
//! Each section of the inspector is its own region, so a form being typed in
//! is not rebuilt when something else loads.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    pin::Pin,
    rc::Rc,
};

use tod_core::collection::{
    detail::Detail,
    links::{End, Links},
    product::{self, Change, Op, Scope, State},
    tags::{self, TagEffect},
};
use zgx::{
    compose::prelude::*,
    input::{EventPhase, InputEvent, Key},
    reactive::{Runtime, Signal},
};
use zgx::theme::tok;

use super::{Item, SavedCollection, Slot, control, inspector};

pub(crate) type Job<T> = Pin<Box<dyn Future<Output = Result<T, String>>>>;

/// The typed links, the relationship types, and what each tag carries.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Taxonomy {
    pub links: Links,
    pub effects: Vec<TagEffect>,
    /// Tag definitions: each tag's description (its scope).
    pub tags: Vec<tod_core::collection::tags::Tag>,
}

impl Taxonomy {
    /// The description of the tag named `tag` (any case), empty when none.
    pub fn description(&self, tag: &str) -> String {
        self.tags.iter().find(|t| t.name.eq_ignore_ascii_case(tag)).map(|t| t.description.clone()).unwrap_or_default()
    }
}

/// A new relationship type, defined as the link that needs it is made.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Definition {
    pub reverse: String,
    pub blocks: bool,
}

/// Link one item to others by a relationship type, named by either label.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LinkRequest {
    pub from: String,
    pub label: String,
    /// Set when `label` names no type yet.
    pub define: Option<Definition>,
    pub targets: Vec<String>,
}

/// Where the inspector's own data is kept.
pub(crate) trait InspectorStore {
    fn taxonomy(&self) -> Job<Taxonomy>;
    fn detail(&self, item: &str) -> Job<Detail>;
    fn set_tags(&self, item: &str, tags: Vec<String>) -> Job<()>;
    fn link(&self, request: LinkRequest) -> Job<()>;
    fn unlink(&self, link: &str) -> Job<()>;
    /// Set a tag's description, defining the tag when it is new.
    fn describe_tag(&self, tag: &str, description: &str) -> Job<()>;
    /// What the item is to REQ-PRODUCT-02: a product's obligations and where
    /// each stands, and a task's picker of what it implements.
    fn scope(&self, item: &str) -> Job<Scope>;
    /// Choose, unchoose or take the change set for a task.
    fn implement(&self, op: Op) -> Job<()>;
}

/// What was loaded for each item. A refresh makes an entry old, not gone: it is
/// still shown while it is read again, so the inspector keeps its height (and
/// with it the place it is scrolled to).
struct Cache<T> {
    held: RefCell<HashMap<String, (u64, T)>>,
    /// The generation each item is being read for.
    loading: RefCell<HashMap<String, u64>>,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self { held: RefCell::default(), loading: RefCell::default() }
    }
}

impl<T: Clone> Cache<T> {
    /// The last value read for `item`, however old.
    fn get(&self, item: &str) -> Option<T> {
        self.held.borrow().get(item).map(|(_, value)| value.clone())
    }

    /// Whether `item` has to be read for `generation`. If so, it counts as
    /// being read until [`Cache::loaded`].
    fn start(&self, item: &str, generation: u64) -> bool {
        if self.held.borrow().get(item).is_some_and(|(held, _)| *held >= generation) {
            return false;
        }
        self.loading.borrow_mut().insert(item.to_string(), generation) != Some(generation)
    }

    /// The read started for `generation` ended, with a value unless it failed.
    fn loaded(&self, item: &str, generation: u64, value: Option<T>) {
        let mut loading = self.loading.borrow_mut();
        if loading.get(item) == Some(&generation) {
            loading.remove(item);
        }
        let Some(value) = value else { return };
        let mut held = self.held.borrow_mut();
        if held.get(item).is_none_or(|(held, _)| *held <= generation) {
            held.insert(item.to_string(), (generation, value));
        }
    }

    fn clear(&self) {
        self.held.borrow_mut().clear();
        self.loading.borrow_mut().clear();
    }
}

pub(super) struct Extras {
    store: Option<Rc<dyn InspectorStore>>,
    tasks: zgx_desktop::TaskSpawner,
    pub taxonomy: Signal<Rc<Taxonomy>>,
    details: Cache<Detail>,
    scopes: Cache<Scope>,
    /// Counts refreshes: what was read before the last one is old.
    generation: Cell<u64>,
    /// Whether the picker lists the obligations that are already current.
    pub show_current: Signal<bool>,
    /// Bumped when something the sections show was loaded.
    pub version: Signal<u64>,
    /// The item whose tags are being edited, and the words.
    pub editing_tags: Signal<Option<String>>,
    pub tags_text: Signal<String>,
    /// The item a link is being made from, and the form's three fields.
    pub linking: Signal<Option<String>>,
    pub link_label: Signal<String>,
    pub link_reverse: Signal<String>,
    pub link_targets: Signal<String>,
    pub link_blocks: Signal<bool>,
    /// The tag whose description is being edited, and the words.
    pub describing: Signal<Option<String>>,
    pub description_text: Signal<String>,
    pub error: Signal<String>,
}

impl Extras {
    pub fn new(runtime: &Runtime, tasks: zgx_desktop::TaskSpawner, store: Option<Rc<dyn InspectorStore>>) -> Rc<Self> {
        let extras = Rc::new(Self {
            store,
            tasks,
            taxonomy: runtime.signal(Rc::new(Taxonomy::default())),
            details: Cache::default(),
            scopes: Cache::default(),
            generation: Cell::new(0),
            show_current: runtime.signal(false),
            version: runtime.signal(0),
            editing_tags: runtime.signal(None),
            tags_text: runtime.signal(String::new()),
            linking: runtime.signal(None),
            link_label: runtime.signal(String::new()),
            link_reverse: runtime.signal(String::new()),
            link_targets: runtime.signal(String::new()),
            link_blocks: runtime.signal(false),
            describing: runtime.signal(None),
            description_text: runtime.signal(String::new()),
            error: runtime.signal(String::new()),
        });
        extras.refresh();
        extras
    }

    fn bump(&self) {
        self.version.update(|v| *v += 1);
    }

    /// Read the taxonomy again and mark every loaded history old (the data
    /// changed). A failure is shown.
    pub fn refresh(self: &Rc<Self>) {
        let Some(store) = self.store.clone() else { return };
        self.generation.set(self.generation.get() + 1);
        let job = store.taxonomy();
        let me = self.clone();
        self.tasks.spawn(async move {
            match job.await {
                Ok(taxonomy) => {
                    me.taxonomy.update(|held| *held = Rc::new(taxonomy));
                    if me.error.with(|e| e.starts_with(LOAD_FAILED)) {
                        me.error.set(String::new());
                    }
                }
                Err(error) => {
                    me.error.set(format!("{LOAD_FAILED}{error}"));
                }
            }
            me.bump();
        });
    }

    /// The item's loaded history, asking for it the first time and again after
    /// a refresh.
    pub fn detail(self: &Rc<Self>, item: &str) -> Option<Detail> {
        let generation = self.generation.get();
        if let Some(store) = self.store.clone()
            && self.details.start(item, generation)
        {
            let job = store.detail(item);
            let me = self.clone();
            let item = item.to_string();
            self.tasks.spawn(async move {
                let read = job.await;
                if let Err(error) = &read {
                    me.error.set(format!("Could not read the history. {error}"));
                }
                me.details.loaded(&item, generation, read.ok());
                me.bump();
            });
        }
        self.details.get(item)
    }

    /// The item's product scope (REQ-PRODUCT-02), asking for it the first time
    /// and again after a refresh. Only nodes have one.
    pub fn scope(self: &Rc<Self>, item: &str) -> Option<Scope> {
        let generation = self.generation.get();
        if let Some(store) = self.store.clone()
            && item.parse::<uuid::Uuid>().is_ok()
            && self.scopes.start(item, generation)
        {
            let job = store.scope(item);
            let me = self.clone();
            let item = item.to_string();
            self.tasks.spawn(async move {
                let read = job.await;
                if let Err(error) = &read {
                    me.error.set(format!("Could not read what this item implements. {error}"));
                }
                me.scopes.loaded(&item, generation, read.ok());
                me.bump();
            });
        }
        self.scopes.get(item)
    }

    /// Smoke checks run inside the event loop, which cannot drain spawned
    /// tasks until they return, so they run the store's (ready) jobs here.
    fn now<T>(job: Job<T>) -> Result<T, String> {
        let mut job = job;
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match job.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(done) => done,
            std::task::Poll::Pending => Err("the smoke store's job did not finish at once".into()),
        }
    }

    /// Load an item's scope now and show it.
    pub fn smoke_load_scope(&self, item: &str) {
        let store = self.store.clone().expect("a store");
        let scope = Self::now(store.scope(item)).expect("the scope loads");
        self.scopes.loaded(item, self.generation.get(), Some(scope));
        self.bump();
    }

    /// Run a choice now; the loaded scopes are dropped, as a refresh does.
    pub fn smoke_implement(&self, op: Op) {
        let store = self.store.clone().expect("a store");
        Self::now(store.implement(op)).expect("the choice is made");
        self.scopes.clear();
    }

    /// Link `from` to `target` by `label` now.
    pub fn smoke_link(&self, from: &str, label: &str, target: &str) {
        let store = self.store.clone().expect("a store");
        let request = LinkRequest { from: from.into(), label: label.into(), define: None, targets: vec![target.into()] };
        Self::now(store.link(request)).expect("the link is made");
        self.scopes.clear();
    }

    /// The loaded scope of an item, without asking for it (smoke checks).
    pub fn scope_for_smoke(&self, item: &str) -> Option<Scope> {
        self.scopes.get(item)
    }

    /// Run a choice, then read everything again. A refusal is shown.
    pub fn implement(self: &Rc<Self>, op: Op, what: &'static str) {
        let Some(store) = self.store.clone() else {
            self.error.set("This data root cannot be written from here.".into());
            return;
        };
        let job = store.implement(op);
        let me = self.clone();
        self.tasks.spawn(async move {
            match job.await {
                Ok(()) => {
                    me.error.set(String::new());
                    me.refresh();
                }
                Err(error) => {
                    me.error.set(format!("Could not {what}. {error}"));
                }
            }
        });
    }

    /// Choose or drop one obligation for a task.
    pub fn toggle_choice(self: &Rc<Self>, task: &str, obligation: &str, chosen: bool) {
        let (Ok(task), Ok(obligation)) = (task.parse(), obligation.parse()) else {
            self.error.set("Only nodes implement obligations.".into());
            return;
        };
        if chosen {
            self.implement(Op::Unchoose { task, obligations: vec![obligation] }, "take this obligation off the task");
        } else {
            self.implement(Op::Choose { task, obligations: vec![obligation], at: now_ms() }, "choose this obligation");
        }
    }

    /// Take the change set of every product the task chooses from. Returns
    /// whether there was a picker to take it from.
    pub fn take_change_set(self: &Rc<Self>, task: &str) -> bool {
        let Some(scope) = self.scopes.get(task) else { return false };
        let Ok(task) = task.parse() else { return false };
        let mut any = false;
        for named in &scope.pickers {
            any = true;
            self.implement(Op::TakeChangeSet { task, product: named.picker.product, at: now_ms() }, "take the change set");
        }
        any
    }

    fn context<R>(self: &Rc<Self>, item: &str, then: impl FnOnce(&inspector::Context<'_>) -> R) -> R {
        let taxonomy = self.taxonomy.get();
        let detail = self.detail(item);
        then(&inspector::Context { taxonomy: &taxonomy, detail: detail.as_ref() })
    }

    /// The facts the inspector shows for `item` now.
    pub fn facts(self: &Rc<Self>, saved: &SavedCollection, item: &Item) -> inspector::Facts {
        let items = saved.items.get();
        self.context(&item.id, |ctx| inspector::facts(item, &items, ctx))
    }

    // ---- tags --------------------------------------------------------

    pub fn edit_tags(&self, item: &Item) {
        self.error.set(String::new());
        self.linking.set(None);
        self.tags_text.set(item.tags.join(", "));
        self.editing_tags.set(Some(item.id.to_string()));
    }

    fn apply_tags(self: &Rc<Self>, saved: &Rc<SavedCollection>, item: &str) {
        let Some(store) = self.store.clone() else {
            self.error.set("This data root cannot be written from here.".into());
            return;
        };
        let new = tags::parse(&self.tags_text.get());
        let job = store.set_tags(item, new.clone());
        let (me, saved, id) = (self.clone(), saved.clone(), item.to_string());
        self.tasks.spawn(async move {
            match job.await {
                Ok(()) => {
                    // Shown once recorded; the data root's own change follows.
                    saved.items.update(|items| {
                        let mut all: Vec<Item> = items.iter().cloned().collect();
                        for held in all.iter_mut().filter(|held| held.id.as_ref() == id) {
                            held.tags = new.clone().into();
                        }
                        *items = all.into();
                    });
                    me.editing_tags.set(None);
                    me.error.set(String::new());
                    me.refresh();
                }
                Err(error) => {
                    me.error.set(format!("Could not save the tags. {error}"));
                }
            }
        });
    }

    pub fn describe(&self, tag: &str) {
        self.error.set(String::new());
        self.editing_tags.set(None);
        self.linking.set(None);
        self.description_text.set(self.taxonomy.get().description(tag));
        self.describing.set(Some(tag.to_string()));
    }

    fn apply_description(self: &Rc<Self>) {
        let Some(tag) = self.describing.get() else { return };
        let Some(store) = self.store.clone() else {
            self.error.set("This data root cannot be written from here.".into());
            return;
        };
        let job = store.describe_tag(&tag, self.description_text.get().trim());
        let me = self.clone();
        self.tasks.spawn(async move {
            match job.await {
                Ok(()) => {
                    me.describing.set(None);
                    me.error.set(String::new());
                    me.refresh();
                }
                Err(error) => {
                    me.error.set(format!("Could not save the description of {tag}. {error}"));
                }
            }
        });
    }

    // ---- relationships -----------------------------------------------

    pub fn start_link(&self, item: &Item) {
        self.error.set(String::new());
        self.editing_tags.set(None);
        self.describing.set(None);
        self.link_label.set(String::new());
        self.link_reverse.set(String::new());
        self.link_targets.set(String::new());
        self.link_blocks.set(false);
        self.linking.set(Some(item.id.to_string()));
    }

    pub(super) fn submit_link(self: &Rc<Self>, saved: &Rc<SavedCollection>, from: &str) {
        let items = saved.items.get();
        let plan = plan_link(
            &self.taxonomy.get(),
            &items,
            from,
            &self.link_label.get(),
            &self.link_reverse.get(),
            self.link_blocks.get(),
            &self.link_targets.get(),
        );
        let request = match plan {
            Ok(request) => request,
            Err(message) => {
                self.error.set(message);
                return;
            }
        };
        let Some(store) = self.store.clone() else {
            self.error.set("This data root cannot be written from here.".into());
            return;
        };
        let job = store.link(request);
        let me = self.clone();
        self.tasks.spawn(async move {
            match job.await {
                Ok(()) => {
                    me.linking.set(None);
                    me.error.set(String::new());
                    me.refresh();
                }
                Err(error) => {
                    me.error.set(error);
                }
            }
        });
    }

    fn unlink(self: &Rc<Self>, link: &str) {
        let Some(store) = self.store.clone() else { return };
        let job = store.unlink(link);
        let me = self.clone();
        self.tasks.spawn(async move {
            match job.await {
                Ok(()) => {
                    me.error.set(String::new());
                    me.refresh();
                }
                Err(error) => {
                    me.error.set(format!("Could not remove the link. {error}"));
                }
            }
        });
    }

    /// Whether the item's tags and links can be written: it is a node, not a
    /// saved outline, and a store is behind the inspector.
    fn editable(&self, item: &Item) -> bool {
        self.store.is_some() && item.kind != "Outline"
    }

    /// Whether a form is open, so typing in the inspector is text, not a key.
    pub fn forms_open(&self) -> bool {
        self.editing_tags.with(Option::is_some) || self.linking.with(Option::is_some) || self.describing.with(Option::is_some)
    }

    /// A key typed in the inspector while no form is open. Returns whether it
    /// was a shortcut: `e` edits the tags, `l` makes a link, `t` takes the change set.
    pub fn shortcut(self: &Rc<Self>, key: &str, item: &Item) -> bool {
        if self.forms_open() || !self.editable(item) {
            return false;
        }
        match key {
            "e" | "E" => self.edit_tags(item),
            "l" | "L" => self.start_link(item),
            // Take the change set of the products this task implements.
            "t" | "T" => return self.take_change_set(item.id.as_ref()),
            _ => return false,
        }
        true
    }
}

const LOAD_FAILED: &str = "Could not read relationships and tags. ";

// ---- pure rules, tested without a window -----------------------------

/// The items a typed list names: each by id or by exact name (any case).
pub(super) fn resolve_targets(items: &[Item], text: &str, from: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split(',').map(str::trim).filter(|word| !word.is_empty()) {
        let found: Vec<&Item> = match items.iter().find(|item| item.id.as_ref() == word) {
            Some(item) => vec![item],
            None => items.iter().filter(|item| item.name.eq_ignore_ascii_case(word)).collect(),
        };
        match found.as_slice() {
            [] => return Err(format!("No item is named {word}. Type part of a name to see matches, or an item's id.")),
            [item] => {
                if item.id.as_ref() == from {
                    return Err("An item cannot be linked to itself.".into());
                }
                if !out.iter().any(|held| held == item.id.as_ref()) {
                    out.push(item.id.to_string());
                }
            }
            many => {
                return Err(format!(
                    "{} items are named {word}; use the id of one: {}.",
                    many.len(),
                    many.iter().map(|item| item.id.as_ref()).collect::<Vec<_>>().join(", ")
                ));
            }
        }
    }
    if out.is_empty() {
        return Err("Name at least one item to link to.".into());
    }
    Ok(out)
}

/// What the form asks for, or why it cannot be asked.
pub(super) fn plan_link(
    taxonomy: &Taxonomy,
    items: &[Item],
    from: &str,
    label: &str,
    reverse: &str,
    blocks: bool,
    targets: &str,
) -> Result<LinkRequest, String> {
    let label = label.trim();
    if label.is_empty() {
        return Err("Name the relationship, such as Exercised by.".into());
    }
    let targets = resolve_targets(items, targets, from)?;
    let define = match taxonomy.links.type_named(label) {
        Some(_) => None,
        None => {
            if reverse.trim().is_empty() {
                return Err(format!(
                    "{label} is a new relationship. Give its reverse label (the same words if it reads the same both ways)."
                ));
            }
            Some(Definition { reverse: reverse.trim().to_string(), blocks })
        }
    };
    Ok(LinkRequest { from: from.to_string(), label: label.to_string(), define, targets })
}

/// `25m`, `2h`, `3d`: how long before `now` something was (the mockup's Activity).
pub(super) fn ago(at_ms: i64, now_ms: i64) -> String {
    let seconds = ((now_ms - at_ms) / 1000).max(0);
    match seconds {
        0..=59 => "now".to_string(),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// When something happened: relative within a week (`25m`, `3d`), then the
/// date (`Nov 2`, with the year when it is not this one).
pub(super) fn when(at_ms: i64, now_ms: i64) -> String {
    if now_ms - at_ms < 7 * 86_400_000 {
        return ago(at_ms, now_ms);
    }
    use chrono::{Datelike, TimeZone};
    let (Some(at), Some(now)) =
        (chrono::Local.timestamp_millis_opt(at_ms).single(), chrono::Local.timestamp_millis_opt(now_ms).single())
    else {
        return ago(at_ms, now_ms);
    };
    at.format(if at.year() == now.year() { "%b %-d" } else { "%b %-d, %Y" }).to_string()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---- views ------------------------------------------------------------

pub(super) fn label(text_: &str) -> View {
    text(text_.to_uppercase()).text_size(10.).font_weight(500).text_color(tok::TEXT_TERTIARY).mt(10.).mb(2.)
}

pub(super) fn pair(name: &str, value: View) -> View {
    row()
        .w_full()
        .gap(8.)
        .items_start()
        .min_h(22.)
        .child(text(name.to_string()).w(96.).shrink_0().text_size(crate::theme::TEXT_SM).text_color(tok::TEXT_SECONDARY))
        .child(value.grow().min_w(0.))
}

fn chip(label: String) -> View {
    text(label).px(6.).h(18.).rounded(4.).bg(tok::HOVER).text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_SECONDARY)
}

fn link_button(id: String, label_: &str, accessible: String) -> View {
    button()
        .id(id)
        .accessible_label(accessible)
        .p(0.)
        .min_h(0.)
        .h(18.)
        .justify_start()
        .bg(rgba(0))
        .hover(|style| style.bg(rgba(0)))
        .child(text(label_.to_string()).text_size(crate::theme::TEXT_SM).text_color(tok::ACCENT))
}

fn field_input(label_: &'static str, value: Signal<String>, id: String, accent: bool) -> View {
    text_input(label_, value)
        .id(id)
        .w_full()
        .h(28.)
        .px(8.)
        .border(1.)
        .border_color(if accent { tok::ACCENT } else { tok::BORDER })
        .rounded(5.)
}

fn error_line(slot: Slot, extras: &Rc<Extras>) -> View {
    let error = extras.error.clone();
    switch_or_none(
        move || error.get(),
        move |message, _| {
            (!message.is_empty()).then(|| {
                text(message)
                    .id(slot.id("inspector-error"))
                    .w_full()
                    .text_wrap(true)
                    .text_size(crate::theme::TEXT_SM)
                    .text_color(tok::DANGER)
            })
        },
    )
}

/// What changes in the sections that follow when the data or what was loaded
/// changes: the version, and which item list is current.
fn stamp(saved: &Rc<SavedCollection>) -> impl FnMut() -> (u64, usize) + use<> {
    let (extras, items) = (saved.extras.clone(), saved.items.clone());
    move || (extras.version.get(), items.with(|items| Rc::as_ptr(items) as *const u8 as usize))
}

/// Fields (not tags), computed from what is loaded now.
pub(super) fn fields(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let (view, extras) = (saved.clone(), saved.extras.clone());
    let mut key = stamp(saved);
    // Whether the cost line shows the models behind its unpriced turns.
    let expanded = saved.runtime.signal(false);
    let tracked = expanded.clone();
    switch(
        move || (key(), tracked.get()),
        move |_, _| {
            let facts = extras.facts(&view, &item);
            let mut out = column().w_full().gap(2.);
            for (name, value) in facts.fields.into_iter().filter(|(name, _)| *name != "Tags") {
                let id = slot.id(&format!("field-{}", name.to_lowercase().replace(' ', "-")));
                let shown = text(value).id(id).text_wrap(true).text_size(crate::theme::TEXT_SM);
                if name != "Agent cost" || facts.unpriced.is_empty() {
                    out = out.child(pair(name, shown));
                    continue;
                }
                // One line: `$17.17 + 24 unpriced`, opening to the models.
                let toggle = expanded.clone();
                let open = expanded.get();
                let mut value = column().w_full().gap(2.).child(
                    row().w_full().gap(8.).items_center().child(shown).child(
                        link_button(
                            slot.id("field-agent-cost-toggle"),
                            if open { "Hide" } else { "Details" },
                            "Show the models with unpriced turns".to_string(),
                        )
                        .on_click(move || {
                            toggle.update(|open| *open = !*open);
                        }),
                    ),
                );
                if open {
                    for (n, line) in facts.unpriced.iter().enumerate() {
                        value = value.child(
                            text(line.clone())
                                .id(slot.id(&format!("field-unpriced-{n}")))
                                .text_wrap(true)
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY),
                        );
                    }
                }
                out = out.child(pair(name, value));
            }
            out
        },
    )
}

/// The Tags row: chips and Edit, or the editor with its preview.
pub(super) fn tags_section(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let extras = saved.extras.clone();
    let editing = extras.editing_tags.clone();
    let item_id = item.id.to_string();
    let (view, ex, current) = (saved.clone(), extras.clone(), item.clone());
    let key_view = saved.clone();
    switch(
        move || (editing.get().as_deref() == Some(item_id.as_str()), key_view.items.with(|items| {
            items.iter().find(|held| held.id == current.id).map(|held| held.tags.join(", ")).unwrap_or_default()
        })),
        move |(open, tags_now), _| {
            let id = item.id.to_string();
            if !open {
                let mut chips = row().flex_wrap().gap(4.).items_center();
                for tag in tags_now.split(", ").filter(|tag| !tag.is_empty()) {
                    chips = chips.child(chip(tag.to_string()));
                }
                let (start, now) = (ex.clone(), item.clone());
                if ex.editable(&item) {
                    chips = chips.child(
                        link_button(slot.id("tags-edit"), "Edit", "Edit tags (E)".into()).on_click(move || start.edit_tags(&now)),
                    );
                }
                let shown: Vec<String> = tags_now.split(", ").filter(|tag| !tag.is_empty()).map(str::to_string).collect();
                return column().w_full().gap(2.).child(pair("Tags", chips)).child(descriptions(slot, &ex, &item, shown));
            }
            tag_editor(slot, &view, &ex, &item, &id)
        },
    )
}

/// What a tagged task's tags changed since it last checked them, and what the
/// last check answered (REQ-TAG-01, "tag changes reach tagged items at once"):
/// the change is already read live; this says whether the task has looked at
/// it, and what the small check on it decided. Nothing for an item with no
/// pending change and no check.
pub(super) fn tag_check_section(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let (view, extras) = (saved.clone(), saved.extras.clone());
    let mut key = stamp(saved);
    switch(
        move || key(),
        move |_, _| {
            let mut body = column().w_full().gap(2.);
            let Some(check) = extras.facts(&view, &item).tag_check else { return body };
            body = body.child(label("Tag check"));
            let now = now_ms();
            let note = |id: String, words: String, color| {
                text(words).id(id).selectable(true).w_full().text_wrap(true).text_size(crate::theme::TEXT_SM).text_color(color)
            };
            if check.pending.is_empty() {
                body = body.child(note(slot.id("tag-check-state"), "Up to date with its tags.".into(), tok::TEXT_TERTIARY));
            } else {
                body = body.child(note(
                    slot.id("tag-check-state"),
                    "A tag changed since this task last checked. The change is already in effect for it; the check decides whether it must act.".into(),
                    tok::WARNING,
                ));
                for (n, change) in check.pending.iter().enumerate() {
                    body = body.child(note(slot.id(&format!("tag-check-pending-{n}")), change.clone(), tok::TEXT_SECONDARY));
                }
            }
            if let Some(last) = check.last {
                let color = if last.failed { tok::DANGER } else { tok::TEXT_SECONDARY };
                body = body.child(
                    row()
                        .id(slot.id("tag-check-last"))
                        .w_full()
                        .gap(8.)
                        .child(text(format!("Last check: {}", last.headline)).grow().min_w(0.).text_wrap(true).text_size(crate::theme::TEXT_SM).text_color(color))
                        .child(text(when(last.at_ms, now)).shrink_0().text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_TERTIARY)),
                );
                if !last.reason.trim().is_empty() {
                    body = body.child(note(slot.id("tag-check-reason"), last.reason, tok::TEXT_TERTIARY));
                }
            }
            body
        },
    )
}

/// Under the chips, each tag's description (its scope), with Describe, or
/// the editor for the one being described.
fn descriptions(slot: Slot, extras: &Rc<Extras>, item: &Item, tags_: Vec<String>) -> View {
    let (describing, taxonomy) = (extras.describing.clone(), extras.taxonomy.clone());
    let (ex, editable) = (extras.clone(), extras.editable(item));
    switch(
        move || (describing.get(), taxonomy.with(|t| t.tags.clone())),
        move |(open, _), _| {
            let known = ex.taxonomy.get();
            let mut out = column().w_full().gap(2.);
            for (n, tag) in tags_.iter().enumerate() {
                if open.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(tag)) {
                    out = out.child(description_editor(slot, &ex, tag));
                    continue;
                }
                let words = known.description(tag);
                let mut line = row().w_full().gap(6.).items_start().child(
                    text(if words.trim().is_empty() { "No description".to_string() } else { words })
                        .id(slot.id(&format!("tag-description-{n}")))
                        .grow()
                        .min_w(0.)
                        .text_wrap(true)
                        .text_size(crate::theme::TEXT_XS)
                        .text_color(tok::TEXT_TERTIARY),
                );
                if editable {
                    let (start, name) = (ex.clone(), tag.clone());
                    line = line.child(
                        link_button(slot.id(&format!("tag-describe-{n}")), "Describe", format!("Describe the tag {tag}"))
                            .on_click(move || start.describe(&name)),
                    );
                }
                out = out.child(pair(tag, line));
            }
            out
        },
    )
}

fn description_editor(slot: Slot, extras: &Rc<Extras>, tag: &str) -> View {
    let (apply, cancel, keys) = (extras.clone(), extras.clone(), extras.clone());
    column()
        .id(slot.id("tag-description-editor"))
        .w_full()
        .gap(4.)
        .on_event(move |event| {
            if event.phase == EventPhase::Bubble {
                return;
            }
            let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
            if modifiers.meta || modifiers.control || modifiers.alt {
                return;
            }
            match key {
                Key::Enter => keys.apply_description(),
                Key::Escape => {
                    keys.describing.set(None);
                    keys.error.set(String::new());
                }
                _ => return,
            }
            event.prevent_default();
        })
        .child(label(&format!("Describe {tag}")))
        .child(
            text_input("What this tag stands for, settled for every task that carries it", extras.description_text.clone())
                .id(slot.id("tag-description-input"))
                .w_full()
                .h(28.)
                .px(8.)
                .border(1.)
                .border_color(tok::ACCENT)
                .rounded(5.)
                .on_mount(|node| {
                    node.focus();
                }),
        )
        .child(error_line(slot, extras))
        .child(
            row()
                .gap(6.)
                .child(control("Save").id(slot.id("tag-description-save")).on_click(move || apply.apply_description()))
                .child(control("Cancel").id(slot.id("tag-description-cancel")).on_click(move || {
                    cancel.describing.set(None);
                    cancel.error.set(String::new());
                })),
        )
}

fn tag_editor(slot: Slot, saved: &Rc<SavedCollection>, extras: &Rc<Extras>, item: &Item, id: &str) -> View {
    let preview = {
        let (key_saved, key_extras, text_, id) = (saved.clone(), extras.clone(), extras.tags_text.clone(), id.to_string());
        switch(
            move || (text_.get(), key_extras.taxonomy.get().effects.len(), key_saved.items.with(|i| i.len())),
            {
                let (saved, extras, id) = (saved.clone(), extras.clone(), id.clone());
                move |(typed, _, _): (String, usize, usize), _| {
                    let items = saved.items.get();
                    let effects = extras.taxonomy.get().effects.clone();
                    let changes = tags::preview(&items, &effects, &[(id.as_str().into(), tags::parse(&typed))]);
                    let mut out = column().w_full().gap(2.);
                    if changes.is_empty() {
                        return out.child(
                            text("These tags change no obligations.")
                                .id(slot.id("tags-preview-none"))
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY),
                        );
                    }
                    for (n, change) in changes.iter().flat_map(|c| c.changes.iter().map(move |ch| (c, ch))).enumerate() {
                        let (item_change, change) = change;
                        out = out.child(
                            text(format!(
                                "{} {}  {}  (tag {})",
                                if change.added { "Adds" } else { "Removes" },
                                change.text,
                                change.id,
                                change.tag
                            ))
                            .id(slot.id(&format!("tags-preview-{n}")))
                            .w_full()
                            .text_wrap(true)
                            .text_size(crate::theme::TEXT_SM)
                            .text_color(if change.added { tok::TEXT_PRIMARY } else { tok::TEXT_SECONDARY }),
                        );
                        if !item_change.reaches.is_empty() && n == 0 {
                            out = out.child(
                                text(format!(
                                    "Reaches {} task{} that exercise it.",
                                    item_change.reaches.len(),
                                    if item_change.reaches.len() == 1 { "" } else { "s" }
                                ))
                                .id(slot.id("tags-preview-reaches"))
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY),
                            );
                        }
                    }
                    out
                }
            },
        )
    };
    let (apply, cancel, keys) = (extras.clone(), extras.clone(), extras.clone());
    let (apply_saved, keys_saved) = (saved.clone(), saved.clone());
    let (apply_id, keys_id) = (id.to_string(), id.to_string());
    let _ = item;
    column()
        .id(slot.id("tags-editor"))
        .w_full()
        .gap(4.)
        .on_event(move |event| {
            if event.phase == EventPhase::Bubble {
                return;
            }
            let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
            if modifiers.meta || modifiers.control || modifiers.alt {
                return;
            }
            match key {
                Key::Enter => keys.apply_tags(&keys_saved, &keys_id),
                Key::Escape => {
                    keys.editing_tags.set(None);
                    keys.error.set(String::new());
                }
                _ => return,
            }
            event.prevent_default();
        })
        .child(label("Tags"))
        .child(
            text_input("Tags, separated by commas", extras.tags_text.clone())
                .id(slot.id("tags-input"))
                .w_full()
                .h(28.)
                .px(8.)
                .border(1.)
                .border_color(tok::ACCENT)
                .rounded(5.)
                .on_mount(|node| {
                    node.focus();
                }),
        )
        .child(preview)
        .child(error_line(slot, extras))
        .child(
            row()
                .gap(6.)
                .child(control("Apply").id(slot.id("tags-apply")).on_click(move || apply.apply_tags(&apply_saved, &apply_id)))
                .child(control("Cancel").id(slot.id("tags-cancel")).on_click(move || {
                    cancel.editing_tags.set(None);
                    cancel.error.set(String::new());
                })),
        )
}

/// The relationships (both directions), each followable.
pub(super) fn links_section(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let (reveal, id) = (saved.clone(), item.id.to_string());
    column()
        .w_full()
        .id(slot.id("links-section"))
        .on_mount(move |node| {
            // Undoing a link change opens the source item here: scroll to it.
            if reveal.reveal_links.borrow().as_deref() == Some(id.as_str()) {
                reveal.reveal_links.borrow_mut().take();
                let later = node.clone();
                node.after_layout(move || {
                    later.scroll_into_view(zgx::compose::ScrollIntoView { block: zgx::compose::RowAlign::Start, ..Default::default() });
                });
            }
        })
        .child(links_rows(slot, saved, item))
}

fn links_rows(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let (view, extras) = (saved.clone(), saved.extras.clone());
    let mut key = stamp(saved);
    switch(
        move || key(),
        move |_, _| {
            let facts = extras.facts(&view, &item);
            let mut out = column().w_full().gap(2.);
            if let Some(held) = &facts.held {
                out = out.child(
                    column()
                        .id(slot.id("held"))
                        .w_full()
                        .gap(2.)
                        .child(
                            text(format!("Held at {}", held.transition))
                                .id(slot.id("held-transition"))
                                .text_size(crate::theme::TEXT_SM)
                                .text_color(tok::WARNING),
                        )
                        .children(held.reasons.iter().enumerate().map(|(n, reason)| {
                            text(reason.clone())
                                .id(slot.id(&format!("held-{n}")))
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_SECONDARY)
                        }))
                        .child(
                            text(held.rule.clone())
                                .id(slot.id("held-rule"))
                                .text_size(crate::theme::TEXT_XS)
                                .text_color(tok::TEXT_TERTIARY),
                        ),
                );
            }
            let mut previous = String::new();
            for link in facts.links {
                let shown = if link.label == previous { "" } else { link.label.as_str() };
                previous = link.label.clone();
                let open = view.clone();
                let target = link.target.clone();
                let mut line = row().w_full().gap(6.).items_center().child(
                    link_button(
                        slot.id(&format!("link-{}", link.target)),
                        &link.name,
                        format!("{} {}", link.label, link.name),
                    )
                    .on_click(move || open.open_link(slot, &target)),
                );
                if let Some(blocking) = &link.blocking {
                    line = line.child(
                        text(blocking.clone())
                            .id(slot.id(&format!("link-{}-blocking", link.target)))
                            .text_size(crate::theme::TEXT_XS)
                            .text_color(tok::TEXT_TERTIARY),
                    );
                }
                if link.by_agent {
                    line = line.child(text("by an agent").text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_TERTIARY));
                }
                if let Some(stored) = link.stored.clone() {
                    let remove = extras.clone();
                    line = line.child(
                        button()
                            .id(slot.id(&format!("unlink-{stored}")))
                            .accessible_label(format!("Remove the link {} {}", link.label, link.name))
                            .p(0.)
                            .h(18.)
                            .px(4.)
                            .bg(rgba(0))
                            .hover(|style| style.bg(tok::HOVER))
                            .child(text("Remove").text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_TERTIARY))
                            .on_click(move || remove.unlink(&stored)),
                    );
                }
                out = out.child(pair(shown, line));
            }
            out
        },
    )
}

/// `Link…` and the form behind it: the relationship (an existing type, or a
/// new one with its reverse label), and the items to link to.
pub(super) fn link_section(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let extras = saved.extras.clone();
    let linking = extras.linking.clone();
    let from = item.id.to_string();
    let (view, ex) = (saved.clone(), extras.clone());
    switch(
        move || linking.get().as_deref() == Some(from.as_str()),
        move |open, _| {
            if !open {
                if !ex.editable(&item) {
                    return column().w_full();
                }
                let start = ex.clone();
                let target = item.clone();
                return pair(
                    "",
                    link_button(slot.id("link-start"), "Link…", "Link to other items (L)".into()).on_click(move || start.start_link(&target)),
                );
            }
            link_form(slot, &view, &ex, &item)
        },
    )
}

#[derive(Clone, PartialEq)]
enum Reading {
    Empty,
    Known(String),
    New,
}

fn link_form(slot: Slot, saved: &Rc<SavedCollection>, extras: &Rc<Extras>, item: &Item) -> View {
    let from = item.id.to_string();
    let status = {
        let (extras, label_text) = (extras.clone(), extras.link_label.clone());
        let (extras_for_key, label_for_key) = (extras.clone(), label_text.clone());
        switch(
            move || {
                let typed = label_for_key.get();
                let taxonomy = extras_for_key.taxonomy.get();
                match (typed.trim().is_empty(), taxonomy.links.type_named(&typed)) {
                    (true, _) => Reading::Empty,
                    (false, Some((kind, End::From))) => Reading::Known(format!("{} / {}", kind.name, kind.reverse_name)),
                    (false, Some((kind, End::To))) => Reading::Known(format!("{} / {}", kind.reverse_name, kind.name)),
                    (false, None) => Reading::New,
                }
            },
            {
                let extras = extras.clone();
                move |reading, _| match reading {
                    Reading::Empty => text(format!(
                        "Existing: {}",
                        extras.taxonomy.get().links.types.iter().map(|t| t.name.clone()).collect::<Vec<_>>().join(", ")
                    ))
                    .id(slot.id("link-types"))
                    .w_full()
                    .text_wrap(true)
                    .text_size(crate::theme::TEXT_XS)
                    .text_color(tok::TEXT_TERTIARY),
                    Reading::Known(both) => text(both)
                        .id(slot.id("link-known"))
                        .text_size(crate::theme::TEXT_XS)
                        .text_color(tok::TEXT_TERTIARY),
                    Reading::New => {
                        let blocks = extras.link_blocks.clone();
                        let toggle = blocks.clone();
                        column()
                            .w_full()
                            .gap(4.)
                            .child(
                                text("A new relationship. What does the other item call it?")
                                    .id(slot.id("link-new"))
                                    .text_size(crate::theme::TEXT_XS)
                                    .text_color(tok::TEXT_TERTIARY),
                            )
                            .child(field_input("Reverse label", extras.link_reverse.clone(), slot.id("link-reverse"), false))
                            .child(
                                control("")
                                    .id(slot.id("link-blocks"))
                                    .accessible_label("Blocks until the targets are done")
                                    .child(switch(
                                        move || blocks.get(),
                                        |on, _| {
                                            text(if on { "Blocks until the targets are done: on" } else { "Blocks until the targets are done: off" })
                                                .text_size(crate::theme::TEXT_SM)
                                        },
                                    ))
                                    .on_click(move || {
                                        toggle.update(|on| *on = !*on);
                                    }),
                            )
                    }
                }
            },
        )
    };
    let matches = {
        let (saved, typed) = (saved.clone(), extras.link_targets.clone());
        let (saved_key, typed_key) = (saved.clone(), typed.clone());
        let me = item.id.to_string();
        let extras = extras.clone();
        switch(
            move || (typed_key.get(), saved_key.items.with(|i| i.len())),
            move |(typed, _), _| {
                let word = typed.rsplit(',').next().unwrap_or("").trim().to_lowercase();
                let mut out = row().flex_wrap().gap(4.);
                if word.is_empty() {
                    return out;
                }
                let items = saved.items.get();
                for found in items.iter().filter(|held| held.id.as_ref() != me && held.name.to_lowercase().contains(&word)).take(5) {
                    let (pick, name, typed_now) = (extras.clone(), found.name.to_string(), typed.clone());
                    out = out.child(
                        button()
                            .id(slot.id(&format!("link-pick-{}", found.id)))
                            .accessible_label(format!("Link to {}", found.name))
                            .h(20.)
                            .px(6.)
                            .rounded(4.)
                            .bg(tok::HOVER)
                            .child(text(found.name.to_string()).text_size(crate::theme::TEXT_XS))
                            .on_click(move || {
                                let kept: Vec<&str> = typed_now.split(',').map(str::trim).collect();
                                let mut kept: Vec<String> = kept[..kept.len() - 1].iter().map(|s| s.to_string()).collect();
                                kept.push(name.clone());
                                pick.link_targets.set(kept.join(", "));
                            }),
                    );
                }
                out
            },
        )
    };
    let (submit, cancel, keys) = (extras.clone(), extras.clone(), extras.clone());
    let (submit_saved, keys_saved) = (saved.clone(), saved.clone());
    let (submit_from, keys_from) = (from.clone(), from);
    column()
        .id(slot.id("link-form"))
        .w_full()
        .gap(4.)
        .on_event(move |event| {
            if event.phase == EventPhase::Bubble {
                return;
            }
            let InputEvent::KeyDown { key, modifiers, .. } = &event.event else { return };
            if modifiers.meta || modifiers.control || modifiers.alt {
                return;
            }
            match key {
                Key::Enter => keys.submit_link(&keys_saved, &keys_from),
                Key::Escape => {
                    keys.linking.set(None);
                    keys.error.set(String::new());
                }
                _ => return,
            }
            event.prevent_default();
        })
        .child(label("Link"))
        .child(
            field_input("Relationship, such as Exercised by", extras.link_label.clone(), slot.id("link-label"), true)
                .on_mount(|node| {
                    node.focus();
                }),
        )
        .child(status)
        .child(field_input("Link to: item names or ids, separated by commas", extras.link_targets.clone(), slot.id("link-targets"), false))
        .child(matches)
        .child(error_line(slot, extras))
        .child(
            row()
                .gap(6.)
                .child(control("Link").id(slot.id("link-apply")).on_click(move || submit.submit_link(&submit_saved, &submit_from)))
                .child(control("Cancel").id(slot.id("link-cancel")).on_click(move || {
                    cancel.linking.set(None);
                    cancel.error.set(String::new());
                })),
        )
}

pub(super) fn obligations_section(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let (view, extras) = (saved.clone(), saved.extras.clone());
    let mut key = stamp(saved);
    switch(
        move || key(),
        move |_, _| {
            let facts = extras.facts(&view, &item);
            let mut body = column().w_full().gap(2.);
            if facts.obligations.is_empty() {
                return body;
            }
            body = body.child(label("Effective obligations"));
            for obligation in facts.obligations {
                let mut sources = row().flex_wrap().gap(4.);
                for source in &obligation.sources {
                    sources = sources.child(chip(source.clone()));
                }
                body = body.child(
                    row()
                        .w_full()
                        .gap(8.)
                        .py(3.)
                        .items_start()
                        .child(div().pt(2.).text_color(tok::TEXT_TERTIARY).child(crate::icons::icon("shield-check", 13.)))
                        .child(
                            column()
                                .grow()
                                .min_w(0.)
                                .gap(3.)
                                .child(crate::markdown::view(
                                    &obligation.text,
                                    &slot.id(&format!("obligation-{}", obligation.id)),
                                    crate::theme::TEXT_SM,
                                    400,
                                ))
                                // The id is a reference, not part of the sentence.
                                .child(
                                    sources.items_center().child(
                                        text(obligation.id.clone())
                                            .id(slot.id(&format!("obligation-{}-id", obligation.id)))
                                            .selectable(true)
                                            .font_family("Geist Mono")
                                            .text_size(10.)
                                            .text_color(tok::TEXT_TERTIARY),
                                    ),
                                ),
                        ),
                );
            }
            body
        },
    )
}

/// Where one product obligation stands, as a short phrase.
pub(super) fn standing_text(obligation: &product::ProductObligation) -> String {
    match (obligation.state, obligation.verified_revision) {
        (State::NotImplemented, _) => "Not implemented".to_string(),
        (State::Changed, verified) => format!("Changed since r{} (now r{})", verified.unwrap_or(1), obligation.current_revision),
        (State::Current, verified) => format!("Current at r{}", verified.unwrap_or(obligation.current_revision)),
    }
}

const GROUPS: [(State, &str); 3] = [(State::NotImplemented, "Not implemented"), (State::Changed, "Changed"), (State::Current, "Current")];

fn difference_view(slot: Slot, key: &str, segments: &[product::Segment]) -> View {
    let mut line = row().id(slot.id(&format!("implements-diff-{key}"))).w_full().flex_wrap().gap(3.).items_start();
    for segment in segments {
        let (shown, color) = match segment.change {
            Change::Same => (segment.text.clone(), tok::TEXT_TERTIARY),
            Change::Removed => (format!("\u{2212}{}", segment.text), tok::DANGER),
            Change::Added => (format!("+{}", segment.text), tok::SUCCESS),
        };
        line = line.child(text(shown).text_size(crate::theme::TEXT_XS).text_color(color));
    }
    line
}

fn short(id: &uuid::Uuid) -> String {
    id.simple().to_string()[..8].to_string()
}

/// REQ-PRODUCT-02 in the inspector. A product definition: each obligation with
/// where it stands and which open task has it, and what no open task has
/// chosen. A task: the picker of what it implements (Not implemented, Changed
/// with the difference since the verified revision, Current collapsed), each
/// row a button that chooses or drops it, and Take the change set (T).
pub(super) fn product_section(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let extras = saved.extras.clone();
    let mut key = stamp(saved);
    let current = extras.show_current.clone();
    switch(
        move || (key(), current.get()),
        move |_, _| {
            let mut body = column().w_full().gap(2.);
            let Some(scope) = extras.scope(&item.id) else { return body };
            let editable = extras.editable(&item);
            if let Some(product) = &scope.product
                && !product.obligations.is_empty()
            {
                body = body.child(label("Obligations and the work that implements them"));
                for obligation in &product.obligations {
                    let id = short(&obligation.id);
                    let mut sources = row().flex_wrap().gap(4.).child(chip(standing_text(obligation)));
                    for task in &obligation.chosen_by {
                        let name = scope.tasks.get(&task.to_string()).cloned().unwrap_or_else(|| task.to_string());
                        sources = sources.child(chip(format!("Chosen by {name}")));
                    }
                    if product.unclaimed.contains(&obligation.id) {
                        sources = sources.child(chip("No open task has chosen it".to_string()));
                    }
                    body = body.child(
                        column()
                            .id(slot.id(&format!("product-obligation-{id}")))
                            .w_full()
                            .gap(3.)
                            .py(3.)
                            .child(crate::markdown::view(&obligation.body, &slot.id(&format!("product-obligation-{id}-body")), crate::theme::TEXT_SM, 400))
                            .child(sources),
                    );
                }
                let open = product.unclaimed.len();
                body = body.child(
                    text(if open == 0 {
                        "Every obligation that needs work is chosen by an open task.".to_string()
                    } else {
                        format!("{open} not implemented or changed, and chosen by no open task.")
                    })
                    .id(slot.id("product-unclaimed"))
                    .text_size(crate::theme::TEXT_XS)
                    .text_color(tok::TEXT_TERTIARY),
                );
            }
            for named in &scope.pickers {
                let task = item.id.to_string();
                let product_key = short(&named.picker.product);
                body = body.child(label(&format!("Implements {}", named.name)));
                let shown_current = extras.show_current.clone();
                let needs_work = named.picker.rows.iter().any(|r| r.obligation.state.needs_work() && !r.chosen);
                if editable {
                    let (take, task_for_take) = (extras.clone(), task.clone());
                    body = body.child(
                        row()
                            .w_full()
                            .gap(6.)
                            .items_center()
                            .child(
                                control("Take the change set")
                                    .id(slot.id(&format!("implements-take-{product_key}")))
                                    .accessible_label(format!("Take the change set of {} (T)", named.name))
                                    .on_click(move || {
                                        take.take_change_set(&task_for_take);
                                    }),
                            )
                            .child(
                                text(if needs_work { "Chooses every not implemented and changed obligation." } else { "Nothing new or changed to take." })
                                    .text_size(crate::theme::TEXT_XS)
                                    .text_color(tok::TEXT_TERTIARY),
                            ),
                    );
                }
                let reveal = shown_current.get();
                for (state, title) in GROUPS {
                    let rows: Vec<&product::PickerRow> = named.picker.rows.iter().filter(|r| r.obligation.state == state).collect();
                    if rows.is_empty() {
                        continue;
                    }
                    if state == State::Current && !reveal {
                        let toggle = shown_current.clone();
                        body = body.child(
                            link_button(
                                slot.id(&format!("implements-current-{product_key}")),
                                &format!("Current ({}), show", rows.len()),
                                format!("Show the {} obligations that are already current, to choose one for rework", rows.len()),
                            )
                            .on_click(move || {
                                toggle.set(true);
                            }),
                        );
                        continue;
                    }
                    let mut heading = row().w_full().gap(8.).items_center().child(
                        text(format!("{title} ({})", rows.len()))
                            .id(slot.id(&format!("implements-group-{}-{product_key}", state.label().replace(' ', "-"))))
                            .text_size(crate::theme::TEXT_XS)
                            .font_weight(500)
                            .text_color(tok::TEXT_SECONDARY),
                    );
                    if state == State::Current {
                        let toggle = shown_current.clone();
                        heading = heading.child(
                            link_button(slot.id(&format!("implements-current-hide-{product_key}")), "Hide", "Collapse the current obligations".into())
                                .on_click(move || {
                                    toggle.set(false);
                                }),
                        );
                    }
                    body = body.child(heading.mt(4.));
                    for picked in rows {
                        let id = short(&picked.obligation.id);
                        let chosen = picked.chosen;
                        let (pick, task_id, obligation_id) = (extras.clone(), task.clone(), picked.obligation.id.to_string());
                        let mark = if chosen {
                            div().pt(1.).text_color(tok::ACCENT).child(crate::icons::icon("check-circle", 14.))
                        } else {
                            div().mt(2.).w(12.).h(12.).shrink_0().rounded(6.).border(1.).border_color(tok::BORDER_STRONG)
                        };
                        let mut text_column = column().grow().min_w(0.).gap(3.).child(
                            crate::markdown::static_view(&picked.obligation.body, &slot.id(&format!("implements-body-{id}")), crate::theme::TEXT_SM, 400),
                        );
                        let mut notes = row().flex_wrap().gap(4.).child(chip(standing_text(&picked.obligation)));
                        if let Some(at) = picked.chosen_revision {
                            notes = notes.child(chip(if at == picked.obligation.current_revision {
                                format!("Chosen at r{at}")
                            } else {
                                format!("Chosen at r{at}, now r{}", picked.obligation.current_revision)
                            }));
                        }
                        for other in picked.obligation.chosen_by.iter().filter(|t| t.to_string() != task) {
                            let name = scope.tasks.get(&other.to_string()).cloned().unwrap_or_else(|| other.to_string());
                            notes = notes.child(chip(format!("Also chosen by {name}")));
                        }
                        text_column = text_column.child(notes);
                        if state == State::Changed && !picked.difference.is_empty() {
                            text_column = text_column.child(difference_view(slot, &id, &picked.difference));
                        }
                        let mut row_button = button()
                            .id(slot.id(&format!("implements-row-{id}")))
                            .accessible_label(format!(
                                "{}. {}. {}",
                                picked.obligation.body,
                                standing_text(&picked.obligation),
                                if chosen { "Chosen. Press to take it off this task" } else { "Not chosen. Press to choose it" }
                            ))
                            .w_full()
                            .p(4.)
                            .rounded(4.)
                            .gap(8.)
                            .items_start()
                            .justify_start()
                            .bg(rgba(0))
                            .hover(|style| style.bg(tok::HOVER))
                            .child(mark)
                            .child(text_column);
                        if editable {
                            row_button = row_button.on_click(move || pick.toggle_choice(&task_id, &obligation_id, chosen));
                        }
                        body = body.child(row_button);
                    }
                }
            }
            if scope.pickers.is_empty() && scope.product.is_none() && editable && item.kind == "Task" {
                body = body.child(
                    text("Link this task to a product definition (L) to choose what it implements.")
                        .id(slot.id("implements-hint"))
                        .w_full()
                        .text_wrap(true)
                        .text_size(crate::theme::TEXT_XS)
                        .text_color(tok::TEXT_TERTIARY),
                );
            }
            body
        },
    )
}

/// The item's own changes over time, newest first.
/// The id of the Activity collection the inspector's Activity section opens
/// (shipped in `defaults/collections.json`; the user's to change or delete).
pub(super) const ACTIVITY_COLLECTION: &str = "activity";

/// The chips of the Activity collection narrowed to one item: its own query,
/// and `Text contains <id>` (an Edit's and an Event's id holds its item's).
/// None of it is made up here: a data root without the collection is told so.
pub(super) fn activity_chips(configs: &tod_core::collection::model::Configs, item: &str) -> Result<Vec<tod_core::collection::model::Chip>, String> {
    use tod_core::collection::model::{Chip, Field, Operator};
    let activity = configs.get(ACTIVITY_COLLECTION).ok_or_else(|| {
        format!("This data root has no Activity collection (id {ACTIVITY_COLLECTION}), so there is nothing to show this item's activity in.")
    })?;
    let mut chips = activity.chips.clone();
    chips.push(Chip::Filter { field: Field::Text, operator: Operator::Contains, value: item.to_string() });
    Ok(chips)
}

pub(super) fn activity_section(slot: Slot, saved: &Rc<SavedCollection>, item: Item) -> View {
    let (view, extras) = (saved.clone(), saved.extras.clone());
    let opener = saved.clone();
    let mut key = stamp(saved);
    switch(
        move || key(),
        move |_, _| {
            let facts = extras.facts(&view, &item);
            let mut body = column().w_full().gap(2.);
            if facts.activity.is_empty() {
                return body;
            }
            let open = opener.clone();
            let id = item.id.to_string();
            body = body.child(
                row()
                    .w_full()
                    .gap(8.)
                    .items_center()
                    .child(label("Activity"))
                    .child(
                        link_button(slot.id("activity-open"), "Show all", "Show this item's activity in the Activity collection (A)".into())
                            .on_click(move || open.open_activity(slot, &id)),
                    ),
            );
            let now = now_ms();
            for (n, (at, what, failed)) in facts.activity.into_iter().enumerate() {
                body = body.child(
                    row()
                        .id(slot.id(&format!("activity-{n}")))
                        .w_full()
                        .gap(8.)
                        .child(
                            text(what)
                                .grow()
                                .min_w(0.)
                                .text_wrap(true)
                                .text_size(crate::theme::TEXT_SM)
                                .text_color(if failed { tok::DANGER } else { tok::TEXT_SECONDARY }),
                        )
                        .child(text(when(at, now)).shrink_0().text_size(crate::theme::TEXT_XS).text_color(tok::TEXT_TERTIARY)),
                );
            }
            body
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collection::model;
    use tod_core::collection::links::{Effect, RelationshipType};

    fn taxonomy() -> Taxonomy {
        Taxonomy {
            tags: vec![],
            links: Links::build(
                vec![RelationshipType {
                    id: uuid::Uuid::new_v4(),
                    name: "Exercised by".into(),
                    reverse_name: "Exercises".into(),
                    effect: Effect::None,
                    from_kinds: vec![],
                    to_kinds: vec![],
                }],
                &[],
            ),
            effects: vec![],
        }
    }

    #[test]
    fn targets_resolve_by_name_or_id_and_refuse_what_is_unclear() {
        let items = model::sample_items();
        let ids = resolve_targets(&items, "task-a, Task C", "parent").unwrap();
        assert_eq!(ids, ["task-a", "task-c"]);
        assert!(resolve_targets(&items, "nothing like it", "x").unwrap_err().contains("No item is named"));
        assert!(resolve_targets(&items, "task-a", "task-a").unwrap_err().contains("itself"));
        assert!(resolve_targets(&items, " , ", "x").unwrap_err().contains("at least one"));
    }

    #[test]
    fn a_known_label_links_either_way_and_an_unknown_one_must_be_defined() {
        let items = model::sample_items();
        let taxonomy = taxonomy();
        let known = plan_link(&taxonomy, &items, "parent", "exercises", "", false, "task-a").unwrap();
        assert_eq!(known.define, None);
        let error = plan_link(&taxonomy, &items, "parent", "Shares interaction with", "", false, "task-a").unwrap_err();
        assert!(error.contains("reverse label"), "{error}");
        let new = plan_link(&taxonomy, &items, "parent", "Shares interaction with", "Shares interaction with", true, "task-a, task-c").unwrap();
        assert_eq!(new.define, Some(Definition { reverse: "Shares interaction with".into(), blocks: true }));
        assert_eq!(new.targets.len(), 2);
    }

    #[test]
    fn ago_reads_as_the_mockup_does() {
        assert_eq!(ago(0, 30_000), "now");
        assert_eq!(ago(0, 25 * 60_000), "25m");
        assert_eq!(ago(0, 2 * 3_600_000 + 5), "2h");
        assert_eq!(ago(0, 3 * 86_400_000), "3d");
    }
}

#[cfg(test)]
mod cache_tests {
    use super::Cache;

    #[test]
    fn a_refresh_keeps_the_old_value_until_the_new_one_is_read() {
        let cache = Cache::<u32>::default();
        assert!(cache.start("a", 1));
        assert!(!cache.start("a", 1), "already being read");
        cache.loaded("a", 1, Some(10));
        assert!(!cache.start("a", 1), "current");
        assert!(cache.start("a", 2), "old after a refresh");
        assert_eq!(cache.get("a"), Some(10));
        cache.loaded("a", 2, Some(20));
        cache.loaded("a", 1, Some(10));
        assert_eq!(cache.get("a"), Some(20), "a late read never replaces a newer one");
    }
}
