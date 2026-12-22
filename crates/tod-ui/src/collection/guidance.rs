//! A task's guidance in the inspector: the skills, files, review lenses and
//! checks its agents are given, each with its reason, and the user's Remove
//! and Add (`tod_core::guidance_view`).

use super::{SavedCollection, Slot, draft::{self, Pending}, inspect_more};
use crate::form;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use tod_core::guidance_view::{GuidanceView, row_text};
use uuid::Uuid;
use zgx::{compose::prelude::*, reactive::Signal, theme::tok};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Add { kind: String, item: String },
    Remove { kind: String, item: String },
}

/// How the section reaches the data root.
#[derive(Clone)]
pub(crate) struct Ops {
    /// None on an item with no guidance to show.
    pub load: Rc<dyn Fn(Uuid) -> Pending<Option<GuidanceView>>>,
    pub act: Rc<dyn Fn(Uuid, Act) -> Pending<()>>,
}

type Read = Result<Option<GuidanceView>, String>;
type Turn = (u64, u64);
pub(super) type Hook = RefCell<Option<Rc<Shared>>>;

struct Entry {
    asked: Turn,
    got: Option<Read>,
}

pub(crate) struct Shared {
    ops: Ops,
    entries: RefCell<BTreeMap<Uuid, Entry>>,
    /// Bumped when a reading arrives, and when a change made here is done.
    arrived: Signal<u64>,
    changed: Signal<u64>,
    /// A change is being saved.
    busy: Signal<bool>,
    /// The item whose last change failed, and why.
    failed: Signal<Option<(Uuid, String)>>,
}

impl Shared {
    pub(super) fn new(saved: &SavedCollection, ops: Ops) -> Rc<Self> {
        let runtime = &saved.runtime;
        Rc::new(Self {
            ops,
            entries: Default::default(),
            arrived: runtime.signal(0),
            changed: runtime.signal(0),
            busy: runtime.signal(false),
            failed: runtime.signal(None),
        })
    }

    /// `node`'s guidance (reactive), read again after every data change; the
    /// last reading stays while the next one is on its way.
    fn read(self: &Rc<Self>, saved: &SavedCollection, node: Uuid) -> Read {
        self.arrived.get();
        let turn = (saved.extras.refreshed.get(), self.changed.get());
        if self.entries.borrow().get(&node).is_none_or(|entry| entry.asked != turn) {
            let got = self.entries.borrow_mut().remove(&node).and_then(|entry| entry.got);
            self.entries.borrow_mut().insert(node, Entry { asked: turn, got });
            match draft::now((self.ops.load)(node)) {
                Ok(read) => {
                    self.keep(node, turn, read);
                }
                Err(pending) => {
                    let shared = self.clone();
                    saved.tasks.spawn(async move {
                        let read = pending.await;
                        if shared.keep(node, turn, read) {
                            shared.arrived.update(|n| *n += 1);
                        }
                    });
                }
            }
        }
        self.entries.borrow().get(&node).and_then(|entry| entry.got.clone()).unwrap_or(Ok(None))
    }

    /// Keep a reading, unless a later one was asked for since.
    fn keep(&self, node: Uuid, turn: Turn, read: Read) -> bool {
        match self.entries.borrow_mut().get_mut(&node) {
            Some(entry) if entry.asked == turn => {
                entry.got = Some(read);
                true
            }
            _ => false,
        }
    }

    fn act(self: &Rc<Self>, saved: &SavedCollection, node: Uuid, act: Act) {
        if self.busy.with_untracked(|busy| *busy) {
            return;
        }
        self.busy.set(true);
        self.failed.set(None);
        let shared = self.clone();
        let done = move |result: Result<(), String>| {
            shared.busy.set(false);
            if let Err(why) = result {
                shared.failed.set(Some((node, why)));
            }
            shared.changed.update(|n| *n += 1);
        };
        match draft::now((self.ops.act)(node, act)) {
            Ok(result) => done(result),
            Err(pending) => saved.tasks.spawn(async move { done(pending.await) }),
        }
    }
}

/// The key of an addable item in the Add list.
fn key(kind: &str, item: &str) -> String {
    format!("{kind} {item}")
}

/// The inspector's section; nothing on an item that is not worked on.
pub(super) fn section(slot: Slot, saved: &Rc<SavedCollection>, item: &str) -> View {
    let (Ok(node), Some(shared)) = (item.parse::<Uuid>(), saved.guidance.borrow().clone()) else {
        return column();
    };
    let (reads, data, saved) = (shared.clone(), saved.clone(), saved.clone());
    switch_or_none(
        move || reads.read(&data, node),
        move |read, _| {
            let mut out = column().w_full().gap(6.).id(slot.id("guidance")).child(inspect_more::label("Guidance"));
            let view = match read {
                Ok(view) => view?,
                Err(error) => return Some(out.child(form::says(slot.id("guidance-error"), error).text_color(tok::DANGER))),
            };
            if view.rows.is_empty() {
                out = out.child(form::hint(if view.has_run {
                    "Nothing of the project's skills, files or checks was selected for this task."
                } else {
                    "Selected from the project's skills, files and checks before the first implementation session."
                }));
            }
            for (at, guidance) in view.rows.iter().enumerate() {
                let (shared, saved) = (shared.clone(), saved.clone());
                let act = Act::Remove { kind: guidance.kind.clone(), item: guidance.item.clone() };
                out = out.child(
                    row()
                        .w_full()
                        .gap(8.)
                        .items_start()
                        .child(column().grow().min_w(0.).child(form::says(slot.id(&format!("guidance-{at}")), row_text(guidance))))
                        .child(
                            form::action(slot.id(&format!("guidance-{at}-remove")), "Remove", move || shared.act(&saved, node, act.clone()))
                                .accessible_label(format!("Remove {} {} from the guidance", guidance.kind, guidance.item)),
                        ),
                );
            }
            if !view.addable.is_empty() {
                let (offered, chosen) = (view.addable.clone(), view.addable.clone());
                let (shared, saved) = (shared.clone(), saved.clone());
                out = out.child(form::picker(
                    slot.id("guidance-add"),
                    "Add guidance",
                    || "Add…".to_string(),
                    move || offered.iter().map(|(kind, item)| form::Choice::new(key(kind, item), key(kind, item))).collect(),
                    move |picked| {
                        if let Some((kind, item)) = chosen.iter().find(|(kind, item)| key(kind, item) == picked).cloned() {
                            shared.act(&saved, node, Act::Add { kind, item });
                        }
                    },
                ));
            }
            let (failed, id) = (shared.failed.clone(), slot.id("guidance-failed"));
            Some(out.child(switch_or_none(
                move || failed.with(|failed| failed.as_ref().filter(|(of, _)| *of == node).map(|(_, why)| why.clone())),
                move |why, _| why.map(|why| form::says(id.clone(), why).text_color(tok::DANGER)),
            )))
        },
    )
}
